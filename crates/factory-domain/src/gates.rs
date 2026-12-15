use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GateType {
    Ask,
    Brief,
    Grill,
    StageApproval,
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
    pub description: Option<String>,
    pub recommended: bool,
    pub tradeoffs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AskQuestion {
    pub id: String,
    pub question: String,
    pub context: Option<String>,
    pub multi_select: bool,
    pub options: Vec<AskOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BriefTray {
    pub running_summary: Option<String>,
    pub key_context: Vec<String>,
    pub open_questions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BriefChunk {
    pub title: String,
    pub main_point: String,
    pub purpose: Option<String>,
    pub key_points: Vec<String>,
    pub details: Option<String>,
    pub remember: Vec<String>,
    pub questions: Vec<AskQuestion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct GrillDecision {
    pub round: u32,
    pub question: String,
    pub selected: String,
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
        tray: Option<BriefTray>,
        chunks: Vec<BriefChunk>,
        summary_questions: Vec<AskQuestion>,
    },
    Grill {
        topic: String,
        round: u32,
        question: AskQuestion,
        prior_decisions: Vec<GrillDecision>,
    },
    StageApproval {
        stage_id: String,
        artifact_ids: Vec<String>,
        memory_proposal_ids: Vec<String>,
    },
}

impl GatePayload {
    pub fn gate_type(&self) -> GateType {
        match self {
            Self::Ask { .. } => GateType::Ask,
            Self::Brief { .. } => GateType::Brief,
            Self::Grill { .. } => GateType::Grill,
            Self::StageApproval { .. } => GateType::StageApproval,
        }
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
    pub response: Option<serde_json::Value>,
    #[ts(type = "number")]
    pub created_at_ms: i64,
    #[ts(type = "number | null")]
    pub resolved_at_ms: Option<i64>,
}
