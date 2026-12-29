//! Retained renderers for the desktop timeline. Wire data is only used for copy.
mod compaction;
mod job_notice;
mod source_links;
mod svg_fence;
pub(super) mod web;

use super::{
    button::{ActionButton, ButtonRole, ButtonSize},
    jobs, math,
    selection::SelectionPane,
    style,
    theme::{palette, tones},
    window::DesktopWindow,
};
use crate::{
    actions::Shortcut,
    controller::SessionController,
    disclosure::Phase,
    timeline::{
        Attachment, BlockData, BlockKind, NoticeLevel, Step, ThoughtGroup, TimelineRow,
        command::{CommandOutput, is_redundant_input},
        tools::{self, ToolDetail, ToolPresentation},
    },
};
use gpui_kit::component::{
    Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    diff::{Diff, DiffState},
    text::TextViewState,
};
use gpui_kit::{
    assets::IconName as Lucide,
    base::{
        AccordionTrigger, FocusableExt, GlobalState, TextSelection,
        text::{CodeBlock, MarkdownExtensions, TextView},
    },
    prelude::*,
    *,
};
use std::{
    borrow::Cow,
    cell::OnceCell,
    collections::{HashMap, HashSet},
    sync::Arc,
};
use zevria_content::{decode_image_base64, readable::sanitize_readable, tool_result_image};
use zevria_foundation::{
    CommandJobId, CommandJobSnapshot, CommandJobStatus, FileChange, READ_IMAGE_TOOL_NAME,
    RECONCILE_REPORTS_TOOL_NAME, TASK_TOOL_NAME,
};
use zevria_presentation::{
    blocks::{
        ListMarker, PresentationBlock, PresentationBlockId, image_facts_label, image_resized_label,
    },
    conversation::HistoryEntry,
    jobs::{JobsInspector, format_job_duration, job_status_icon},
    status_icon::StatusIcon,
};

// One preview across all streams (and all finished jobs in a notice).
const OUTPUT_PREVIEW_LINES: usize = 16;

fn output_budget(expanded: bool) -> usize {
    if expanded {
        usize::MAX
    } else {
        OUTPUT_PREVIEW_LINES
    }
}

fn output_needs_toggle(lines: usize) -> bool {
    lines > OUTPUT_PREVIEW_LINES
}

pub use tools::tool_label;

pub(super) struct DisclosureChanged {
    pub expanded: bool,
}
pub(super) struct DetailResized;

fn plain_html(text: &str) -> String {
    format!(
        "<p>{}</p>",
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('\n', "<br>")
    )
}

fn image_format(mime: &str) -> Option<ImageFormat> {
    Some(match mime {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/webp" => ImageFormat::Webp,
        "image/gif" => ImageFormat::Gif,
        _ => return None,
    })
}

fn image_preview(image: Arc<Image>, (width, height): (u32, u32), cx: &App) -> Div {
    // Reserve the actual displayed size before decoding. Natural image sizing
    // can arrive after the virtual list has measured the row.
    let (width, height) = (width.max(1) as f32, height.max(1) as f32);
    const MAX_PREVIEW_WIDTH: f32 = 480.;
    const MAX_PREVIEW_HEIGHT: f32 = 240.;
    let scale = (MAX_PREVIEW_WIDTH / width)
        .min(MAX_PREVIEW_HEIGHT / height)
        .min(1.);
    div()
        .w(px(width * scale))
        .h(px(height * scale))
        .max_w_full()
        .overflow_hidden()
        .rounded(px(style::RADIUS_M))
        .border_1()
        .border_color(tones(cx).hairline)
        .child(img(image).size_full().object_fit(ObjectFit::Contain))
}

type PromptAttachment = (String, (u32, u32), Arc<Image>);

const JOB_ACTION_HEIGHT: f32 = 26.;
const JOB_ACTION_SIZE: f32 = 28.;
const JOB_ACTION_GAP: f32 = 4.;
const STOP_LABEL_WIDTH: f32 = 122.;
const TRIGGER_INSET: f32 = 2.;
const HEADER_GAP: f32 = 6.;
const STATUS_SLOT: f32 = 14.;
const SHOW_IN_JOBS_ACTION: usize = 3;
const EDIT_PROMPT_ACTION: usize = 4;

fn live_controls_width(job: &CommandJobSnapshot, stop_width: f32) -> f32 {
    stop_width
        + if JobsInspector::can_background(job) {
            JOB_ACTION_SIZE + JOB_ACTION_GAP
        } else {
            0.
        }
}

#[derive(Clone, Copy, PartialEq)]
enum CopyTarget {
    Primary,
    Output,
    Reference(usize),
}

pub struct BlockView {
    row: TimelineRow,
    data: Arc<BlockData>,
    owner: Option<WeakEntity<DesktopWindow>>,
    side_chat: Option<zevria_foundation::SideChatId>,
    source_slot: Option<crate::controller::SlotId>,
    text: Entity<TextViewState>,
    prose_extensions: OnceCell<MarkdownExtensions>,
    svg_fences: HashMap<usize, Entity<svg_fence::FenceState>>,
    text_source: String,
    plain: bool,
    show_all_output: bool,
    command_clipped: bool,
    show_all_sources: bool,
    expanded_references: HashSet<usize>,
    diff: Option<Entity<DiffState>>,
    diff_error: Option<String>,
    diff_task: Option<Task<()>>,
    preview: Option<Arc<Image>>,
    preview_task: Option<Task<()>>,
    attachments: Vec<PromptAttachment>,
    _text: Subscription,
    block_focus: FocusHandle,
    disclosure_focus: FocusHandle,
    action_focus: [FocusHandle; 5],
    copy_feedback: style::CopyFeedback<CopyTarget>,
    job_action_focus: [FocusHandle; 2], // Stop, background.
    open_jobs_focus: FocusHandle,
    notice_job_focus: HashMap<(bool, CommandJobId), job_notice::NoticeJobFocus>,
    focus_subscriptions: Vec<Subscription>,
    controller: Entity<SessionController>,
}
impl EventEmitter<DetailResized> for BlockView {}
impl EventEmitter<DisclosureChanged> for BlockView {}

/// GPUI's CommonMark renderer reflows soft breaks. Promote only actual soft
/// break events; syntax, code blocks, tables and math remain untouched. Keep
/// this display source separate from the raw task copied from BlockData.
fn preserve_markdown_newlines(markdown: &str) -> String {
    use pulldown_cmark::{Event, Options, Parser};
    let mut display = String::with_capacity(markdown.len());
    let mut copied = 0;
    for (event, range) in
        Parser::new_ext(markdown, Options::ENABLE_TABLES | Options::ENABLE_MATH).into_offset_iter()
    {
        if event == Event::SoftBreak
            && let Some(offset) = markdown[range.clone()].find(['\r', '\n'])
        {
            let newline = range.start + offset;
            display.push_str(&markdown[copied..newline]);
            display.push_str("  ");
            copied = newline;
        }
    }
    display.push_str(&markdown[copied..]);
    display
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn implementation_prompt_markdown_preserves_only_soft_line_breaks_for_display() {
    let prose = "# Heading\n\nFirst **line**\nSecond line\n\n- item\n  continues\n\n> Quote\n> continues\n\n";
    let hard_prose = "# Heading\n\nFirst **line**  \nSecond line\n\n- item  \n  continues\n\n> Quote  \n> continues\n\n";
    let blocks = "Setext\n======\n\n---\n\n```rust\nlet a = 1;\nlet b = 2;\n```\n\n| A | B |\n| - | - |\n| 1 | 2 |\n\n$$\nx + y\nz\n$$\n\nAlready hard  \r\nnext\r\n";
    assert_eq!(
        preserve_markdown_newlines(&format!("{prose}{blocks}")),
        format!("{hard_prose}{blocks}")
    );
    assert_eq!(
        preserve_markdown_newlines("First\r\nsecond"),
        "First  \r\nsecond"
    );
}

impl BlockView {
    pub fn key(&self) -> &str {
        &self.data.key
    }
    pub(super) fn disclosure_focus(&self) -> FocusHandle {
        self.disclosure_focus.clone()
    }
    pub(super) fn row_focus(&self) -> FocusHandle {
        if self.data.is_disclosure() {
            self.disclosure_focus()
        } else {
            self.block_focus.clone()
        }
    }
    pub(super) fn focused_diff(&self, window: &Window, cx: &App) -> Option<String> {
        let diff = self.diff.as_ref()?;
        if !diff.focus_handle(cx).contains_focused(window, cx) {
            return None;
        }
        let text = diff.read(cx).selected_text(cx);
        (!text.is_empty()).then_some(text)
    }

    pub(super) fn selected_diff(&self, cx: &App) -> Option<String> {
        let diff = self.diff.as_ref()?;
        let text = diff.read(cx).selected_text(cx);
        (!text.trim().is_empty()).then_some(text)
    }

    pub(super) fn has_disclosure_focus(&self, window: &Window) -> bool {
        self.data.is_disclosure() && self.disclosure_focus.is_focused(window)
    }
    pub(super) fn contains_focus(&self, window: &Window, cx: &App) -> bool {
        self.block_focus.contains_focused(window, cx)
            || self.disclosure_focus.is_focused(window)
            || self.open_jobs_focus.is_focused(window)
            || self
                .action_focus
                .iter()
                .chain(&self.job_action_focus)
                .any(|f| f.is_focused(window))
            || self.notice_job_focus.values().any(|f| f.is_focused(window))
    }
    #[cfg(test)]
    pub(super) fn text_id(&self) -> EntityId {
        self.text.entity_id()
    }
    #[cfg(test)]
    pub(super) fn test_prepared(&self) -> bool {
        self.preview_task.is_some()
            || self.preview.is_some()
            || self.diff_task.is_some()
            || self.diff.is_some()
    }

    pub fn new(
        row: TimelineRow,
        controller: Entity<SessionController>,
        owner: Option<WeakEntity<DesktopWindow>>,
        side_chat: Option<zevria_foundation::SideChatId>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (text_source, plain) = Self::text_source(&row).unwrap_or_default();
        let text = cx.new(|cx| Self::parse_text(&text_source, plain, cx));
        let watch = Self::watch_text(&text, cx);
        let mut this = Self {
            data: row.data.clone(),
            owner,
            side_chat,
            source_slot: controller.read(cx).active_slot_id(),
            attachments: Self::attachments(&row.data),
            row,
            text,
            prose_extensions: OnceCell::new(),
            svg_fences: HashMap::new(),
            text_source,
            plain,
            show_all_output: false,
            command_clipped: false,
            show_all_sources: false,
            expanded_references: HashSet::new(),
            diff: None,
            diff_error: None,
            diff_task: None,
            preview: None,
            preview_task: None,
            _text: watch,
            block_focus: cx.focus_handle(),
            // GPUI reads tab participation from the explicit handle passed to track_focus.
            disclosure_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            action_focus: std::array::from_fn(|_| cx.focus_handle()),
            copy_feedback: style::CopyFeedback::default(),
            job_action_focus: std::array::from_fn(|_| cx.focus_handle()),
            open_jobs_focus: cx.focus_handle(),
            notice_job_focus: HashMap::new(),
            focus_subscriptions: vec![],
            controller,
        };
        if matches!(&this.data.kind, BlockKind::Step(Step::Tool(tool)) if matches!(tool.detail, ToolDetail::Image(_)))
            || !this.attachments.is_empty()
        {
            cx.on_release(|this, cx| {
                this.clear_preview(cx);
                for (_, _, image) in this.attachments.drain(..) {
                    image.remove_asset(cx);
                }
            })
            .detach();
        }
        this.prepare_details(cx);
        this
    }

    fn attachments(data: &BlockData) -> Vec<PromptAttachment> {
        let attachments: &[Attachment] = match &data.kind {
            BlockKind::Prompt { images, .. } => images,
            BlockKind::Image(image) => std::slice::from_ref(image),
            _ => &[],
        };
        attachments
            .iter()
            .filter_map(|image| {
                let format = image_format(image.image.mime_type())?;
                Some((
                    image.label.trim_matches(['[', ']']).to_owned(),
                    image.image.dimensions(),
                    Arc::new(Image::from_bytes(
                        format,
                        image.image.encoded_bytes().to_vec(),
                    )),
                ))
            })
            .collect()
    }

    fn watch_text(text: &Entity<TextViewState>, cx: &mut Context<Self>) -> Subscription {
        cx.observe(text, |_, _, cx| {
            cx.emit(DetailResized);
            cx.notify();
        })
    }
    fn parse_text(body: &str, plain: bool, cx: &mut Context<TextViewState>) -> TextViewState {
        if plain {
            TextViewState::html(&plain_html(body), cx)
        } else {
            TextViewState::markdown(body, cx)
        }
    }
    fn text_source(row: &TimelineRow) -> Option<(String, bool)> {
        match &row.data.kind {
            BlockKind::Prose { plain: false } => {
                Some((source_links::display(&row.data.body), false))
            }
            BlockKind::Prose { plain: true } => Some((row.data.body.to_string(), true)),
            BlockKind::ImplementationPrompt { .. } if row.expanded => {
                Some((preserve_markdown_newlines(&row.data.body), false))
            }
            BlockKind::Document { .. } => Some((row.data.body.to_string(), false)),
            BlockKind::ThoughtGroup(thought) if row.expanded => Some((thought.text(), false)),
            BlockKind::Step(Step::Tool(tool))
                if row.expanded
                    && matches!(
                        tool.detail,
                        ToolDetail::Standard { markdown: true, .. }
                            | ToolDetail::WebSearch {
                                completed: Some(_),
                                ..
                            }
                    ) =>
            {
                Some((tool.body.clone(), false))
            }
            _ => None,
        }
    }

    pub fn sync(&mut self, row: TimelineRow, window: &mut Window, cx: &mut Context<Self>) {
        let changed = row.fingerprint != self.row.fingerprint;
        let content_changed = row.data.revision != self.data.revision;
        let expanded_changed = row.expanded != self.row.expanded;
        if content_changed {
            self.expanded_references.clear();
            let before = self.tool().map(|t| &t.changes);
            let after = match &row.data.kind {
                BlockKind::Step(Step::Tool(t)) => Some(&t.changes),
                _ => None,
            };
            if before != after {
                self.diff = None;
                self.diff_error = None;
                self.diff_task = None;
            }
            if matches!(
                row.data.kind,
                BlockKind::Prompt { .. } | BlockKind::Image(_)
            ) {
                for (_, _, image) in self.attachments.drain(..) {
                    image.remove_asset(cx);
                }
                self.attachments = Self::attachments(&row.data);
            }
        }
        if !row.expanded || content_changed {
            self.clear_preview(cx);
        }
        let collapsed_with_panel_focus = !row.expanded
            && self.row.expanded
            && self.block_focus.contains_focused(window, cx)
            && !self.disclosure_focus.is_focused(window)
            && !self
                .action_focus
                .iter()
                .chain(&self.job_action_focus)
                .any(|f| f.is_focused(window));
        self.data = row.data.clone();
        self.row = row;
        self.sync_job_focus(window, cx);
        if collapsed_with_panel_focus {
            window.focus(&self.disclosure_focus, cx);
        }
        if !changed {
            return;
        }
        if (content_changed || expanded_changed)
            && let Some((text, plain)) = Self::text_source(&self.row)
        {
            if plain != self.plain {
                self.svg_fences.clear();
                self.text = cx.new(|cx| Self::parse_text(&text, plain, cx));
                self._text = Self::watch_text(&self.text, cx);
                self.plain = plain;
            } else if self.text_source != text {
                self.svg_fences.retain(|&start, _| start < text.len());
                let source = if plain {
                    Cow::Owned(plain_html(&text))
                } else {
                    Cow::Borrowed(text.as_str())
                };
                self.text.update(cx, |view, cx| view.set_text(&source, cx));
            }
            self.text_source = text;
        }
        self.prepare_details(cx);
        cx.notify();
    }

    fn tool(&self) -> Option<&ToolPresentation> {
        match &self.data.kind {
            BlockKind::Step(Step::Tool(tool)) => Some(tool),
            _ => None,
        }
    }
    fn target_model<'a>(&self, cx: &'a App) -> Option<&'a zevria_presentation::SessionModel> {
        let model = self.controller.read(cx).model();
        if let Some(id) = self.side_chat {
            model
                .side_chats
                .iter()
                .find(|pane| pane.descriptor.id == id)
                .map(|pane| &pane.model)
        } else {
            Some(model.visible())
        }
    }

    fn jobs_inspector<'a>(&self, cx: &'a App) -> Option<&'a JobsInspector> {
        let model = self.controller.read(cx).model();
        if self.side_chat.is_some() {
            return None;
        }
        model
            .controls
            .selected_child
            .is_none()
            .then(|| model.root.jobs_inspector())
    }

    fn tool_runtime_job<'a>(&self, cx: &'a App) -> Option<&'a CommandJobSnapshot> {
        self.jobs_inspector(cx)?
            .runtime_job(&self.tool()?.job.as_ref()?.id)
    }

    fn running_job<'a>(&self, cx: &'a App) -> Option<&'a CommandJobSnapshot> {
        self.tool_runtime_job(cx)
            .filter(|job| JobsInspector::can_terminate(job))
    }

    fn can_inspect_jobs(&self, cx: &App) -> bool {
        self.controller.read(cx).can_inspect_jobs()
    }

    fn inspectable_job<'a>(&self, cx: &'a App) -> Option<&'a CommandJobId> {
        if !self.can_inspect_jobs(cx) {
            return None;
        }
        match &self.data.kind {
            BlockKind::Jobs { finished, .. }
                if finished.len() == 1 && finished[0].icon != StatusIcon::Failed =>
            {
                let jobs = self.jobs_inspector(cx)?;
                self.notice_inspectable(jobs, &finished[0])
                    .then(|| jobs.entry(&finished[0].id).map(|job| job.id()))
                    .flatten()
            }
            BlockKind::Step(Step::Tool(tool)) => self
                .jobs_inspector(cx)?
                .entry(tool.job_id.as_ref()?)
                .map(|job| job.id()),
            _ => None,
        }
    }

    fn waiting_command_job<'a>(&self, cx: &'a App) -> Option<&'a CommandJobSnapshot> {
        let tool = self.tool()?;
        if self.row.expanded
            && matches!(tool.detail, ToolDetail::Command { .. })
            && tool.status == StatusIcon::Running
            && self.data.secondary.is_none()
            && self.can_inspect_jobs(cx)
        {
            self.jobs_inspector(cx)?.job(&tool.job.as_ref()?.id)
        } else {
            None
        }
    }

    fn sync_job_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let job = self.running_job(cx);
        let lost_focus = (job.is_none() && self.job_action_focus[0].is_focused(window))
            || (!job.is_some_and(JobsInspector::can_background)
                && self.job_action_focus[1].is_focused(window))
            || (self.action_focus[SHOW_IN_JOBS_ACTION].is_focused(window)
                && self.inspectable_job(cx).is_none())
            || (self.open_jobs_focus.is_focused(window) && self.waiting_command_job(cx).is_none());
        if lost_focus {
            window.focus(&self.disclosure_focus, cx);
        }
        self.sync_notice_focus(window, cx);
    }

    pub(super) fn refresh_jobs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_job_focus(window, cx);
        cx.notify();
    }
    fn prepare_details(&mut self, cx: &mut Context<Self>) {
        if self.row.expanded {
            self.prepare_diff(cx);
            self.prepare_preview(cx);
        }
    }
    fn clear_preview(&mut self, cx: &mut App) {
        self.preview_task = None;
        if let Some(image) = self.preview.take() {
            image.remove_asset(cx);
        }
    }
    fn prepare_preview(&mut self, cx: &mut Context<Self>) {
        if self.preview.is_some()
            || self.preview_task.is_some()
            || !self
                .tool()
                .is_some_and(|tool| matches!(tool.detail, ToolDetail::Image(Some(_))))
        {
            return;
        }
        let Some((index, source)) = self.data.source else {
            return;
        };
        let Some(model) = self.target_model(cx) else {
            return;
        };
        let conversation = &model.conversation;
        let Some(HistoryEntry::Conversation(entry)) = conversation.entry(index) else {
            return;
        };
        let result = entry
            .blocks
            .iter()
            .find(|b| b.id == source)
            .and_then(PresentationBlock::native_tool)
            .and_then(|(_, state)| state.result.as_ref());
        let Some((mime, data)) = result.and_then(tool_result_image) else {
            return;
        };
        let Some(format) = image_format(mime) else {
            return;
        };
        let data = data.to_owned();
        let job = cx.background_executor().spawn(async move {
            decode_image_base64(&data).map(|bytes| Arc::new(Image::from_bytes(format, bytes)))
        });
        self.preview_task = Some(cx.spawn(async move |owner, cx| {
            let preview = job.await;
            let _ = owner.update(cx, |this, cx| {
                this.preview = preview;
                cx.emit(DetailResized);
                cx.notify();
            });
        }));
    }
    fn prepare_diff(&mut self, cx: &mut Context<Self>) {
        if self.diff.is_some() || self.diff_task.is_some() {
            return;
        }
        let Some(tool) = self.tool() else { return };
        if !tool
            .changes
            .iter()
            .any(|f| !matches!(f.change, FileChange::Omitted { .. }))
        {
            return;
        }
        let changes = tool.changes.clone();
        let job = cx
            .background_executor()
            .spawn(async move { tools::parse(&changes) });
        self.diff_task = Some(cx.spawn(async move |owner, cx| {
            let result = job.await;
            let _ = owner.update(cx, |this, cx| {
                match result {
                    Ok(files) => this.diff = Some(cx.new(|cx| DiffState::new(files, cx))),
                    Err(error) => this.diff_error = Some(error),
                }
                cx.emit(DetailResized);
                cx.notify();
            });
        }));
    }

    fn disclosure(
        &self,
        label: String,
        contents: Div,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AccordionTrigger {
        let owner = cx.entity();
        let focus = self.disclosure_focus.clone();
        let open = self.row.expanded;
        let focus_visible = focus.is_focused(window) && window.last_input_was_keyboard();
        let trigger = AccordionTrigger::new("block-disclosure")
            .open(open)
            .key_context("ZevriaDisclosure")
            .track_focus(&focus)
            .aria_label(label)
            .relative()
            .flex_1()
            .min_w_0()
            .min_h(px(style::ROW_HEADER))
            .flex()
            .items_center()
            .gap(px(HEADER_GAP))
            .px(px(TRIGGER_INSET))
            .rounded(px(style::RADIUS_M))
            .cursor_pointer()
            .hover(|s| s.bg(tones(cx).hover))
            .active(|s| s.bg(tones(cx).pressed))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                GlobalState::suppress_text_selection(cx);
            })
            .on_change(move |expanded, _, window, cx| {
                window.focus(&focus, cx);
                owner.update(cx, |_, cx| cx.emit(DisclosureChanged { expanded }));
            })
            .on_key_down(cx.listener(move |_, event: &KeyDownEvent, _, cx| {
                if Shortcut::ENTER.is_pressed(&event.keystroke)
                    || Shortcut::SPACE.is_pressed(&event.keystroke)
                {
                    cx.emit(DisclosureChanged { expanded: !open });
                    cx.stop_propagation();
                }
            }));
        let chevron = div().flex_shrink_0().flex().child(style::step_icon(
            if open {
                Lucide::ChevronDown
            } else {
                Lucide::ChevronRight
            },
            palette(cx).text.muted,
        ));
        let trigger = if matches!(
            self.data.kind,
            BlockKind::Compaction(_) | BlockKind::CompactionIssue(_)
        ) {
            trigger.child(contents).child(chevron)
        } else {
            trigger.child(chevron).child(contents)
        };
        trigger.when(focus_visible, |trigger| {
            trigger.child(
                div()
                    .id("disclosure-focus-ring")
                    .test_support()
                    .absolute()
                    .inset_0()
                    .rounded(px(style::RADIUS_M))
                    .border_2()
                    .border_color(tones(cx).focus),
            )
        })
    }

    fn has_copy_feedback(&self) -> bool {
        self.copy_feedback.is_active(CopyTarget::Primary)
            || (self.copy_feedback.is_active(CopyTarget::Output) && self.data.secondary.is_some())
    }

    fn copy_primary(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.data.primary_copy()));
        self.copy_feedback
            .trigger(CopyTarget::Primary, cx, |this| &mut this.copy_feedback);
    }

    fn copy_output(&mut self, cx: &mut Context<Self>) {
        if let Some(output) = &self.data.secondary {
            cx.write_to_clipboard(ClipboardItem::new_string(output.to_string()));
            self.copy_feedback
                .trigger(CopyTarget::Output, cx, |this| &mut this.copy_feedback);
        }
    }

    fn editable_prompt_source(&self, cx: &App) -> Option<(usize, PresentationBlockId)> {
        self.data.source.filter(|&source| {
            matches!(
                self.data.kind,
                BlockKind::Prompt {
                    preparing: false,
                    ..
                }
            ) && match self.side_chat {
                None => self.controller.read(cx).is_prompt_editable(source),
                Some(id) => self.source_slot.is_some_and(|slot| {
                    self.controller.read(cx).side_edit_state(slot, id).0
                        && self.target_model(cx).is_some_and(|model| {
                            let history = &model.conversation;
                            history
                                .selection_for_identity(source.0, source.1)
                                .and_then(|selection| history.recallable_selection(selection))
                                .is_some_and(|(prompt, _)| !prompt.is_blank())
                        })
                }),
            }
        })
    }

    fn is_active_edit_target(&self, cx: &App) -> bool {
        matches!(self.data.kind, BlockKind::Prompt { .. })
            && self.data.source.is_some_and(|(index, _)| {
                let controller = self.controller.read(cx);
                match self.side_chat {
                    Some(id) => self
                        .source_slot
                        .is_some_and(|slot| controller.side_edit_state(slot, id).1 == Some(index)),
                    None => controller.active_edit_history_index() == Some(index),
                }
            })
    }

    pub(super) fn refresh_edit_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.action_focus[EDIT_PROMPT_ACTION].is_focused(window)
            && (self.is_active_edit_target(cx) || self.editable_prompt_source(cx).is_none())
        {
            window.focus(&self.action_focus[0], cx);
        }
        cx.notify();
    }

    fn actions(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let (idle_label, copied_label) = match &self.data.kind {
            BlockKind::Step(Step::Tool(_)) => ("Copy input", "Copied input"),
            BlockKind::Step(Step::Web(_)) => ("Copy web activity", "Copied web activity"),
            BlockKind::Jobs { .. } => ("Copy notice", "Copied notice"),
            _ => ("Copy text", "Copied text"),
        };
        let focused = self.action_focus.iter().any(|f| f.is_focused(window));
        let mut actions = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(2.))
            .opacity(if focused || self.has_copy_feedback() {
                1.
            } else {
                0.
            })
            .group_hover("timeline-block", |s| s.opacity(1.))
            .child(
                style::copy_button(
                    "copy",
                    self.copy_feedback.is_active(CopyTarget::Primary),
                    idle_label,
                    copied_label,
                    cx,
                )
                .track_focus(&self.action_focus[0])
                .on_click(cx.listener(|this, _, _, cx| this.copy_primary(cx))),
            );
        if !self.is_active_edit_target(cx)
            && let Some(source) = self.editable_prompt_source(cx)
        {
            let controller = self.controller.clone();
            let side = self.side_chat;
            let source_slot = self.source_slot;
            actions = actions.child(
                style::icon_button("edit-prompt", Lucide::Pencil, "Edit and resend")
                    .track_focus(&self.action_focus[EDIT_PROMPT_ACTION])
                    .on_click(move |_, _, cx| {
                        controller.update(cx, |controller, cx| {
                            if let Some(id) = side {
                                if let Some(slot) = source_slot {
                                    controller.recall_side_prompt(slot, id, source, cx);
                                }
                            } else {
                                controller.recall_prompt(source, cx);
                            }
                        });
                    }),
            );
        }
        if self.data.secondary.is_some() {
            actions = actions.child(
                style::copy_button(
                    "copy-output",
                    self.copy_feedback.is_active(CopyTarget::Output),
                    "Copy output",
                    "Copied output",
                    cx,
                )
                .track_focus(&self.action_focus[1])
                .on_click(cx.listener(|this, _, _, cx| this.copy_output(cx))),
            );
        }
        if let BlockKind::Step(Step::Subtask(task)) = &self.data.kind {
            let id = task.id.clone();
            let controller = self.controller.clone();
            actions = actions.child(
                style::icon_button("inspect", IconName::Eye, "Inspect subtask")
                    .track_focus(&self.action_focus[2])
                    .on_click(move |_, _, cx| {
                        controller.update(cx, |c, cx| c.select_pane(Some(id.clone()), cx))
                    }),
            );
        }
        if let Some(id) = self.inspectable_job(cx).cloned() {
            let controller = self.controller.clone();
            actions = actions.child(
                style::icon_button("show-in-jobs", IconName::ExternalLink, "Show in Jobs")
                    .track_focus(&self.action_focus[SHOW_IN_JOBS_ACTION])
                    .on_click(move |_, _, cx| {
                        controller.update(cx, |c, cx| c.inspect_job(id.clone(), cx))
                    }),
            );
        }
        actions
    }

    fn disclosure_overlay(right: f32) -> Div {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .right(px(right))
            .flex()
            .items_center()
            // Let the overlay buttons handle the click without also pressing
            // or toggling the disclosure trigger underneath them.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }

    fn floating_actions(
        &self,
        job_controls_width: Option<f32>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let right = if matches!(&self.data.kind, BlockKind::Jobs { .. }) {
            TRIGGER_INSET + STATUS_SLOT + HEADER_GAP
        } else {
            job_controls_width.map_or(6., |width| TRIGGER_INSET + width + HEADER_GAP)
        };
        Self::disclosure_overlay(right)
            .id("floating-actions")
            .test_support()
            .child(
                self.actions(window, cx)
                    .px(px(3.))
                    .py(px(1.))
                    .rounded(px(style::RADIUS_M))
                    .bg(palette(cx).surfaces.overlay)
                    .border_1()
                    .border_color(tones(cx).hairline),
            )
    }

    fn stop_width(&self, job: &CommandJobSnapshot, cx: &App) -> f32 {
        if JobsInspector::can_background(job)
            && self
                .owner
                .as_ref()
                .and_then(WeakEntity::upgrade)
                .is_some_and(|owner| !owner.read(cx).compact)
        {
            STOP_LABEL_WIDTH
        } else {
            JOB_ACTION_SIZE
        }
    }

    fn live_job_controls(
        &self,
        job: &CommandJobSnapshot,
        stop_width: f32,
        window: &Window,
        cx: &App,
    ) -> Div {
        let stop_focus = &self.job_action_focus[0];
        let wide = stop_width == STOP_LABEL_WIDTH;
        Self::disclosure_overlay(TRIGGER_INSET)
            .gap(px(JOB_ACTION_GAP))
            .when(JobsInspector::can_background(job), |controls| {
                controls.child(
                    jobs::background_button(job.id.clone(), self.controller.clone())
                        .w(px(JOB_ACTION_SIZE))
                        .h(px(JOB_ACTION_HEIGHT))
                        .track_focus(&self.job_action_focus[1]),
                )
            })
            .child(
                div()
                    .relative()
                    .child(if wide {
                        let job_id = job.id.clone();
                        let controller = self.controller.clone();
                        ActionButton::new("job-stop", ButtonRole::Stop)
                            .size(ButtonSize::Compact)
                            .icon(
                                Icon::new(IconName::Square).text_color(palette(cx).feedback.error),
                            )
                            .label("Stop command")
                            .tooltip("Stop command")
                            .w(px(stop_width))
                            .h(px(JOB_ACTION_HEIGHT))
                            .focus_ring(false)
                            .track_focus(stop_focus)
                            .on_click(move |_, _, cx| {
                                controller.update(cx, |controller, cx| {
                                    controller.terminate_job(job_id.clone(), cx)
                                });
                            })
                            .into_any_element()
                    } else {
                        jobs::stop_button(job.id.clone(), self.controller.clone())
                            .w(px(stop_width))
                            .h(px(JOB_ACTION_HEIGHT))
                            .focus_ring(false)
                            .track_focus(stop_focus)
                            .into_any_element()
                    })
                    .when(
                        stop_focus.is_focused(window) && window.last_input_was_keyboard(),
                        |control| {
                            control.child(style::control_focus_ring(
                                "command-stop-focus-ring",
                                style::RADIUS_M,
                                0.,
                                cx,
                            ))
                        },
                    ),
            )
    }

    fn disclosure_header(
        &self,
        label: String,
        contents: Div,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let job = self.running_job(cx);
        let controls =
            job.map(|job| self.live_job_controls(job, self.stop_width(job, cx), window, cx));
        let width = job.map(|job| live_controls_width(job, self.stop_width(job, cx)));
        div()
            .relative()
            .flex()
            .items_center()
            .min_w_0()
            .child(self.disclosure(label, contents, window, cx))
            .child(self.floating_actions(width, window, cx))
            .children(controls)
    }

    fn turn_summary(
        &self,
        summary: &crate::timeline::Summary,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = palette(cx);
        let preview = self.data.body.as_ref();
        let label = format!("{preview} {}", summary.counts);
        let contents = style::CHROME
            .apply(div())
            .min_w_0()
            .flex_1()
            .flex()
            .items_center()
            .gap(px(8.))
            .overflow_hidden()
            .when(!preview.is_empty(), |line| {
                line.child(
                    div()
                        .flex_shrink_0()
                        .max_w_full()
                        .min_w_0()
                        .truncate()
                        .text_color(t.text.primary)
                        .child(style::observed_text(preview.to_owned())),
                )
            })
            .when(!summary.counts.is_empty(), |line| {
                line.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(t.text.secondary)
                        .child(style::observed_text(summary.counts.clone())),
                )
            })
            .when_some(
                summary.status.filter(|_| preview.is_empty()),
                |line, icon| {
                    line.child(div().flex().flex_shrink_0().child(style::step_status(
                        icon,
                        t.text.muted,
                        cx,
                    )))
                },
            );
        div()
            .id("turn-summary")
            .test_support()
            .group("timeline-block")
            .child(self.disclosure_header(label.trim().to_owned(), contents, window, cx))
    }

    fn implementation_prompt(
        &self,
        title: &str,
        preview: &str,
        status: zevria_presentation::conversation::ImplementationActivity,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        use zevria_presentation::conversation::ImplementationActivity;
        let t = palette(cx);
        let badge = match status {
            ImplementationActivity::Running => Some(("Running", t.workflow.plan)),
            ImplementationActivity::Interrupted => Some(("Interrupted", t.feedback.warning)),
            ImplementationActivity::Completed => None,
        };
        let header = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(style::step_icon(Lucide::BookOpen, t.workflow.plan).flex_shrink_0())
            .child(
                style::label()
                    .truncate()
                    .text_color(t.text.primary)
                    .child(title.to_owned()),
            )
            .child(
                style::pencil(cx)
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(!self.row.expanded, |label| label.child(preview.to_owned())),
            )
            .when_some(badge, |row, (label, ink)| {
                row.child(style::step_badge(label, ink).flex_shrink_0())
            });
        div()
            .group("timeline-block")
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(self.disclosure_header(title.to_owned(), header, window, cx))
            .when(self.row.expanded, |panel| {
                panel.child(
                    div()
                        .ml(px(20.))
                        .pl(px(12.))
                        .py(px(6.))
                        .border_l_1()
                        .border_color(tones(cx).hairline)
                        .min_w_0()
                        .child(self.rich_text(false, cx)),
                )
            })
    }

    fn rich_text(&self, document: bool, cx: &Context<Self>) -> TextView {
        let extensions = if matches!(self.data.kind, BlockKind::Prose { plain: false }) {
            // The renderer is bound to this retained row. It reads the current
            // phase even if the Markdown source (and parsed tree) hasn't changed.
            self.prose_extensions
                .get_or_init(|| svg_fence::extensions(cx.weak_entity()))
                .clone()
        } else {
            math::extensions()
        };
        use zevria_presentation::markdown_doc::{MarkdownLinkTarget, resolve_chat_link};
        let controller = self.controller.clone();
        let target = matches!(self.data.kind, BlockKind::Prose { plain: false })
            .then(|| controller.read(cx).file_quote_target(self.side_chat))
            .flatten()
            .filter(|target| Some(target.slot) == self.source_slot);
        TextView::new(&self.text)
            .on_link_click(move |href, _, _, cx| match resolve_chat_link(href) {
                MarkdownLinkTarget::External(url) => super::quick_open::open_external(&url, cx),
                location @ MarkdownLinkTarget::WorkspaceFile { .. } => {
                    if let Some(target) = target.clone() {
                        controller.update(cx, |_, cx| {
                            cx.emit(super::quick_open::ChatLink { target, location })
                        });
                    }
                }
                _ => {}
            })
            .link_tooltip(|href, window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(resolve_chat_link(href).tooltip())
                    .build(window, cx)
            })
            .markdown_extensions(extensions)
            .style(style::markdown(cx, document))
            .code_block_actions(code_block_header)
            .scrollable(false)
            .font_family(if document {
                style::DOCUMENT_FONT
            } else {
                style::UI_FONT
            })
            .map(|view| {
                if document {
                    style::DOCUMENT.apply(view)
                } else {
                    style::READING.apply(view)
                }
            })
    }

    fn thought(
        &self,
        thought: &ThoughtGroup,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = palette(cx);
        let pencil = tones(cx).pencil;
        let count = thought.segments.len();
        let label = if thought.is_live {
            "Thinking"
        } else {
            "Thought"
        };
        let contents = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                style::label()
                    .flex_shrink_0()
                    .text_color(t.text.secondary)
                    .child(label),
            )
            .when(count > 1, |row| {
                row.child(style::tag(count.to_string(), t.text.muted, cx))
            })
            .child(style::pencil(cx).flex_1().min_w_0().truncate().when(
                !self.row.expanded,
                |preview| {
                    preview.child(
                        thought
                            .segments
                            .last()
                            .map(|s| s.headline.to_string())
                            .unwrap_or_default(),
                    )
                },
            ))
            .when_some(phase_label(self.row.phase), |row, phase| {
                row.child(style::step_badge(phase, t.feedback.warning))
            })
            .child(
                div()
                    .id("thought-tail")
                    .test_support()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap(px(8.))
                    .child(style::step_badge(
                        format!(
                            "{} {}",
                            thought.word_count,
                            if thought.word_count == 1 {
                                "word"
                            } else {
                                "words"
                            }
                        ),
                        t.text.muted,
                    )),
            );
        div()
            .id("thought")
            .test_support()
            .group("timeline-block")
            .flex()
            .flex_col()
            .child(self.disclosure_header(label.into(), contents, window, cx))
            .when(self.row.expanded, |panel| {
                let (pl, pr) = if self.side_chat.is_some() {
                    (8., 8.)
                } else {
                    (12., 12.)
                };
                panel.child(
                    div().pl(px(pl)).pr(px(pr)).py(px(5.)).child(
                        self.rich_text(false, cx)
                            .style(style::thought_markdown(cx))
                            .font_family(style::DOCUMENT_FONT)
                            .map(|view| style::PENCIL.apply(view))
                            .text_color(pencil),
                    ),
                )
            })
    }

    fn step(&self, step: &Step, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = palette(cx);
        let tool_status = step.status();
        let status = self.display_step_status(tool_status, cx);
        let (icon, label, target) = match step {
            Step::Tool(tool) => (
                (!matches!(
                    tool.name.as_str(),
                    "command" | "edit" | "read" | "write" | "delete"
                ))
                .then(|| tool_icon(&tool.name)),
                tool_label(&tool.name).into_owned(),
                tool.summary.clone(),
            ),
            Step::Web(web) => (
                Some(
                    if web.single().is_some_and(|a| {
                        a.kind == zevria_presentation::blocks::WebActionKind::Search
                    }) {
                        Lucide::Search
                    } else {
                        Lucide::Globe
                    },
                ),
                web.label().into(),
                web.target(),
            ),
            Step::Subtask(task) => (
                Some(Lucide::Bot),
                style::kind_label(task.kind).into(),
                task.title.clone(),
            ),
        };
        let mut summary = style::SECONDARY
            .apply(div())
            .flex_1()
            .min_w_0()
            .truncate()
            .text_color(t.text.primary);
        if let Step::Tool(tool) = step
            && matches!(
                tool.name.as_str(),
                "command"
                    | "command_status"
                    | "command_terminate"
                    | "edit"
                    | "write"
                    | "read"
                    | "delete"
                    | READ_IMAGE_TOOL_NAME
            )
        {
            summary = style::CODE
                .apply(summary)
                .font_family(style::MONO_FONT)
                .child(StyledText::new(target.clone()).with_highlights(
                    tool.highlights.iter().map(|(range, token)| {
                        (
                            range.clone(),
                            HighlightStyle {
                                color: Some(style::shell_ink(*token, cx)),
                                ..Default::default()
                            },
                        )
                    }),
                ));
        } else {
            summary = summary.child(target.clone());
        }
        if self.row.expanded
            && let Step::Tool(tool) = step
            && let ToolDetail::Command { input, .. } = &tool.detail
            && !input.is_empty()
            && is_redundant_input(&target, input)
        {
            // The stored header may fit on a wide pane but be clipped beside
            // an inspector. Only repeat the command if the rendered width drops it.
            let text_style = TextStyle {
                font_family: style::MONO_FONT.into(),
                color: t.text.primary,
                ..window.text_style()
            };
            let width = window
                .text_system()
                .shape_line(
                    target.clone().into(),
                    px(style::CODE.size),
                    &[text_style.to_run(target.len())],
                    None,
                )
                .width;
            let owner = cx.weak_entity();
            let was_clipped = self.command_clipped;
            summary = summary.relative().child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), _, cx| {
                        let clipped = width > bounds.size.width + px(0.5);
                        if clipped != was_clipped {
                            cx.defer(move |cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    if this.command_clipped != clipped {
                                        this.command_clipped = clipped;
                                        cx.emit(DetailResized);
                                        cx.notify();
                                    }
                                });
                            });
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        }
        let title = if target.is_empty() {
            format!("{label} details")
        } else {
            format!("{label}: {target}")
        };
        let label = style::LABEL
            .apply(div())
            .truncate()
            .text_color(t.text.primary)
            .child(label);
        const TOOL_LABEL_MAX_WIDTH: f32 = 140.;
        let label = label.max_w(px(TOOL_LABEL_MAX_WIDTH));
        let mut header = div()
            .min_w_0()
            .flex_1()
            .flex()
            .items_center()
            .gap(px(HEADER_GAP))
            .when_some(icon, |header, icon| {
                header.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .child(style::step_icon(icon, t.text.muted)),
                )
            })
            .child(label)
            .child(summary);
        if let Step::Tool(tool) = step {
            header = header.children(self.tool_meta(tool, cx));
        }
        let status_label = match tool_status {
            StatusIcon::Denied => Some("Denied"),
            StatusIcon::Interrupted => Some("Interrupted"),
            StatusIcon::Failed if !matches!(step, Step::Tool(t) if matches!(&t.detail, ToolDetail::Command { exit: Some(_), .. })) => {
                Some("Failed")
            }
            _ => None,
        };
        header = header
            .when_some(status_label, |header, label| {
                header.child(style::step_badge(
                    label,
                    style::status_color(status, t.text.muted, cx),
                ))
            })
            .when_some(self.running_job(cx), |header, job| {
                // Reserve exactly the sibling controls' footprint; the rail
                // already supplies the live dot, so no status slot follows it.
                header.child(
                    div()
                        .flex_shrink_0()
                        .w(px(live_controls_width(job, self.stop_width(job, cx)))),
                )
            })
            .when(status != StatusIcon::Running, |header| {
                header.child(
                    div()
                        .id("step-status")
                        .test_support()
                        .flex()
                        .flex_shrink_0()
                        .size(px(STATUS_SLOT))
                        .child(style::step_status(status, t.text.muted, cx)),
                )
            });
        div()
            .id("timeline-step")
            .test_support()
            .group("timeline-block")
            .flex()
            .flex_col()
            .min_w_0()
            .child(self.disclosure_header(title, header, window, cx))
            .when(self.row.expanded, |card| {
                let details = match step {
                    Step::Tool(tool) => self.tool_details(tool, cx),
                    Step::Web(web) => web::details(web, cx).into_any_element(),
                    Step::Subtask(task) => div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(style::body().child(task.title.clone()))
                        .child(
                            style::label()
                                .text_color(t.text.muted)
                                .child(task.status.to_string()),
                        )
                        .when_some(task.workspace.clone(), |row, path| {
                            row.child(style::mono().child(path))
                        })
                        .into_any_element(),
                };
                card.child(
                    div()
                        .min_w_0()
                        .mt(px(8.))
                        .mb(px(8.))
                        .when(self.diff.is_none(), |well| {
                            well.px(px(12.))
                                .py(px(10.))
                                .rounded(px(style::RADIUS_M))
                                .border_1()
                                .border_color(t.surfaces.border)
                                .bg(t.surfaces.panel)
                        })
                        .child(details),
                )
            })
    }

    pub(super) fn display_step_status(&self, projected: StatusIcon, cx: &App) -> StatusIcon {
        self.background_job_status(cx)
            .map_or(projected, job_status_icon)
    }

    fn background_job_status<'a>(&'a self, cx: &'a App) -> Option<&'a CommandJobStatus> {
        let tool = self.tool().filter(|tool| tool.background)?;
        self.tool_runtime_job(cx)
            .map(|job| &job.status)
            .or_else(|| {
                // Keep a settled tool outcome after eviction, but never treat an
                // attached snapshot as proof that a process is still running.
                tool.job
                    .as_ref()
                    .filter(|job| !job.running)
                    .map(|job| &job.status)
            })
    }

    fn tool_meta(&self, tool: &ToolPresentation, cx: &App) -> Vec<Div> {
        let t = palette(cx);
        let mut badges = vec![];
        if let ToolDetail::Image(Some(summary)) = &tool.detail {
            badges.push(style::step_badge(image_facts_label(summary), t.text.muted));
        }
        if let ToolDetail::WebSearch {
            running_label,
            completed,
            ..
        } = &tool.detail
        {
            let label = running_label.clone().or_else(|| {
                completed
                    .as_ref()
                    .map(|detail| zevria_presentation::blocks::web_search_counts(detail))
            });
            if let Some(label) = label.filter(|label| !label.is_empty()) {
                const WEB_BADGE_MAX_WIDTH: f32 = 240.;
                badges.push(
                    style::step_badge(label, t.text.muted)
                        .min_w_0()
                        .max_w(px(WEB_BADGE_MAX_WIDTH))
                        .truncate(),
                );
            }
        }
        if tool.added > 0 {
            badges.push(style::step_badge(
                format!("+{}", tool.added),
                t.feedback.success,
            ));
        }
        if tool.removed > 0 {
            badges.push(style::step_badge(
                format!("−{}", tool.removed),
                t.feedback.error,
            ));
        }
        if tool.background {
            if let Some(job) = self.running_job(cx) {
                let elapsed = format_job_duration(job.started_at.elapsed().unwrap_or_default());
                let ink = super::status::accent(&self.controller.read(cx).model().root, cx);
                badges.push(style::step_badge(format!("Running · {elapsed}"), ink));
                return badges;
            }
            badges.push(style::step_badge("Background", t.text.muted));
            if let Some(status) = self.background_job_status(cx)
                && let Some((label, ink)) = settled_job_badge(status, cx)
            {
                let times = self
                    .tool_runtime_job(cx)
                    .map(|job| (job.started_at, job.finished_at))
                    .or_else(|| {
                        tool.job
                            .as_ref()
                            .map(|job| (job.started_at, job.finished_at))
                    });
                let elapsed = times.and_then(|(start, end)| {
                    end.map(|end| {
                        format_job_duration(end.duration_since(start).unwrap_or_default())
                    })
                });
                let label = elapsed.map_or(label.clone(), |elapsed| format!("{label} · {elapsed}"));
                badges.push(style::step_badge(label, ink));
                return badges;
            }
        }
        if let ToolDetail::Command {
            duration,
            exit,
            lines,
            ..
        } = &tool.detail
        {
            if let Some(exit) = exit {
                badges.push(style::step_badge(exit.clone(), t.feedback.error));
            }
            if tool.status == StatusIcon::Running
                && let Some(job) = self
                    .target_model(cx)
                    .and_then(|model| model.jobs_inspector().runtime_job(&tool.job.as_ref()?.id))
                    .filter(|job| job.status == CommandJobStatus::Running)
            {
                badges.push(style::step_badge(
                    "Running",
                    super::status::accent(self.controller.read(cx).model().visible(), cx),
                ));
                badges.push(style::step_badge(
                    format_job_duration(job.started_at.elapsed().unwrap_or_default()),
                    t.text.muted,
                ));
            }
            let metadata = lines
                .filter(|_| !self.row.expanded)
                .map(|n| format!("{n} {}", if n == 1 { "line" } else { "lines" }))
                .into_iter()
                .chain(duration.clone())
                .collect::<Vec<_>>()
                .join(" · ");
            if !metadata.is_empty() {
                badges.push(style::step_badge(metadata, t.text.muted));
            }
        }
        badges
    }

    fn tool_details(&self, tool: &ToolPresentation, cx: &mut Context<Self>) -> AnyElement {
        let t = palette(cx);
        let mut content = div().flex().flex_col().min_w_0().gap(px(6.));
        match &tool.detail {
            ToolDetail::Command { input, .. } => {
                content = content.child(self.command_details(tool, input, cx));
            }
            ToolDetail::File => {}
            ToolDetail::Image(summary) => {
                if let Some(summary) = summary {
                    content = content
                        .children(self.preview.as_ref().map(|image| {
                            div()
                                .id("image-read-preview")
                                .test_support()
                                .child(image_preview(image.clone(), summary.dimensions, cx))
                        }))
                        .when_some(image_resized_label(summary), |panel, label| {
                            panel.child(style::label().text_color(t.text.secondary).child(label))
                        });
                }
            }
            ToolDetail::List {
                introduction,
                items,
            } => {
                content = content
                    .when_some(introduction.clone(), |panel, label| {
                        panel.child(style::body().child(label))
                    })
                    .children(items.iter().map(|item| {
                        let marker = match item.marker {
                            ListMarker::Status(s) => style::step_status(s, t.text.muted, cx),
                            ListMarker::Disagreement => {
                                style::step_icon(Lucide::Scale, t.text.muted).into_any_element()
                            }
                        };
                        div()
                            .flex()
                            .items_start()
                            .gap(px(8.))
                            .child(div().pt(px(3.)).flex_shrink_0().child(marker))
                            .child(
                                style::SECONDARY
                                    .apply(div())
                                    .text_color(if item.muted {
                                        t.text.muted
                                    } else {
                                        t.text.primary
                                    })
                                    .child(item.text.clone()),
                            )
                    }));
            }
            ToolDetail::Questions(questions) => {
                content =
                    content.children(questions.iter().enumerate().map(|(index, question)| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(
                                style::CHROME
                                    .apply(div())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(format!("{}. {}", index + 1, question.header)),
                            )
                            .when(question.question != question.header, |r| {
                                r.child(
                                    style::READING.apply(div()).child(question.question.clone()),
                                )
                            })
                            .when(!question.options.is_empty(), |r| {
                                r.child(
                                    style::SECONDARY
                                        .apply(div())
                                        .text_color(t.text.muted)
                                        .child(question.options.join(" · ")),
                                )
                            })
                            .child(style::body().child(format!(
                                "Answer: {}",
                                question.answer.as_deref().unwrap_or("Unanswered")
                            )))
                            .when_some(question.note.clone(), |r, note| {
                                r.child(
                                    style::SECONDARY
                                        .apply(div())
                                        .text_color(t.text.secondary)
                                        .child(format!("Note: {note}")),
                                )
                            })
                    }));
            }
            ToolDetail::WebSearch {
                activity,
                running_label,
                completed,
            } => {
                if !activity.is_empty() {
                    content = content.child(web::action_details(activity, cx));
                } else if let Some(label) = running_label {
                    content = content.child(style::step_badge(format!("{label}…"), t.text.muted));
                }
                if let Some(detail) = completed {
                    if !tool.body.is_empty() {
                        content = content.child(self.rich_text(true, cx));
                    }
                    let sources: Vec<_> = detail
                        .sources
                        .iter()
                        .map(|source| zevria_content::CitedSource {
                            url: source.url.clone(),
                            title: (!source.title.is_empty()).then(|| source.title.clone()),
                        })
                        .collect();
                    content =
                        content.children(web::source_chips(&sources, self.show_all_sources, cx));
                    let mut facts = vec![detail.depth.as_str().to_owned()];
                    if let Some(total) = detail.total_tokens {
                        facts.push(format!("{} tok", crate::ui::status::compact_number(total)));
                    }
                    facts.push(format!("{}/{}", detail.provider, detail.model));
                    content = content.child(
                        style::meta()
                            .text_color(t.text.muted)
                            .child(facts.join(" · ")),
                    );
                }
            }
            ToolDetail::Standard {
                markdown,
                show_output,
            } => {
                if *markdown && !tool.body.is_empty() {
                    content = content.child(self.rich_text(true, cx));
                }
                if *show_output
                    && let Some(text) = self
                        .data
                        .secondary
                        .as_deref()
                        .filter(|text| !text.is_empty())
                {
                    content = content.child(
                        style::SECONDARY
                            .apply(div())
                            .text_color(t.text.secondary)
                            .child(tools::bounded(&tools::plain_diagnostic(text))),
                    );
                }
            }
        }
        if !tool.body.is_empty()
            && !matches!(
                tool.detail,
                ToolDetail::Standard { markdown: true, .. }
                    | ToolDetail::WebSearch {
                        completed: Some(_),
                        ..
                    }
            )
        {
            content = content.child(
                style::SECONDARY
                    .apply(div())
                    .text_color(if tool.status == StatusIcon::Failed {
                        t.feedback.error
                    } else {
                        t.text.secondary
                    })
                    .child(tool.body.clone()),
            );
        }
        if let Some(diagnostic) = &tool.diagnostic
            && !matches!(tool.detail, ToolDetail::Command { .. })
            && !self.data.secondary.as_deref().is_some_and(|output| {
                matches!(
                    tool.detail,
                    ToolDetail::Standard {
                        show_output: true,
                        ..
                    }
                ) && tools::plain_diagnostic(output) == *diagnostic
            })
        {
            content = content.child(
                style::SECONDARY
                    .apply(div())
                    .text_color(t.feedback.warning)
                    .child(diagnostic.clone()),
            );
        }
        for change in tool.changes.iter() {
            if let FileChange::Omitted { reason, .. } = &change.change {
                content = content.child(
                    style::SECONDARY
                        .apply(div())
                        .text_color(t.text.muted)
                        .child(reason.clone()),
                );
            }
        }
        if let Some(diff) = &self.diff {
            let single_update = matches!(tool.changes.as_ref(), [change]
                if change.path == tool.summary && matches!(&change.change, FileChange::Update { move_path: None, .. }));
            content = content.child(
                div()
                    .id("native-diff")
                    .test_support()
                    .rounded(px(style::RADIUS_M))
                    .border_1()
                    .border_color(t.surfaces.border)
                    .overflow_hidden()
                    .child(
                        Diff::new(diff)
                            .header_visible(!single_update)
                            .border_0()
                            .bg(t.surfaces.panel)
                            .h(px(tools::diff_height(&tool.changes, !single_update)))
                            .w_full(),
                    ),
            );
        } else if let Some(error) = &self.diff_error {
            content = content.child(
                style::SECONDARY
                    .apply(div())
                    .text_color(t.feedback.warning)
                    .child(error.clone()),
            );
        } else if self.diff_task.is_some() {
            content = content.child(style::step_badge("Preparing diff…", t.text.muted));
        }
        if matches!(&tool.detail, ToolDetail::File | ToolDetail::Image(None))
            && tool.body.is_empty()
            && tool.diagnostic.is_none()
            && tool.changes.is_empty()
        {
            content = content.child(style::step_badge(
                if tool.status == StatusIcon::Running {
                    "In progress…"
                } else {
                    "No details"
                },
                t.text.muted,
            ));
        }
        content.into_any_element()
    }

    fn command_details(&self, tool: &ToolPresentation, input: &str, cx: &mut Context<Self>) -> Div {
        let t = palette(cx);
        let mut detail = div().min_w_0().flex().flex_col().gap(px(6.));
        let background_id = tool.background.then_some(tool.job_id.as_ref()).flatten();
        if let Some(id) = background_id {
            detail = detail.child(style::step_badge(id.to_string(), t.text.muted));
        }
        if !input.is_empty()
            && (tool.status == StatusIcon::Failed
                || self.command_clipped
                || !is_redundant_input(&tool.summary, input))
        {
            let text = tools::bounded(&sanitize_readable(input));
            let highlights = if text == tool.summary {
                tool.highlights
                    .iter()
                    .map(|(range, token)| {
                        (
                            range.clone(),
                            HighlightStyle {
                                color: Some(style::shell_ink(*token, cx)),
                                ..Default::default()
                            },
                        )
                    })
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            detail = detail.child(command_detail_row(
                "Input",
                style::mono()
                    .id("command-input")
                    .test_support()
                    .min_w_0()
                    .child(StyledText::new(text).with_highlights(highlights)),
                cx,
            ));
        }
        if let Some(output) = self.data.secondary.as_deref() {
            let output = CommandOutput::parse(output);
            let lines = output.output_line_count().unwrap_or(0);
            let mut budget = output_budget(self.show_all_output);
            let mut terminal = |text: &str| {
                let visible = if budget == usize::MAX {
                    Cow::Borrowed(text)
                } else {
                    Cow::Owned(text.lines().take(budget).collect::<Vec<_>>().join("\n"))
                };
                budget = budget.saturating_sub(visible.lines().count());
                tools::bounded(&sanitize_readable(&visible))
            };
            let (stdout, stderr) = match &output {
                CommandOutput::Raw(text) if tool.status == StatusIcon::Failed => {
                    (String::new(), terminal(text))
                }
                CommandOutput::Raw(text) => (terminal(text), String::new()),
                CommandOutput::Envelope(result) => (
                    result.stdout.map(&mut terminal).unwrap_or_default(),
                    result.stderr.map(&mut terminal).unwrap_or_default(),
                ),
            };
            if !stdout.is_empty() || !stderr.is_empty() {
                detail = detail.child(command_detail_row(
                    "Output",
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .when(!stdout.is_empty(), |panel| {
                            panel.child(
                                style::mono()
                                    .id("command-stdout")
                                    .test_support()
                                    .child(stdout),
                            )
                        })
                        .when(!stderr.is_empty(), |panel| {
                            panel.child(
                                style::mono()
                                    .id("command-stderr")
                                    .test_support()
                                    .text_color(tones(cx).stderr)
                                    .child(stderr),
                            )
                        }),
                    cx,
                ));
            }
            if let CommandOutput::Envelope(result) = &output {
                if let Some(error) = result.error {
                    detail = detail.child(
                        style::SECONDARY
                            .apply(div())
                            .text_color(t.feedback.error)
                            .child(sanitize_readable(error)),
                    );
                }
                let status = result.status.filter(|s| *s != "error");
                let outcome = result
                    .exit_code
                    .map(|code| format!("exit {code}"))
                    .or_else(|| status.map(str::to_owned))
                    .or_else(|| output.exit_badge());
                if lines == 0 && result.error.is_none() {
                    let metadata = std::iter::once("No output".to_owned())
                        .chain(outcome)
                        .chain(result.duration.map(str::to_owned))
                        .collect::<Vec<_>>()
                        .join(" · ");
                    detail = detail.child(
                        style::step_badge(metadata, t.text.muted)
                            .id("command-empty")
                            .test_support(),
                    );
                }
                if let Some(note) = result.note {
                    detail = detail.child(
                        style::SECONDARY
                            .apply(div())
                            .text_color(t.text.secondary)
                            .child(sanitize_readable(note)),
                    );
                }
                if let Some(id) = result.id.filter(|id| {
                    *id != tool.summary && background_id.is_none_or(|job| job.as_str() != *id)
                }) {
                    detail = detail.child(style::step_badge(id.to_owned(), t.text.muted));
                }
            }
            if output_needs_toggle(lines) {
                detail = detail.child(self.output_toggle(lines, cx));
            }
        } else if tool.status == StatusIcon::Running {
            detail = detail.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(style::step_badge("Waiting for output…", t.text.muted))
                    .when_some(self.waiting_command_job(cx), |waiting, job| {
                        let id = job.id.clone();
                        let controller = self.controller.clone();
                        waiting.child(
                            Button::new("command-open-jobs")
                                .ghost()
                                .xsmall()
                                .label("Show in Jobs")
                                .track_focus(&self.open_jobs_focus)
                                .on_click(move |_, _, cx| {
                                    controller.update(cx, |c, cx| c.inspect_job(id.clone(), cx));
                                }),
                        )
                    }),
            );
        } else if let Some(diagnostic) = &tool.diagnostic {
            detail = detail.child(
                style::SECONDARY
                    .apply(div())
                    .text_color(t.feedback.warning)
                    .child(diagnostic.clone()),
            );
        } else {
            detail = detail.child(style::step_badge("No output", t.text.muted));
        }
        detail
    }

    fn output_toggle(&self, lines: usize, cx: &mut Context<Self>) -> Div {
        div().child(
            Button::new("show-all-output")
                .ghost()
                .xsmall()
                .label(if self.show_all_output {
                    "Show less".into()
                } else {
                    format!("Show all {lines} lines")
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_all_output = !this.show_all_output;
                    cx.emit(DetailResized);
                    cx.notify();
                })),
        )
    }

    fn side_answer_buttons(&self, cx: &mut Context<Self>) -> Option<[Button; 2]> {
        let id = self.side_chat?;
        let (index, block) = self.data.source?;
        let model = self.target_model(cx)?;
        if !model.conversation.is_committed_answer(index, block) {
            return None;
        }
        let HistoryEntry::Conversation(entry) = model.conversation.entry(index)? else {
            return None;
        };
        let zevria_presentation::blocks::NativeHeader::Assistant { turn, .. } = entry.header?
        else {
            return None;
        };
        let answer = self.data.primary_copy();
        if answer.trim().is_empty() {
            return None;
        }
        Some([
            Button::new("quote-side-answer")
                .ghost()
                .xsmall()
                .label("Quote in main")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.controller
                        .update(cx, |c, cx| c.quote_side_answer(id, &answer, cx))
                })),
            Button::new("reference-side-answer")
                .ghost()
                .xsmall()
                .label("Insert reference")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.controller
                        .update(cx, |c, cx| c.insert_side_reference(id, turn.0, cx))
                })),
        ])
    }

    fn side_answer_actions(&self, cx: &mut Context<Self>) -> Option<Div> {
        Some(
            div()
                .flex()
                .flex_wrap()
                .gap(px(4.))
                .mt(px(5.))
                .children(self.side_answer_buttons(cx)?),
        )
    }

    fn reference_chips(&self, cx: &mut Context<Self>) -> Option<Div> {
        let BlockKind::Prompt {
            references,
            selections,
            ..
        } = &self.data.kind
        else {
            return None;
        };
        if references.is_empty() && selections.is_empty() {
            return None;
        }
        let t = palette(cx);
        let hairline = tones(cx).hairline;
        let mut chips = div().flex().flex_wrap().gap(px(5.));
        let mut excerpts = Vec::new();
        for (i, item) in super::quick_open::Snapshot::iter(selections).enumerate() {
            let index = references.len() + i;
            let open = self.expanded_references.contains(&index);
            chips = chips.child(
                Button::new(("toggle-file-quote", index))
                    .ghost()
                    .xsmall()
                    .max_w_full()
                    .child(style::mono().truncate().child(format!(
                        "{} {}",
                        if open { "▾" } else { "▸" },
                        item.label()
                    )))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.expanded_references.remove(&index) {
                            this.expanded_references.insert(index);
                        }
                        cx.emit(DetailResized);
                        cx.notify();
                    })),
            );
            if open {
                // Parked rows may outlive the active pane. Never borrow the
                // currently selected inspector as the origin of a history chip.
                let target = self
                    .controller
                    .read(cx)
                    .file_quote_target(self.side_chat)
                    .filter(|target| Some(target.slot) == self.source_slot);
                excerpts.push(div().id(("history-quote", index)).test_support().child(
                    super::quick_open::snapshot_body(index, &item, target, &self.controller, cx),
                ));
            }
        }
        for (index, reference) in references.iter().enumerate() {
            let open = self.expanded_references.contains(&index);
            let token = match reference.turn_ordinal {
                Some(turn) => format!("@side:{}#{turn}", reference.short_id),
                None => format!("@side:{}", reference.short_id),
            };
            let chip = Button::new(("side-reference-toggle", index))
                .ghost()
                .xsmall()
                .max_w_full()
                .border_1()
                .border_color(hairline)
                .icon(gpui_kit::component::Icon::new(if open {
                    Lucide::ChevronDown
                } else {
                    Lucide::ChevronRight
                }))
                .accessibility_label(format!(
                    "{} reference: {}",
                    if open { "Collapse" } else { "Expand" },
                    reference.title
                ))
                .child(
                    style::meta()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(t.text.muted)
                        .child(token),
                )
                .child(
                    style::meta()
                        .text_color(t.text.secondary)
                        .min_w_0()
                        .truncate()
                        .child(sanitize_readable(&reference.title)),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.expanded_references.remove(&index) {
                        this.expanded_references.insert(index);
                    }
                    cx.emit(DetailResized);
                    cx.notify();
                }));
            chips = chips.child(
                div()
                    .id(("side-reference-chip", index))
                    .test_support()
                    .aria_expanded(open)
                    .max_w_full()
                    .child(chip),
            );
            if open {
                let id = reference.id;
                let can_open = self
                    .controller
                    .read(cx)
                    .model()
                    .side_chats
                    .iter()
                    .any(|pane| pane.descriptor.id == id);
                let copy = reference.excerpt.clone();
                let copied = self.copy_feedback.is_active(CopyTarget::Reference(index));
                excerpts.push(
                    div()
                        .id(("side-reference-excerpt", index))
                        .test_support()
                        .pl(px(10.))
                        .border_l_1()
                        .border_color(hairline)
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .when(!reference.question_preview.is_empty(), |d| {
                            d.child(
                                style::meta()
                                    .text_color(t.text.muted)
                                    .child(sanitize_readable(&reference.question_preview)),
                            )
                        })
                        .child(
                            div()
                                .id(("side-reference-body", index))
                                .max_h(px(220.))
                                .overflow_y_scroll()
                                .child(
                                    style::body()
                                        .text_color(t.text.secondary)
                                        .child(sanitize_readable(&reference.excerpt)),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .child(
                                    Button::new(("copy-side-reference", index))
                                        .ghost()
                                        .xsmall()
                                        .label(if copied { "Copied" } else { "Copy excerpt" })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copy.clone(),
                                            ));
                                            this.copy_feedback.trigger(
                                                CopyTarget::Reference(index),
                                                cx,
                                                |this| &mut this.copy_feedback,
                                            );
                                        })),
                                )
                                .when(can_open, |d| {
                                    d.child(
                                        Button::new(("open-side-reference", index))
                                            .ghost()
                                            .xsmall()
                                            .label("Open Side Chat")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.controller
                                                    .update(cx, |c, cx| c.select_side_chat(id, cx))
                                            })),
                                    )
                                }),
                        ),
                );
            }
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(chips)
                .children(excerpts),
        )
    }

    fn thread_status_row(
        &self,
        text_type: style::Type,
        ink: Hsla,
        leading: Option<Div>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let header_slot = || {
            div()
                .h(px(style::ROW_HEADER))
                .flex_shrink_0()
                .flex()
                .items_center()
        };
        div()
            .group("timeline-block")
            .min_h(px(style::ROW_HEADER))
            .flex()
            .items_start()
            .gap(px(8.))
            .when_some(leading, |row, icon| row.child(header_slot().child(icon)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    // Align the first line, even when a long status wraps.
                    .pt(px((style::ROW_HEADER - text_type.leading) / 2.))
                    .child(
                        text_type
                            .apply(div())
                            .id("thread-status-text")
                            .test_support()
                            .text_color(ink)
                            .child(self.data.body.to_string()),
                    ),
            )
            .child(header_slot().child(self.actions(window, cx)))
    }

    fn prompt(&self, preparing: bool, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = palette(cx);
        let tone = tones(cx);
        let editing = self.is_active_edit_target(cx);
        let card = div()
            .id("prompt-card")
            .test_support()
            .group("timeline-block")
            .flex()
            .flex_col()
            .max_w_full()
            .min_w_0()
            .gap(px(8.))
            .px(px(16.))
            .py(px(8.))
            .rounded(px(style::RADIUS_L))
            .when(editing, |card| card.border_1().border_color(tone.focus))
            .bg(t.surfaces.panel)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(6.))
                    .child(
                        style::body()
                            .id("prompt-text")
                            .test_support()
                            .flex_auto()
                            .min_w_0()
                            .child(self.data.body.to_string()),
                    )
                    .when(editing, |row| {
                        row.child(
                            style::tag("Editing", t.roles.you, cx)
                                .id("prompt-editing-badge")
                                .test_support()
                                .border_1()
                                .border_color(tone.hairline)
                                .flex_shrink_0(),
                        )
                    })
                    .child(self.actions(window, cx)),
            )
            .children(self.reference_chips(cx))
            .children(self.attachments.iter().map(|(label, dimensions, image)| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(style::step_badge(label.clone(), t.text.muted))
                    .child(image_preview(image.clone(), *dimensions, cx))
            }))
            .when(preparing, |p| {
                let label = if self.side_chat.is_none()
                    && self
                        .controller
                        .read(cx)
                        .model()
                        .root
                        .session
                        .is_mcp_loading()
                {
                    "Loading MCP…"
                } else {
                    "Preparing…"
                };
                p.child(
                    style::step_badge(label, t.text.muted)
                        .id("prompt-preparing")
                        .test_support(),
                )
            });
        div().flex().child(card)
    }
}

fn command_detail_row(label: &'static str, body: impl IntoElement, cx: &App) -> Div {
    div()
        .flex()
        .min_w_0()
        .items_start()
        .gap(px(8.))
        .child(
            style::LABEL
                .apply(div())
                .line_height(px(style::CODE.leading))
                .w(px(52.))
                .flex_shrink_0()
                .text_color(palette(cx).text.secondary)
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(body))
}

fn settled_job_badge(status: &CommandJobStatus, cx: &App) -> Option<(String, Hsla)> {
    use CommandJobStatus::*;
    let t = palette(cx);
    Some(match status {
        Running => return None,
        Exited {
            success: true,
            code,
            ..
        } => (
            code.map_or_else(|| "exited".into(), |code| format!("exited {code}")),
            t.text.muted,
        ),
        Exited {
            signal: Some(signal),
            ..
        } => (format!("signal {signal}"), t.feedback.error),
        Exited {
            code: Some(code), ..
        } => (format!("exit {code}"), t.feedback.error),
        Exited { .. } | Failed { .. } => ("failed".into(), t.feedback.error),
        TimedOut { .. } => ("timed out".into(), t.feedback.error),
        Terminated { .. } => ("stopped".into(), t.feedback.warning),
    })
}

fn phase_label(phase: Phase) -> Option<&'static str> {
    match phase {
        Phase::Interrupted => Some("Interrupted"),
        Phase::Unsaved => Some("Not saved"),
        _ => None,
    }
}

fn tool_icon(name: &str) -> Lucide {
    match name {
        "command" | "command_status" | "command_terminate" => Lucide::SquareTerminal,
        "edit" => Lucide::Replace,
        "write" | "read" => Lucide::FileText,
        "delete" => Lucide::Delete,
        READ_IMAGE_TOOL_NAME => Lucide::Eye,
        "web_search" => Lucide::Search,
        TASK_TOOL_NAME | RECONCILE_REPORTS_TOOL_NAME => Lucide::ListChecks,
        "question" => Lucide::Info,
        "launch_subtasks" => Lucide::Bot,
        "skill" | "skill_read" | "create_plan" | "read_plan" | "update_plan" | "submit_plan" => {
            Lucide::BookOpen
        }
        _ => Lucide::Wrench,
    }
}

pub(super) fn code_block_header(
    code: &CodeBlock,
    _: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<> {
    const LANGUAGE_MAX_WIDTH: f32 = 180.;
    let lang = code.lang().filter(|lang| !lang.trim().is_empty());
    div()
        .id("code-block-header")
        .test_support()
        .flex()
        .items_center()
        .gap(px(6.))
        .pl(px(4.))
        .child(
            style::meta()
                .id("code-block-lang")
                .test_support()
                .font_family(style::UI_FONT)
                .max_w(px(LANGUAGE_MAX_WIDTH))
                .truncate()
                .text_color(palette(cx).text.muted)
                .child(style::observed_text(lang.unwrap_or_else(|| "text".into()))),
        )
        .child(style::KeyedCopyButton::new(
            "copy-code",
            code.code(),
            "Copy code",
            "Copied code",
        ))
}

impl Render for BlockView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.focus_subscriptions.is_empty() {
            for handle in self
                .action_focus
                .iter()
                .chain(&self.job_action_focus)
                .chain([&self.disclosure_focus, &self.open_jobs_focus])
            {
                self.focus_subscriptions
                    .push(cx.on_focus(handle, window, |_, _, cx| cx.notify()));
                self.focus_subscriptions
                    .push(cx.on_blur(handle, window, |_, _, cx| cx.notify()));
            }
            self.sync_notice_focus(window, cx);
        }
        let t = palette(cx);
        let data = self.data.clone();
        let contents = match &data.kind {
            BlockKind::Summary(summary) => {
                self.turn_summary(summary, window, cx).into_any_element()
            }
            BlockKind::Prompt { preparing, .. } => {
                self.prompt(*preparing, window, cx).into_any_element()
            }
            BlockKind::ImplementationPrompt {
                title,
                preview,
                status,
            } => self
                .implementation_prompt(title, preview, *status, window, cx)
                .into_any_element(),
            BlockKind::ThoughtGroup(thought) => {
                self.thought(thought, window, cx).into_any_element()
            }
            BlockKind::Step(step) => self.step(step, window, cx).into_any_element(),
            BlockKind::Prose { .. } => {
                let footer = div()
                    .id("answer-footer")
                    .test_support()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .children(
                        phase_label(self.row.phase)
                            .map(|phase| style::step_badge(phase, t.feedback.warning)),
                    )
                    .children(self.side_answer_buttons(cx).into_iter().flatten())
                    .child(self.actions(window, cx));
                div()
                    .id("answer")
                    .test_support()
                    .group("timeline-block")
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(self.rich_text(false, cx))
                    .children(web::sources_footer(self, cx))
                    .child(footer)
                    .into_any_element()
            }
            BlockKind::Document {
                title,
                version,
                handoff,
            } => div()
                .bg(t.surfaces.overlay)
                .rounded(px(style::RADIUS_L))
                .border_1()
                .border_color(tones(cx).hairline)
                .p(px(16.))
                .flex()
                .flex_col()
                .gap(px(10.))
                .group("timeline-block")
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(style::step_icon(Lucide::BookOpen, t.workflow.plan))
                        .child(
                            style::HEADINGS[1]
                                .apply(div())
                                .flex_1()
                                .min_w_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title.clone()),
                        )
                        .children(version.iter().map(|version| {
                            style::tag(
                                version.clone(),
                                if *handoff {
                                    t.text.secondary
                                } else {
                                    t.workflow.plan
                                },
                                cx,
                            )
                        }))
                        .child(self.actions(window, cx)),
                )
                .child(self.rich_text(true, cx))
                .into_any_element(),
            BlockKind::Jobs {
                kind,
                finished,
                running,
            } => self
                .jobs_notice(*kind, finished, running, window, cx)
                .into_any_element(),
            BlockKind::Compaction(checkpoint) => {
                self.compaction(*checkpoint, window, cx).into_any_element()
            }
            BlockKind::CompactionIssue(issue) => {
                self.compaction_issue(issue, window, cx).into_any_element()
            }
            BlockKind::Notice(level) => {
                let (icon, ink) = match level {
                    NoticeLevel::Error => (Lucide::CircleX, t.feedback.error),
                    NoticeLevel::Warning => (Lucide::TriangleAlert, t.feedback.warning),
                };
                self.thread_status_row(
                    style::SECONDARY,
                    t.text.secondary,
                    Some(div().flex().child(style::step_icon(icon, ink))),
                    window,
                    cx,
                )
                .into_any_element()
            }
            BlockKind::Ensemble { status } => {
                let leading = status.map(|status| {
                    // Active workers are marked on the rail. Reserve room for
                    // the outcome icon so the text doesn't shift on completion.
                    div()
                        .w(px(14.))
                        .flex()
                        .when(status != StatusIcon::Running, |slot| {
                            slot.child(
                                div()
                                    .id("ensemble-inline-status")
                                    .test_support()
                                    .flex()
                                    .child(style::step_status(status, t.text.muted, cx)),
                            )
                        })
                });
                self.thread_status_row(style::READING, t.text.primary, leading, window, cx)
                    .into_any_element()
            }
            BlockKind::Image(_) => div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .children(self.attachments.iter().map(|(label, dimensions, image)| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(style::step_badge(label.clone(), t.text.muted))
                        .child(image_preview(image.clone(), *dimensions, cx))
                }))
                .into_any_element(),
        };
        let row = div()
            .id(data.key.clone())
            .test_support()
            .track_focus(&self.block_focus)
            .tab_stop(false)
            .on_action(
                cx.listener(|this, _: &gpui_kit::component::input::Copy, window, cx| {
                    if this.has_disclosure_focus(window)
                        && !matches!(this.data.kind, BlockKind::Compaction(_))
                    {
                        this.copy_primary(cx);
                    } else {
                        cx.propagate();
                    }
                }),
            )
            .min_w_0()
            .w_full()
            .child(contents)
            .when(!matches!(data.kind, BlockKind::Prose { .. }), |row| {
                row.children(self.side_answer_actions(cx))
            });
        if self.side_chat.is_none()
            && (data.summary().is_some() || !data.primary_copy().trim().is_empty())
        {
            use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
            let block = cx.entity().downgrade();
            let controller = self.controller.downgrade();
            row.context_menu(move |menu, window, cx| {
                let Some(block) = block.upgrade() else {
                    return menu;
                };
                let diff = block
                    .read(cx)
                    .diff
                    .as_ref()
                    .map(|diff| diff.read(cx).selected_text(cx));
                let selected = diff
                    .filter(|text| !text.trim().is_empty())
                    .unwrap_or_else(|| {
                        let main_selected = block.read(cx).owner.as_ref().is_none_or(|owner| {
                            owner
                                .read_with(cx, |this, _| {
                                    this.selection.active() == SelectionPane::Main
                                })
                                .unwrap_or(true)
                        });
                        if main_selected {
                            TextSelection::selected_text(window, cx)
                        } else {
                            String::new()
                        }
                    });
                let exact = !matches!(
                    block.read(cx).data.kind,
                    BlockKind::ImplementationPrompt { .. }
                ) && !selected.trim().is_empty();
                let full = if exact {
                    selected
                } else {
                    block.read(cx).data.primary_copy()
                };
                let excerpt = zevria_foundation::bound_side_chat_text(
                    &full,
                    zevria_foundation::SIDE_CHAT_EXCERPT_BYTES,
                )
                .to_owned();
                let controller = controller.clone();
                menu.item(PopupMenuItem::new("Copy").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(full.clone()))
                }))
                .item(
                    PopupMenuItem::new(if exact {
                        "Ask in Side Chat"
                    } else {
                        "Ask about this block in Side Chat"
                    })
                    .on_click(move |_, _, cx| {
                        let excerpt = excerpt.clone();
                        let _ = controller.update(cx, |controller, cx| {
                            controller.create_side_chat(None, Some(excerpt), cx)
                        });
                    }),
                )
            })
            .into_any_element()
        } else {
            row.into_any_element()
        }
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn output_preview_toggles_only_beyond_the_last_visible_line() {
    assert_eq!(output_budget(false), 16);
    assert_eq!(output_budget(true), usize::MAX);
    assert!(!output_needs_toggle(16));
    assert!(output_needs_toggle(17));
}
