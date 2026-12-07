//! Provider-neutral records for the approved Plan → Build → review → fix loop.
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{PlanArtifact, PlanHandoff, PlanRecord, PlanResolution, PlanVersion};

#[cfg(test)]
#[path = "implementation_tests.rs"]
mod tests;

macro_rules! workflow_id {
    ($name:ident) => {
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(Uuid);

        impl $name {
            pub fn new() -> Self {
                Self(Uuid::new_v4())
            }
            pub fn short_id(self) -> String {
                self.0.simple().to_string()[..8].to_owned()
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}
workflow_id!(PlanImplementationId);
workflow_id!(PlanReviewId);
workflow_id!(PlanFixId);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ImplementationStatus {
    Approved {
        approved_at_unix_ms: u64,
    },
    Started {
        started_at_unix_ms: u64,
    },
    Completed {
        completed_at_unix_ms: u64,
    },
    Failed {
        failed_at_unix_ms: u64,
        error: String,
    },
    Cancelled {
        cancelled_at_unix_ms: u64,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSnapshot {
    pub git_head: Option<String>,
    pub git_dirty: bool,
    pub status_summary: Vec<String>,
    pub diff_stat: Option<String>,
    pub captured_at_unix_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FileDigestState {
    File { sha256: String, bytes: u64 },
    Missing,
    Directory,
    Unreadable { error: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileFingerprint {
    pub path: String,
    pub state: FileDigestState,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceCodeState {
    pub git_head: Option<String>,
    pub status_digest: Option<String>,
    pub files: Vec<FileFingerprint>,
    pub captured_at_unix_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodeDriftReport {
    pub head_changed: Option<(Option<String>, Option<String>)>,
    pub changed_files: Vec<String>,
    pub status_changed: bool,
}

impl fmt::Display for CodeDriftReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut separator = "";
        if let Some((before, after)) = &self.head_changed {
            write!(
                f,
                "Git HEAD changed ({} → {}).",
                before.as_deref().unwrap_or("none"),
                after.as_deref().unwrap_or("none")
            )?;
            separator = " ";
        }
        if !self.changed_files.is_empty() {
            write!(
                f,
                "{separator}Changed or unverifiable files: {}.",
                self.changed_files.join(", ")
            )?;
            separator = " ";
        }
        if self.status_changed {
            write!(f, "{separator}Git working tree status changed.")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutedCommandEvidence {
    pub command: String,
    pub outcome: String,
    pub output_excerpt: String,
}

impl ExecutedCommandEvidence {
    pub fn new(command: &str, outcome: &str, output: &str) -> Self {
        Self {
            command: evidence_excerpt(command),
            outcome: outcome.to_owned(),
            output_excerpt: evidence_excerpt(output),
        }
    }
}

pub fn evidence_excerpt(text: &str) -> String {
    const MAX_BYTES: usize = 4096;
    if text.len() <= MAX_BYTES {
        text.to_owned()
    } else {
        format!(
            "{}…",
            &text[..text.floor_char_boundary(MAX_BYTES - '…'.len_utf8())]
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImplementationResult {
    pub build_session_id: String,
    pub turn_count: u32,
    pub final_summary: String,
    pub changed_files: Vec<String>,
    pub commands_run: Vec<ExecutedCommandEvidence>,
    pub completed_workspace: WorkspaceSnapshot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImplementationFindingCategory {
    IncompleteItem,
    PlanDeviation,
    ValidationGap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImplementationReviewVerdict {
    Aligned,
    NeedsFixes,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImplementationFinding {
    pub id: String,
    pub category: ImplementationFindingCategory,
    pub title: String,
    pub details: String,
    pub plan_reference: String,
    pub files: Vec<String>,
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImplementationReviewSubmission {
    pub verdict: ImplementationReviewVerdict,
    pub summary: String,
    pub inspected_files: Vec<String>,
    pub validation_evidence: Vec<String>,
    pub findings: Vec<ImplementationFinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct ValidatedImplementationReview(ImplementationReviewSubmission);

impl<'de> Deserialize<'de> for ValidatedImplementationReview {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ImplementationReviewSubmission::deserialize(deserializer)?
            .validate()
            .map_err(serde::de::Error::custom)
    }
}

impl ValidatedImplementationReview {
    pub fn into_submission(self) -> ImplementationReviewSubmission {
        self.0
    }
}

impl ImplementationReviewSubmission {
    pub fn validate(mut self) -> anyhow::Result<ValidatedImplementationReview> {
        validate_review_payload(
            self.verdict,
            &self.summary,
            &self.findings,
            &self.inspected_files,
        )?;
        for finding in &mut self.findings {
            normalize_paths(&mut finding.files);
        }
        normalize_paths(&mut self.inspected_files);
        Ok(ValidatedImplementationReview(self))
    }
}

fn validate_review_payload(
    verdict: ImplementationReviewVerdict,
    summary: &str,
    findings: &[ImplementationFinding],
    inspected_files: &[String],
) -> anyhow::Result<()> {
    anyhow::ensure!(!summary.trim().is_empty(), "review summary cannot be blank");
    anyhow::ensure!(
        (verdict == ImplementationReviewVerdict::Aligned) == findings.is_empty(),
        "aligned requires zero findings; needs_fixes requires at least one finding"
    );
    let mut ids = BTreeSet::new();
    for finding in findings {
        anyhow::ensure!(
            valid_finding_id(&finding.id) && ids.insert(&finding.id),
            "finding IDs must be unique and use only ASCII letters, digits, '-' or '_': {}",
            finding.id
        );
        anyhow::ensure!(
            [
                &finding.title,
                &finding.details,
                &finding.plan_reference,
                &finding.evidence
            ]
            .into_iter()
            .all(|value| !value.trim().is_empty()),
            "finding {} needs a title, details, plan reference, and evidence",
            finding.id
        );
    }
    anyhow::ensure!(
        inspected_files
            .iter()
            .chain(findings.iter().flat_map(|finding| &finding.files))
            .all(|path| !path.contains('\0')),
        "file paths cannot contain NUL bytes"
    );
    Ok(())
}

fn valid_finding_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn normalize_paths(paths: &mut Vec<String>) {
    for path in paths.iter_mut() {
        *path = path.trim().replace('\\', "/");
    }
    paths.retain(|path| !path.is_empty());
    paths.sort_unstable();
    paths.dedup();
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImplementationReviewScope {
    pub review_id: PlanReviewId,
    pub implementation_id: PlanImplementationId,
    pub plan_version: PlanVersion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImplementationReviewRecord {
    pub review_id: PlanReviewId,
    pub implementation_id: PlanImplementationId,
    pub plan_session_id: String,
    pub plan_version: PlanVersion,
    pub build_session_id: String,
    pub verdict: ImplementationReviewVerdict,
    pub summary: String,
    pub inspected_files: Vec<String>,
    pub validation_evidence: Vec<String>,
    pub findings: Vec<ImplementationFinding>,
    pub reviewed_code_state: WorkspaceCodeState,
    pub explicit_target: bool,
    pub completed_at_unix_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImplementationFixStatus {
    Applied,
    #[serde(rename = "stale_needs_rereview")]
    StaleNeedsReReview,
    Blocked,
    Failed,
    Cancelled,
}

/// Only the engine may report a failed or cancelled execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SubmittedFixStatus {
    Applied,
    StaleNeedsRereview,
    Blocked,
}

impl From<SubmittedFixStatus> for ImplementationFixStatus {
    fn from(status: SubmittedFixStatus) -> Self {
        match status {
            SubmittedFixStatus::Applied => Self::Applied,
            SubmittedFixStatus::StaleNeedsRereview => Self::StaleNeedsReReview,
            SubmittedFixStatus::Blocked => Self::Blocked,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImplementationFixSubmission {
    pub status: SubmittedFixStatus,
    pub summary: String,
    pub addressed_finding_ids: Vec<String>,
    pub stale_finding_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct ValidatedImplementationFix(ImplementationFixSubmission);

impl<'de> Deserialize<'de> for ValidatedImplementationFix {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let submission = ImplementationFixSubmission::deserialize(deserializer)?;
        // Authorization is not trusted from a payload. Check the active scope
        // separately when accepting the decoded tool result.
        submission
            .validate_fields()
            .map_err(serde::de::Error::custom)?;
        Ok(Self(submission))
    }
}

impl ValidatedImplementationFix {
    pub fn into_submission(self) -> ImplementationFixSubmission {
        self.0
    }

    pub fn check_scope(&self, scope: &ImplementationFixScope) -> anyhow::Result<()> {
        check_authorized_findings(
            &self.0.addressed_finding_ids,
            &self.0.stale_finding_ids,
            &scope.authorized_finding_ids,
        )
    }
}

impl ImplementationFixSubmission {
    fn validate_fields(&self) -> anyhow::Result<()> {
        validate_fix_payload(
            self.status.into(),
            &self.summary,
            &self.addressed_finding_ids,
            &self.stale_finding_ids,
        )
    }

    pub fn validate(
        self,
        scope: &ImplementationFixScope,
    ) -> anyhow::Result<ValidatedImplementationFix> {
        self.validate_fields()?;
        let validated = ValidatedImplementationFix(self);
        validated.check_scope(scope)?;
        Ok(validated)
    }
}

fn validate_fix_payload(
    status: ImplementationFixStatus,
    summary: &str,
    addressed: &[String],
    stale: &[String],
) -> anyhow::Result<()> {
    let mut ids = BTreeSet::new();
    for id in addressed.iter().chain(stale) {
        anyhow::ensure!(valid_finding_id(id), "invalid finding ID: {id}");
        anyhow::ensure!(ids.insert(id), "finding {id} must be reported at most once");
    }
    match status {
        ImplementationFixStatus::StaleNeedsReReview => anyhow::ensure!(
            !stale.is_empty() || !summary.trim().is_empty(),
            "report a stale finding or explain why re-review is needed"
        ),
        ImplementationFixStatus::Applied | ImplementationFixStatus::Blocked => {
            anyhow::ensure!(!summary.trim().is_empty(), "fix summary cannot be blank")
        }
        _ => {}
    }
    anyhow::ensure!(
        status != ImplementationFixStatus::Applied || !addressed.is_empty(),
        "an applied fix must identify at least one addressed finding"
    );
    Ok(())
}

fn check_authorized_findings(
    addressed: &[String],
    stale: &[String],
    authorized: &[String],
) -> anyhow::Result<()> {
    for id in addressed.iter().chain(stale) {
        anyhow::ensure!(authorized.contains(id), "finding {id} is not authorized");
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImplementationFixScope {
    pub fix_id: PlanFixId,
    pub review_id: PlanReviewId,
    pub authorized_finding_ids: Vec<String>,
}

macro_rules! context_value {
    ($ty:ty, $key:literal) => {
        impl rig_core::tool::ContextValue for $ty {
            const KEY: &'static str = $key;
        }
    };
}
context_value!(
    ImplementationReviewScope,
    "zevria.implementation_review_scope"
);
context_value!(
    ValidatedImplementationReview,
    "zevria.implementation_review"
);
context_value!(ImplementationFixScope, "zevria.implementation_fix_scope");
context_value!(ValidatedImplementationFix, "zevria.implementation_fix");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImplementationFixRecord {
    pub fix_id: PlanFixId,
    pub review_id: PlanReviewId,
    pub implementation_id: PlanImplementationId,
    pub plan_session_id: String,
    pub plan_version: PlanVersion,
    pub authorized_finding_ids: Vec<String>,
    pub authorized_scope: String,
    pub status: ImplementationFixStatus,
    pub summary: String,
    pub addressed_finding_ids: Vec<String>,
    pub stale_finding_ids: Vec<String>,
    pub changed_files: Vec<String>,
    pub commands_run: Vec<ExecutedCommandEvidence>,
    pub post_fix_workspace: WorkspaceSnapshot,
    pub build_session_id: String,
    pub completed_at_unix_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingImplementationFix {
    pub fix_id: PlanFixId,
    pub review_id: PlanReviewId,
    pub build_session_id: String,
    pub started_at_unix_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanImplementationRecord {
    pub schema_version: u32,
    pub implementation_id: PlanImplementationId,
    pub plan_session_id: String,
    pub plan_version: PlanVersion,
    pub plan_title: String,
    pub plan_digest: String,
    pub build_session_id: Option<String>,
    pub status: ImplementationStatus,
    pub baseline: Option<WorkspaceSnapshot>,
    pub result: Option<ImplementationResult>,
    pub reviews: Vec<ImplementationReviewRecord>,
    pub fixes: Vec<ImplementationFixRecord>,
    #[serde(default)]
    pub pending_fixes: Vec<PendingImplementationFix>,
}

impl PlanImplementationRecord {
    pub const SCHEMA_VERSION: u32 = 1;

    pub fn approved(handoff: &PlanHandoff, approved_at_unix_ms: u64) -> Self {
        Self {
            schema_version: Self::SCHEMA_VERSION,
            implementation_id: handoff.implementation_id,
            plan_session_id: handoff.source_session_id.clone(),
            plan_version: handoff.artifact.version,
            plan_title: handoff.artifact.title.clone(),
            plan_digest: plan_markdown_digest(&handoff.artifact.markdown),
            build_session_id: None,
            status: ImplementationStatus::Approved {
                approved_at_unix_ms,
            },
            baseline: None,
            result: None,
            reviews: Vec::new(),
            fixes: Vec::new(),
            pending_fixes: Vec::new(),
        }
    }

    pub fn has_fix_for_review(&self, review_id: PlanReviewId) -> bool {
        self.fixes.iter().any(|fix| fix.review_id == review_id)
            || self
                .pending_fixes
                .iter()
                .any(|fix| fix.review_id == review_id)
    }

    pub fn has_fix_id(&self, fix_id: PlanFixId) -> bool {
        self.fixes.iter().any(|fix| fix.fix_id == fix_id)
            || self.pending_fixes.iter().any(|fix| fix.fix_id == fix_id)
    }

    pub fn matches_handoff(&self, handoff: &PlanHandoff) -> bool {
        self.implementation_id == handoff.implementation_id
            && self.plan_session_id == handoff.source_session_id
            && self.plan_version == handoff.artifact.version
            && self.plan_title == handoff.artifact.title
            && self.plan_digest == plan_markdown_digest(&handoff.artifact.markdown)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedImplementation {
    pub implementation_id: PlanImplementationId,
    pub plan_version: PlanVersion,
    pub plan_digest: String,
}

#[derive(Debug, Clone, Default)]
pub struct PlanImplementationLedger {
    pub artifacts: BTreeMap<PlanVersion, PlanArtifact>,
    pub approved: Vec<ApprovedImplementation>,
    pub reviews: Vec<ImplementationReviewRecord>,
    pub fixes: Vec<ImplementationFixRecord>,
    pub active_handoff: Option<PlanHandoff>,
    started_review_ids: BTreeSet<PlanReviewId>,
    started_fix_ids: BTreeSet<PlanFixId>,
    started_fix_reviews: BTreeSet<PlanReviewId>,
    pending_review: Option<(PlanReviewId, PlanImplementationId, PlanVersion, String)>,
    pending_fix: Option<(PlanFixId, PlanReviewId, String, Vec<String>, String)>,
}

impl PlanImplementationLedger {
    pub fn apply(&mut self, record: &PlanRecord) -> anyhow::Result<()> {
        match record {
            PlanRecord::Ready { artifact } | PlanRecord::Published { artifact, .. } => {
                self.artifacts.insert(artifact.version, artifact.clone());
            }
            PlanRecord::Resolved {
                artifact: Some(artifact),
                resolution: PlanResolution::Implemented { implementation_id },
                ..
            } => {
                anyhow::ensure!(
                    !self
                        .approved
                        .iter()
                        .any(|item| item.implementation_id == *implementation_id),
                    "duplicate Plan implementation approval"
                );
                self.artifacts.insert(artifact.version, artifact.clone());
                self.approved.push(ApprovedImplementation {
                    implementation_id: *implementation_id,
                    plan_version: artifact.version,
                    plan_digest: plan_markdown_digest(&artifact.markdown),
                });
            }
            PlanRecord::Handoff { handoff } => {
                anyhow::ensure!(
                    self.active_handoff.is_none() && handoff.is_canonical(),
                    "invalid or duplicate Plan handoff"
                );
                self.active_handoff = Some(handoff.clone());
            }
            PlanRecord::ImplementationReviewStarted {
                review_id,
                implementation_id,
                plan_version,
                build_session_id,
                ..
            } => {
                anyhow::ensure!(
                    self.approved
                        .iter()
                        .any(|item| item.implementation_id == *implementation_id
                            && item.plan_version == *plan_version),
                    "review does not reference an approved implementation"
                );
                anyhow::ensure!(
                    self.started_review_ids.insert(*review_id),
                    "duplicate implementation review ID"
                );
                self.pending_review = Some((
                    *review_id,
                    *implementation_id,
                    *plan_version,
                    build_session_id.clone(),
                ));
            }
            PlanRecord::ImplementationReviewCompleted { review } => {
                anyhow::ensure!(
                    self.pending_review.as_ref().is_some_and(
                        |(id, implementation, version, build)| *id == review.review_id
                            && *implementation == review.implementation_id
                            && *version == review.plan_version
                            && *build == review.build_session_id
                    ),
                    "review result does not match its start record"
                );
                validate_review_payload(
                    review.verdict,
                    &review.summary,
                    &review.findings,
                    &review.inspected_files,
                )?;
                self.pending_review = None;
                self.reviews.push(review.clone());
            }
            PlanRecord::ImplementationFixStarted {
                fix_id,
                review_id,
                implementation_id,
                plan_version,
                build_session_id,
                authorized_finding_ids,
                authorized_scope,
                ..
            } => {
                anyhow::ensure!(
                    self.active_handoff
                        .as_ref()
                        .is_some_and(|handoff| handoff.implementation_id == *implementation_id
                            && handoff.artifact.version == *plan_version)
                        && !build_session_id.is_empty()
                        && !authorized_finding_ids.is_empty()
                        && authorized_finding_ids
                            .iter()
                            .all(|id| !id.trim().is_empty()),
                    "fix does not reference this Build handoff and authorized findings"
                );
                anyhow::ensure!(
                    authorized_finding_ids.iter().collect::<BTreeSet<_>>().len()
                        == authorized_finding_ids.len(),
                    "duplicate authorized finding ID"
                );
                anyhow::ensure!(
                    !self.started_fix_ids.contains(fix_id) && !self.fix_was_started(*review_id),
                    "duplicate implementation fix"
                );
                self.started_fix_ids.insert(*fix_id);
                self.started_fix_reviews.insert(*review_id);
                self.pending_fix = Some((
                    *fix_id,
                    *review_id,
                    build_session_id.clone(),
                    authorized_finding_ids.clone(),
                    authorized_scope.clone(),
                ));
            }
            PlanRecord::ImplementationFixCompleted { fix } => {
                anyhow::ensure!(
                    self.pending_fix.as_ref().is_some_and(
                        |(id, review, build, findings, scope)| *id == fix.fix_id
                            && *review == fix.review_id
                            && *build == fix.build_session_id
                            && *findings == fix.authorized_finding_ids
                            && *scope == fix.authorized_scope
                    ) && self.active_handoff.as_ref().is_some_and(|handoff| handoff
                        .implementation_id
                        == fix.implementation_id
                        && handoff.artifact.version == fix.plan_version
                        && handoff.source_session_id == fix.plan_session_id),
                    "fix result does not match its start record"
                );
                validate_fix_payload(
                    fix.status,
                    &fix.summary,
                    &fix.addressed_finding_ids,
                    &fix.stale_finding_ids,
                )?;
                check_authorized_findings(
                    &fix.addressed_finding_ids,
                    &fix.stale_finding_ids,
                    &fix.authorized_finding_ids,
                )?;
                self.pending_fix = None;
                self.fixes.push(fix.clone());
            }
            _ => {}
        }
        Ok(())
    }

    pub fn fix_was_started(&self, review_id: PlanReviewId) -> bool {
        self.started_fix_reviews.contains(&review_id)
    }
}

pub fn matches_implementation_target(
    implementation_id: PlanImplementationId,
    plan_version: PlanVersion,
    build_session_id: &str,
    target: &str,
) -> bool {
    !target.is_empty()
        && (implementation_id.to_string().starts_with(target)
            || plan_version.to_string() == target
            || build_session_id.starts_with(target))
}

pub fn plan_markdown_digest(markdown: &str) -> String {
    crate::ensemble::sha256_hex(markdown.as_bytes())
}

/// Known IDs or conventional `F<number>` tokens mark a selector. Commas and
/// whitespace separate IDs; the first colon introduces a free-text constraint.
/// Prose without an ID marker constrains all findings.
pub fn parse_fix_scope(
    raw: Option<&str>,
    findings: &[ImplementationFinding],
) -> Result<(Vec<ImplementationFinding>, String), String> {
    let raw = raw.unwrap_or_default().trim();
    let (selector, constraint) = raw.split_once([':', '：']).unwrap_or((raw, ""));
    let ids = selector
        .split([',', '，'])
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>();
    let is_selector = ids.iter().any(|id| {
        findings.iter().any(|finding| finding.id == *id)
            || id.strip_prefix(['F', 'f']).is_some_and(|digits| {
                !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
            })
    });
    if !is_selector {
        // A leading colon explicitly supplies prose even if it names a finding.
        let prose = if selector.trim().is_empty() {
            constraint.trim()
        } else {
            raw
        };
        return Ok((findings.to_vec(), prose.to_owned()));
    }
    let mut seen = BTreeSet::new();
    let mut selected = Vec::new();
    for id in ids {
        let finding = findings
            .iter()
            .find(|finding| finding.id == id)
            .ok_or_else(|| {
                format!(
                    "Unknown finding ID {id:?}; available: {}. Put an optional constraint after a colon.",
                    findings
                        .iter()
                        .map(|f| f.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
        if seen.insert(id) {
            selected.push(finding.clone());
        }
    }
    Ok((selected, constraint.trim().to_owned()))
}
