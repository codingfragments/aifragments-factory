use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::gates::GateRecord;
use crate::memory::TaskMemoryEntry;
use crate::persona::ResolvedPersona;
use crate::plan::{Change, ChangeRepoPr, Plan};
use crate::workflow::{ArtifactRecord, Run, StageAttempt};
use crate::workspace::{Node, NodeProjectRoot, NodeRepoOverride, Project, Repository, Requirement};

pub const EXPORT_BUNDLE_SCHEMA_VERSION: u32 = 1;
pub const REDACTED_LOCAL_PATH_PLACEHOLDER: &str = "<REDACTED_LOCAL_PATH>";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ImportMode {
    #[default]
    Merge,
    SkipExisting,
    ReplaceProject,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ExportBundleScope {
    #[serde(default)]
    pub projects: Vec<String>,
    #[serde(default)]
    pub entities: Vec<String>,
    #[serde(default)]
    pub redacted_paths: bool,
    #[serde(default)]
    pub include_runs: bool,
    #[serde(default)]
    pub include_telemetry: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ExportTelemetryEvent {
    pub run_id: String,
    pub attempt_id: String,
    #[ts(type = "number")]
    pub source_offset: i64,
    #[ts(type = "number")]
    pub event_index: i64,
    pub event_kind: String,
    pub event_json: String,
    #[ts(type = "number")]
    pub ts_ms: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ExportBundleData {
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub repositories: Vec<Repository>,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub node_project_roots: Vec<NodeProjectRoot>,
    #[serde(default)]
    pub node_repo_overrides: Vec<NodeRepoOverride>,
    #[serde(default)]
    pub personas: Vec<ResolvedPersona>,
    #[serde(default)]
    pub requirements: Vec<Requirement>,
    #[serde(default)]
    pub runs: Vec<Run>,
    #[serde(default)]
    pub plans: Vec<Plan>,
    #[serde(default)]
    pub changes: Vec<Change>,
    #[serde(default)]
    pub change_repo_prs: Vec<ChangeRepoPr>,
    #[serde(default)]
    pub stage_attempts: Vec<StageAttempt>,
    #[serde(default)]
    pub artifacts: Vec<ArtifactRecord>,
    #[serde(default)]
    pub gates: Vec<GateRecord>,
    #[serde(default)]
    pub task_memory_entries: Vec<TaskMemoryEntry>,
    #[serde(default)]
    pub telemetry_events: Vec<ExportTelemetryEvent>,
}

/// Sanitized, secret-free portable SQLite export envelope (`factory export --format bundle`, RFC-006 §4.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ExportBundleV1 {
    pub schema_version: u32,
    #[ts(type = "number")]
    pub exported_at_ms: i64,
    pub factory_version: String,
    pub scope: ExportBundleScope,
    pub data: ExportBundleData,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ImportEntityCounts {
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ImportReport {
    pub dry_run: bool,
    pub mode: ImportMode,
    pub projects: ImportEntityCounts,
    pub repositories: ImportEntityCounts,
    pub nodes: ImportEntityCounts,
    #[serde(default)]
    pub node_project_roots: ImportEntityCounts,
    #[serde(default)]
    pub node_repo_overrides: ImportEntityCounts,
    pub personas: ImportEntityCounts,
    pub requirements: ImportEntityCounts,
    pub runs: ImportEntityCounts,
    pub plans: ImportEntityCounts,
    pub changes: ImportEntityCounts,
    #[serde(default)]
    pub change_repo_prs: ImportEntityCounts,
    pub stage_attempts: ImportEntityCounts,
    #[serde(default)]
    pub artifacts: ImportEntityCounts,
    pub gates: ImportEntityCounts,
    #[serde(default)]
    pub task_memory_entries: ImportEntityCounts,
    #[serde(default)]
    pub telemetry_events: ImportEntityCounts,
    #[serde(default)]
    pub warnings: Vec<String>,
}
