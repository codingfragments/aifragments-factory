use factory_domain::*;
use rusqlite::TransactionBehavior;

use crate::{FactoryStore, StoreError, StoreResult};

const BASE_TS: i64 = 1_760_000_000_000;

/// Populate a deterministic, atomic, repeatable fixture dataset for `--demo` mode,
/// onboarding/learning, and deterministic UI/TUI/unit tests.
///
/// Calling `seed_demo` multiple times on the same store is idempotent and leaves
/// snapshots and telemetry summaries identical.
pub fn seed_demo(store: &FactoryStore) -> StoreResult<()> {
    let tx = store.begin_tx(TransactionBehavior::Immediate)?;
    seed_nodes(store)?;
    seed_personas(store)?;
    seed_plugins(store)?;
    seed_projects_and_repos(store)?;
    seed_requirements_and_runs(store)?;
    seed_memory(store)?;
    seed_feedback(store)?;
    tx.commit()?;
    Ok(())
}

fn seed_nodes(store: &FactoryStore) -> StoreResult<()> {
    store.upsert_node(&Node {
        id: NodeId::local(),
        label: "Local MacBook (M1 Single-Node)".into(),
        transport_kind: TransportKind::Local,
        mux_kind: MuxKind::Rex,
        ssh_host: None,
        work_root: "~/.aifragments-factory/work".into(),
        health: NodeHealth {
            status: NodeStatus::Online,
            message: Some("Rex server connected; pi 1.8.0 ready".into()),
            git_available: true,
            mux_available: true,
            harness_available: true,
            checked_at_ms: BASE_TS + 50_000,
        },
    })?;

    store.upsert_node(&Node {
        id: NodeId::from("devbox-eu-1"),
        label: "Remote VPC Devbox (M2 One-Way SSH Hint)".into(),
        transport_kind: TransportKind::Ssh,
        mux_kind: MuxKind::Rex,
        ssh_host: Some("ssh://devbox-eu-1".into()),
        work_root: "/home/dev/.aifragments-factory/work".into(),
        health: NodeHealth {
            status: NodeStatus::Offline,
            message: Some("Configured for M2 outbound SSH fleet".into()),
            git_available: true,
            mux_available: true,
            harness_available: true,
            checked_at_ms: BASE_TS + 10_000,
        },
    })?;

    Ok(())
}

fn seed_personas(store: &FactoryStore) -> StoreResult<()> {
    let personas = vec![
        ResolvedPersona {
            id: "staff-explorer".into(),
            name: "Staff Explorer".into(),
            role: "Discover affected code paths, ADRs, and constraints".into(),
            system_instructions:
                "Map architecture boundaries and surface ambiguities via factory_ask.".into(),
            models: vec![
                ModelSpec {
                    provider: "anthropic".into(),
                    id: "claude-sonnet-4-6".into(),
                    thinking: ThinkingLevel::Medium,
                },
                ModelSpec {
                    provider: "openai".into(),
                    id: "gpt-6.3-astra".into(),
                    thinking: ThinkingLevel::Medium,
                },
            ],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: Some(1.50),
            skills: vec!["repo-discovery".into(), "adr-reader".into()],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist::default(),
        },
        ResolvedPersona {
            id: "staff-architect".into(),
            name: "Staff Architect".into(),
            role: "Draft minimal, boundary-safe implementation plans and interactive briefings"
                .into(),
            system_instructions: "Use factory_brief and factory_grill before finalizing plan.md."
                .into(),
            models: vec![
                ModelSpec {
                    provider: "anthropic".into(),
                    id: "claude-opus-4-6".into(),
                    thinking: ThinkingLevel::High,
                },
                ModelSpec {
                    provider: "openai".into(),
                    id: "gpt-6.3-astra".into(),
                    thinking: ThinkingLevel::High,
                },
            ],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: Some(3.00),
            skills: vec!["grill-me".into(), "architecture-check".into()],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist::default(),
        },
        ResolvedPersona {
            id: "careful-implementer".into(),
            name: "Careful Implementer".into(),
            role: "Execute approved plans cleanly with targeted tests".into(),
            system_instructions: "Keep diffs minimal, follow repo conventions, emit test evidence."
                .into(),
            models: vec![
                ModelSpec {
                    provider: "anthropic".into(),
                    id: "claude-sonnet-4-6".into(),
                    thinking: ThinkingLevel::High,
                },
                ModelSpec {
                    provider: "openai".into(),
                    id: "gpt-6.3-astra".into(),
                    thinking: ThinkingLevel::High,
                },
                ModelSpec {
                    provider: "google".into(),
                    id: "gemini-2.5-pro".into(),
                    thinking: ThinkingLevel::Medium,
                },
            ],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: Some(4.50),
            skills: vec!["rust-workspace".into(), "sveltekit-tailwind".into()],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist::default(),
        },
        ResolvedPersona {
            id: "adversarial-reviewer".into(),
            name: "Adversarial Reviewer".into(),
            role: "Cross-model code review, Cross-Architecture check, and Living-Docs sync".into(),
            system_instructions:
                "Verify declared topology rules (hard_blocker) and surface advisory design notes."
                    .into(),
            models: vec![
                ModelSpec {
                    provider: "openai".into(),
                    id: "gpt-6.3-astra".into(),
                    thinking: ThinkingLevel::High,
                },
                ModelSpec {
                    provider: "anthropic".into(),
                    id: "claude-opus-4-6".into(),
                    thinking: ThinkingLevel::High,
                },
            ],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: Some(2.50),
            skills: vec!["cross-arch-check".into(), "living-docs".into()],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist::default(),
        },
        ResolvedPersona {
            id: "test-verifier".into(),
            name: "Test Verifier".into(),
            role: "Run unit, integration, and regression test suites and emit test-report.json"
                .into(),
            system_instructions: "Verify all tests pass and backtrack cleanly on failures.".into(),
            models: vec![
                ModelSpec {
                    provider: "anthropic".into(),
                    id: "claude-sonnet-4-6".into(),
                    thinking: ThinkingLevel::Medium,
                },
                ModelSpec {
                    provider: "openai".into(),
                    id: "gpt-6.3-astra".into(),
                    thinking: ThinkingLevel::Medium,
                },
            ],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: Some(2.00),
            skills: vec![],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist::default(),
        },
        ResolvedPersona {
            id: "release-operator".into(),
            name: "Release Operator".into(),
            role: "Prepare PR descriptions, verify clean branches, and emit pr-result.json".into(),
            system_instructions: "Open clean PRs in topological merge order after human sign-off."
                .into(),
            models: vec![
                ModelSpec {
                    provider: "anthropic".into(),
                    id: "claude-sonnet-4-6".into(),
                    thinking: ThinkingLevel::Medium,
                },
                ModelSpec {
                    provider: "openai".into(),
                    id: "gpt-6.3-astra".into(),
                    thinking: ThinkingLevel::Medium,
                },
            ],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: Some(1.50),
            skills: vec![],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist::default(),
        },
    ];

    for persona in &personas {
        store.upsert_persona(persona)?;
    }
    Ok(())
}

fn seed_plugins(store: &FactoryStore) -> StoreResult<()> {
    let plugins = vec![
        PluginRecord {
            id: "core-transport-local".into(),
            name: "Local Transport".into(),
            version: "0.1.0".into(),
            builtin: true,
            capabilities: vec!["compute.local".into(), "watch.notify".into()],
            status: PluginStatus::Active,
            message: Some("Built-in M1 local execution transport".into()),
        },
        PluginRecord {
            id: "core-mux-rex".into(),
            name: "Rex Multiplexer Adapter".into(),
            version: "0.1.0".into(),
            builtin: true,
            capabilities: vec![
                "mux.spawn".into(),
                "mux.capture".into(),
                "mux.focus_client".into(),
            ],
            status: PluginStatus::Active,
            message: Some("Primary multiplexer with live client focus switching".into()),
        },
        PluginRecord {
            id: "core-harness-pi".into(),
            name: "pi.dev Harness Adapter".into(),
            version: "0.1.0".into(),
            builtin: true,
            capabilities: vec![
                "harness.structured_bridge".into(),
                "harness.takeover_lease".into(),
                "harness.model_failover".into(),
            ],
            status: PluginStatus::Active,
            message: Some("Always-interactive Pi inside Rex + factory-bridge.ts".into()),
        },
        PluginRecord {
            id: "core-telemetry-sqlite".into(),
            name: "SQLite Local Ledger".into(),
            version: "0.1.0".into(),
            builtin: true,
            capabilities: vec!["telemetry.events".into(), "cost.summary".into()],
            status: PluginStatus::Active,
            message: Some("Records retroactive token, failover, and gate timing metrics".into()),
        },
    ];

    for plugin in &plugins {
        store.upsert_plugin(plugin)?;
    }
    Ok(())
}

fn seed_projects_and_repos(store: &FactoryStore) -> StoreResult<()> {
    store.upsert_project(&Project {
        id: "proj-factory".into(),
        slug: "aifragments-factory".into(),
        name: "aifragments-factory".into(),
        workflow_id: "default-sdlc-v1".into(),
        memory_root: "~/.aifragments-factory/memory".into(),
        trust_project_pi: false,
        trust_project_workflows: false,
        strict_arch_blocking: false,
        created_at_ms: BASE_TS,
    })?;

    store.upsert_project(&Project {
        id: "proj-atlas".into(),
        slug: "atlas-commerce".into(),
        name: "Atlas Commerce (Multi-Repo)".into(),
        workflow_id: "default-sdlc-v1".into(),
        memory_root: "~/.aifragments-factory/memory".into(),
        trust_project_pi: false,
        trust_project_workflows: false,
        strict_arch_blocking: false,
        created_at_ms: BASE_TS + 1_000,
    })?;

    let repos = vec![
        Repository {
            id: "repo-factory".into(),
            project_id: "proj-factory".into(),
            slug: "aifragments-factory".into(),
            local_path: "/workspace/aifragments-factory".into(),
            default_branch: "main".into(),
            arch_role: "monorepo-core".into(),
            in_repo_memory_paths: vec!["AGENTS.md".into()],
        },
        Repository {
            id: "repo-atlas-api".into(),
            project_id: "proj-atlas".into(),
            slug: "api".into(),
            local_path: "/workspace/atlas/api".into(),
            default_branch: "main".into(),
            arch_role: "backend-api".into(),
            in_repo_memory_paths: vec![],
        },
        Repository {
            id: "repo-atlas-sdk".into(),
            project_id: "proj-atlas".into(),
            slug: "sdk".into(),
            local_path: "/workspace/atlas/sdk".into(),
            default_branch: "main".into(),
            arch_role: "client-sdk".into(),
            in_repo_memory_paths: vec![],
        },
        Repository {
            id: "repo-atlas-web".into(),
            project_id: "proj-atlas".into(),
            slug: "web".into(),
            local_path: "/workspace/atlas/web".into(),
            default_branch: "main".into(),
            arch_role: "frontend-web".into(),
            in_repo_memory_paths: vec![],
        },
    ];

    for repo in &repos {
        store.upsert_repository(repo)?;
    }
    Ok(())
}

/// Idempotently ingest a deterministic demo telemetry batch (skips cleanly if already applied).
fn ingest_demo_events(
    store: &FactoryStore,
    run_id: &str,
    attempt_id: &str,
    expected_offset: u64,
    consumed_bytes: u64,
    events: &[HarnessEvent],
) -> StoreResult<()> {
    match store.ingest_stage_events(run_id, attempt_id, expected_offset, consumed_bytes, events) {
        Ok(_) => Ok(()),
        Err(StoreError::StaleOffset { actual, .. })
            if actual >= expected_offset + consumed_bytes =>
        {
            Ok(())
        }
        Err(err) => Err(err),
    }
}

fn seed_requirements_and_runs(store: &FactoryStore) -> StoreResult<()> {
    // 1) Multi-repo rich Task-History Graph run in Review/PR Gate (retry + auto failover + manual override + Cross-Arch advisory)
    store.upsert_requirement(&Requirement {
        id: "req-atlas-checkout".into(),
        project_id: "proj-atlas".into(),
        slug: "idempotent-checkout".into(),
        title: "Add idempotency keys across Checkout API, SDK, and Web".into(),
        description: "Introduce Idempotency-Key header validation in API, typed retries in SDK, and checkout button guard in Web.".into(),
        target_repo_ids: vec![
            "repo-atlas-api".into(),
            "repo-atlas-sdk".into(),
            "repo-atlas-web".into(),
        ],
        workflow_family: "feature-sdlc".into(),
        status: RequirementStatus::WaitingForHuman,
        created_at_ms: BASE_TS + 2_000,
    })?;

    let atlas_ws = RequirementWorkspace::new(
        "/work/atlas/req-atlas-checkout",
        vec![
            RepoWorktree {
                repo_id: "repo-atlas-api".into(),
                slug: "api".into(),
                path: "/work/atlas/req-atlas-checkout/repos/api".into(),
                branch: "factory/idempotent-checkout".into(),
                base_ref: "main".into(),
            },
            RepoWorktree {
                repo_id: "repo-atlas-sdk".into(),
                slug: "sdk".into(),
                path: "/work/atlas/req-atlas-checkout/repos/sdk".into(),
                branch: "factory/idempotent-checkout".into(),
                base_ref: "main".into(),
            },
            RepoWorktree {
                repo_id: "repo-atlas-web".into(),
                slug: "web".into(),
                path: "/work/atlas/req-atlas-checkout/repos/web".into(),
                branch: "factory/idempotent-checkout".into(),
                base_ref: "main".into(),
            },
        ],
    )
    .expect("valid demo multi-repo workspace");

    store.upsert_run(&Run {
        id: "run-atlas-checkout".into(),
        requirement_id: "req-atlas-checkout".into(),
        workflow_id: "default-sdlc-v1".into(),
        workflow_yaml: DEFAULT_WORKFLOW_YAML.into(),
        status: RunStatus::WaitingForHuman,
        current_stage: "review".into(),
        workspace: atlas_ws,
        pr_set: vec![
            PrSetEntry {
                repo_id: "repo-atlas-api".into(),
                repo_slug: "api".into(),
                branch: "factory/idempotent-checkout".into(),
                pr_number: None,
                url: None,
                state: PrState::Draft,
                merge_order: 1,
            },
            PrSetEntry {
                repo_id: "repo-atlas-sdk".into(),
                repo_slug: "sdk".into(),
                branch: "factory/idempotent-checkout".into(),
                pr_number: None,
                url: None,
                state: PrState::Draft,
                merge_order: 2,
            },
            PrSetEntry {
                repo_id: "repo-atlas-web".into(),
                repo_slug: "web".into(),
                branch: "factory/idempotent-checkout".into(),
                pr_number: None,
                url: None,
                state: PrState::Draft,
                merge_order: 3,
            },
        ],
        created_at_ms: BASE_TS + 2_100,
        updated_at_ms: BASE_TS + 48_000,
    })?;

    let atlas_attempts = vec![
        StageAttempt {
            id: "att-atlas-disc-1".into(),
            run_id: "run-atlas-checkout".into(),
            change_id: None,
            stage_id: "discover".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Discover,
            stage_label: Some("discover".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: Some("initial".into()),
            node_id: Some(NodeId::local()),
            persona_id: Some("staff-explorer".into()),
            mux_handle: None,
            last_event_offset: 1200,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            started_at_ms: BASE_TS + 2_200,
            ended_at_ms: Some(BASE_TS + 8_000),
        },
        StageAttempt {
            id: "att-atlas-plan-1".into(),
            run_id: "run-atlas-checkout".into(),
            change_id: None,
            stage_id: "plan".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Plan,
            stage_label: Some("plan".into()),
            attempt_no: 1,
            parent_attempt_id: Some("att-atlas-disc-1".into()),
            transition_reason: Some("pass".into()),
            node_id: Some(NodeId::local()),
            persona_id: Some("staff-architect".into()),
            mux_handle: None,
            last_event_offset: 2400,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            started_at_ms: BASE_TS + 8_100,
            ended_at_ms: Some(BASE_TS + 16_000),
        },
        StageAttempt {
            id: "att-atlas-impl-1".into(),
            run_id: "run-atlas-checkout".into(),
            change_id: None,
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("implement".into()),
            attempt_no: 1,
            parent_attempt_id: Some("att-atlas-plan-1".into()),
            transition_reason: Some("plan_approved".into()),
            node_id: Some(NodeId::local()),
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 4800,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            started_at_ms: BASE_TS + 16_200,
            ended_at_ms: Some(BASE_TS + 26_000),
        },
        StageAttempt {
            id: "att-atlas-test-1".into(),
            run_id: "run-atlas-checkout".into(),
            change_id: None,
            stage_id: "test".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Verify,
            stage_label: Some("test".into()),
            attempt_no: 1,
            parent_attempt_id: Some("att-atlas-impl-1".into()),
            transition_reason: Some("pass".into()),
            node_id: Some(NodeId::local()),
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 1800,
            status: StageAttemptStatus::Failed,
            verdict: Some(StageVerdict::BacktrackImplement),
            outcome_transition: Some("backtrack_implement".into()),
            started_at_ms: BASE_TS + 26_100,
            ended_at_ms: Some(BASE_TS + 30_000),
        },
        StageAttempt {
            id: "att-atlas-impl-2".into(),
            run_id: "run-atlas-checkout".into(),
            change_id: None,
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("implement".into()),
            attempt_no: 2,
            parent_attempt_id: Some("att-atlas-test-1".into()),
            transition_reason: Some("test_fail: sdk retry header test".into()),
            node_id: Some(NodeId::local()),
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 3200,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            started_at_ms: BASE_TS + 30_200,
            ended_at_ms: Some(BASE_TS + 38_000),
        },
        StageAttempt {
            id: "att-atlas-test-2".into(),
            run_id: "run-atlas-checkout".into(),
            change_id: None,
            stage_id: "test".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Verify,
            stage_label: Some("test".into()),
            attempt_no: 2,
            parent_attempt_id: Some("att-atlas-impl-2".into()),
            transition_reason: Some("pass".into()),
            node_id: Some(NodeId::local()),
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 1600,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            started_at_ms: BASE_TS + 38_100,
            ended_at_ms: Some(BASE_TS + 42_000),
        },
        StageAttempt {
            id: "att-atlas-rev-1".into(),
            run_id: "run-atlas-checkout".into(),
            change_id: None,
            stage_id: "review".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Verify,
            stage_label: Some("review".into()),
            attempt_no: 1,
            parent_attempt_id: Some("att-atlas-test-2".into()),
            transition_reason: Some("tests_green".into()),
            node_id: Some(NodeId::local()),
            persona_id: Some("adversarial-reviewer".into()),
            mux_handle: Some(MuxHandle {
                node_id: NodeId::local(),
                mux_kind: MuxKind::Rex,
                session_id: "rex-sess-atlas-01".into(),
                window_id: "rex-win-rev".into(),
                block_id: "rex-blk-rev-01".into(),
                session_label: "atlas-idempotent-checkout".into(),
            }),
            last_event_offset: 512,
            status: StageAttemptStatus::WaitingForHuman,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            started_at_ms: BASE_TS + 42_200,
            ended_at_ms: None,
        },
    ];
    for attempt in &atlas_attempts {
        store.upsert_stage_attempt(attempt)?;
    }

    store.upsert_artifact(&ArtifactRecord {
        id: "art-atlas-arch".into(),
        attempt_id: "att-atlas-rev-1".into(),
        name: "engine-arch-check.json".into(),
        sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into(),
        rel_path: "artifacts/engine-arch-check.json".into(),
        mime_type: "application/json".into(),
        created_at_ms: BASE_TS + 47_000,
    })?;
    store.upsert_artifact(&ArtifactRecord {
        id: "art-atlas-docs".into(),
        attempt_id: "att-atlas-rev-1".into(),
        name: "docs-diff.md".into(),
        sha256: "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08".into(),
        rel_path: "runs/run-atlas-checkout/att-atlas-rev-1/docs-diff.md".into(),
        mime_type: "text/markdown".into(),
        created_at_ms: BASE_TS + 47_200,
    })?;

    // Includes 1 AutomaticFailover + 1 ManualOverride so failover metrics stay exact
    ingest_demo_events(
        store,
        "run-atlas-checkout",
        "att-atlas-impl-2",
        3200,
        400,
        &[
            HarnessEvent::ModelSwitched {
                from_model: "anthropic/claude-sonnet-4-6".into(),
                to_model: "openai/gpt-6.3-astra".into(),
                switch_kind: ModelSwitchKind::AutomaticFailover,
                reason: "provider_429_rate_limit".into(),
                ts_ms: BASE_TS + 32_000,
            },
            HarnessEvent::ModelSwitched {
                from_model: "openai/gpt-6.3-astra".into(),
                to_model: "anthropic/claude-opus-4-6".into(),
                switch_kind: ModelSwitchKind::ManualOverride,
                reason: "operator_preferred_model".into(),
                ts_ms: BASE_TS + 33_000,
            },
            HarnessEvent::TurnEnded {
                turn_index: 4,
                model: "anthropic/claude-opus-4-6".into(),
                input_tokens: 42_800,
                output_tokens: 6_150,
                cache_read_tokens: 28_000,
                cost_usd: Some(0.41),
                ts_ms: BASE_TS + 37_500,
            },
        ],
    )?;

    store.register_gate_request(&GateRecord {
        id: "gate-atlas-pr".into(),
        run_id: "run-atlas-checkout".into(),
        attempt_id: "att-atlas-rev-1".into(),
        gate_type: GateType::StageApproval,
        status: GateStatus::Pending,
        request: GatePayload::StageApproval {
            stage_id: "review".into(),
            artifact_ids: vec!["art-atlas-arch".into(), "art-atlas-docs".into()],
            memory_proposal_ids: vec!["mp-atlas-idempotency".into()],
        },
        response: None,
        created_at_ms: BASE_TS + 47_500,
        resolved_at_ms: None,
    })?;

    // 2) Factory repo run paused at Plan Gate with embedded Brief
    seed_simple_run(
        store,
        "proj-factory",
        "repo-factory",
        "aifragments-factory",
        "req-m2-ssh",
        "ssh-transport",
        "Implement one-way SshTransport with multiplexed host watcher",
        RequirementStatus::WaitingForHuman,
        "run-m2-ssh",
        "plan",
        RunStatus::WaitingForHuman,
        StageAttemptStatus::WaitingForHuman,
        "staff-architect",
        "att-m2-ssh-plan-1",
        BASE_TS + 12_000,
    )?;
    store.register_gate_request(&GateRecord {
        id: "gate-m2-ssh-brief".into(),
        run_id: "run-m2-ssh".into(),
        attempt_id: "att-m2-ssh-plan-1".into(),
        gate_type: GateType::Brief,
        status: GateStatus::Pending,
        request: GatePayload::Brief {
            title: "Plan Review: SshTransport & Per-Node Watcher".into(),
            goal: "Confirm outbound SSH ControlMaster pooling and watcher script packaging before implementation.".into(),
            tray: Some(BriefTray {
                running_summary: Some("Strict one-way SSH transport with zero inbound connections.".into()),
                key_context: vec!["Must honor ~/.ssh/config and ProxyJump".into()],
                open_questions: vec!["Watcher script: POSIX sh vs python3 fallback".into()],
            }),
            chunks: vec![BriefChunk {
                title: "Multiplexed Outbound Watcher".into(),
                main_point: "One SSH watcher stream per host avoids OpenSSH MaxSessions saturation.".into(),
                purpose: Some("Keep 10+ concurrent remote stages responsive.".into()),
                key_points: vec![
                    "Uses ControlMaster=auto + ControlPersist=10m".into(),
                    "Commits last_event_offset strictly at LF boundaries".into(),
                ],
                details: Some("Falls back to 2s reconciliation sweep on reconnect.".into()),
                remember: vec!["Zero inbound sockets from worker to coordinator".into()],
                questions: vec![],
            }],
            summary_questions: vec![AskQuestion {
                id: "q-approve-plan".into(),
                question: "Approve this plan to proceed to Implement?".into(),
                context: None,
                multi_select: false,
                options: vec![
                    AskOption {
                        label: "Approve & Implement".into(),
                        description: Some("Start isolated worktree implementation.".into()),
                        recommended: true,
                        tradeoffs: vec![],
                    },
                    AskOption {
                        label: "Revise Plan".into(),
                        description: Some("Send back to Staff Architect with notes.".into()),
                        recommended: false,
                        tradeoffs: vec![],
                    },
                ],
            }],
        },
        response: None,
        created_at_ms: BASE_TS + 46_000,
        resolved_at_ms: None,
    })?;

    // 3) Factory repo run in Discover waiting on `factory_ask`
    seed_simple_run(
        store,
        "proj-factory",
        "repo-factory",
        "aifragments-factory",
        "req-m2-herder",
        "herder-adapter",
        "Add HerderAdapter fallback behind MultiplexerAdapter",
        RequirementStatus::WaitingForHuman,
        "run-m2-herder",
        "discover",
        RunStatus::WaitingForHuman,
        StageAttemptStatus::WaitingForHuman,
        "staff-explorer",
        "att-m2-herder-disc-1",
        BASE_TS + 20_000,
    )?;
    store.register_gate_request(&GateRecord {
        id: "gate-m2-herder-ask".into(),
        run_id: "run-m2-herder".into(),
        attempt_id: "att-m2-herder-disc-1".into(),
        gate_type: GateType::Ask,
        status: GateStatus::Pending,
        request: GatePayload::Ask {
            questions: vec![AskQuestion {
                id: "q-herder-scrollback".into(),
                question: "How many lines of scrollback should HerderAdapter capture by default?"
                    .into(),
                context: Some("Balances PTY fallback diagnostics against SSH payload size.".into()),
                multi_select: false,
                options: vec![
                    AskOption {
                        label: "2,000 lines (Recommended)".into(),
                        description: Some(
                            "Fast capture over SSH while retaining full test failures.".into(),
                        ),
                        recommended: true,
                        tradeoffs: vec!["Small SSH payload".into()],
                    },
                    AskOption {
                        label: "10,000 lines".into(),
                        description: Some("Deeper scrollback for verbose compiler traces.".into()),
                        recommended: false,
                        tradeoffs: vec!["Larger capture transfer over slow links".into()],
                    },
                ],
            }],
        },
        response: None,
        created_at_ms: BASE_TS + 45_000,
        resolved_at_ms: None,
    })?;

    // 4) Factory repo run in Plan waiting on a PENDING `factory_grill` gate
    seed_simple_run(
        store,
        "proj-factory",
        "repo-factory",
        "aifragments-factory",
        "req-m2-plugins",
        "plugin-sdk-rpc",
        "Design JSON-RPC 2.0 stdio Plugin Host & capability sandbox",
        RequirementStatus::WaitingForHuman,
        "run-m2-plugins",
        "plan",
        RunStatus::WaitingForHuman,
        StageAttemptStatus::WaitingForHuman,
        "staff-architect",
        "att-m2-plugins-plan-1",
        BASE_TS + 22_000,
    )?;
    store.register_gate_request(&GateRecord {
        id: "gate-m2-plugins-grill".into(),
        run_id: "run-m2-plugins".into(),
        attempt_id: "att-m2-plugins-plan-1".into(),
        gate_type: GateType::Grill,
        status: GateStatus::Pending,
        request: GatePayload::Grill {
            topic: "Plugin Crash Isolation & Restart Backoff".into(),
            round: 1,
            question: AskQuestion {
                id: "q-plugin-restart".into(),
                question: "If a TelemetryPlugin crashes mid-run, how should the Coordinator respond?"
                    .into(),
                context: Some(
                    "Tests our crash-isolation invariant in docs/plugins.md before implementing."
                        .into(),
                ),
                multi_select: false,
                options: vec![
                    AskOption {
                        label: "Mark Degraded + Continue Runs (Recommended)".into(),
                        description: Some(
                            "Never interrupt active coding stages; buffer telemetry locally and retry plugin with backoff."
                                .into(),
                        ),
                        recommended: true,
                        tradeoffs: vec!["Zero disruption to active agents".into()],
                    },
                    AskOption {
                        label: "Pause Active Runs Until Plugin Recovers".into(),
                        description: Some(
                            "Guarantees zero telemetry gaps at the expense of stalling runs.".into(),
                        ),
                        recommended: false,
                        tradeoffs: vec!["A flaky external plugin stalls the whole factory".into()],
                    },
                ],
            },
            prior_decisions: vec![],
        },
        response: None,
        created_at_ms: BASE_TS + 45_500,
        resolved_at_ms: None,
    })?;

    // 5) Factory repo run in PausedForTakeover (human typed directly in Rex pane!)
    seed_simple_run(
        store,
        "proj-factory",
        "repo-factory",
        "aifragments-factory",
        "req-m1b-tui",
        "ratatui-cockpit",
        "Build Ratatui status cockpit with one-key Rex focus jump",
        RequirementStatus::Active,
        "run-m1b-tui",
        "implement",
        RunStatus::PausedForTakeover,
        StageAttemptStatus::PausedForTakeover,
        "careful-implementer",
        "att-m1b-tui-impl-1",
        BASE_TS + 25_000,
    )?;
    ingest_demo_events(
        store,
        "run-m1b-tui",
        "att-m1b-tui-impl-1",
        256,
        128,
        &[HarnessEvent::HumanTakeoverStarted {
            trigger: "rex_pane_keyboard_input".into(),
            ts_ms: BASE_TS + 44_000,
        }],
    )?;

    // 6) Completed run with historical resolved Grill gate
    seed_simple_run(
        store,
        "proj-factory",
        "repo-factory",
        "aifragments-factory",
        "req-m0-domain",
        "domain-store-spine",
        "Scaffold Rust workspace, factory-domain ts-rs contracts & SQLite store",
        RequirementStatus::Completed,
        "run-m0-domain",
        "pr_deploy",
        RunStatus::Completed,
        StageAttemptStatus::Succeeded,
        "careful-implementer",
        "att-m0-domain-pr-1",
        BASE_TS + 5_000,
    )?;
    store.register_gate_request(&GateRecord {
        id: "gate-m0-grill".into(),
        run_id: "run-m0-domain".into(),
        attempt_id: "att-m0-domain-pr-1".into(),
        gate_type: GateType::Grill,
        status: GateStatus::Pending,
        request: GatePayload::Grill {
            topic: "Transactional Event Ingestion".into(),
            round: 1,
            question: AskQuestion {
                id: "q-grill-offset".into(),
                question: "How should event persistence and offset advancement be coordinated?"
                    .into(),
                context: Some(
                    "Prevents duplicate token/cost accounting after daemon restarts.".into(),
                ),
                multi_select: false,
                options: vec![
                    AskOption {
                        label:
                            "Single IMMEDIATE Transaction + Optimistic Offset Check (Recommended)"
                                .into(),
                        description: Some("Atomic, replay-safe, and rejects stale batches.".into()),
                        recommended: true,
                        tradeoffs: vec![],
                    },
                    AskOption {
                        label: "Two Separate Writes".into(),
                        description: Some("Simpler code but duplicates tokens on crash.".into()),
                        recommended: false,
                        tradeoffs: vec![],
                    },
                ],
            },
            prior_decisions: vec![],
        },
        response: None,
        created_at_ms: BASE_TS + 6_000,
        resolved_at_ms: None,
    })?;
    store.resolve_gate(
        "gate-m0-grill",
        &serde_json::json!({
            "selected": "Single IMMEDIATE Transaction + Optimistic Offset Check (Recommended)"
        }),
        BASE_TS + 7_000,
    )?;
    store.mark_gate_delivered("gate-m0-grill", BASE_TS + 7_050)?;

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn seed_simple_run(
    store: &FactoryStore,
    project_id: &str,
    repo_id: &str,
    repo_slug: &str,
    req_id: &str,
    slug: &str,
    title: &str,
    req_status: RequirementStatus,
    run_id: &str,
    stage: &str,
    run_status: RunStatus,
    attempt_status: StageAttemptStatus,
    persona_id: &str,
    attempt_id: &str,
    created_at_ms: i64,
) -> StoreResult<()> {
    store.upsert_requirement(&Requirement {
        id: req_id.into(),
        project_id: project_id.into(),
        slug: slug.into(),
        title: title.into(),
        description: format!("Demo requirement for {title}."),
        target_repo_ids: vec![repo_id.into()],
        workflow_family: "feature-sdlc".into(),
        status: req_status,
        created_at_ms,
    })?;

    let ws = RequirementWorkspace::new(
        format!("/work/{project_id}/{req_id}"),
        vec![RepoWorktree {
            repo_id: repo_id.into(),
            slug: repo_slug.into(),
            path: format!("/work/{project_id}/{req_id}/repos/{repo_slug}"),
            branch: format!("factory/{slug}"),
            base_ref: "main".into(),
        }],
    )
    .expect("valid single-repo demo workspace");

    store.upsert_run(&Run {
        id: run_id.into(),
        requirement_id: req_id.into(),
        workflow_id: "default-sdlc-v1".into(),
        workflow_yaml: DEFAULT_WORKFLOW_YAML.into(),
        status: run_status,
        current_stage: stage.into(),
        workspace: ws,
        pr_set: vec![],
        created_at_ms,
        updated_at_ms: created_at_ms + 5_000,
    })?;

    store.upsert_stage_attempt(&StageAttempt {
        id: attempt_id.into(),
        run_id: run_id.into(),
        change_id: None,
        stage_id: stage.into(),
        stage_kind: StageKind::Harness,
        board_column: SemanticBoardColumn::from_legacy_stage_id(stage),
        stage_label: Some(stage.into()),
        attempt_no: 1,
        parent_attempt_id: None,
        transition_reason: Some("initial".into()),
        node_id: Some(NodeId::local()),
        persona_id: Some(persona_id.into()),
        mux_handle: Some(MuxHandle {
            node_id: NodeId::local(),
            mux_kind: MuxKind::Rex,
            session_id: format!("rex-sess-{slug}"),
            window_id: format!("rex-win-{stage}"),
            block_id: format!("rex-blk-{slug}-01"),
            session_label: format!("{project_id}-{slug}"),
        }),
        last_event_offset: 256,
        status: attempt_status,
        verdict: if attempt_status == StageAttemptStatus::Succeeded {
            Some(StageVerdict::Pass)
        } else {
            None
        },
        outcome_transition: if attempt_status == StageAttemptStatus::Succeeded {
            Some("pass".into())
        } else {
            None
        },
        started_at_ms: created_at_ms + 100,
        ended_at_ms: if attempt_status == StageAttemptStatus::Succeeded {
            Some(created_at_ms + 4_500)
        } else {
            None
        },
    })?;

    Ok(())
}

fn seed_memory(store: &FactoryStore) -> StoreResult<()> {
    let docs = vec![
        MemoryDoc {
            id: "mem-global-standards".into(),
            layer: MemoryLayer::Global,
            source_kind: MemorySourceKind::FactoryRepo,
            scope_id: "global".into(),
            rel_path: "global/standards.md".into(),
            title: "Global Engineering Standards".into(),
            body: "All services use explicit timeouts, structured logs, and zero-inbound worker security.".into(),
            content_sha256: "01ba4719c80b6fe911b091a7c05124b64eeece964e09c058ef8f9805daca546b".into(),
            updated_at_ms: BASE_TS + 1_000,
        },
        MemoryDoc {
            id: "mem-proj-factory-arch".into(),
            layer: MemoryLayer::Project,
            source_kind: MemorySourceKind::FactoryRepo,
            scope_id: "proj-factory".into(),
            rel_path: "projects/aifragments-factory/topology.yaml".into(),
            title: "Factory Vendor-Neutral Core Topology".into(),
            body: "Core crates must stay 100% vendor neutral; external enterprise plugins attach only via JSON-RPC stdio.".into(),
            content_sha256: "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824".into(),
            updated_at_ms: BASE_TS + 2_000,
        },
        MemoryDoc {
            id: "mem-repo-atlas-api".into(),
            layer: MemoryLayer::Repository,
            source_kind: MemorySourceKind::FactoryRepo,
            scope_id: "repo-atlas-api".into(),
            rel_path: "repos/api/conventions.md".into(),
            title: "Atlas API Build & Idempotency Quirks".into(),
            body: "Checkout mutations require Idempotency-Key TTL of 24h backed by Postgres advisory locks.".into(),
            content_sha256: "486ea46224d1bb4fb680f34f7c9ad96a8f24ec88be73ea8e5a6c65260e9cb8a7".into(),
            updated_at_ms: BASE_TS + 3_000,
        },
    ];
    for doc in &docs {
        store.upsert_memory_doc(doc)?;
    }

    store.upsert_memory_proposal(&MemoryProposal {
        id: "mp-atlas-idempotency".into(),
        run_id: "run-atlas-checkout".into(),
        target_layer: MemoryLayer::Project,
        scope_id: "proj-atlas".into(),
        target_path: "projects/atlas-commerce/contracts.md".into(),
        rationale: "Document shared Idempotency-Key header contract across API, SDK, and Web."
            .into(),
        diff_markdown:
            "+ ## Checkout Idempotency Contract\n+ All POST /v1/checkout calls must send UUIDv7 `Idempotency-Key`."
                .into(),
        status: MemoryProposalStatus::Pending,
        created_at_ms: BASE_TS + 47_400,
    })?;
    Ok(())
}

fn seed_feedback(store: &FactoryStore) -> StoreResult<()> {
    store.insert_feedback(&FeedbackItem {
        id: "fb-demo-1".into(),
        kind: FeedbackKind::Idea,
        title: "Add keyboard shortcut to jump straight to next WaitingForHuman gate".into(),
        notes: "Pressing `g` from the Swimlane Kanban should focus the oldest pending ask/brief/grill gate.".into(),
        route: "/board".into(),
        project_id: Some("proj-factory".into()),
        run_id: Some("run-m2-ssh".into()),
        stage_id: Some("plan".into()),
        screenshot_path: None,
        status: FeedbackStatus::New,
        created_at_ms: BASE_TS + 49_000,
    })?;
    Ok(())
}
