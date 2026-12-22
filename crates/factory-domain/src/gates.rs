use serde::{Deserialize, Serialize};
use thiserror::Error;
use ts_rs::TS;

use crate::ids::NodeId;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum GateValidationError {
    #[error("gate_type `{declared:?}` does not match payload type `{actual:?}`")]
    DiscriminatorMismatch {
        declared: GateType,
        actual: GateType,
    },
    #[error("ask gate must contain 1..=4 questions, got {0}")]
    InvalidAskQuestionCount(usize),
    #[error(
        "question `{question_id}` must have 2..=4 options when choices are provided, got {count}"
    )]
    InvalidOptionCount { question_id: String, count: usize },
    #[error("question `{0}` text must not be empty")]
    EmptyQuestionText(String),
    #[error("brief gate must have a non-empty title and goal")]
    EmptyBriefHeader,
    #[error("brief gate must contain 1..=10 chunks, got {0}")]
    InvalidBriefChunkCount(usize),
    #[error("grill gate must have a non-empty topic and round >= 1")]
    InvalidGrillHeader,
    #[error("stage approval gate must specify a non-empty stage_id")]
    EmptyStageId,
    #[error("human stage decision gate must specify at least one non-empty transition key")]
    EmptyTransitions,
    #[error(
        "invalid gate lifecycle state for status `{status:?}` (has_response={has_response}, has_resolved_at={has_resolved_at})"
    )]
    InvalidLifecycleState {
        status: GateStatus,
        has_response: bool,
        has_resolved_at: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GateType {
    Ask,
    Brief,
    Grill,
    StageApproval,
    /// Coordinator-only v2 pure human decision stage (`kind: human`, zero harness — RFC-004 §3.4).
    HumanStageDecision,
    /// Coordinator-only injected human decision gate when a stage's Persona is declined or lacks
    /// models on the active harness (Phase B).
    HarnessSelection,
}

impl GateType {
    /// Coordinator-only gates are NEVER written to worker `.res.json` files.
    pub fn is_coordinator_only(self) -> bool {
        matches!(
            self,
            Self::StageApproval | Self::HumanStageDecision | Self::HarnessSelection
        )
    }

    /// Worker-delivered gates (`Ask`, `Brief`, `Grill`) resume an existing running harness.
    pub fn is_worker_delivered(self) -> bool {
        !self.is_coordinator_only()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GateStatus {
    Pending,
    Resolved,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AskOption {
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub recommended: bool,
    #[serde(default)]
    pub tradeoffs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AskQuestion {
    pub id: String,
    pub question: String,
    #[serde(default)]
    pub context: Option<String>,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default)]
    pub options: Vec<AskOption>,
}

impl AskQuestion {
    fn validate(&self, require_options: bool) -> Result<(), GateValidationError> {
        if self.question.trim().is_empty() {
            return Err(GateValidationError::EmptyQuestionText(self.id.clone()));
        }
        if require_options {
            if !(2..=4).contains(&self.options.len()) {
                return Err(GateValidationError::InvalidOptionCount {
                    question_id: self.id.clone(),
                    count: self.options.len(),
                });
            }
        } else if !self.options.is_empty() && !(2..=4).contains(&self.options.len()) {
            return Err(GateValidationError::InvalidOptionCount {
                question_id: self.id.clone(),
                count: self.options.len(),
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BriefTray {
    #[serde(default)]
    pub running_summary: Option<String>,
    #[serde(default)]
    pub key_context: Vec<String>,
    #[serde(default)]
    pub open_questions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BriefChunk {
    pub title: String,
    pub main_point: String,
    #[serde(default)]
    pub purpose: Option<String>,
    #[serde(default)]
    pub key_points: Vec<String>,
    #[serde(default)]
    pub details: Option<String>,
    #[serde(default)]
    pub remember: Vec<String>,
    #[serde(default)]
    pub questions: Vec<AskQuestion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct GrillDecision {
    pub round: u32,
    pub question: String,
    pub selected: String,
}

/// Why the coordinator injected a `HarnessSelection` human gate before launching a stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum HarnessSelectionReason {
    DeclinedPersona,
    NoModelsConfigured,
    NodeUnsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum GatePayload {
    Ask {
        questions: Vec<AskQuestion>,
    },
    Brief {
        title: String,
        goal: String,
        #[serde(default)]
        tray: Option<BriefTray>,
        chunks: Vec<BriefChunk>,
        #[serde(default)]
        summary_questions: Vec<AskQuestion>,
    },
    Grill {
        topic: String,
        round: u32,
        question: AskQuestion,
        #[serde(default)]
        prior_decisions: Vec<GrillDecision>,
    },
    StageApproval {
        stage_id: String,
        #[serde(default)]
        artifact_ids: Vec<String>,
        #[serde(default)]
        memory_proposal_ids: Vec<String>,
    },
    HumanStageDecision {
        stage_id: String,
        #[serde(default)]
        stage_label: Option<String>,
        #[serde(default)]
        prompt: Option<String>,
        #[serde(default)]
        artifact_ids: Vec<String>,
        transitions: Vec<String>,
        #[serde(default)]
        allow_plan_edit: bool,
        /// Canonical indicator set whenever this gate allows editing `plan.yaml` OR any
        /// transition targets a `StageKind::ChangeLoop` stage (RFC-006 §5.2).
        #[serde(default)]
        concurrency_review_required: bool,
    },
    HarnessSelection {
        stage_id: String,
        #[serde(default)]
        stage_label: Option<String>,
        persona_id: String,
        blocked_harness_id: String,
        reason: HarnessSelectionReason,
        #[serde(default)]
        compatible_harness_ids: Vec<String>,
        node_id: NodeId,
        #[serde(default)]
        allow_apply_to_run: bool,
    },
}

impl GatePayload {
    pub fn gate_type(&self) -> GateType {
        match self {
            Self::Ask { .. } => GateType::Ask,
            Self::Brief { .. } => GateType::Brief,
            Self::Grill { .. } => GateType::Grill,
            Self::StageApproval { .. } => GateType::StageApproval,
            Self::HumanStageDecision { .. } => GateType::HumanStageDecision,
            Self::HarnessSelection { .. } => GateType::HarnessSelection,
        }
    }

    pub fn validate(&self) -> Result<(), GateValidationError> {
        match self {
            Self::Ask { questions } => {
                if !(1..=4).contains(&questions.len()) {
                    return Err(GateValidationError::InvalidAskQuestionCount(
                        questions.len(),
                    ));
                }
                for q in questions {
                    q.validate(true)?;
                }
            }
            Self::Brief {
                title,
                goal,
                chunks,
                summary_questions,
                ..
            } => {
                if title.trim().is_empty() || goal.trim().is_empty() {
                    return Err(GateValidationError::EmptyBriefHeader);
                }
                if !(1..=10).contains(&chunks.len()) {
                    return Err(GateValidationError::InvalidBriefChunkCount(chunks.len()));
                }
                for chunk in chunks {
                    for q in &chunk.questions {
                        q.validate(false)?;
                    }
                }
                for q in summary_questions {
                    q.validate(false)?;
                }
            }
            Self::Grill {
                topic,
                round,
                question,
                ..
            } => {
                if topic.trim().is_empty() || *round == 0 {
                    return Err(GateValidationError::InvalidGrillHeader);
                }
                question.validate(true)?;
            }
            Self::StageApproval { stage_id, .. } => {
                if stage_id.trim().is_empty() {
                    return Err(GateValidationError::EmptyStageId);
                }
            }
            Self::HumanStageDecision {
                stage_id,
                transitions,
                ..
            } => {
                if stage_id.trim().is_empty() {
                    return Err(GateValidationError::EmptyStageId);
                }
                if transitions.is_empty() || transitions.iter().any(|t| t.trim().is_empty()) {
                    return Err(GateValidationError::EmptyTransitions);
                }
            }
            Self::HarnessSelection {
                stage_id,
                persona_id,
                blocked_harness_id,
                ..
            } => {
                if stage_id.trim().is_empty()
                    || persona_id.trim().is_empty()
                    || blocked_harness_id.trim().is_empty()
                {
                    return Err(GateValidationError::EmptyStageId);
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct GateRecord {
    pub id: String,
    pub run_id: String,
    pub attempt_id: String,
    pub gate_type: GateType,
    pub status: GateStatus,
    pub request: GatePayload,
    #[serde(default)]
    pub response: Option<serde_json::Value>,
    #[ts(type = "number")]
    pub created_at_ms: i64,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub resolved_at_ms: Option<i64>,
}

impl GateRecord {
    pub fn validate(&self) -> Result<(), GateValidationError> {
        let actual = self.request.gate_type();
        if self.gate_type != actual {
            return Err(GateValidationError::DiscriminatorMismatch {
                declared: self.gate_type,
                actual,
            });
        }
        let has_response = self.response.is_some();
        let has_resolved_at = self.resolved_at_ms.is_some();
        let lifecycle_ok = match self.status {
            GateStatus::Pending => !has_response && !has_resolved_at,
            GateStatus::Resolved => has_response && has_resolved_at,
            GateStatus::Cancelled => !has_response && has_resolved_at,
        };
        if !lifecycle_ok {
            return Err(GateValidationError::InvalidLifecycleState {
                status: self.status,
                has_response,
                has_resolved_at,
            });
        }
        self.request.validate()
    }
}
