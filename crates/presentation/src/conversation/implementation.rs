//! Shared timeline projection for implementation review and fix activity.
use super::{ConversationState, HistoryEntry, NativeHeader};
use zevria_workflow::{
    ImplementationFixRecord, ImplementationFixStatus, ImplementationReviewRecord,
    ImplementationReviewVerdict, PlanFixId, PlanReviewId, PlanVersion,
};

#[derive(Debug)]
pub struct ImplementationReviewStart {
    pub review_id: PlanReviewId,
    pub plan_version: PlanVersion,
    pub build_session_id: String,
    pub status: ImplementationActivity,
    pub header: NativeHeader,
}

#[derive(Debug)]
pub struct ImplementationFixHistory {
    pub fix_id: PlanFixId,
    pub plan_version: PlanVersion,
    pub build_session_id: String,
    pub authorized_scope: String,
    pub status: ImplementationActivity,
    pub result: Option<Box<ImplementationFixRecord>>,
    pub header: Option<NativeHeader>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImplementationActivity {
    Running,
    Completed,
    Interrupted,
}

impl HistoryEntry {
    pub fn is_implementation_result(&self) -> bool {
        matches!(self, Self::ImplementationReviewReport(_))
            || matches!(self, Self::ImplementationFix(fix) if fix.status != ImplementationActivity::Running)
    }

    /// A shared text hierarchy keeps live and restored native timelines in sync.
    pub fn implementation_card(&self) -> Option<(&'static str, String)> {
        Some(match self {
            Self::ImplementationReviewStart(start) => (
                match start.status {
                    ImplementationActivity::Running => "Reviewing implementation",
                    ImplementationActivity::Completed => "Implementation review started",
                    ImplementationActivity::Interrupted => "Implementation review interrupted",
                },
                format!(
                    "Plan `{}`\n\nBuild session `{}`",
                    start.plan_version, start.build_session_id
                ),
            ),
            Self::ImplementationReviewReport(report) => {
                let mut body = format!("Plan `{}`\n\n{}", report.plan_version, report.summary);
                for finding in &report.findings {
                    let category = match finding.category {
                        zevria_workflow::ImplementationFindingCategory::IncompleteItem => {
                            "Incomplete item"
                        }
                        zevria_workflow::ImplementationFindingCategory::PlanDeviation => {
                            "Plan deviation"
                        }
                        zevria_workflow::ImplementationFindingCategory::ValidationGap => {
                            "Validation gap"
                        }
                    };
                    body.push_str(&format!(
                        "\n\n**{}: {}** ({category})\n\n{}\n\nPlan reference: {}\n\nEvidence: {}",
                        finding.id,
                        finding.title,
                        finding.details,
                        finding.plan_reference,
                        finding.evidence
                    ));
                    if !finding.files.is_empty() {
                        body.push_str(&format!("\n\nFiles: {}", finding.files.join(", ")));
                    }
                }
                if !report.validation_evidence.is_empty() {
                    body.push_str("\n\n**Verification**\n");
                    for evidence in &report.validation_evidence {
                        body.push_str(&format!("\n- {evidence}"));
                    }
                }
                (
                    match report.verdict {
                        ImplementationReviewVerdict::Aligned => "Implementation matches the plan",
                        ImplementationReviewVerdict::NeedsFixes => "Implementation needs fixes",
                    },
                    body,
                )
            }
            Self::ImplementationFix(fix) => {
                let mut body = format!(
                    "Plan `{}`\n\nBuild session `{}`",
                    fix.plan_version, fix.build_session_id
                );
                if !fix.authorized_scope.is_empty() {
                    body.push_str(&format!("\n\nScope: {}", fix.authorized_scope));
                }
                let title = if let Some(result) = &fix.result {
                    body.push_str(&format!("\n\n{}", result.summary));
                    if !result.addressed_finding_ids.is_empty() {
                        body.push_str(&format!(
                            "\n\nAddressed: {}",
                            result.addressed_finding_ids.join(", ")
                        ));
                    }
                    if !result.stale_finding_ids.is_empty() {
                        body.push_str(&format!(
                            "\n\nStale: {}",
                            result.stale_finding_ids.join(", ")
                        ));
                    }
                    if !result.changed_files.is_empty() {
                        body.push_str(&format!(
                            "\n\nChanged files: {}",
                            result.changed_files.join(", ")
                        ));
                    }
                    if !result.commands_run.is_empty() {
                        body.push_str("\n\n**Commands run**\n");
                    }
                    for command in &result.commands_run {
                        body.push_str(&format!("\n- {}: `{}`", command.outcome, command.command));
                    }
                    match result.status {
                        ImplementationFixStatus::Applied => "Implementation fix applied",
                        ImplementationFixStatus::StaleNeedsReReview => "Code changed; review again",
                        ImplementationFixStatus::Blocked => "Implementation fix blocked",
                        ImplementationFixStatus::Cancelled => "Implementation fix cancelled",
                        ImplementationFixStatus::Failed => "Implementation fix failed",
                    }
                } else if fix.status == ImplementationActivity::Interrupted {
                    body.push_str("\n\nRun `/review-implementation` from the linked Build session before trying another fix.");
                    "Implementation fix interrupted"
                } else {
                    "Fixing implementation"
                };
                (title, body)
            }
            _ => return None,
        })
    }
}

impl ConversationState {
    pub(crate) fn finish_implementation_review(&mut self, review: ImplementationReviewRecord) {
        if let Some((index, HistoryEntry::ImplementationReviewStart(entry))) = self.history.iter_mut().enumerate().rev().find(|(_, entry)|
            matches!(entry, HistoryEntry::ImplementationReviewStart(start) if start.review_id == review.review_id)) {
            entry.status = ImplementationActivity::Completed;
            self.touch_entry(index);
        }
        self.push_entry(HistoryEntry::ImplementationReviewReport(Box::new(review)));
    }

    pub(crate) fn finish_implementation_fix(&mut self, result: Box<ImplementationFixRecord>) {
        if let Some((index, HistoryEntry::ImplementationFix(entry))) = self.history.iter_mut().enumerate().rev().find(|(_, entry)|
            matches!(entry, HistoryEntry::ImplementationFix(fix) if fix.fix_id == result.fix_id)) {
            entry.status = ImplementationActivity::Completed;
            entry.result = Some(result);
            self.touch_entry(index);
        }
    }

    /// Display a linked result without allocating a model turn or a prompt number.
    pub fn record_external_implementation_fix(&mut self, fix: ImplementationFixRecord) -> bool {
        if self.history.iter().any(|entry| matches!(entry, HistoryEntry::ImplementationFix(prior) if prior.fix_id == fix.fix_id))
            || !self.history.iter().any(|entry| matches!(entry, HistoryEntry::ImplementationReviewReport(review)
                if review.review_id == fix.review_id && review.implementation_id == fix.implementation_id
                    && review.plan_session_id == fix.plan_session_id && review.build_session_id == fix.build_session_id
                    && review.plan_version == fix.plan_version))
        {
            return false;
        }
        self.push_entry(HistoryEntry::ImplementationFix(ImplementationFixHistory {
            fix_id: fix.fix_id,
            plan_version: fix.plan_version,
            build_session_id: fix.build_session_id.clone(),
            authorized_scope: fix.authorized_scope.clone(),
            status: ImplementationActivity::Completed,
            result: Some(Box::new(fix)),
            header: None,
        }));
        true
    }

    pub(crate) fn interrupt_implementation_work(&mut self) {
        let mut changed = Vec::new();
        for (index, entry) in self.history.iter_mut().enumerate().rev() {
            let status = match entry {
                HistoryEntry::ImplementationReviewStart(start) => &mut start.status,
                HistoryEntry::ImplementationFix(fix) => &mut fix.status,
                _ => continue,
            };
            if *status == ImplementationActivity::Running {
                *status = ImplementationActivity::Interrupted;
                changed.push(index);
            }
        }
        for index in changed {
            self.touch_entry(index);
        }
    }
}
