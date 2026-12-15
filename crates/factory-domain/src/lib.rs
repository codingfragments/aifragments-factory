pub mod gates;
pub mod harness;
pub mod ids;
pub mod memory;
pub mod persona;
pub mod workflow;
pub mod workspace;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use gates::*;
pub use harness::*;
pub use ids::*;
pub use memory::*;
pub use persona::*;
pub use workflow::*;
pub use workspace::*;

/// Complete read snapshot served by `GET /api/state` and Static Demo Mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FactorySnapshot {
    pub demo_mode: bool,
    pub projects: Vec<Project>,
    pub repositories: Vec<Repository>,
    pub nodes: Vec<Node>,
    pub requirements: Vec<Requirement>,
    pub runs: Vec<Run>,
    pub stage_attempts: Vec<StageAttempt>,
    pub artifacts: Vec<ArtifactRecord>,
    pub gates: Vec<GateRecord>,
    pub telemetry_summaries: Vec<RunTelemetrySummary>,
    pub personas: Vec<ResolvedPersona>,
    pub memory_docs: Vec<MemoryDoc>,
    pub memory_proposals: Vec<MemoryProposal>,
    pub plugins: Vec<PluginRecord>,
    pub feedback_items: Vec<FeedbackItem>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requirement_workspace_cwd_rules() {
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
    }

    #[test]
    fn mcp_allowlist_three_layer_merge_overrides_in_order() {
        let global = McpAllowlist {
            servers: vec![
                McpServerSpec {
                    name: "docs".into(),
                    command: Some("docs-mcp".into()),
                    args: vec!["--v1".into()],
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
                name: "docs".into(),
                command: Some("docs-mcp".into()),
                args: vec!["--project".into()],
                url: None,
                env_passthrough: vec!["DOCS_TOKEN".into()],
            }],
        };
        let persona = McpAllowlist {
            servers: vec![McpServerSpec {
                name: "arch".into(),
                command: Some("arch-mcp".into()),
                args: vec![],
                url: None,
                env_passthrough: vec![],
            }],
        };

        let merged = resolve_mcp_allowlist(&global, &project, &persona);
        let names: Vec<&str> = merged.servers.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["arch", "docs", "git"]);
        let docs = merged.servers.iter().find(|s| s.name == "docs").unwrap();
        assert_eq!(docs.args, vec!["--project"]);
        assert_eq!(docs.env_passthrough, vec!["DOCS_TOKEN"]);
    }

    #[test]
    fn lf_framer_holds_partial_trailing_line_and_strips_crlf() {
        let raw = b"{\"a\":1}\r\n{\"b\":\"line\xe2\x80\xa8sep\"}\n{\"partial\":true";
        let (lines, consumed) = extract_complete_lf_lines(raw);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], br#"{"a":1}"#);
        assert_eq!(lines[1], "{\"b\":\"line\u{2028}sep\"}".as_bytes());
        assert_eq!(&raw[consumed..], br#"{"partial":true"#);
    }

    #[test]
    fn arch_check_auto_backtrack_respects_two_tier_severity() {
        let advisory_only = ArchCheckReport {
            verdict: ArchCheckVerdict::Warn,
            violations: vec![ArchViolation {
                severity: ArchViolationSeverity::Advisory,
                origin: ArchViolationOrigin::LlmInferred,
                rule_ref: "ADR-0001".into(),
                repo: "factory".into(),
                file: "src/lib.rs".into(),
                summary: "Consider extracting trait".into(),
                suggested_fix: "Extract trait".into(),
            }],
        };
        assert!(!advisory_only.should_auto_backtrack(false));
        assert!(advisory_only.should_auto_backtrack(true));

        let hard = ArchCheckReport {
            verdict: ArchCheckVerdict::Fail,
            violations: vec![ArchViolation {
                severity: ArchViolationSeverity::HardBlocker,
                origin: ArchViolationOrigin::DeclaredRule,
                rule_ref: "topology.yaml#vendor-neutral".into(),
                repo: "factory".into(),
                file: "crates/factory-engine/Cargo.toml".into(),
                summary: "Vendor dependency in core".into(),
                suggested_fix: "Move to plugin".into(),
            }],
        };
        assert!(hard.should_auto_backtrack(false));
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

        let mut stems = vec![
            "ArchCheckReport",
            "ArchCheckVerdict",
            "ArchViolation",
            "ArchViolationOrigin",
            "ArchViolationSeverity",
            "ArtifactRecord",
            "AskOption",
            "AskQuestion",
            "BriefChunk",
            "BriefTray",
            "CaptureFormat",
            "FactorySnapshot",
            "FeedbackItem",
            "FeedbackKind",
            "FeedbackStatus",
            "FocusOutcome",
            "GateAfterMode",
            "GateAfterSpec",
            "GatePayload",
            "GateRecord",
            "GateStatus",
            "GateType",
            "GrillDecision",
            "HarnessCommand",
            "HarnessCommandEnvelope",
            "HarnessEvent",
            "HarnessTier",
            "McpAllowlist",
            "McpServerSpec",
            "MemoryDoc",
            "MemoryLayer",
            "MemoryProposal",
            "MemoryProposalStatus",
            "ModelSpec",
            "MuxClientInfo",
            "MuxHandle",
            "MuxKind",
            "Node",
            "NodeHealth",
            "NodeId",
            "NodeStatus",
            "PluginRecord",
            "PluginStatus",
            "PrSetEntry",
            "PrState",
            "Project",
            "RepoWorktree",
            "Repository",
            "Requirement",
            "RequirementWorkspace",
            "ResolvedPersona",
            "Run",
            "RunStatus",
            "RunTelemetrySummary",
            "SpawnSpec",
            "StageAttempt",
            "StageAttemptStatus",
            "StageLaunchConfig",
            "StageVerdict",
            "ThinkingLevel",
            "TransportKind",
            "WorkflowSpec",
            "WorkflowStageSpec",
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
}
