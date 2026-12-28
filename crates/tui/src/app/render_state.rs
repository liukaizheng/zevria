//! Derived render state, never authoritative session state.
use super::*;
use crate::pane_header::{PaneHeaderView, WorkerHeaderBadges};
use crate::presentation::NativeHeader;
use zevria_presentation::conversation::{HeaderTime, LocalMinute};

const fn role_label(role: ModelRole) -> &'static str {
    match role {
        ModelRole::Build | ModelRole::Builder => "Build",
        ModelRole::Plan => "Plan",
        ModelRole::Review => "Review",
        ModelRole::Explore => "Explore",
    }
}

/// Only the visible precision belongs in a cached title, not fractional ticks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct NativeTitle {
    pub(crate) identity: NativeHeader,
    pub(crate) start: Option<LocalMinute>,
    pub(crate) elapsed_seconds: Option<u64>,
}

/// Read-only pane-local decoration, independent of semantic block revisions.
#[derive(Default)]
pub(crate) struct HeaderTimings {
    times: std::collections::HashMap<NativeHeader, HeaderTime>,
}

impl HeaderTimings {
    pub(crate) fn observe(conversation: &ConversationState, now: Instant) -> Self {
        Self {
            times: conversation.header_timings(now).collect(),
        }
    }

    pub(crate) fn title(&self, identity: NativeHeader) -> NativeTitle {
        let time = self.times.get(&identity).copied().unwrap_or_default();
        NativeTitle {
            identity,
            start: time.start,
            elapsed_seconds: time.elapsed.map(|duration| duration.as_secs()),
        }
    }

    /// Between ledger revisions only the running calls' displayed seconds can change.
    pub(crate) fn tick(&mut self, header: NativeHeader, seconds: u64) -> Option<NativeTitle> {
        let time = self.times.get_mut(&header)?;
        if time.elapsed?.as_secs() == seconds {
            return None;
        }
        time.elapsed = Some(Duration::from_secs(seconds));
        Some(self.title(header))
    }

    #[cfg(test)]
    pub(crate) fn elapsed(&self, header: NativeHeader) -> Option<Duration> {
        self.times.get(&header)?.elapsed
    }
}

pub(crate) use zevria_presentation::ConversationTail;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RenderFocus {
    Normal,
    Insert,
}

/// Action-only composer-title precedence consumed directly by rendering.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ComposerChrome {
    Inspect,
    Selecting {
        can_recall: bool,
        scope: SelectionScope,
    },
    Busy,
    ModePending,
    WorkerBusy,
    Worker {
        focus: RenderFocus,
        command: bool,
        can_confirm: bool,
    },
    PersistenceDegraded,
    FreshPlanRetry,
    Command,
    Recalling {
        mode: SessionMode,
    },
    Idle {
        focus: RenderFocus,
        mode: SessionMode,
        retained_plan: bool,
    },
}

#[derive(Clone, Copy)]
pub(crate) struct PlanDialogView<'a> {
    pub(crate) artifact: &'a zevria_workflow::PlanArtifact,
    pub(crate) state: PlanDialogState,
    pub(crate) decision_pending: bool,
    pub(crate) unsubmitted_draft: bool,
}

/// Disjoint render borrows assembled inside the façade so sibling modules do
/// not need direct access to private substate fields.
pub(crate) struct RenderParts<'a> {
    pub(crate) history: &'a [HistoryEntry],
    pub(crate) conversation: &'a ConversationState,
    pub(crate) stream_snapshot: Option<zevria_presentation::session::StreamSnapshotId>,
    pub(crate) pending_prompt: Option<&'a zevria_presentation::PromptPreview>,
    pub(crate) preparing: Option<String>,
    pub(crate) accepted_prompt_paint: Option<(usize, &'a zevria_presentation::PromptPaint)>,
    #[cfg(test)]
    pub(crate) turn_starts: Vec<super::conversation::TurnStartTarget>,
    pub(crate) folds: &'a FoldState,
    pub(crate) selected: Option<ActiveSelection>,
    pub(crate) side_excerpt: Option<&'a str>,
    pub(crate) side_error: Option<&'a str>,
    pub(crate) text_selection: Option<&'a super::text_select::VimTextSelection>,
    pub(crate) selection_reveal: bool,
    pub(crate) diagnostics_visible: bool,
    pub(crate) appearance: crate::presentation::TranscriptAppearance,
    pub(crate) input: &'a str,
    pub(crate) input_cursor: usize,
    pub(crate) image_ranges: Vec<std::ops::Range<usize>>,
    pub(crate) paste_pending: bool,
    pub(crate) menu: &'a CompletionMenu,
    pub(crate) completion: Option<CompletionView<'a>>,
    pub(crate) command_menu_active: bool,
    pub(crate) composer_locked: bool,
    #[cfg(test)]
    pub(crate) editor_active: bool,
    pub(crate) draft_recovery: crate::input::DraftRecoveryHint,
    pub(crate) retained_plan: bool,
    pub(crate) chrome: ComposerChrome,
    pub(crate) plan_dialog: Option<PlanDialogView<'a>>,
    pub(crate) tail: ConversationTail<'a>,
    pub(crate) display_turn: Option<crate::presentation::DisplayTurn>,
    pub(crate) stream_folds: EntryFolds<'a>,
    pub(crate) queue: QueueView,
    pub(crate) network_status: Option<(String, bool)>,
    pub(crate) assistant_header: Option<crate::presentation::NativeHeader>,
    #[cfg(test)]
    pub(crate) header_timings: HeaderTimings,
    pub(crate) observed_at: Instant,
    pub(crate) pending_header: bool,
    pub(crate) status: StatusBarView,
    pub(crate) pane_header: Option<PaneHeaderView>,
    pub(crate) view: &'a mut ViewState,
}

impl App {
    fn status_role(&self) -> Option<ModelRole> {
        if self.pane.is_root() {
            Some(self.model.session.display_role(None))
        } else {
            self.pane.model_role_override()
        }
    }

    #[cfg(test)]
    pub(crate) fn status_accent(&self) -> StatusAccent {
        StatusAccent::for_role(self.status_role())
    }

    pub(super) fn pane_header(&self, accent: StatusAccent) -> Option<PaneHeaderView> {
        let identity = self.pane.identity()?;
        // Freezing retains the snapshot for inspection, not its live queue or connection.
        let worker =
            self.worker
                .bound
                .as_ref()
                .map_or(WorkerHeaderBadges::default(), |(_, state)| {
                    let live = self.pane.is_worker();
                    WorkerHeaderBadges {
                        proposal_revision: state
                            .proposals
                            .retained
                            .as_ref()
                            .map(|snapshot| snapshot.revision.revision),
                        queued_inputs: if live { state.inputs.pending.len() } else { 0 },
                        disconnected: live && !state.connection.connected,
                    }
                });
        Some(PaneHeaderView::from_identity(
            identity,
            accent.color(),
            self.pane.can_compose(),
            worker,
        ))
    }

    pub(crate) fn render_parts(&mut self) -> RenderParts<'_> {
        let role = self.status_role();
        let accent = StatusAccent::for_role(role);
        let pane_header = self.pane_header(accent);
        let work_pending = self.work_pending();
        let pane_waiting = self.side_starting || self.worker_busy();
        let composer_locked = !self.can_edit_draft();
        #[cfg(test)]
        let editor_active = self.composer_editable();
        let draft_recovery = if !self.drafts.has_recovery() {
            crate::input::DraftRecoveryHint::None
        } else if self.interaction.is_normal() && !composer_locked && self.composer.is_empty() {
            crate::input::DraftRecoveryHint::Available
        } else {
            crate::input::DraftRecoveryHint::Saved
        };
        let worker_can_confirm = self.pane.is_worker()
            && self.interaction.is_normal()
            && self.composer.is_empty()
            && !self.composer.is_paste_pending()
            && self
                .worker
                .bound
                .as_ref()
                .and_then(|(_, state)| state.eligible_snapshot())
                .is_some_and(|plan| {
                    self.worker.eligible(&WorkerControlAction::Confirm {
                        expected_revision: plan.revision.clone(),
                    })
                });
        let command_menu_active = self.command_menu_active();
        let file_menu_active =
            command_menu_active && self.composer.completion_kind() == Some(CompletionKind::File);
        let running_jobs = if self.pane.is_root() {
            self.model.running_job_count()
        } else {
            0
        };
        let can_recall = self.can_recall_selected();
        let queue = self.queue.view();
        let Self {
            model,
            folds,
            composer,
            interaction,
            text_selection,
            edit,
            pane,
            view,
            active_subtasks,
            side_chat_count,
            side_excerpt,
            side_error,
            ..
        } = self;
        let SessionModel {
            session,
            workflow,
            conversation,
            model_profiles,
            ..
        } = &*model;
        let selected = interaction.active_selection();
        let text_selection = text_selection.as_ref().filter(|_| selected.is_some());
        let diagnostics_visible = pane.diagnostics_visible();
        let mode = session.next_mode();
        let retained_plan = workflow.submitted_artifact().is_some();
        let plan_dialog = workflow.dialog().and_then(|state| {
            workflow.dialog_artifact().map(|artifact| PlanDialogView {
                artifact,
                state,
                decision_pending: session.is_busy(),
                unsubmitted_draft: workflow.has_unsubmitted_draft(),
            })
        });
        let native = pane.appearance() == crate::presentation::TranscriptAppearance::Native;
        let assistant_header = native.then(|| session.call_header()).flatten();
        let pending_header =
            assistant_header.is_some_and(|header| !conversation.represents_header(header));
        let tail = ConversationTail::observe(session, session.observed_at());
        let chrome = if !pane.can_compose() {
            ComposerChrome::Inspect
        } else if let Some(active) = selected {
            ComposerChrome::Selecting {
                can_recall,
                scope: active.scope,
            }
        } else if pane.is_worker() {
            if work_pending {
                ComposerChrome::WorkerBusy
            } else {
                ComposerChrome::Worker {
                    focus: if interaction.is_insert() {
                        RenderFocus::Insert
                    } else {
                        RenderFocus::Normal
                    },
                    command: command_menu_active && !file_menu_active,
                    can_confirm: worker_can_confirm,
                }
            }
        } else if session.operation_kind() == Some(OperationKind::ModeManagement) {
            ComposerChrome::ModePending
        } else if work_pending {
            ComposerChrome::Busy
        } else if session.persistence_error().is_some() {
            ComposerChrome::PersistenceDegraded
        } else if workflow.fresh_retry_version().is_some() {
            ComposerChrome::FreshPlanRetry
        } else if command_menu_active && !file_menu_active {
            ComposerChrome::Command
        } else if edit.is_recalling() {
            ComposerChrome::Recalling { mode }
        } else {
            ComposerChrome::Idle {
                focus: if interaction.is_insert() {
                    RenderFocus::Insert
                } else {
                    RenderFocus::Normal
                },
                mode,
                retained_plan,
            }
        };

        let role_name = role.map_or("ACP", role_label);
        let activity_primary = if matches!(tail, ConversationTail::Compacting { .. }) {
            Some(format!("{role_name} · Compacting"))
        } else {
            match session.activity() {
                SessionActivity::Idle if pane_waiting => Some(format!("{role_name} · Waiting")),
                SessionActivity::Idle => None,
                SessionActivity::Managing(_) if session.mode_selection().is_some() => {
                    Some("Selecting mode".to_string())
                }
                SessionActivity::PendingTurn(_) | SessionActivity::Managing(_) => {
                    Some(format!("{role_name} · Waiting"))
                }
                SessionActivity::ActiveTurn(active) => match &active.phase {
                    ActivePhase::Compacting { .. } => Some(format!("{role_name} · Compacting")),
                    ActivePhase::AwaitingStart | ActivePhase::Running(TurnTail::Waiting) => {
                        Some(format!("{role_name} · Waiting"))
                    }
                    ActivePhase::Running(TurnTail::Streaming(_)) => {
                        Some(format!("{role_name} · Streaming"))
                    }
                    ActivePhase::Running(TurnTail::Retrying(notice)) => Some(format!(
                        "{role_name} · Reconnecting · attempt {}",
                        notice.attempt
                    )),
                },
            }
        };
        let ordinary_primary = if let Some(dialog) = plan_dialog {
            if dialog.state.recovering() {
                "Submitted plan".to_string()
            } else {
                "Plan ready".to_string()
            }
        } else if let Some(text) = text_selection {
            format!("{role_name} · {}", text.mode_label())
        } else if selected.is_some() {
            format!("{role_name} · Select")
        } else if command_menu_active {
            format!(
                "{role_name} · {}",
                if file_menu_active { "Files" } else { "Command" }
            )
        } else if edit.is_recalling() {
            format!("{role_name} · Recall")
        } else if let Some(activity) = activity_primary {
            activity
        } else {
            format!(
                "{role_name} · {}",
                if pane.can_compose() && interaction.is_insert() {
                    "Insert"
                } else {
                    "Normal"
                }
            )
        };
        let (primary, tone, detail) = if session.persistence_error().is_some() {
            (
                "Persistence degraded".to_string(),
                StatusTone::Warning,
                Some(ordinary_primary),
            )
        } else if workflow.fresh_retry_version().is_some() {
            (
                "Fresh Plan handoff pending".to_string(),
                StatusTone::Warning,
                Some(ordinary_primary),
            )
        } else {
            (ordinary_primary, StatusTone::Normal, None)
        };
        let snapshot = role.map(|role| {
            zevria_presentation::status::StatusSnapshot::observe(session, model_profiles, role)
        });
        let status = StatusBarView {
            jobs: running_jobs,
            stopped_jobs: if pane.is_root() {
                model.stopped_jobs_feedback()
            } else {
                None
            },
            subtasks: if pane.is_root() { *active_subtasks } else { 0 },
            side_chats: if pane.is_root() { *side_chat_count } else { 0 },
            primary,
            accent,
            tone,
            detail,
            profile: snapshot.and_then(|snapshot| snapshot.profile.cloned()),
            reasoning: snapshot.and_then(|snapshot| snapshot.reasoning),
            service_tier: snapshot.and_then(|snapshot| snapshot.service_tier),
            transport: snapshot.and_then(|snapshot| snapshot.transport_label()),
            context: snapshot.and_then(|snapshot| snapshot.context.cloned()),
            response: snapshot.and_then(|snapshot| snapshot.response),
            external_context: pane.external_context(),
        };
        RenderParts {
            history: conversation.history(),
            conversation,
            stream_snapshot: session.stream_snapshot(),
            pending_prompt: model.pending_prompt(),
            preparing: if pane.is_root() && session.is_mcp_loading() {
                Some("Loading MCP servers…".into())
            } else if let Some(task) = session.pending_opening() {
                Some(format!("Starting {task}…"))
            } else {
                model.pending_prompt().map(|_| "Preparing prompt…".into())
            },
            accepted_prompt_paint: model.accepted_prompt_paint(),
            #[cfg(test)]
            turn_starts: conversation.turn_starts(diagnostics_visible),
            folds,
            selected,
            side_excerpt: side_excerpt.as_deref(),
            side_error: side_error.as_deref(),
            text_selection,
            selection_reveal: interaction.selection_reveal(),
            diagnostics_visible,
            appearance: pane.appearance(),
            input: composer.text(),
            input_cursor: composer.cursor(),
            image_ranges: composer.image_ranges(),
            paste_pending: composer.is_paste_pending(),
            menu: composer.menu(),
            completion: composer.completion_view(),
            command_menu_active,
            composer_locked,
            #[cfg(test)]
            editor_active,
            draft_recovery,
            retained_plan,
            chrome,
            plan_dialog,
            tail,
            display_turn: native.then(|| session.display_turn()).flatten(),
            stream_folds: folds.stream_folds(session.stream_snapshot()),
            queue,
            network_status: session.network_message(),
            assistant_header,
            #[cfg(test)]
            header_timings: HeaderTimings::observe(conversation, session.observed_at()),
            observed_at: session.observed_at(),
            pending_header,
            status,
            pane_header,
            view,
        }
    }
}
