//! Pane identity and appearance. Capabilities never depend on a title or theme.

use zevria_foundation::{
    ModelRole, SideChatStatus,
    subtask::{SubtaskKind, SubtaskStatus},
};
use zevria_workflow::AgentRunStatus;

use crate::{presentation::TranscriptAppearance, status::ExternalContextUsage};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DiagnosticsState {
    Unsupported,
    Hidden,
    Visible,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum PaneKind {
    #[default]
    Root,
    LivePlanWorker,
    HistoricalAgent,
    SubtaskInspect,
    SideChat,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PaneIdentity {
    Subtask {
        kind: SubtaskKind,
        title: String,
        workspace: Option<String>,
        status: Option<SubtaskStatus>,
        historical: bool,
    },
    SideChat {
        short_id: String,
        title: String,
        status: SideChatStatus,
    },
    Agent(AgentIdentity),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct AgentIdentity {
    pub(crate) label: String,
    pub(crate) safe_mode: Option<String>,
    pub(crate) status: Option<AgentRunStatus>,
    pub(crate) historical: bool,
    pub(crate) baseline: bool,
}

#[derive(Debug, Eq, PartialEq)]
struct PaneMetadata {
    identity: PaneIdentity,
    diagnostics: DiagnosticsState,
    model_role: Option<ModelRole>,
    external_context: Option<ExternalContextUsage>,
}

#[derive(Debug, Default, Eq, PartialEq)]
pub(crate) struct PaneState {
    kind: PaneKind,
    metadata: Option<PaneMetadata>,
}

impl PaneState {
    pub(crate) fn subtask_inspect(title: impl Into<String>) -> Self {
        Self {
            kind: PaneKind::SubtaskInspect,
            metadata: Some(PaneMetadata {
                identity: PaneIdentity::Subtask {
                    kind: SubtaskKind::Explore,
                    title: title.into(),
                    workspace: None,
                    status: None,
                    historical: false,
                },
                diagnostics: DiagnosticsState::Unsupported,
                model_role: Some(ModelRole::Explore),
                external_context: None,
            }),
        }
    }

    pub(crate) fn side_chat(
        short_id: String,
        title: String,
        status: SideChatStatus,
        role: ModelRole,
    ) -> Self {
        Self {
            kind: PaneKind::SideChat,
            metadata: Some(PaneMetadata {
                identity: PaneIdentity::SideChat {
                    short_id,
                    title,
                    status,
                },
                diagnostics: DiagnosticsState::Unsupported,
                model_role: Some(role),
                external_context: None,
            }),
        }
    }

    pub(crate) fn set_inspect_model_role(&mut self, role: ModelRole) -> bool {
        let Some(PaneMetadata {
            identity: PaneIdentity::Subtask { kind, .. },
            model_role,
            ..
        }) = self.metadata.as_mut()
        else {
            return false;
        };
        *kind = match role {
            ModelRole::Build | ModelRole::Builder => SubtaskKind::Build,
            ModelRole::Explore => SubtaskKind::Explore,
            ModelRole::Plan | ModelRole::Review => *kind,
        };
        *model_role = Some(role);
        true
    }

    pub(crate) fn acp_inspect(label: impl Into<String>) -> Self {
        Self {
            kind: PaneKind::HistoricalAgent,
            metadata: Some(PaneMetadata {
                identity: PaneIdentity::Agent(AgentIdentity {
                    label: label.into(),
                    ..AgentIdentity::default()
                }),
                diagnostics: DiagnosticsState::Hidden,
                model_role: None,
                external_context: None,
            }),
        }
    }

    pub(crate) fn enable_worker(&mut self) {
        if self.kind == PaneKind::HistoricalAgent {
            self.kind = PaneKind::LivePlanWorker;
        }
    }

    pub(crate) fn freeze_worker(&mut self) {
        if self.kind == PaneKind::LivePlanWorker {
            self.kind = PaneKind::HistoricalAgent;
        }
    }

    pub(crate) const fn is_worker(&self) -> bool {
        matches!(self.kind, PaneKind::LivePlanWorker)
    }

    pub(crate) const fn can_compose(&self) -> bool {
        matches!(
            self.kind,
            PaneKind::Root | PaneKind::LivePlanWorker | PaneKind::SideChat
        )
    }

    pub(crate) const fn is_root(&self) -> bool {
        matches!(self.kind, PaneKind::Root)
    }

    pub(crate) fn identity(&self) -> Option<&PaneIdentity> {
        self.metadata.as_ref().map(|metadata| &metadata.identity)
    }

    pub(crate) fn update_subtask_identity(
        &mut self,
        kind: SubtaskKind,
        title: String,
        workspace: Option<String>,
        status: Option<SubtaskStatus>,
        historical: bool,
    ) -> bool {
        let Some(metadata) = self.metadata.as_mut() else {
            return false;
        };
        if !matches!(metadata.identity, PaneIdentity::Subtask { .. }) {
            return false;
        }
        metadata.identity = PaneIdentity::Subtask {
            kind,
            title,
            workspace,
            status,
            historical,
        };
        metadata.model_role = Some(kind.model_role());
        true
    }

    pub(crate) fn update_side_chat_status(&mut self, status: SideChatStatus) {
        if let Some(PaneMetadata {
            identity: PaneIdentity::SideChat {
                status: current, ..
            },
            ..
        }) = self.metadata.as_mut()
        {
            *current = status;
        }
    }

    pub(crate) fn update_agent_identity(
        &mut self,
        identity: AgentIdentity,
        external_context: Option<ExternalContextUsage>,
    ) {
        if let Some(PaneMetadata {
            identity: PaneIdentity::Agent(current),
            external_context: usage,
            ..
        }) = self.metadata.as_mut()
        {
            *current = identity;
            *usage = external_context;
        }
    }

    pub(crate) fn model_role_override(&self) -> Option<ModelRole> {
        self.metadata
            .as_ref()
            .and_then(|metadata| metadata.model_role)
    }

    pub(crate) fn external_context(&self) -> Option<ExternalContextUsage> {
        self.metadata
            .as_ref()
            .and_then(|metadata| metadata.external_context)
    }

    pub(crate) const fn appearance(&self) -> TranscriptAppearance {
        match self.kind {
            PaneKind::HistoricalAgent | PaneKind::LivePlanWorker => TranscriptAppearance::Acp,
            PaneKind::Root | PaneKind::SubtaskInspect | PaneKind::SideChat => {
                TranscriptAppearance::Native
            }
        }
    }

    pub(crate) fn diagnostics(&self) -> DiagnosticsState {
        self.metadata
            .as_ref()
            .map_or(DiagnosticsState::Unsupported, |metadata| {
                metadata.diagnostics
            })
    }

    pub(crate) fn diagnostics_supported(&self) -> bool {
        self.diagnostics() != DiagnosticsState::Unsupported
    }

    pub(crate) fn diagnostics_visible(&self) -> bool {
        self.diagnostics() == DiagnosticsState::Visible
    }

    pub(crate) fn toggle_diagnostics(&mut self) -> bool {
        let Some(metadata) = self.metadata.as_mut() else {
            return false;
        };
        metadata.diagnostics = match metadata.diagnostics {
            DiagnosticsState::Unsupported => return false,
            DiagnosticsState::Hidden => DiagnosticsState::Visible,
            DiagnosticsState::Visible => DiagnosticsState::Hidden,
        };
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_survives_worker_freeze_and_metadata_changes() {
        let mut pane = PaneState::acp_inspect("not an ACP-looking title");
        pane.enable_worker();
        pane.update_agent_identity(
            AgentIdentity {
                label: "native-looking".into(),
                ..AgentIdentity::default()
            },
            None,
        );
        pane.toggle_diagnostics();
        assert_eq!(pane.appearance(), TranscriptAppearance::Acp);
        assert!(pane.can_compose());
        pane.freeze_worker();
        assert_eq!(pane.appearance(), TranscriptAppearance::Acp);
        assert!(!pane.can_compose());
        assert_eq!(
            PaneState::default().appearance(),
            TranscriptAppearance::Native
        );
        let mut child = PaneState::subtask_inspect("ACP");
        child.enable_worker();
        assert!(
            !child.can_compose(),
            "a subtask cannot become a Plan worker"
        );
        assert_eq!(child.appearance(), TranscriptAppearance::Native);
    }

    #[test]
    fn diagnostics_cannot_be_enabled_on_unsupported_panes() {
        let mut root = PaneState::default();
        assert!(!root.toggle_diagnostics());
        assert_eq!(root.diagnostics(), DiagnosticsState::Unsupported);
        let mut subtask = PaneState::subtask_inspect("child");
        assert!(!subtask.toggle_diagnostics());
        let mut acp = PaneState::acp_inspect("agent");
        assert!(acp.toggle_diagnostics());
        assert_eq!(acp.diagnostics(), DiagnosticsState::Visible);
    }
}
