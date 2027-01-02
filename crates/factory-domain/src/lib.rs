pub mod api;
pub mod gates;
pub mod harness;
pub mod ids;
pub mod memory;
pub mod persona;
pub mod plan;
pub mod plugins;
pub mod portability;
pub mod workflow;
pub mod workspace;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use api::*;
pub use gates::*;
pub use harness::*;
pub use ids::*;
pub use memory::*;
pub use persona::*;
pub use plan::*;
pub use plugins::*;
pub use portability::*;
pub use workflow::*;
pub use workspace::*;

fn default_factory_harness_id() -> String {
    DEFAULT_HARNESS_ID.to_string()
}

/// Complete read snapshot served by `GET /api/state` and Static Demo Mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FactorySnapshot {
    pub demo_mode: bool,
    /// Global Factory Default Harness Profile ID (used when neither Run nor Project overrides).
    #[serde(default = "default_factory_harness_id")]
    pub default_harness_id: String,
    /// Daemon default local work_root used when neither Node nor NodeGroup overrides it (Phase D2).
    #[serde(default)]
    pub default_work_root: String,
    pub projects: Vec<Project>,
    pub repositories: Vec<Repository>,
    pub nodes: Vec<Node>,
    /// Logical worker NodeGroups with shared harness allowlists (Phase C).
    #[serde(default)]
    pub node_groups: Vec<NodeGroup>,
    pub requirements: Vec<Requirement>,
    pub runs: Vec<Run>,
    #[serde(default)]
    pub plans: Vec<Plan>,
    #[serde(default)]
    pub changes: Vec<Change>,
    #[serde(default)]
    pub change_repo_prs: Vec<ChangeRepoPr>,
    pub stage_attempts: Vec<StageAttempt>,
    pub artifacts: Vec<ArtifactRecord>,
    pub gates: Vec<GateRecord>,
    #[serde(default)]
    pub external_waits: Vec<ExternalWait>,
    /// Recent normalized external PR/sensor events observed from the deduplication ledger (Phase D2 #9).
    #[serde(default)]
    pub external_events: Vec<ExternalEventLedgerEntry>,
    pub telemetry_summaries: Vec<RunTelemetrySummary>,
    pub personas: Vec<ResolvedPersona>,
    /// Shared per-Harness-Type capability defaults (`pi`, `codex`, `claude_code`, `custom_pty`).
    #[serde(default)]
    pub harness_types: Vec<HarnessTypeConfig>,
    /// Configured target Harness Profiles (`pi-plain` built-in plus any user-managed profiles).
    #[serde(default)]
    pub harness_profiles: Vec<HarnessProfile>,
    /// Ordered declarative Persona -> Harness fallback rules evaluated before `HarnessSelection` gates (Phase C).
    #[serde(default)]
    pub harness_fallback_rules: Vec<HarnessFallbackRule>,
    pub memory_docs: Vec<MemoryDoc>,
    pub memory_proposals: Vec<MemoryProposal>,
    #[serde(default)]
    pub memory_awareness_events: Vec<MemoryAwarenessEvent>,
    pub plugins: Vec<PluginRecord>,
    /// Secret-free summaries of loaded declarative/CLI plugin profiles (Phase D6).
    #[serde(default)]
    pub plugin_profiles: Vec<PluginProfileSummary>,
    pub feedback_items: Vec<FeedbackItem>,
    /// Operator comments attached to Runs (rendered on the Run detail view and injected into
    /// later stage prompts — feedback `fb-37dc8f1d`).
    #[serde(default)]
    pub run_comments: Vec<RunComment>,
    #[serde(default)]
    pub operator_audit_log: Vec<OperatorAuditEntry>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requirement_workspace_cwd_and_deserialization_invariants() {
        let single = RequirementWorkspace::new(
            "/work/p1/req-1",
            vec![RepoWorktree {
                repo_id: "r1".into(),
                slug: "factory".into(),
                path: "/work/p1/req-1/repos/factory".into(),
                branch: "factory/req-1".into(),
                base_ref: "main".into(),
            }],
        )
        .expect("single repo workspace should succeed");
        assert_eq!(single.active_cwd, "/work/p1/req-1/repos/factory");
        assert!(!single.is_multi_repo());

        let multi = RequirementWorkspace::new(
            "/work/p2/req-2",
            vec![
                RepoWorktree {
                    repo_id: "r1".into(),
                    slug: "api".into(),
                    path: "/work/p2/req-2/repos/api".into(),
                    branch: "factory/req-2".into(),
                    base_ref: "main".into(),
                },
                RepoWorktree {
                    repo_id: "r2".into(),
                    slug: "web".into(),
                    path: "/work/p2/req-2/repos/web".into(),
                    branch: "factory/req-2".into(),
                    base_ref: "main".into(),
                },
            ],
        )
        .expect("multi repo workspace should succeed");
        assert_eq!(multi.active_cwd, "/work/p2/req-2");
        assert!(multi.is_multi_repo());

        assert_eq!(
            RequirementWorkspace::new("/work/empty", vec![]).unwrap_err(),
            WorkspaceError::EmptyRepos
        );
        assert_eq!(
            RequirementWorkspace::new(
                "/work/dup",
                vec![
                    RepoWorktree {
                        repo_id: "r1".into(),
                        slug: "api".into(),
                        path: "/work/dup/repos/api".into(),
                        branch: "factory/dup".into(),
                        base_ref: "main".into(),
                    },
                    RepoWorktree {
                        repo_id: "r2".into(),
                        slug: "api".into(),
                        path: "/work/dup/repos/api-2".into(),
                        branch: "factory/dup".into(),
                        base_ref: "main".into(),
                    },
                ],
            )
            .unwrap_err(),
            WorkspaceError::DuplicateRepoSlug("api".into())
        );
        assert_eq!(
            RequirementWorkspace::new(
                "/work/dup-id",
                vec![
                    RepoWorktree {
                        repo_id: "r1".into(),
                        slug: "api".into(),
                        path: "/work/dup-id/repos/api".into(),
                        branch: "factory/dup".into(),
                        base_ref: "main".into(),
                    },
                    RepoWorktree {
                        repo_id: "r1".into(),
                        slug: "web".into(),
                        path: "/work/dup-id/repos/web".into(),
                        branch: "factory/dup".into(),
                        base_ref: "main".into(),
                    },
                ],
            )
            .unwrap_err(),
            WorkspaceError::DuplicateRepoId("r1".into())
        );
        assert!(matches!(
            RequirementWorkspace::new(
                "/work/p2/req-2",
                vec![
                    RepoWorktree {
                        repo_id: "r1".into(),
                        slug: "api".into(),
                        path: "/work/p2/req-2/repos/api".into(),
                        branch: "factory/req-2".into(),
                        base_ref: "main".into(),
                    },
                    RepoWorktree {
                        repo_id: "r2".into(),
                        slug: "web".into(),
                        path: "/elsewhere/web".into(),
                        branch: "factory/req-2".into(),
                        base_ref: "main".into(),
                    },
                ],
            ),
            Err(WorkspaceError::WorktreeOutsideRoot { .. })
        ));

        // Deserialization must reject mismatched active_cwd, empty repos, and `..` traversal
        let bad_cwd_json = r#"{
            "root": "/work/p1/req-1",
            "repos": [{"repo_id":"r1","slug":"factory","path":"/work/p1/req-1/repos/factory","branch":"b","base_ref":"main"}],
            "active_cwd": "/unrelated/path"
        }"#;
        assert!(serde_json::from_str::<RequirementWorkspace>(bad_cwd_json).is_err());

        let empty_json = r#"{"root":"/work/p1","repos":[],"active_cwd":"/work/p1"}"#;
        assert!(serde_json::from_str::<RequirementWorkspace>(empty_json).is_err());

        let traversal_json = r#"{
            "root": "/work/run",
            "repos": [
                {"repo_id":"r1","slug":"api","path":"/work/run/repos/api","branch":"b","base_ref":"main"},
                {"repo_id":"r2","slug":"web","path":"/work/run/../outside","branch":"b","base_ref":"main"}
            ],
            "active_cwd": "/work/run"
        }"#;
        assert!(serde_json::from_str::<RequirementWorkspace>(traversal_json).is_err());

        let same_as_root = RequirementWorkspace::new(
            "/work/run",
            vec![
                RepoWorktree {
                    repo_id: "r1".into(),
                    slug: "api".into(),
                    path: "/work/run/repos/api".into(),
                    branch: "b".into(),
                    base_ref: "main".into(),
                },
                RepoWorktree {
                    repo_id: "r2".into(),
                    slug: "web".into(),
                    path: "/work/run".into(),
                    branch: "b".into(),
                    base_ref: "main".into(),
                },
            ],
        );
        assert!(matches!(
            same_as_root,
            Err(WorkspaceError::WorktreeOutsideRoot { .. })
        ));

        // Leading whitespace must NOT turn a relative path into an accepted absolute descendant
        let leading_space_json = r#"{
            "root": "/work/run",
            "repos": [
                {"repo_id":"r1","slug":"api","path":" /work/run/api","branch":"b","base_ref":"main"},
                {"repo_id":"r2","slug":"web","path":"/work/run/web","branch":"b","base_ref":"main"}
            ],
            "active_cwd": "/work/run"
        }"#;
        assert!(serde_json::from_str::<RequirementWorkspace>(leading_space_json).is_err());
    }

    #[test]
    fn mcp_allowlist_three_layer_merge_and_empty_case() {
        let empty = resolve_mcp_allowlist(
            &McpAllowlist::default(),
            &McpAllowlist::default(),
            &McpAllowlist::default(),
        );
        assert!(empty.is_empty());

        let global = McpAllowlist {
            servers: vec![
                McpServerSpec {
                    name: "shared".into(),
                    command: Some("shared-global".into()),
                    args: vec!["--g".into()],
                    url: None,
                    env_passthrough: vec![],
                },
                McpServerSpec {
                    name: "git".into(),
                    command: Some("git-mcp".into()),
                    args: vec![],
                    url: None,
                    env_passthrough: vec![],
                },
            ],
        };
        let project = McpAllowlist {
            servers: vec![McpServerSpec {
                name: "shared".into(),
                command: Some("shared-project".into()),
                args: vec!["--p".into()],
                url: None,
                env_passthrough: vec!["PROJ_TOKEN".into()],
            }],
        };
        let persona = McpAllowlist {
            servers: vec![
                McpServerSpec {
                    name: "shared".into(),
                    command: Some("shared-persona".into()),
                    args: vec!["--persona".into()],
                    url: None,
                    env_passthrough: vec!["PERSONA_TOKEN".into()],
                },
                McpServerSpec {
                    name: "arch".into(),
                    command: Some("arch-mcp".into()),
                    args: vec![],
                    url: None,
                    env_passthrough: vec![],
                },
            ],
        };

        let merged = resolve_mcp_allowlist(&global, &project, &persona);
        let names: Vec<&str> = merged.servers.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["arch", "git", "shared"]);
        let shared = merged.servers.iter().find(|s| s.name == "shared").unwrap();
        assert_eq!(shared.command.as_deref(), Some("shared-persona"));
        assert_eq!(shared.args, vec!["--persona"]);
        assert_eq!(shared.env_passthrough, vec!["PERSONA_TOKEN"]);
    }

    #[test]
    fn lf_framer_handles_empty_partials_split_crlf_and_split_utf8() {
        // Empty buffer
        let (lines, consumed) = extract_complete_lf_lines(b"");
        assert!(lines.is_empty());
        assert_eq!(consumed, 0);

        // No LF at all
        let (lines, consumed) = extract_complete_lf_lines(b"{\"partial\":1}");
        assert!(lines.is_empty());
        assert_eq!(consumed, 0);

        // CRLF + Unicode U+2028 inside JSON + trailing partial
        let raw = b"{\"a\":1}\r\n{\"b\":\"line\xe2\x80\xa8sep\"}\n{\"partial\":true";
        let (lines, consumed) = extract_complete_lf_lines(raw);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], br#"{"a":1}"#);
        assert_eq!(lines[1], "{\"b\":\"line\u{2028}sep\"}".as_bytes());
        assert_eq!(&raw[consumed..], br#"{"partial":true"#);

        // Split CRLF and split multi-byte UTF-8 across two chunks
        let full = "{\"emoji\":\"🚀\"}\r\n{\"done\":true}\n".as_bytes();
        let split_at = 11; // right inside the 4-byte UTF-8 emoji before \r\n
        let mut buf = Vec::new();
        buf.extend_from_slice(&full[..split_at]);
        let (l1, c1) = extract_complete_lf_lines(&buf);
        assert!(l1.is_empty());
        assert_eq!(c1, 0);

        // Split right between \r and \n
        let cr_end = full.iter().position(|&b| b == b'\r').unwrap() + 1;
        buf.extend_from_slice(&full[split_at..cr_end]);
        let (l2, c2) = extract_complete_lf_lines(&buf);
        assert!(l2.is_empty());
        assert_eq!(c2, 0);

        // Rest arrives
        buf.extend_from_slice(&full[cr_end..]);
        let (l3, c3) = extract_complete_lf_lines(&buf);
        assert_eq!(l3.len(), 2);
        assert_eq!(std::str::from_utf8(l3[0]).unwrap(), "{\"emoji\":\"🚀\"}");
        assert_eq!(std::str::from_utf8(l3[1]).unwrap(), "{\"done\":true}");
        assert_eq!(c3, buf.len());
    }

    #[test]
    fn arch_check_auto_backtrack_cross_product() {
        let make = |origin, severity| ArchCheckReport {
            verdict: ArchCheckVerdict::Fail,
            violations: vec![ArchViolation {
                severity,
                origin,
                rule_ref: "rule-1".into(),
                repo: "factory".into(),
                file: "src/lib.rs".into(),
                summary: "msg".into(),
                suggested_fix: "fix".into(),
            }],
        };

        // Default mode: ONLY DeclaredRule + HardBlocker triggers auto-backtrack
        assert!(
            make(
                ArchViolationOrigin::DeclaredRule,
                ArchViolationSeverity::HardBlocker
            )
            .should_auto_backtrack(false)
        );
        assert!(
            !make(
                ArchViolationOrigin::DeclaredRule,
                ArchViolationSeverity::Advisory
            )
            .should_auto_backtrack(false)
        );
        assert!(
            !make(
                ArchViolationOrigin::LlmInferred,
                ArchViolationSeverity::HardBlocker
            )
            .should_auto_backtrack(false)
        );
        assert!(
            !make(
                ArchViolationOrigin::LlmInferred,
                ArchViolationSeverity::Advisory
            )
            .should_auto_backtrack(false)
        );

        // Strict mode: any violation triggers auto-backtrack
        assert!(
            make(
                ArchViolationOrigin::LlmInferred,
                ArchViolationSeverity::Advisory
            )
            .should_auto_backtrack(true)
        );
        assert!(
            !ArchCheckReport {
                verdict: ArchCheckVerdict::Pass,
                violations: vec![],
            }
            .should_auto_backtrack(true)
        );
    }

    #[test]
    fn default_workflow_yaml_parses_into_canonical_workflow_spec() {
        let spec: WorkflowSpec =
            serde_yaml::from_str(DEFAULT_WORKFLOW_YAML).expect("parse DEFAULT_WORKFLOW_YAML");
        assert_eq!(spec.id, "default-sdlc-v1");
        assert_eq!(spec.stages.len(), 6);
        assert_eq!(spec.stages[0].id, "discover");
        assert!(spec.stages[0].checks.is_empty());
        assert_eq!(spec.stages[0].max_retries, 0);
        assert_eq!(
            spec.stages[1].gate_after.as_ref().unwrap().mode,
            GateAfterMode::Interactive
        );
        assert_eq!(spec.stages[2].max_retries, 3);
        assert_eq!(
            spec.stages[4].gate_after.as_ref().unwrap().mode,
            GateAfterMode::PrSignoff
        );
    }

    #[test]
    fn gate_validation_and_defaults_and_safe_int_bounds() {
        // Omitted trust_project_pi / strict_arch_blocking default to false (fail-closed)
        let proj: Project = serde_json::from_str(
            r#"{"id":"p1","slug":"s","name":"n","workflow_id":"w","memory_root":"/m","created_at_ms":1}"#,
        )
        .expect("project with omitted opt-in booleans");
        assert!(!proj.trust_project_pi);
        assert!(!proj.strict_arch_blocking);

        // Ask with 0 questions rejected
        assert_eq!(
            GatePayload::Ask { questions: vec![] }
                .validate()
                .unwrap_err(),
            GateValidationError::InvalidAskQuestionCount(0)
        );
        // Ask with 1 option rejected
        let bad_ask = GatePayload::Ask {
            questions: vec![AskQuestion {
                id: "q1".into(),
                question: "Pick?".into(),
                context: None,
                multi_select: false,
                options: vec![AskOption {
                    label: "Only one".into(),
                    description: None,
                    recommended: false,
                    tradeoffs: vec![],
                }],
            }],
        };
        assert!(matches!(
            bad_ask.validate(),
            Err(GateValidationError::InvalidOptionCount { count: 1, .. })
        ));

        // Discriminator mismatch rejected
        let mismatched = GateRecord {
            id: "g1".into(),
            run_id: "r1".into(),
            attempt_id: "a1".into(),
            gate_type: GateType::Brief,
            status: GateStatus::Pending,
            request: GatePayload::StageApproval {
                stage_id: "review".into(),
                artifact_ids: vec![],
                memory_proposal_ids: vec![],
            },
            response: None,
            created_at_ms: 1,
            resolved_at_ms: None,
        };
        assert!(matches!(
            mismatched.validate(),
            Err(GateValidationError::DiscriminatorMismatch { .. })
        ));

        // Incomplete Resolved gate (missing response / resolved_at_ms) rejected
        let incomplete_resolved = GateRecord {
            id: "g2".into(),
            run_id: "r1".into(),
            attempt_id: "a1".into(),
            gate_type: GateType::StageApproval,
            status: GateStatus::Resolved,
            request: GatePayload::StageApproval {
                stage_id: "review".into(),
                artifact_ids: vec![],
                memory_proposal_ids: vec![],
            },
            response: None,
            created_at_ms: 1,
            resolved_at_ms: None,
        };
        assert!(matches!(
            incomplete_resolved.validate(),
            Err(GateValidationError::InvalidLifecycleState {
                status: GateStatus::Resolved,
                ..
            })
        ));

        // Command envelope JS-safe integer bounds
        let ok_cmd = HarnessCommandEnvelope {
            seq: MAX_SAFE_JS_INT,
            cmd_id: "c1".into(),
            ts_ms: Some(1_700_000_000_000),
            command: HarnessCommand::Shutdown,
        };
        assert!(ok_cmd.has_valid_seq());
        let bad_cmd = HarnessCommandEnvelope {
            seq: MAX_SAFE_JS_INT + 1,
            cmd_id: "c2".into(),
            ts_ms: None,
            command: HarnessCommand::Shutdown,
        };
        assert!(!bad_cmd.has_valid_seq());
        let json = serde_json::to_value(&ok_cmd).expect("serialize flattened command");
        assert_eq!(json["type"], "shutdown");
        assert_eq!(json["seq"], MAX_SAFE_JS_INT);
    }

    /// Exports all `ts-rs` TypeScript bindings into `web/src/lib/generated/` and writes a clean `index.ts` barrel.
    #[test]
    fn export_ts_bindings_to_web() {
        let out_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../web/src/lib/generated");
        std::fs::create_dir_all(&out_dir).expect("create generated TS dir");

        FactorySnapshot::export_all_to(&out_dir).expect("export FactorySnapshot bindings");
        HarnessEvent::export_all_to(&out_dir).expect("export HarnessEvent bindings");
        HarnessCommandEnvelope::export_all_to(&out_dir)
            .expect("export HarnessCommandEnvelope bindings");
        StageLaunchConfig::export_all_to(&out_dir).expect("export StageLaunchConfig bindings");
        SpawnSpec::export_all_to(&out_dir).expect("export SpawnSpec bindings");
        MuxClientInfo::export_all_to(&out_dir).expect("export MuxClientInfo bindings");
        FocusOutcome::export_all_to(&out_dir).expect("export FocusOutcome bindings");
        WorkflowSpec::export_all_to(&out_dir).expect("export WorkflowSpec bindings");
        ArchCheckReport::export_all_to(&out_dir).expect("export ArchCheckReport bindings");
        HarnessTier::export_all_to(&out_dir).expect("export HarnessTier bindings");
        CaptureFormat::export_all_to(&out_dir).expect("export CaptureFormat bindings");
        DaemonSseEvent::export_all_to(&out_dir).expect("export DaemonSseEvent bindings");
        HealthResponse::export_all_to(&out_dir).expect("export HealthResponse bindings");
        LaunchStageRequest::export_all_to(&out_dir).expect("export LaunchStageRequest bindings");
        LaunchStageResponse::export_all_to(&out_dir).expect("export LaunchStageResponse bindings");
        SteerStageRequest::export_all_to(&out_dir).expect("export SteerStageRequest bindings");
        HandbackRequest::export_all_to(&out_dir).expect("export HandbackRequest bindings");
        FocusRexRequest::export_all_to(&out_dir).expect("export FocusRexRequest bindings");
        CommandAck::export_all_to(&out_dir).expect("export CommandAck bindings");
        ResolveGateRequest::export_all_to(&out_dir).expect("export ResolveGateRequest bindings");
        ResolveGateResponse::export_all_to(&out_dir).expect("export ResolveGateResponse bindings");
        CreateFeedbackRequest::export_all_to(&out_dir)
            .expect("export CreateFeedbackRequest bindings");
        UpdateFeedbackStatusRequest::export_all_to(&out_dir)
            .expect("export UpdateFeedbackStatusRequest bindings");
        UpdateFeedbackStatusResponse::export_all_to(&out_dir)
            .expect("export UpdateFeedbackStatusResponse bindings");
        CreateProjectRequest::export_all_to(&out_dir).expect("export CreateProjectRequest");
        CreateProjectResponse::export_all_to(&out_dir).expect("export CreateProjectResponse");
        StartRequirementRequest::export_all_to(&out_dir).expect("export StartRequirementRequest");
        StartRequirementResponse::export_all_to(&out_dir).expect("export StartRequirementResponse");
        CreateRequirementRequest::export_all_to(&out_dir).expect("export CreateRequirementRequest");
        CreateRequirementResponse::export_all_to(&out_dir)
            .expect("export CreateRequirementResponse");
        ImportRequirementsRequest::export_all_to(&out_dir)
            .expect("export ImportRequirementsRequest");
        ImportRequirementsResponse::export_all_to(&out_dir)
            .expect("export ImportRequirementsResponse");
        ListRequirementsResponse::export_all_to(&out_dir).expect("export ListRequirementsResponse");
        PatchRequirementRequest::export_all_to(&out_dir).expect("export PatchRequirementRequest");
        StartQueuedRequirementRequest::export_all_to(&out_dir)
            .expect("export StartQueuedRequirementRequest");
        PromoteFeedbackRequest::export_all_to(&out_dir).expect("export PromoteFeedbackRequest");
        PromoteFeedbackResponse::export_all_to(&out_dir).expect("export PromoteFeedbackResponse");
        ExternalRequirementRef::export_all_to(&out_dir).expect("export ExternalRequirementRef");
        RequirementWorkKind::export_all_to(&out_dir).expect("export RequirementWorkKind");
        RequirementPriority::export_all_to(&out_dir).expect("export RequirementPriority");
        NodeProjectRoot::export_all_to(&out_dir).expect("export NodeProjectRoot");
        NodeRepoOverride::export_all_to(&out_dir).expect("export NodeRepoOverride");
        ExportBundleV1::export_all_to(&out_dir).expect("export ExportBundleV1");
        ImportReport::export_all_to(&out_dir).expect("export ImportReport");
        ConcurrencyPolicy::export_all_to(&out_dir).expect("export ConcurrencyPolicy");
        PlanConcurrencyReport::export_all_to(&out_dir).expect("export PlanConcurrencyReport");
        ArtifactContentResponse::export_all_to(&out_dir).expect("export ArtifactContentResponse");
        MemoryProposalDecisionResponse::export_all_to(&out_dir)
            .expect("export MemoryProposalDecisionResponse");
        MemorySearchQuery::export_all_to(&out_dir).expect("export MemorySearchQuery");
        MemorySearchResponse::export_all_to(&out_dir).expect("export MemorySearchResponse");
        PersonaActionResponse::export_all_to(&out_dir).expect("export PersonaActionResponse");
        DeletePersonaResponse::export_all_to(&out_dir).expect("export DeletePersonaResponse");
        ProjectTrackerLink::export_all_to(&out_dir).expect("export ProjectTrackerLink");
        TrackerDiscoverRequest::export_all_to(&out_dir).expect("export TrackerDiscoverRequest");
        TrackerFilterFieldKind::export_all_to(&out_dir).expect("export TrackerFilterFieldKind");
        TrackerFilterOption::export_all_to(&out_dir).expect("export TrackerFilterOption");
        TrackerFilterFieldSpec::export_all_to(&out_dir).expect("export TrackerFilterFieldSpec");
        TrackerDiscoverResponse::export_all_to(&out_dir).expect("export TrackerDiscoverResponse");
        PreviewProjectTrackerRequest::export_all_to(&out_dir)
            .expect("export PreviewProjectTrackerRequest");
        SyncTrackerRequest::export_all_to(&out_dir).expect("export SyncTrackerRequest");
        SyncTrackerResponse::export_all_to(&out_dir).expect("export SyncTrackerResponse");
        CommentTrackerPrLinkRequest::export_all_to(&out_dir)
            .expect("export CommentTrackerPrLinkRequest");
        CommentTrackerPrLinkResponse::export_all_to(&out_dir)
            .expect("export CommentTrackerPrLinkResponse");
        HarnessTestStatus::export_all_to(&out_dir).expect("export HarnessTestStatus");
        HarnessSelectionReason::export_all_to(&out_dir).expect("export HarnessSelectionReason");
        HarnessTestSession::export_all_to(&out_dir).expect("export HarnessTestSession");
        StartHarnessTestRequest::export_all_to(&out_dir).expect("export StartHarnessTestRequest");
        StartHarnessTestResponse::export_all_to(&out_dir).expect("export StartHarnessTestResponse");
        ListHarnessTestsResponse::export_all_to(&out_dir).expect("export ListHarnessTestsResponse");
        StopHarnessTestResponse::export_all_to(&out_dir).expect("export StopHarnessTestResponse");
        FactorySettings::export_all_to(&out_dir).expect("export FactorySettings");
        UpdateDefaultHarnessRequest::export_all_to(&out_dir)
            .expect("export UpdateDefaultHarnessRequest");
        UpdateDefaultHarnessResponse::export_all_to(&out_dir)
            .expect("export UpdateDefaultHarnessResponse");
        NodeGroup::export_all_to(&out_dir).expect("export NodeGroup");
        NodeGroupActionResponse::export_all_to(&out_dir).expect("export NodeGroupActionResponse");
        DeleteNodeGroupResponse::export_all_to(&out_dir).expect("export DeleteNodeGroupResponse");
        HarnessFallbackRule::export_all_to(&out_dir).expect("export HarnessFallbackRule");
        HarnessFallbackRuleActionResponse::export_all_to(&out_dir)
            .expect("export HarnessFallbackRuleActionResponse");
        DeleteHarnessFallbackRuleResponse::export_all_to(&out_dir)
            .expect("export DeleteHarnessFallbackRuleResponse");
        MemoryInjectedSkill::export_all_to(&out_dir).expect("export MemoryInjectedSkill");
        UpdateProjectRequest::export_all_to(&out_dir).expect("export UpdateProjectRequest");
        UpdateProjectResponse::export_all_to(&out_dir).expect("export UpdateProjectResponse");
        UpdateRepositorySettingsRequest::export_all_to(&out_dir)
            .expect("export UpdateRepositorySettingsRequest");
        UpdateRepositorySettingsResponse::export_all_to(&out_dir)
            .expect("export UpdateRepositorySettingsResponse");
        RunDiagnosticsResponse::export_all_to(&out_dir).unwrap();
        NodeHealthEntry::export_all_to(&out_dir).unwrap();
        UnblockRunRequest::export_all_to(&out_dir).unwrap();
        UnblockRunResponse::export_all_to(&out_dir).unwrap();
        InterveneAction::export_all_to(&out_dir).expect("export InterveneAction");
        InterveneRunRequest::export_all_to(&out_dir).expect("export InterveneRunRequest");
        InterveneRunResponse::export_all_to(&out_dir).expect("export InterveneRunResponse");
        SessionEntryKind::export_all_to(&out_dir).expect("export SessionEntryKind");
        SessionTranscriptEntry::export_all_to(&out_dir).expect("export SessionTranscriptEntry");
        StageSessionTranscriptResponse::export_all_to(&out_dir)
            .expect("export StageSessionTranscriptResponse");
        StageTerminalResponse::export_all_to(&out_dir).expect("export StageTerminalResponse");
        ArchiveRunRequest::export_all_to(&out_dir).expect("export ArchiveRunRequest");
        ArchiveRunResponse::export_all_to(&out_dir).expect("export ArchiveRunResponse");
        UnarchiveRequirementResponse::export_all_to(&out_dir)
            .expect("export UnarchiveRequirementResponse");
        DeleteProjectResponse::export_all_to(&out_dir).expect("export DeleteProjectResponse");
        DeleteRunResponse::export_all_to(&out_dir).expect("export DeleteRunResponse");
        StageSendInputRequest::export_all_to(&out_dir).expect("export StageSendInputRequest");
        StageSendInputResponse::export_all_to(&out_dir).expect("export StageSendInputResponse");
        RepoApprovalPolicy::export_all_to(&out_dir).expect("export RepoApprovalPolicy");
        PrChecksSummary::export_all_to(&out_dir).expect("export PrChecksSummary");
        ExternalEvent::export_all_to(&out_dir).expect("export ExternalEvent");
        PrReviewStatus::export_all_to(&out_dir).expect("export PrReviewStatus");
        PrRegistryEntry::export_all_to(&out_dir).expect("export PrRegistryEntry");
        ListPrsResponse::export_all_to(&out_dir).expect("export ListPrsResponse");
        PollPrRequest::export_all_to(&out_dir).expect("export PollPrRequest");
        PollPrResponse::export_all_to(&out_dir).expect("export PollPrResponse");
        MergePrRequest::export_all_to(&out_dir).expect("export MergePrRequest");
        MergePrResponse::export_all_to(&out_dir).expect("export MergePrResponse");
        RepositoryDeliveryMode::export_all_to(&out_dir).expect("export RepositoryDeliveryMode");
        DeliveryMode::export_all_to(&out_dir).expect("export DeliveryMode");
        WorkflowParamType::export_all_to(&out_dir).expect("export WorkflowParamType");
        WorkflowParamValue::export_all_to(&out_dir).expect("export WorkflowParamValue");
        WorkflowParamSpec::export_all_to(&out_dir).expect("export WorkflowParamSpec");
        WorkflowPresetSpec::export_all_to(&out_dir).expect("export WorkflowPresetSpec");
        EffectiveRepoDeliveryInfo::export_all_to(&out_dir)
            .expect("export EffectiveRepoDeliveryInfo");
        ResolveEffectiveDeliveryResponse::export_all_to(&out_dir)
            .expect("export ResolveEffectiveDeliveryResponse");
        PromoteRunToStackedResponse::export_all_to(&out_dir)
            .expect("export PromoteRunToStackedResponse");
        UpdateRunAutoMergeRequest::export_all_to(&out_dir)
            .expect("export UpdateRunAutoMergeRequest");
        UpdateRunAutoMergeResponse::export_all_to(&out_dir)
            .expect("export UpdateRunAutoMergeResponse");
        NodePathSource::export_all_to(&out_dir).expect("export NodePathSource");
        EffectiveNodePaths::export_all_to(&out_dir).expect("export EffectiveNodePaths");
        UpdateNodePathsRequest::export_all_to(&out_dir).expect("export UpdateNodePathsRequest");
        UpdateNodePathsResponse::export_all_to(&out_dir).expect("export UpdateNodePathsResponse");
        HidePrRequest::export_all_to(&out_dir).expect("export HidePrRequest");
        HidePrResponse::export_all_to(&out_dir).expect("export HidePrResponse");
        ProjectReadmeEntry::export_all_to(&out_dir).expect("export ProjectReadmeEntry");
        ProjectReadmeResponse::export_all_to(&out_dir).expect("export ProjectReadmeResponse");
        TestThisRequest::export_all_to(&out_dir).expect("export TestThisRequest");
        TestThisWorktreeEntry::export_all_to(&out_dir).expect("export TestThisWorktreeEntry");
        TestThisResponse::export_all_to(&out_dir).expect("export TestThisResponse");
        PluginKind::export_all_to(&out_dir).expect("export PluginKind");
        PluginProfileSource::export_all_to(&out_dir).expect("export PluginProfileSource");
        PluginEnvValueKind::export_all_to(&out_dir).expect("export PluginEnvValueKind");
        RedactedPluginEnvEntry::export_all_to(&out_dir).expect("export RedactedPluginEnvEntry");
        PluginProfileSummary::export_all_to(&out_dir).expect("export PluginProfileSummary");
        PluginEnvEntryPatch::export_all_to(&out_dir).expect("export PluginEnvEntryPatch");
        UpsertPluginProfileRequest::export_all_to(&out_dir)
            .expect("export UpsertPluginProfileRequest");
        PluginProfileActionResponse::export_all_to(&out_dir)
            .expect("export PluginProfileActionResponse");
        DeletePluginProfileResponse::export_all_to(&out_dir)
            .expect("export DeletePluginProfileResponse");
        PluginHealthTestResponse::export_all_to(&out_dir).expect("export PluginHealthTestResponse");
        RemoteRepoCandidate::export_all_to(&out_dir).expect("export RemoteRepoCandidate");
        PluginReposListResponse::export_all_to(&out_dir).expect("export PluginReposListResponse");
        UpsertMemoryDocRequest::export_all_to(&out_dir).expect("export UpsertMemoryDocRequest");
        MemoryDocActionResponse::export_all_to(&out_dir).expect("export MemoryDocActionResponse");
        DeleteMemoryDocResponse::export_all_to(&out_dir).expect("export DeleteMemoryDocResponse");

        ApplyMemoryToProjectsRequest::export_all_to(&out_dir).expect("export memory apply request");
        ApplyMemoryToProjectsResponse::export_all_to(&out_dir)
            .expect("export memory apply response");
        let mut stems = vec![
            "ApplyMemoryToProjectsRequest",
            "ApplyMemoryToProjectsResponse",
            "ApplyMemoryProjectOutcome",
            "MemoryApplySource",
            "MemoryApplyMode",
            "MemoryApplyConflictPolicy",
            "MemoryLinkChange",
            "ArchCheckReport",
            "ArchCheckVerdict",
            "ArchViolation",
            "ArchViolationOrigin",
            "ArchViolationSeverity",
            "ArtifactContentResponse",
            "ArchiveRunRequest",
            "ArchiveRunResponse",
            "UnarchiveRequirementResponse",
            "ArtifactRecord",
            "AskOption",
            "AskQuestion",
            "BriefChunk",
            "BriefTray",
            "CaptureFormat",
            "CommandAck",
            "CloseRunRequest",
            "CloseRunResponse",
            "CopyHostCatalogResponse",
            "CreateRunCommentRequest",
            "CreateFeedbackRequest",
            "DeleteHarnessProfileResponse",
            "DeletePluginProfileResponse",
            "DeleteProjectResponse",
            "DeleteRunResponse",
            "CreateProjectRequest",
            "BranchStrategy",
            "Change",
            "ChangeExecutionMode",
            "ChangePrState",
            "ChangeRepoPr",
            "ChangeStatus",
            "ConcurrencyFindingKind",
            "ConcurrencyFindingSeverity",
            "ConcurrencyPolicy",
            "ConflictPolicyConfig",
            "ConflictPolicyMode",
            "CreateProjectRequest",
            "CreateProjectResponse",
            "CreateRepositoryInput",
            "CreateRequirementRequest",
            "CreateRequirementResponse",
            "DaemonSseEvent",
            "DeletePersonaResponse",
            "DeliveryConfig",
            "ExportBundleData",
            "ExportBundleScope",
            "ExportBundleV1",
            "ExportTelemetryEvent",
            "ExternalEvent",
            "ExternalEventLedgerEntry",
            "ExternalRequirementRef",
            "ExternalWait",
            "ExternalWaitStatus",
            "FactorySnapshot",
            "FeedbackItem",
            "FeedbackKind",
            "FeedbackStatus",
            "FocusOutcome",
            "FocusRexRequest",
            "GateAfterMode",
            "GateAfterSpec",
            "GatePayload",
            "GateRecord",
            "GateStatus",
            "GateType",
            "GrillDecision",
            "HandbackRequest",
            "HarnessAgentDirMode",
            "HarnessCatalogRefreshSpec",
            "HarnessCatalogSnapshot",
            "HarnessCommand",
            "HarnessCommandEnvelope",
            "HarnessEvent",
            "HarnessKind",
            "HarnessModelInfo",
            "HarnessModelSource",
            "HarnessProfile",
            "HarnessProfileActionResponse",
            "HarnessTier",
            "HarnessTypeActionResponse",
            "HarnessTypeConfig",
            "HealthResponse",
            "ImportEntityCounts",
            "ImportHarnessProfileRequest",
            "ImportMode",
            "ImportReport",
            "ImportRequirementsRequest",
            "ImportRequirementsResponse",
            "LaunchStageRequest",
            "LaunchStageResponse",
            "ListRequirementsResponse",
            "ListRunCommentsResponse",
            "McpAllowlist",
            "McpServerSpec",
            "MemoryAwarenessActionResponse",
            "MemoryAwarenessEvent",
            "MemoryAwarenessStatus",
            "MemoryDefaultsConfig",
            "DeleteMemoryDocResponse",
            "MemoryDoc",
            "MemoryDocActionResponse",
            "MemoryGovernancePolicy",
            "MemoryLayer",
            "MemoryProposal",
            "MemoryProposalDecisionResponse",
            "MemoryProposalStatus",
            "MemorySearchQuery",
            "MemorySearchResponse",
            "MemorySourceKind",
            "MergeMode",
            "ModelSpec",
            "ModelSwitchKind",
            "MuxClientInfo",
            "MuxHandle",
            "MuxKind",
            "Node",
            "NodeHealth",
            "NodeId",
            "NodeProjectRoot",
            "NodeRepoOverride",
            "NodeStatus",
            "Plan",
            "PlanConcurrencyFinding",
            "PlanConcurrencyReport",
            "PlanInvalidationPolicy",
            "PlanStatus",
            "PluginEnvEntryPatch",
            "PluginEnvValueKind",
            "PluginHealthTestResponse",
            "PluginKind",
            "PluginProfileActionResponse",
            "PluginProfileSource",
            "PluginProfileSummary",
            "PluginRecord",
            "PluginReposListResponse",
            "PluginStatus",
            "RedactedPluginEnvEntry",
            "RemoteRepoCandidate",
            "UpsertMemoryDocRequest",
            "UpsertPluginProfileRequest",
            "PrSetEntry",
            "PrState",
            "Project",
            "RebaseOnMainConfig",
            "RepoWorktree",
            "RefreshHarnessCatalogRequest",
            "RefreshHarnessCatalogResponse",
            "Repository",
            "Requirement",
            "RequirementStatus",
            "RequirementWorkspace",
            "ResolveGateRequest",
            "ResolveGateResponse",
            "ResolvedPersona",
            "RestackState",
            "PrMergeableState",
            "RestackTiming",
            "Run",
            "RunComment",
            "RunStatus",
            "RunTelemetrySummary",
            "SemanticBoardColumn",
            "SensorConfig",
            "SpawnSpec",
            "StackedDeliveryConfig",
            "StageAttempt",
            "StageAttemptStatus",
            "StageKind",
            "StageLaunchConfig",
            "StageMemoryConfig",
            "StageMemoryReadRule",
            "StageVerdict",
            "StartRequirementRequest",
            "StartRequirementResponse",
            "SteerMode",
            "SteerStageRequest",
            "TaskMemoryConfig",
            "TaskMemoryEntry",
            "TaskMemoryFileDecl",
            "TaskMemoryScopeKind",
            "ThinkingLevel",
            "TransportKind",
            "UpdateFeedbackStatusRequest",
            "UpdateFeedbackStatusResponse",
            "UpdateNodeHarnessesRequest",
            "UpdateNodeHarnessesResponse",
            "UpdateProjectHarnessRequest",
            "UpdateProjectHarnessResponse",
            "HarnessTestStatus",
            "HarnessSelectionReason",
            "HarnessTestSession",
            "StartHarnessTestRequest",
            "StartHarnessTestResponse",
            "ListHarnessTestsResponse",
            "StopHarnessTestResponse",
            "FactorySettings",
            "UpdateDefaultHarnessRequest",
            "UpdateDefaultHarnessResponse",
            "NodeGroup",
            "NodeGroupActionResponse",
            "DeleteNodeGroupResponse",
            "HarnessFallbackRule",
            "HarnessFallbackRuleActionResponse",
            "DeleteHarnessFallbackRuleResponse",
            "MemoryInjectedSkill",
            "UpdateProjectRequest",
            "UpdateProjectResponse",
            "UpdateRepositorySettingsRequest",
            "UpdateRepositorySettingsResponse",
            "OperatorAuditEntry",
            "PendingPrFeedbackReply",
            "RunDiagnosticsResponse",
            "NodeHealthEntry",
            "UnblockAction",
            "UnblockRunRequest",
            "UnblockRunResponse",
            "InterveneAction",
            "InterveneRunRequest",
            "InterveneRunResponse",
            "SessionEntryKind",
            "SessionTranscriptEntry",
            "StageSessionTranscriptResponse",
            "StageTerminalResponse",
            "StageSendInputRequest",
            "StageSendInputResponse",
            "RepoApprovalPolicy",
            "PrChecksSummary",
            "PrReviewStatus",
            "PrRegistryEntry",
            "ListPrsResponse",
            "PollPrRequest",
            "PollPrResponse",
            "MergePrRequest",
            "MergePrResponse",
            "RepositoryDeliveryMode",
            "DeliveryMode",
            "WorkflowParamType",
            "WorkflowParamValue",
            "WorkflowParamSpec",
            "WorkflowPresetSpec",
            "EffectiveRepoDeliveryInfo",
            "ResolveEffectiveDeliveryResponse",
            "PromoteRunToStackedResponse",
            "UpdateRunAutoMergeRequest",
            "UpdateRunAutoMergeResponse",
            "WorkflowCatalogResponse",
            "PatchRequirementRequest",
            "PersonaActionResponse",
            "PromoteFeedbackRequest",
            "PromoteFeedbackResponse",
            "RequirementPriority",
            "RequirementWorkKind",
            "StartQueuedRequirementRequest",
            "ProjectTrackerLink",
            "TrackerDiscoverRequest",
            "TrackerFilterFieldKind",
            "TrackerFilterOption",
            "TrackerFilterFieldSpec",
            "TrackerDiscoverResponse",
            "PreviewProjectTrackerRequest",
            "SyncTrackerRequest",
            "SyncTrackerResponse",
            "CommentTrackerPrLinkRequest",
            "CommentTrackerPrLinkResponse",
            "WorkflowSpec",
            "WorkflowSpecV2",
            "WorkflowStageSpec",
            "WorkflowStageSpecV2",
            "NodePathSource",
            "EffectiveNodePaths",
            "UpdateNodePathsRequest",
            "UpdateNodePathsResponse",
            "HidePrRequest",
            "HidePrResponse",
            "ProjectReadmeEntry",
            "ProjectReadmeResponse",
            "TestThisRequest",
            "TestThisWorktreeEntry",
            "TestThisResponse",
            "serde_json/JsonValue",
        ];
        stems.sort();

        for stem in &stems {
            let expected = out_dir.join(format!("{stem}.ts"));
            assert!(
                expected.exists(),
                "expected generated TypeScript binding at {}",
                expected.display()
            );
        }

        let mut barrel =
            String::from("// Auto-generated by `factory-domain` (`ts-rs`). Do not hand-edit.\n\n");
        for stem in &stems {
            barrel.push_str(&format!("export type * from './{stem}';\n"));
        }
        std::fs::write(out_dir.join("index.ts"), barrel).expect("write generated index.ts");
    }

    #[test]
    fn rfc004_domain_invariants_memory_alias_gates_merge_eligibility_and_events() {
        let legacy: MemoryLayer = serde_json::from_str("\"run\"").unwrap();
        assert_eq!(legacy, MemoryLayer::Task);
        assert_eq!(serde_json::to_string(&legacy).unwrap(), "\"task\"");
        assert!(!MemoryLayer::Task.is_durable());
        let template = MemoryLayer::ProjectTemplate;
        assert!(template.is_durable());
        assert_eq!(serde_json::to_value(template).unwrap(), "project_template");
        assert_eq!(
            template.default_governance(),
            MemoryGovernancePolicy::ApprovalGate
        );
        assert!(MemoryLayer::WorkflowType.is_durable());
        assert!(MemoryLayer::Persona.is_durable());

        assert!(GateType::StageApproval.is_coordinator_only());
        assert!(GateType::HumanStageDecision.is_coordinator_only());
        assert!(GateType::Ask.is_worker_delivered());
        assert!(GateType::Brief.is_worker_delivered());
        assert!(GateType::Grill.is_worker_delivered());

        let bad_gate = GatePayload::HumanStageDecision {
            stage_id: "plan_signoff".into(),
            stage_label: None,
            prompt: None,
            artifact_ids: vec![],
            transitions: vec![],
            allow_plan_edit: false,
            concurrency_review_required: false,
        };
        assert_eq!(
            bad_gate.validate(),
            Err(GateValidationError::EmptyTransitions)
        );

        let mut pr = ChangeRepoPr {
            id: "crp-1".into(),
            run_id: "run-1".into(),
            plan_id: "plan-1".into(),
            change_id: "ch-2".into(),
            repo_id: "repo-api".into(),
            repo_slug: "api".into(),
            branch: "feat/ch-2".into(),
            base_branch: "feat/ch-1".into(),
            merge_order: 1,
            pr_number: Some(42),
            pr_url: None,
            expected_head_sha: Some("aaa111".into()),
            remote_head_sha: Some("aaa111".into()),
            pre_push_remote_sha: None,
            pending_push_head_sha: None,
            parent_change_id: Some("ch-1".into()),
            branch_point_sha: Some("000parent".into()),
            restack_state: RestackState::Idle,
            merge_commit_sha: None,
            state: ChangePrState::Approved,
            cursor_json: "{}".into(),
            hidden_at_ms: None,
            updated_at_ms: 1,
            pr_title: None,
            checks_summary: None,
            mergeable_state: None,
            last_polled_at_ms: None,
            last_poll_error: None,
            delivery_mode: Default::default(),
        };
        // Non-final base / unmerged parent / non-idle / missing approval / ChecksFailed MUST fail!
        assert!(!pr.is_merge_eligible(
            Some(ChangePrState::Open),
            "main",
            "feat/ch-1",
            "aaa111",
            true
        ));
        assert!(!pr.is_final_external_merge(
            Some(ChangePrState::Open),
            "main",
            "feat/ch-1",
            "aaa111",
            true
        ));
        assert!(!pr.is_final_external_merge(
            Some(ChangePrState::Open),
            "main",
            "main",
            "aaa111",
            true
        ));
        pr.restack_state = RestackState::Pending;
        assert!(!pr.is_merge_eligible(Some(ChangePrState::Merged), "main", "main", "aaa111", true));
        let mut parentless = pr.clone();
        parentless.parent_change_id = None;
        assert!(!parentless.is_merge_eligible(None, "main", "main", "aaa111", true));

        pr.restack_state = RestackState::Idle;
        pr.state = ChangePrState::ChecksFailed;
        assert!(
            !pr.is_merge_eligible(Some(ChangePrState::Merged), "main", "main", "aaa111", true),
            "ChecksFailed PR MUST NOT be merge-eligible"
        );
        assert!(
            !pr.is_final_external_merge(
                Some(ChangePrState::Merged),
                "main",
                "main",
                "aaa111",
                true
            ),
            "ChecksFailed PR MUST NOT satisfy external merge eligibility"
        );
        pr.state = ChangePrState::Approved;
        assert!(
            !pr.is_merge_eligible(Some(ChangePrState::Merged), "main", "main", "aaa111", false),
            "unverified checks/approval on final head+base MUST NOT be merge-eligible"
        );
        assert!(
            !pr.is_final_external_merge(
                Some(ChangePrState::Merged),
                "main",
                "main",
                "aaa111",
                false
            ),
            "unverified checks/approval MUST NOT satisfy external merge eligibility"
        );
        let mut no_expected = pr.clone();
        no_expected.expected_head_sha = None;
        assert!(
            !no_expected.is_final_external_merge(
                Some(ChangePrState::Merged),
                "main",
                "main",
                "aaa111",
                true
            ),
            "absent expected_head_sha MUST NOT satisfy external merge eligibility"
        );
        assert!(pr.is_merge_eligible(Some(ChangePrState::Merged), "main", "main", "aaa111", true));
        assert!(!pr.is_merge_eligible(
            Some(ChangePrState::Merged),
            "main",
            "main",
            "stale999",
            true
        ));
        pr.mergeable_state = Some(PrMergeableState::Conflicting);
        assert!(!pr.is_merge_eligible(Some(ChangePrState::Merged), "main", "main", "aaa111", true));
        assert!(pr.is_final_external_merge(
            Some(ChangePrState::Merged),
            "main",
            "main",
            "aaa111",
            true
        ));
        assert!(!pr.is_final_external_merge(
            Some(ChangePrState::Merged),
            "main",
            "main",
            "wrong-head",
            true
        ));

        let closed = ExternalEvent::PrClosedWithoutMerge {
            change_id: "c1".into(),
            repo_id: "r1".into(),
            pr_number: 7,
            external_event_id: "ev-1".into(),
            ts_ms: 1,
        };
        let approved = ExternalEvent::PrApprovedAndGreen {
            change_id: "c1".into(),
            repo_id: "r1".into(),
            pr_number: 7,
            external_event_id: "ev-2".into(),
            head_sha: "abc".into(),
            base_branch: "main".into(),
            ts_ms: 2,
        };
        assert_eq!(closed.transition_key(), "closed_without_merge");
        assert_eq!(approved.transition_key(), "approved_and_green");
        let mut payload = serde_json::to_value(&approved).unwrap();
        payload["type"] = "pr_merge_conflict".into();
        let conflict: ExternalEvent = serde_json::from_value(payload).unwrap();
        assert_eq!(conflict.transition_key(), "restack_conflict");
        assert_eq!(conflict.head_sha(), Some("abc"));
        assert!(closed.poll_precedence() < conflict.poll_precedence());
        assert!(conflict.poll_precedence() < approved.poll_precedence());

        assert_eq!(
            HarnessEvent::resolve_stage_transition(StageVerdict::Pass, Some("re_discover")),
            Ok("re_discover".into())
        );
        assert_eq!(
            HarnessEvent::resolve_stage_transition(StageVerdict::BacktrackPlan, None),
            Ok("backtrack_plan".into())
        );
        assert!(
            HarnessEvent::resolve_stage_transition(StageVerdict::Pass, Some("   ")).is_err(),
            "explicit blank transition key MUST be rejected"
        );

        // P1 #3: Deserialize the COMPLETE RFC-004 reference `feature-sdlc-v2` playbook (incl. `scope: repo`!)
        let rfc_md = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../docs/planning/rfcs/RFC-004-workflow-v2-plans-stacked-prs-orthogonal-memory.md"),
        )
        .expect("RFC-004 doc must exist");
        let marker = "```yaml\nid: feature-sdlc-v2\n";
        let start = rfc_md
            .find(marker)
            .expect("RFC-004 must contain feature-sdlc-v2 yaml block")
            + "```yaml\n".len();
        let end = rfc_md[start..]
            .find("\n```")
            .expect("yaml block must close")
            + start;
        let wf: WorkflowSpecV2 = serde_yaml::from_str(&rfc_md[start..end])
            .expect("RFC-004 reference YAML must deserialize cleanly");
        assert_eq!(wf.id, "feature-sdlc-v2");
        assert_eq!(wf.version, 2);
        assert_eq!(wf.workflow_family, "feature-sdlc");
        assert_eq!(wf.stages.len(), 7);
        let loop_stage = wf
            .stages
            .iter()
            .find(|s| s.id == "execute_changes")
            .expect("change_loop stage present");
        assert_eq!(loop_stage.kind, StageKind::ChangeLoop);
        assert_eq!(loop_stage.stages.len(), 8);
    }
}
