use super::{
    blocks::{BlockView, DetailResized, DisclosureChanged},
    rows::{self, RowChange},
    style,
    theme::{palette, tones},
    window::DesktopWindow,
};
use crate::{
    actions::Shortcut,
    controller::{Phase, SessionController, SlotId},
    disclosure::DisclosureState,
    timeline::{
        BlockKind, Projector, SummaryTarget, ThreadLine, ThreadNode, ThreadPart, TimelineRow,
    },
    turns::{self, TurnDirection},
};
use gpui_kit::component::{
    Disableable,
    button::{Button, ButtonVariants},
    message_scroller::{MessageScroller, MessageScrollerState},
};
use gpui_kit::{prelude::*, *};
use std::{
    collections::{HashMap, HashSet},
    time::SystemTime,
};
use zevria_foundation::{SideChatId, SubtaskId};
use zevria_presentation::{
    blocks::{NativeHeader, ProjectionEpoch},
    fold::{FoldKey, FoldState, TurnFold},
    status_icon::StatusIcon,
};

struct RetainedBlock {
    view: Entity<BlockView>,
    _subscriptions: [Subscription; 2],
}

#[derive(Clone, Copy)]
pub(super) enum LocalFold {
    Toggle,
    Close,
    Open,
}

/// Each pane retains its own renderer identities, disclosure intent and viewport.
struct PaneView {
    scroller: Entity<MessageScrollerState>,
    epoch: Option<ProjectionEpoch>,
    rows: Vec<TimelineRow>,
    indices: HashMap<String, usize>,
    projector: Projector,
    blocks: HashMap<String, RetainedBlock>,
    folds: FoldState,
    fold_revision: u64,
    disclosures: DisclosureState,
    conversation_revision: u64,
    structure_revision: u64,
    stream_snapshot: Option<zevria_presentation::session::StreamSnapshotId>,
    live_attempt: Option<NativeHeader>,
    live_rows: HashSet<String>,
    job_rows: HashSet<String>,
    prompt_rows: HashSet<String>,
    can_edit_prompts: bool,
    editing_target: Option<usize>,
    jobs_generation: u64,
    can_inspect_jobs: bool,
    busy: bool,
    awaiting_question: bool,
    call: Option<NativeHeader>,
    pending: Option<u64>,
}
impl PaneView {
    fn new(cx: &mut Context<TranscriptView>) -> Self {
        Self {
            scroller: cx.new(|cx| MessageScrollerState::new(0, cx)),
            epoch: None,
            rows: vec![],
            indices: HashMap::new(),
            projector: Projector::default(),
            blocks: HashMap::new(),
            folds: FoldState::default(),
            fold_revision: 0,
            disclosures: DisclosureState::default(),
            conversation_revision: u64::MAX,
            structure_revision: u64::MAX,
            stream_snapshot: None,
            live_attempt: None,
            live_rows: HashSet::new(),
            job_rows: HashSet::new(),
            prompt_rows: HashSet::new(),
            can_edit_prompts: false,
            editing_target: None,
            jobs_generation: 0,
            can_inspect_jobs: false,
            busy: false,
            awaiting_question: false,
            call: None,
            pending: None,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct PaneKey {
    slot: SlotId,
    child: Option<SubtaskId>,
}

pub struct TranscriptView {
    controller: Entity<SessionController>,
    owner: Option<WeakEntity<DesktopWindow>>,
    side: Option<(SlotId, SideChatId)>,
    pane: PaneView,
    selected: Option<PaneKey>,
    parked: HashMap<PaneKey, PaneView>,
    window_focus: FocusHandle,
    _controller: Subscription,
}
impl TranscriptView {
    pub fn new(
        controller: Entity<SessionController>,
        owner: WeakEntity<DesktopWindow>,
        window_focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::for_target(controller, Some(owner), window_focus, None, window, cx)
    }

    pub fn new_side(
        controller: Entity<SessionController>,
        window_focus: FocusHandle,
        target: (SlotId, SideChatId),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::for_target(controller, None, window_focus, Some(target), window, cx)
    }

    fn for_target(
        controller: Entity<SessionController>,
        owner: Option<WeakEntity<DesktopWindow>>,
        window_focus: FocusHandle,
        side: Option<(SlotId, SideChatId)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let pane = PaneView::new(cx);
        let selected = if side.is_none() {
            Self::selected_key(controller.read(cx))
        } else {
            None
        };
        let watch = cx.observe_in(&controller, window, |this, _, window, cx| {
            this.sync(window, cx)
        });
        let mut this = Self {
            controller,
            owner,
            side,
            pane,
            selected,
            parked: HashMap::new(),
            window_focus,
            _controller: watch,
        };
        this.sync(window, cx);
        this
    }

    fn selected_key(controller: &SessionController) -> Option<PaneKey> {
        let slot = controller
            .active()
            .filter(|slot| slot.phase == Phase::Live)?;
        Some(PaneKey {
            slot: slot.id,
            child: slot.model.controls.selected_child.clone(),
        })
    }

    fn target_model(
        controller: &SessionController,
        side: Option<(SlotId, SideChatId)>,
    ) -> Option<&zevria_presentation::SessionModel> {
        let slot = controller
            .active()
            .filter(|slot| slot.phase == Phase::Live)?;
        match side {
            Some((id, side)) => {
                // A parked Side Chat only reconciles when it is visible again.
                if id != slot.id
                    || !slot.model.controls.side_chat_open
                    || slot.model.controls.selected_side_chat != Some(side)
                {
                    return None;
                }
                slot.model
                    .side_chats
                    .iter()
                    .find(|pane| pane.descriptor.id == side)
                    .map(|pane| &pane.model)
            }
            None => Some(slot.model.visible()),
        }
    }

    fn is_root(&self) -> bool {
        self.side.is_none()
            && self
                .selected
                .as_ref()
                .is_some_and(|key| key.child.is_none())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.pane.rows.is_empty()
    }

    /// A parked diff can retain its own selection. For Side Chat only use the
    /// focused diff in this transcript; never search another panel for text.
    pub(super) fn side_selection(&self, window: &mut Window, cx: &mut App) -> Option<String> {
        self.side?;
        if let Some(text) = self
            .pane
            .blocks
            .values()
            .find_map(|block| block.view.read(cx).focused_diff(window, cx))
        {
            return Some(text);
        }
        let text = gpui_kit::base::TextSelection::selected_text(window, cx);
        (!text.is_empty()).then_some(text)
    }

    pub(super) fn selected_diff(&self, window: &Window, cx: &App) -> Option<String> {
        let blocks = || self.pane.blocks.values().map(|block| block.view.read(cx));
        if let Some(text) = blocks()
            .filter(|block| block.contains_focus(window, cx))
            .find_map(|block| block.selected_diff(cx))
        {
            return Some(text);
        }
        let mut selections = blocks().filter_map(|block| block.selected_diff(cx));
        let text = selections.next()?;
        selections.next().is_none().then_some(text)
    }

    fn rekey(&mut self, old: &str, new: &str, window: &mut Window, cx: &mut Context<Self>) {
        if old == new {
            return;
        }
        self.pane.disclosures.rekey(old, new);
        if let Some(retained) = self.pane.blocks.remove(old) {
            let focused = retained.view.read(cx).contains_focus(window, cx);
            let target = self.pane.blocks.entry(new.into()).or_insert(retained);
            if focused && !target.view.read(cx).contains_focus(window, cx) {
                window.focus(&target.view.read(cx).disclosure_focus(), cx);
            }
        }
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let controller = self.controller.read(cx);
        let selected = if self.side.is_none() {
            Self::selected_key(controller)
        } else {
            None
        };
        let pane_changed = selected != self.selected;
        let model_epoch =
            Self::target_model(controller, self.side).map(|model| model.conversation.epoch());
        let mut reset_focus = (pane_changed || model_epoch != self.pane.epoch)
            && self
                .pane
                .blocks
                .values()
                .any(|block| block.view.read(cx).contains_focus(window, cx));
        if pane_changed {
            let next = selected
                .as_ref()
                .and_then(|key| self.parked.remove(key))
                .unwrap_or_else(|| PaneView::new(cx));
            let previous = std::mem::replace(&mut self.pane, next);
            if let Some(key) = self.selected.take() {
                self.parked.insert(key, previous);
            }
            self.selected = selected;
            self.pane.scroller.update(cx, |list, cx| list.remeasure(cx));
        }
        let controller = self.controller.read(cx);
        self.parked
            .retain(|key, _| controller.has_pane(key.slot, key.child.as_ref()));
        let Some(model) = Self::target_model(controller, self.side) else {
            return;
        };
        let epoch = model.conversation.epoch();
        let revision = model.conversation.revision();
        let structure = model.conversation.structure_revision();
        let snapshot = model.session.stream_snapshot();
        let live_attempt = model.live_attempt_header();
        let busy = model.session.has_turn_work();
        let call = model.session.call_header();
        let pending = model.pending_prompt().map(|p| p.id());
        let root = self.is_root();
        let awaiting_question = root && controller.awaiting_user_question();
        let replaced = Some(epoch) != self.pane.epoch;
        if !replaced
            && !pane_changed
            && self.pane.fold_revision == self.pane.folds.revision()
            && self.pane.conversation_revision == revision
            && self.pane.structure_revision == structure
            && self.pane.stream_snapshot == snapshot
            && self.pane.live_attempt == live_attempt
            && self.pane.busy == busy
            && self.pane.awaiting_question == awaiting_question
            && self.pane.call == call
            && self.pane.pending == pending
        {
            self.sync_live_jobs(window, cx);
            self.sync_prompt_edit_state(window, cx);
            self.notify_live_rows(cx);
            return;
        }
        if replaced {
            self.pane.epoch = Some(epoch);
            self.pane.projector = Projector::default();
            self.pane.folds = FoldState::default();
            self.pane.disclosures.clear();
            self.pane.blocks.clear();
            self.pane.jobs_generation = 0;
            self.pane.can_inspect_jobs = false;
        }
        if structure != self.pane.structure_revision || revision != self.pane.conversation_revision
        {
            self.pane.folds.reconcile(&model.conversation);
        }
        if !self.pane.folds.stream_is_folded(snapshot) {
            self.pane.folds.fold_stream(None);
        }
        let folds_changed = self.pane.fold_revision != self.pane.folds.revision();
        self.pane.fold_revision = self.pane.folds.revision();
        let mut projection = self.pane.projector.project_timeline(
            model,
            &format!("{epoch:?}"),
            awaiting_question,
            live_attempt,
            &self.pane.rows,
            &self.pane.folds,
        );
        let start = projection.start_row;
        let old_suffix = &self.pane.rows[start..];
        let visible: HashSet<_> = projection
            .rows
            .iter()
            .map(|row| row.data.key.as_str())
            .collect();
        let originals: HashMap<_, _> = projection
            .rows
            .iter()
            .enumerate()
            .flat_map(|(i, row)| {
                row.data
                    .originals()
                    .map(move |(key, _, _)| (key, start + i))
            })
            .collect();
        let mut aliases = HashMap::new();
        if !replaced {
            let old_keys: HashSet<_> = old_suffix
                .iter()
                .flat_map(|row| row.data.originals().map(|(key, _, _)| key))
                .collect();
            aliases.extend(
                projection
                    .transfers
                    .into_iter()
                    .filter(|(_, new)| !old_keys.contains(new.as_str())),
            );
            for (key, source, _) in old_suffix.iter().flat_map(|row| row.data.originals()) {
                if let Some(anchor) = source {
                    let resolved = model.conversation.resolved_identity(anchor);
                    if let Some(new) = projection.anchors.get(&resolved) {
                        // A known anchor takes precedence over a live ordinal match.
                        aliases.remove(key);
                        if new != key
                            && !originals.contains_key(key)
                            && (resolved != anchor || !old_keys.contains(new.as_str()))
                        {
                            aliases.insert(key.to_owned(), new.clone());
                        }
                    }
                }
            }
        }
        let representative = |row: &TimelineRow| {
            row.data.originals().find_map(|(key, _, _)| {
                originals
                    .get(aliases.get(key).map_or(key, String::as_str))
                    .copied()
            })
        };
        let scroller = self.pane.scroller.read(cx);
        let mut top = scroller.logical_scroll_top();
        let keep_top = if !replaced
            && folds_changed
            && !scroller.is_following_tail()
            && let Some(row) = self.pane.rows.get(top.item_ix)
            && let Some(next) = representative(row)
        {
            if row.data.key != projection.rows[next - start].data.key {
                top.offset_in_item = px(0.);
            }
            top.item_ix = next;
            Some(top)
        } else {
            None
        };
        let mut focus_row = None;
        for (old, new) in &aliases {
            self.rekey(old, new, window, cx);
        }
        let old = self.pane.rows.split_off(start);
        for row in &old {
            self.pane.indices.remove(&row.data.key);
            self.pane.live_rows.remove(&row.data.key);
            self.pane.job_rows.remove(&row.data.key);
            self.pane.prompt_rows.remove(&row.data.key);
            if !visible.contains(row.data.key.as_str())
                && let Some(block) = self.pane.blocks.remove(&row.data.key)
                && block.view.read(cx).contains_focus(window, cx)
            {
                reset_focus = true;
                if !replaced && !pane_changed {
                    focus_row = representative(row);
                }
            }
            for (key, _, _) in row.data.originals() {
                if !originals.contains_key(key) {
                    self.pane.disclosures.remove(key);
                }
            }
        }
        let jobs = (self.is_root()).then(|| self.controller.read(cx).model().root.jobs_inspector());
        for (i, row) in projection.rows.iter_mut().enumerate() {
            row.apply_disclosure(&self.pane.disclosures);
            if row.data.tracks_live_jobs() {
                self.pane.job_rows.insert(row.data.key.clone());
            }
            if matches!(row.data.kind, BlockKind::Prompt { .. }) && row.data.source.is_some() {
                self.pane.prompt_rows.insert(row.data.key.clone());
            }
            if row.needs_clock() || jobs.is_some_and(|jobs| row.needs_job_clock(jobs)) {
                self.pane.live_rows.insert(row.data.key.clone());
            }
            self.pane.indices.insert(row.data.key.clone(), start + i);
        }
        self.pane.rows.append(&mut projection.rows);
        self.pane.conversation_revision = revision;
        self.pane.structure_revision = structure;
        self.pane.stream_snapshot = snapshot;
        self.pane.live_attempt = live_attempt;
        self.pane.busy = busy;
        self.pane.awaiting_question = awaiting_question;
        self.pane.call = call;
        self.pane.pending = pending;
        let mut sync = Vec::new();
        if replaced {
            self.pane
                .scroller
                .update(cx, |list, cx| list.reset(self.pane.rows.len(), cx));
        } else {
            let old_keys: HashSet<_> = old.iter().map(|row| row.data.key.as_str()).collect();
            let mut renamed = HashSet::new();
            let before = old
                .iter()
                .map(|row| {
                    let key = aliases
                        .get(&row.data.key)
                        .filter(|next| {
                            self.pane.indices.contains_key(*next)
                                && !old_keys.contains(next.as_str())
                                && renamed.insert(next.as_str())
                        })
                        .unwrap_or(&row.data.key);
                    (key.as_str(), row.fingerprint)
                })
                .collect::<Vec<_>>();
            let after = self.pane.rows[start..]
                .iter()
                .map(|row| (row.data.key.as_str(), row.fingerprint))
                .collect::<Vec<_>>();
            for change in rows::reconcile(&before, &after) {
                match change {
                    RowChange::None => {}
                    RowChange::Remeasure(indices) => {
                        self.pane.scroller.update(cx, |list, cx| {
                            for &i in &indices {
                                let i = start + i;
                                list.remeasure_items(i..i + 1, cx);
                            }
                        });
                        sync.extend(indices.into_iter().map(|i| start + i));
                    }
                    RowChange::Splice { old, count } => {
                        sync.extend(start + old.start..start + old.start + count);
                        self.pane.scroller.update(cx, |list, cx| {
                            list.splice(start + old.start..start + old.end, count, cx)
                        });
                    }
                }
            }
        }
        if let Some(top) = keep_top {
            self.pane
                .scroller
                .update(cx, |list, cx| list.scroll_to_offset(top, cx));
        }
        if let Some(index) = focus_row {
            let block = self.retained(self.pane.rows[index].clone(), window, cx);
            window.focus(&block.read(cx).row_focus(), cx);
        } else if reset_focus {
            window.focus(&self.window_focus, cx);
        }
        for (_, key) in aliases {
            if let Some(&index) = self.pane.indices.get(&key) {
                sync.push(index);
            }
        }
        sync.sort_unstable();
        sync.dedup();
        for index in sync {
            let row = &self.pane.rows[index];
            if let Some(block) = self.pane.blocks.get(&row.data.key) {
                block
                    .view
                    .update(cx, |view, cx| view.sync(row.clone(), window, cx));
            }
        }
        self.sync_live_jobs(window, cx);
        self.sync_prompt_edit_state(window, cx);
        self.notify_live_rows(cx);
        cx.notify();
    }

    fn sync_prompt_edit_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let controller = self.controller.read(cx);
        let (can_edit, target) = match self.side {
            Some((slot, id)) => controller.side_edit_state(slot, id),
            None => (
                controller.can_begin_transcript_edit(),
                controller.active_edit_history_index(),
            ),
        };
        let eligibility_changed =
            std::mem::replace(&mut self.pane.can_edit_prompts, can_edit) != can_edit;
        let previous_target = std::mem::replace(&mut self.pane.editing_target, target);
        if !eligibility_changed && previous_target == target {
            return;
        }
        let mut remeasure = Vec::new();
        for key in &self.pane.prompt_rows {
            if let Some(block) = self.pane.blocks.get(key) {
                let index = self.pane.indices[key];
                let history_index = Some(self.pane.rows[index].data.history_index);
                if eligibility_changed
                    || history_index == target
                    || history_index == previous_target
                {
                    block
                        .view
                        .update(cx, |view, cx| view.refresh_edit_state(window, cx));
                    remeasure.push(index);
                }
            }
        }
        if !remeasure.is_empty() {
            self.pane.scroller.update(cx, |list, cx| {
                for index in remeasure {
                    list.remeasure_items(index..index + 1, cx);
                }
            });
        }
    }

    fn sync_live_jobs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_root() {
            return;
        }
        let controller = self.controller.read(cx);
        let jobs = controller.model().root.jobs_inspector();
        let generation = jobs.generation();
        let can_inspect = controller.can_inspect_jobs();
        let jobs_changed = generation != self.pane.jobs_generation;
        if !jobs_changed && can_inspect == self.pane.can_inspect_jobs {
            return;
        }
        self.pane.jobs_generation = generation;
        self.pane.can_inspect_jobs = can_inspect;
        // Job events and panel availability can change without a history
        // revision. Update retained actions, including those on static cards.
        let mut remeasure = Vec::new();
        for key in &self.pane.job_rows {
            let index = self.pane.indices[key];
            if jobs_changed {
                let row = &self.pane.rows[index];
                if row.needs_clock() || row.needs_job_clock(jobs) {
                    self.pane.live_rows.insert(key.clone());
                } else {
                    self.pane.live_rows.remove(key);
                }
            }
            if self.pane.blocks.contains_key(key) {
                remeasure.push(index);
            }
        }
        for &index in &remeasure {
            self.pane.blocks[&self.pane.rows[index].data.key]
                .view
                .update(cx, |view, cx| {
                    view.refresh_jobs(window, cx);
                });
        }
        if !remeasure.is_empty() {
            self.pane.scroller.update(cx, |list, cx| {
                for index in remeasure {
                    list.remeasure_items(index..index + 1, cx);
                }
            });
        }
    }

    fn notify_live_rows(&self, cx: &mut Context<Self>) {
        for key in &self.pane.live_rows {
            if let Some(block) = self.pane.blocks.get(key) {
                block.view.update(cx, |_, cx| cx.notify());
            }
        }
    }

    pub fn jump_to_latest(&mut self, cx: &mut Context<Self>) {
        self.pane
            .scroller
            .update(cx, |list, cx| list.scroll_to_end(cx));
    }
    pub fn jump_to_beginning(&mut self, cx: &mut Context<Self>) {
        self.pane
            .scroller
            .update(cx, |list, cx| list.scroll_to_item(0, cx));
    }
    pub fn jump_turn(&mut self, direction: TurnDirection, cx: &mut Context<Self>) -> bool {
        let starts = turns::turn_rows(&self.pane.rows);
        let top = self.pane.scroller.read(cx).logical_scroll_top();
        let Some(row) =
            turns::destination(&starts, top.item_ix, top.offset_in_item > px(0.), direction)
        else {
            return false;
        };
        self.pane
            .scroller
            .update(cx, |list, cx| list.scroll_to_item(row, cx))
    }

    pub fn has_turn_folds(&self) -> bool {
        self.pane.folds.has_bulk()
    }

    pub fn fold_turns(&mut self, mode: TurnFold, window: &mut Window, cx: &mut Context<Self>) {
        self.sync(window, cx);
        let Some(model) = Self::target_model(self.controller.read(cx), self.side) else {
            return;
        };
        self.pane.folds.fold_turns(&model.conversation, false, mode);
        self.pane.folds.fold_stream(model.session.stream_snapshot());
        self.sync(window, cx);
    }

    pub fn unfold_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Desktop restores dynamic defaults. In particular, do not pin a live
        // thought open after it commits or revive an old tool override.
        self.pane.disclosures.reset_for_unfold();
        self.pane.folds.clear();
        if self.pane.fold_revision != self.pane.folds.revision() {
            self.sync(window, cx);
        } else {
            self.update_disclosures(0..self.pane.rows.len(), window, cx);
        }
    }

    fn open_summary(&mut self, target: SummaryTarget, window: &mut Window, cx: &mut Context<Self>) {
        let folds = &mut self.pane.folds;
        match target {
            SummaryTarget::Stream => folds.fold_stream(None),
            SummaryTarget::History(key) => {
                let Some(model) = Self::target_model(self.controller.read(cx), self.side) else {
                    return;
                };
                for member in folds.group(model.conversation.history(), key, false) {
                    folds.unfold(member);
                }
            }
        }
        self.sync(window, cx);
    }

    pub fn set_all_thinking(
        &mut self,
        expanded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keys = self
            .pane
            .rows
            .iter()
            .flat_map(|row| row.data.originals())
            .filter(|(_, _, thought)| *thought)
            .map(|(key, _, _)| key.to_owned());
        if expanded {
            self.pane.disclosures.expand_keys(keys);
        } else {
            self.pane.disclosures.collapse_keys(keys);
        }
        self.update_disclosures(0..self.pane.rows.len(), window, cx);
    }
    pub(super) fn fold_local(
        &mut self,
        action: LocalFold,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.pane.blocks.iter().find_map(|(key, block)| {
            let view = block.view.read(cx);
            let index = *self.pane.indices.get(key)?;
            (view.has_disclosure_focus(window)
                || (!self.pane.rows[index].data.is_disclosure() && view.contains_focus(window, cx)))
            .then_some(index)
        }) else {
            return;
        };
        let data = &self.pane.rows[index].data;
        // A focused answer or Plan has no nested detail panel: fold its
        // semantic block instead. TurnFold can then reopen protected outputs.
        if !data.is_disclosure() {
            if matches!(action, LocalFold::Open) {
                return;
            }
            let history_index = data.history_index;
            let key = match (&data.kind, data.source) {
                (BlockKind::Prose { .. }, Some((_, id))) => FoldKey::Block { history_index, id },
                (BlockKind::Document { .. }, _) => FoldKey::Item {
                    history_index,
                    content_index: 0,
                },
                _ => return,
            };
            self.pane.folds.fold(key);
            self.sync(window, cx);
            return;
        }
        let key = data.key.clone();
        if let Some(summary) = self.pane.rows[index].data.summary() {
            if !matches!(action, LocalFold::Close) {
                self.open_summary(summary.target, window, cx);
            }
            return;
        }
        let expanded = match action {
            LocalFold::Toggle => !self.pane.rows[index].expanded,
            LocalFold::Open => true,
            LocalFold::Close => false,
        };
        self.pane
            .disclosures
            .set_block(key, expanded, self.pane.rows[index].is_current_notice());
        self.update_disclosures(index..index + 1, window, cx);
    }
    fn update_disclosures(
        &mut self,
        indices: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for index in indices {
            let row = &mut self.pane.rows[index];
            let before = row.expanded;
            row.apply_disclosure(&self.pane.disclosures);
            if before != row.expanded {
                if let Some(block) = self.pane.blocks.get(&row.data.key) {
                    block
                        .view
                        .update(cx, |view, cx| view.sync(row.clone(), window, cx));
                }
                self.pane
                    .scroller
                    .update(cx, |list, cx| list.remeasure_items(index..index + 1, cx));
            }
        }
        cx.notify();
    }

    fn retained(
        &mut self,
        row: TimelineRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<BlockView> {
        let key = row.data.key.clone();
        if let Some(block) = self.pane.blocks.get(&key) {
            return block.view.clone();
        }
        let entity = cx.new(|cx| {
            BlockView::new(
                row,
                self.controller.clone(),
                self.owner.clone(),
                self.side.map(|(_, id)| id),
                cx,
            )
        });
        let resize = cx.subscribe(&entity, |this, entity, _: &DetailResized, cx| {
            let key = entity.read(cx).key();
            if this
                .pane
                .blocks
                .get(key)
                .is_some_and(|retained| retained.view == entity)
                && let Some(&index) = this.pane.indices.get(key)
            {
                this.pane
                    .scroller
                    .update(cx, |list, cx| list.remeasure_items(index..index + 1, cx));
            }
        });
        let change = cx.subscribe_in(
            &entity,
            window,
            |this, entity, event: &DisclosureChanged, window, cx| {
                let key = entity.read(cx).key().to_owned();
                if this
                    .pane
                    .blocks
                    .get(&key)
                    .is_some_and(|retained| retained.view == *entity)
                    && let Some(&index) = this.pane.indices.get(&key)
                {
                    if let Some(summary) = this.pane.rows[index].data.summary() {
                        if event.expanded {
                            this.open_summary(summary.target, window, cx);
                        }
                        return;
                    }
                    let notice = this.pane.rows[index].is_current_notice();
                    this.pane.disclosures.set_block(key, event.expanded, notice);
                    this.update_disclosures(index..index + 1, window, cx);
                }
            },
        );
        self.pane.blocks.insert(
            key,
            RetainedBlock {
                view: entity.clone(),
                _subscriptions: [resize, change],
            },
        );
        entity
    }

    fn row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.pane.rows.get(index).cloned() else {
            return div().into_any_element();
        };
        let Some(model) = Self::target_model(self.controller.read(cx), self.side) else {
            return div().into_any_element();
        };
        let paint = match row.data.kind {
            BlockKind::Prompt {
                preparing: true, ..
            } => model.pending_prompt().and_then(|p| p.paint_probe()),
            BlockKind::Prompt { .. } => model
                .accepted_prompt_paint()
                .filter(|(i, _)| *i == row.data.history_index)
                .map(|(_, paint)| paint),
            _ => None,
        }
        .cloned();
        let inset = if self.side.is_some() {
            style::SIDE_COLUMN_INSET
        } else {
            style::COLUMN_INSET
        };
        let gap = f32::from(row.gap);
        let last = row.last;
        let thread = row.thread;
        let active_ink = super::status::accent(model, cx);
        let block = self.retained(row, window, cx);
        let column = style::Measure::column().flex();
        #[cfg(test)]
        let column = column.id(("transcript-row", index));
        let column = column.when_some(thread, |column, mut part| {
            if let ThreadNode::Status(status) = part.node {
                part.node = ThreadNode::Status(block.read(cx).display_step_status(status, cx));
            }
            column
                .gap(px(style::THREAD_CONTENT_GAP))
                .child(thread_rail(part, gap, active_ink, cx))
        });
        div()
            .w_full()
            .px(px(inset))
            .pt(px(gap))
            .when(last, |r| r.pb(px(style::SPACE_XL)))
            .child(column.child(div().flex_1().min_w_0().child(block)))
            .when_some(paint, |row, paint| {
                // List measurement and overscan are not visible paints.
                row.relative().child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            if bounds.intersects(&window.content_mask().bounds) {
                                paint.mark_painted();
                            }
                        },
                    )
                    .absolute()
                    .size_full()
                    .top_0()
                    .left_0(),
                )
            })
            .into_any_element()
    }

    fn empty_root(&self, cx: &App) -> AnyElement {
        let controller = self.controller.read(cx);
        let t = palette(cx);
        let name = super::sidebar::workspace_name(controller);
        let mut body = style::Measure::column()
            .flex()
            .flex_col()
            .gap(px(style::SPACE_XL))
            .child(
            div()
                .flex()
                .flex_col()
                .gap(px(style::SPACE_S))
                .child(
                    style::DISPLAY
                        .apply(div())
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name),
                )
                .child(style::body().text_color(t.text.secondary).child(
                    "Describe a change to build, or switch to Plan to work out an approach first.",
                )),
        );
        if let Some(owner) = &self.owner
            && let Some(workspace) = controller.workspace()
            && !controller.sessions.is_empty()
        {
            let now = SystemTime::now();
            const RECENT_SESSIONS: usize = 4;
            const RECENT_LIST_WIDTH: f32 = 480.;
            let mut sessions = div()
                .w_full()
                .max_w(px(RECENT_LIST_WIDTH))
                .flex()
                .flex_col()
                .gap(px(style::SPACE_XS));
            for (index, session) in controller.sessions.iter().take(RECENT_SESSIONS).enumerate() {
                let first = index == 0;
                let title = super::sidebar::session_preview(session);
                let time = super::time::relative(now, session.modified);
                let path = session.path.clone();
                let workspace = workspace.to_owned();
                let resume_title = title.to_owned();
                let owner = owner.clone();
                let label = if first {
                    "Resume last session"
                } else {
                    "Resume"
                };
                let contents = div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(style::SPACE_XXS))
                    .when(first, |row| {
                        row.child(style::label().text_color(t.text.primary).child(label))
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(style::SPACE_M))
                            .child(
                                style::CHROME
                                    .apply(div())
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(t.text.secondary)
                                    .child(title.to_owned()),
                            )
                            .child(
                                style::meta()
                                    .flex_shrink_0()
                                    .text_color(t.text.muted)
                                    .child(time.clone()),
                            ),
                    );
                let id: ElementId = if first {
                    "resume-last-session".into()
                } else {
                    ("recent-session", index).into()
                };
                sessions = sessions.child(
                    Button::new(id)
                        .ghost()
                        .w_full()
                        .h_auto()
                        .px(px(10.))
                        .py(px(style::SPACE_S))
                        .when(first, |button| button.bg(t.surfaces.panel))
                        .disabled(controller.model().controls.models.is_open())
                        .accessibility_label(format!("{label}: {title}, {time}"))
                        .child(contents)
                        .on_click(move |_, _, cx| {
                            let _ = owner.update(cx, |this, cx| {
                                this.resume_session(
                                    workspace.clone(),
                                    path.clone(),
                                    resume_title.clone(),
                                    cx,
                                );
                            });
                        }),
                );
            }
            body = body.child(sessions);
        }
        div()
            .id("transcript")
            .size_full()
            .overflow_y_scroll()
            .px(px(style::COLUMN_INSET))
            .pt(px(40.))
            .pb(px(style::SPACE_XL))
            .child(
                body.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(style::SPACE_L))
                        .child(style::key_hint(
                            Shortcut::OPEN_WORKSPACE,
                            "Open workspace",
                            cx,
                        ))
                        .child(style::key_hint(Shortcut::NEW_SESSION, "New session", cx))
                        .child(style::key_hint(Shortcut::TOGGLE_MODE, "Switch mode", cx))
                        .when_some(self.owner.clone(), |hints, owner| {
                            hints.child(
                                Button::new("empty-open-shortcuts")
                                    .ghost()
                                    .h(px(24.))
                                    .px(px(style::SPACE_S))
                                    .accessibility_label("All shortcuts")
                                    .child(style::key_hint(
                                        Shortcut::TOGGLE_SHORTCUTS,
                                        "All shortcuts",
                                        cx,
                                    ))
                                    .on_click(move |_, window, cx| {
                                        let _ = owner.update(cx, |this, cx| {
                                            this.open_shortcuts(window, cx);
                                        });
                                    }),
                            )
                        }),
                ),
            )
            .into_any_element()
    }

    #[cfg(test)]
    pub(super) fn scroller(&self) -> Entity<MessageScrollerState> {
        self.pane.scroller.clone()
    }
    #[cfg(test)]
    pub(super) fn test_data(&self, _: &App) -> Vec<TimelineRow> {
        self.pane.rows.clone()
    }
    #[cfg(test)]
    pub(super) fn test_row_ticks(&self, key: &str) -> bool {
        self.pane.live_rows.contains(key)
    }
    #[cfg(test)]
    pub(super) fn test_identity(&self, key: &str, cx: &App) -> Option<(EntityId, EntityId)> {
        self.pane
            .blocks
            .get(key)
            .map(|b| (b.view.entity_id(), b.view.read(cx).text_id()))
    }
    #[cfg(test)]
    pub(super) fn test_focus(&self, key: &str, cx: &App) -> FocusHandle {
        self.pane.blocks[key].view.read(cx).row_focus()
    }
    #[cfg(test)]
    pub(super) fn test_prepared(&self, key: &str, cx: &App) -> bool {
        self.pane
            .blocks
            .get(key)
            .is_some_and(|b| b.view.read(cx).test_prepared())
    }
}

fn thread_rail(part: ThreadPart, gap: f32, active_ink: Hsla, cx: &App) -> Div {
    let t = palette(cx);
    let thread = tones(cx).thread;
    let center = style::ROW_HEADER / 2.;
    let dot = |size: f32, ink| div().size(px(size)).rounded_full().bg(ink);
    let node = match part.node {
        ThreadNode::Status(StatusIcon::Running) => dot(6., active_ink),
        ThreadNode::Hollow => dot(6., t.surfaces.canvas).border_1().border_color(thread),
        ThreadNode::Dot => dot(4., thread),
        ThreadNode::Status(status) => dot(
            6.,
            match status {
                StatusIcon::Failed => t.feedback.error,
                StatusIcon::Denied | StatusIcon::Interrupted => t.feedback.warning,
                _ => thread,
            },
        ),
    };
    #[cfg(test)]
    let node = node.id("thread-node").test_support();
    div()
        .relative()
        .w(px(style::THREAD_RAIL))
        .flex_shrink_0()
        .when(!(part.starts && part.ends), |rail| {
            // Only connected rows extend back through the gap to the previous
            // row. The absolute line and node don't affect virtual row height.
            let top = if part.starts { center } else { -gap };
            let line = div()
                .absolute()
                .left(px((style::THREAD_RAIL - 1.) / 2.))
                .top(px(top))
                // Give the dashed-border shader an interior; a one-pixel quad can
                // round to the unpainted half of a single-sided border on Windows.
                .w(px(4.))
                .border_l_1()
                .border_color(thread)
                .when(part.line == ThreadLine::Dashed, |line| line.border_dashed())
                .when(part.ends, |line| line.h(px(center - top)))
                .when(!part.ends, |line| line.bottom_0());
            #[cfg(test)]
            let line = line.id("thread-line").test_support();
            rail.child(line)
        })
        .child(
            div()
                .absolute()
                .top_0()
                .w_full()
                .h(px(style::ROW_HEADER))
                .flex()
                .items_center()
                .justify_center()
                .child(node),
        )
}

impl Render for TranscriptView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let owner = cx.entity();
        let controller = self.controller.read(cx);
        if self.side.is_some() && self.pane.rows.is_empty() {
            return div()
                .id("side-transcript-empty")
                .test_support()
                .size_full()
                .p(px(style::SPACE_XL))
                .child(
                    style::body()
                        .text_color(palette(cx).text.muted)
                        .child("Ask a question about the main conversation."),
                )
                .into_any_element();
        }
        if *controller.phase() == Phase::Live && self.is_root() && self.pane.rows.is_empty() {
            return self.empty_root(cx);
        }
        div()
            .key_context("ZevriaTranscript")
            .size_full()
            .bg(palette(cx).surfaces.canvas)
            .child(
                MessageScroller::new(
                    "transcript",
                    self.pane.scroller.clone(),
                    move |i, window, cx| owner.update(cx, |this, cx| this.row(i, window, cx)),
                )
                .with_row_style(StyleRefinement::default().px_0().pb_0())
                .jump_button(true)
                .with_jump_button_label("Jump to latest")
                .size_full(),
            )
            .into_any_element()
    }
}
