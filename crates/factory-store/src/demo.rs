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
    seed_harness_profiles(store)?;
    seed_nodes(store)?;
    seed_personas(store)?;
    seed_plugins(store)?;
    seed_projects_and_repos(store)?;
    seed_requirements_and_runs(store)?;
    seed_memory(store)?;
    seed_feedback(store)?;
    seed_run_comments(store)?;
    tx.commit()?;
    Ok(())
}

fn seed_harness_profiles(store: &FactoryStore) -> StoreResult<()> {
    store.upsert_harness_profile(&builtin_pi_plain_profile())?;
    store.upsert_harness_profile(&HarnessProfile {
        id: "codex-cli".into(),
        name: "Codex CLI (M3 Planned)".into(),
        description: "Multi-harness placeholder profile for Nodes advertising OpenAI Codex CLI."
            .into(),
        kind: HarnessKind::Codex,
        binary: "codex".into(),
        builtin: false,
        agent_dir_mode: HarnessAgentDirMode::FactoryManaged,
        managed_agent_dir: None,
        host_symlinks: vec![],
        extra_extensions: vec![],
        extra_skills: vec![],
        declined_skills: vec![],
        declined_extensions: vec![],
        declined_mcp_servers: vec![],
        declined_personas: vec![],
        stage_env: Default::default(),
        env_passthrough: vec![],
        mcp_allowlist: McpAllowlist::default(),
        enabled_models: vec!["openai/gpt-6.3-astra".into()],
        default_models: vec![],
        persona_models: Default::default(),
        writable_dirs: vec![],
        catalog_refresh: None,
    })?;
    Ok(())
}

fn seed_nodes(store: &FactoryStore) -> StoreResult<()> {
    store.upsert_node(&Node {
        id: NodeId::local(),
        label: "Local MacBook (M1 Single-Node)".into(),
        transport_kind: TransportKind::Local,
        mux_kind: MuxKind::Rex,
        ssh_host: None,
        work_root: String::new(),
        projects_root: None,
        max_concurrent_stages: None,
        provided_harnesses: vec![DEFAULT_HARNESS_ID.into()],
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
        projects_root: Some("/home/dev/projects".into()),
        max_concurrent_stages: None,
        provided_harnesses: vec![],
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
                    thinking: ThinkingLevel::Medium,
                },
                ModelSpec {
                    provider: "openai".into(),
                    id: "gpt-6.3-astra".into(),
                    thinking: ThinkingLevel::Medium,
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
            role: "Prepare clean branch pushes, PRs, and merge executions".into(),
            system_instructions: "Open clean PRs or execute merges in topological order."
                .into(),
            models: vec![
                ModelSpec {
                    provider: "anthropic".into(),
                    id: "claude-sonnet-4-6".into(),
                    thinking: ThinkingLevel::Low,
                },
                ModelSpec {
                    provider: "openai".into(),
                    id: "gpt-6.3-astra".into(),
                    thinking: ThinkingLevel::Low,
                },
            ],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: Some(1.50),
            skills: vec![],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist {
                servers: vec![McpServerSpec {
                    name: "github-ro".into(),
                    command: Some("npx".into()),
                    args: vec!["-y".into(), "@factory/mcp-github-readonly".into()],
                    url: None,
                    env_passthrough: vec!["GITHUB_READONLY_TOKEN".into()],
                }],
            },
        },
        ResolvedPersona {
            id: "merge-verifier".into(),
            name: "Merge Verifier".into(),
            role: "Audit restack & conflict resolutions against SHA-256 pinned original, parent-merge, and resolved diffs".into(),
            system_instructions:
                "Compare conflict-report.md, original.diff, parent-merge.diff, and resolved.diff; fail loudly on silently dropped logic."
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
            stage_budget_cap_usd: Some(2.25),
            skills: vec!["conflict-audit".into(), "cross-arch-check".into()],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist::default(),
        },
        ResolvedPersona {
            id: "spec-analyst".into(),
            name: "Specification & Requirements Analyst".into(),
            role: "Author crisp requirements, PRDs, spec deltas, and structured research syntheses"
                .into(),
            system_instructions: "Distill goals, constraints, and edge cases into unambiguous acceptance criteria and non-goals.".into(),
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
            stage_budget_cap_usd: Some(2.50),
            skills: vec![],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist::default(),
        },
        ResolvedPersona {
            id: "docs-curator".into(),
            name: "Docs Curator".into(),
            role: "Keep evergreen architecture docs, living glossaries, and repository runbooks synchronized with code changes".into(),
            system_instructions:
                "Verify README, docs/architecture.md, and ADR links stay current without introducing drift."
                    .into(),
            models: vec![
                ModelSpec {
                    provider: "anthropic".into(),
                    id: "claude-sonnet-4-6".into(),
                    thinking: ThinkingLevel::Low,
                },
                ModelSpec {
                    provider: "google".into(),
                    id: "gemini-2.5-pro".into(),
                    thinking: ThinkingLevel::Low,
                },
            ],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: Some(1.75),
            skills: vec!["living-docs".into(), "architecture-check".into()],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist::default(),
        },
        ResolvedPersona {
            id: FACTORY_CONTROLLER_PERSONA_ID.into(),
            name: "Factory Controller".into(),
            role: "Offside recovery & autofix specialist that diagnoses stuck transitions, repairs malformed stage artifacts, nudges retries, or asks the operator cleanly".into(),
            system_instructions:
                "You are an offside Factory Controller dynamically injected when a workflow stage enters NeedsIntervention. Inspect the exact failure reason, the stuck stage's artifacts/, and events.jsonl. If an artifact is malformed (e.g. plan.yaml missing schema fields), repair it via factory_emit_artifact and call factory_complete_stage(verdict='pass', transition='reingest'). If the stage should be re-run with corrective guidance, call factory_complete_stage(verdict='pass', transition='retry_stage', summary='<clear guidance>'). Otherwise ask the operator cleanly via factory_ask or finish with verdict='needs_human' and a clear plain-English diagnosis."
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
            ],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: Some(2.0),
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
        pr_auto_reply: true,
        default_harness_id: None,
        pr_plugin_id: None,
        created_at_ms: BASE_TS,
        memory_templates: Vec::new(),
        tracker_link: None,
        workflow_param_defaults: Default::default(),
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
        pr_auto_reply: true,
        default_harness_id: None,
        pr_plugin_id: None,
        created_at_ms: BASE_TS + 1_000,
        memory_templates: Vec::new(),
        tracker_link: None,
        workflow_param_defaults: Default::default(),
    })?;

    let repos = vec![
        Repository {
            id: "repo-factory".into(),
            project_id: "proj-factory".into(),
            slug: "aifragments-factory".into(),
            git_url: Some("https://github.com/codingfragments/aifragments-factory.git".into()),
            rel_path: Some("aifragments-factory".into()),
            local_path: "/workspace/aifragments-factory".into(),
            default_branch: "main".into(),
            arch_role: "monorepo-core".into(),
            in_repo_memory_paths: vec!["AGENTS.md".into()],
            approval_policy: Default::default(),
            delivery_mode: Default::default(),
            pr_plugin_id: None,
        },
        Repository {
            id: "repo-atlas-api".into(),
            project_id: "proj-atlas".into(),
            slug: "api".into(),
            git_url: Some("git@github.com:atlas-commerce/api.git".into()),
            rel_path: Some("api".into()),
            local_path: "/workspace/atlas/api".into(),
            default_branch: "main".into(),
            arch_role: "backend-api".into(),
            in_repo_memory_paths: vec![],
            approval_policy: Default::default(),
            delivery_mode: Default::default(),
            pr_plugin_id: None,
        },
        Repository {
            id: "repo-atlas-sdk".into(),
            project_id: "proj-atlas".into(),
            slug: "sdk".into(),
            git_url: Some("git@github.com:atlas-commerce/sdk.git".into()),
            rel_path: Some("sdk".into()),
            local_path: "/workspace/atlas/sdk".into(),
            default_branch: "main".into(),
            arch_role: "client-sdk".into(),
            in_repo_memory_paths: vec![],
            approval_policy: Default::default(),
            delivery_mode: Default::default(),
            pr_plugin_id: None,
        },
        Repository {
            id: "repo-atlas-web".into(),
            project_id: "proj-atlas".into(),
            slug: "web".into(),
            git_url: Some("git@github.com:atlas-commerce/web.git".into()),
            rel_path: Some("web".into()),
            local_path: "/workspace/atlas/web".into(),
            default_branch: "main".into(),
            arch_role: "frontend-web".into(),
            in_repo_memory_paths: vec![],
            approval_policy: Default::default(),
            delivery_mode: Default::default(),
            pr_plugin_id: None,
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
        ephemeral: false,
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
        external_ref: None,
        work_kind: RequirementWorkKind::Story,
        priority: RequirementPriority::Normal,
        labels: vec![],
        preferred_workflow_id: None,
        preferred_harness_id: None,
        external_metadata_json: None,
        created_at_ms: BASE_TS + 2_000,
        preferred_workflow_params: Default::default(),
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
        ephemeral: false,
        id: "run-atlas-checkout".into(),
        requirement_id: "req-atlas-checkout".into(),
        workflow_id: "default-sdlc-v1".into(),
        workflow_yaml: DEFAULT_WORKFLOW_YAML.into(),
        auto_merge_when_green: false,
        harness_id: DEFAULT_HARNESS_ID.into(),
        node_id: NodeId::local(),
        node_group_id: None,
        pinned_work_root: None,
        status: RunStatus::WaitingForHuman,
        current_stage: "review".into(),
        intervention_reason: None,
        workspace: atlas_ws,
        workspace_materialized: true,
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
        archived_at_ms: None,
        parent_run_id: None,
        created_at_ms: BASE_TS + 2_100,
        updated_at_ms: BASE_TS + 48_000,
        workflow_params: Default::default(),
        pinned_delivery_modes: Default::default(),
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
            harness_id: None,
            persona_id: Some("staff-explorer".into()),
            mux_handle: None,
            last_event_offset: 1200,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            intervention_reason: None,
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
            harness_id: None,
            persona_id: Some("staff-architect".into()),
            mux_handle: None,
            last_event_offset: 2400,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            intervention_reason: None,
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
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 4800,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            intervention_reason: None,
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
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 1800,
            status: StageAttemptStatus::Failed,
            verdict: Some(StageVerdict::BacktrackImplement),
            outcome_transition: Some("backtrack_implement".into()),
            intervention_reason: None,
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
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 3200,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            intervention_reason: None,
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
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 1600,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            intervention_reason: None,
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
            harness_id: None,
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
            intervention_reason: None,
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

    // 7) Workflow v2 Stacked Multi-Plan / Multi-Change Run (`run-atlas-stacked-v2`) with
    //    Plan v1 (superseded) -> Plan v2 (active), 3 stacked Changes, PR #101 merged & PR #102 open,
    //    conflict_resolve -> merge_verify chain, pending ExternalWait, and pending HumanStageDecision!
    seed_atlas_stacked_v2_run(store)?;

    Ok(())
}

fn seed_atlas_stacked_v2_run(store: &FactoryStore) -> StoreResult<()> {
    store.upsert_requirement(&Requirement {
        ephemeral: false,
        id: "req-atlas-stacked-v2".into(),
        project_id: "proj-atlas".into(),
        slug: "stacked-gateway-v2".into(),
        title: "Migrate Payment Gateway to v2 across API -> SDK -> Web (Stacked PRs)".into(),
        description: "Workflow v2 stacked multi-PR migration with Plan v1->v2 replanning, conflict resolution via merge-verifier, external PR sensor wait, and HumanStageDecision signoff.".into(),
        target_repo_ids: vec![
            "repo-atlas-api".into(),
            "repo-atlas-sdk".into(),
            "repo-atlas-web".into(),
        ],
        workflow_family: "refactor-stacked".into(),
        status: RequirementStatus::WaitingForHuman,
        external_ref: None,
        work_kind: RequirementWorkKind::Refactor,
        priority: RequirementPriority::High,
        labels: vec!["stacked-pr".into()],
        preferred_workflow_id: Some("refactor-stacked-v2".into()),
        preferred_harness_id: None,
        external_metadata_json: None,
        created_at_ms: BASE_TS + 30_000,
        preferred_workflow_params: Default::default(),
    })?;

    let ws = RequirementWorkspace::new(
        "/work/atlas/req-atlas-stacked-v2",
        vec![
            RepoWorktree {
                repo_id: "repo-atlas-api".into(),
                slug: "api".into(),
                path: "/work/atlas/req-atlas-stacked-v2/repos/api".into(),
                branch: "factory/stacked-gw-api".into(),
                base_ref: "main".into(),
            },
            RepoWorktree {
                repo_id: "repo-atlas-sdk".into(),
                slug: "sdk".into(),
                path: "/work/atlas/req-atlas-stacked-v2/repos/sdk".into(),
                branch: "factory/stacked-gw-sdk".into(),
                base_ref: "main".into(),
            },
            RepoWorktree {
                repo_id: "repo-atlas-web".into(),
                slug: "web".into(),
                path: "/work/atlas/req-atlas-stacked-v2/repos/web".into(),
                branch: "factory/stacked-gw-web".into(),
                base_ref: "main".into(),
            },
        ],
    )
    .expect("valid v2 stacked workspace");

    let v2_yaml = r#"id: refactor-stacked-v2
version: 2
workflow_family: refactor-stacked
stages:
  - id: discover
    kind: harness
    persona: staff-explorer
    max_retries: 2
    transitions:
      pass: plan
  - id: plan
    kind: harness
    persona: staff-architect
    max_retries: 3
    transitions:
      pass: plan_signoff
  - id: plan_signoff
    kind: human
    max_cycles: 3
    allow_plan_edit: true
    transitions:
      approve: execute_changes
      revise: plan
  - id: execute_changes
    kind: change_loop
    source: plan.yaml#changes
    execution: sequential
    transitions:
      all_merged: $completed
    stages:
      - id: implement
        kind: harness
        persona: careful-implementer
        max_retries: 3
        transitions:
          pass: test_review
      - id: test_review
        kind: harness
        persona: adversarial-reviewer
        max_retries: 3
        transitions:
          pass: pr_signoff
      - id: pr_signoff
        kind: human
        max_cycles: 3
        transitions:
          approve: push_pr
          revise: implement
      - id: push_pr
        kind: harness
        persona: release-operator
        max_retries: 3
        transitions:
          pass: pr_review_wait
      - id: pr_review_wait
        kind: wait
        sensor:
          plugin: github
          event_types: [pr_merged]
          poll_interval_secs: 90
          config: {}
        transitions:
          merged_externally: $change_done
"#;

    store.upsert_run(&Run {
        ephemeral: false,
        id: "run-atlas-stacked-v2".into(),
        requirement_id: "req-atlas-stacked-v2".into(),
        workflow_id: "refactor-stacked-v2".into(),
        workflow_yaml: v2_yaml.into(),
        auto_merge_when_green: false,
        harness_id: DEFAULT_HARNESS_ID.into(),
        node_id: NodeId::local(),
        node_group_id: None,
        pinned_work_root: None,
        status: RunStatus::WaitingForHuman,
        current_stage: "pr_signoff".into(),
        intervention_reason: None,
        workspace: ws,
        workspace_materialized: true,
        pr_set: vec![],
        archived_at_ms: None,
        parent_run_id: None,
        created_at_ms: BASE_TS + 30_100,
        updated_at_ms: BASE_TS + 62_000,
        workflow_params: Default::default(),
        pinned_delivery_modes: Default::default(),
    })?;

    store.upsert_plan(&Plan {
        id: "plan-atlas-gw-v1".into(),
        run_id: "run-atlas-stacked-v2".into(),
        version: 1,
        implicit: false,
        status: PlanStatus::Superseded,
        summary: "Initial 2-change payment gateway migration".into(),
        plan_yaml: "plan_version: 1\nsummary: Initial 2-change migration\nchanges:\n  - id: ch-01-gateway-api\n    title: API endpoints\n    target_repos: [repo-atlas-api]\n  - id: ch-02-gateway-client\n    title: Combined SDK & Web\n    target_repos: [repo-atlas-sdk, repo-atlas-web]\n    depends_on: [ch-01-gateway-api]\n".into(),
        delivery_override_json: None,
        created_at_ms: BASE_TS + 34_000,
        approved_at_ms: Some(BASE_TS + 35_000),
    })?;
    store.upsert_plan(&Plan {
        id: "plan-atlas-gw-v2".into(),
        run_id: "run-atlas-stacked-v2".into(),
        version: 2,
        implicit: false,
        status: PlanStatus::Active,
        summary: "3-change stacked gateway migration freezing merged API change".into(),
        plan_yaml: "plan_version: 2\nsummary: 3-change stacked migration\nchanges:\n  - id: ch-01-gateway-api\n    title: API endpoints (merged)\n    target_repos: [repo-atlas-api]\n  - id: ch-02-gateway-sdk\n    title: Typed Gateway v2 SDK client\n    target_repos: [repo-atlas-sdk]\n    depends_on: [ch-01-gateway-api]\n  - id: ch-03-gateway-web\n    title: Checkout UI Gateway v2 wiring & SDK export hook\n    target_repos: [repo-atlas-sdk, repo-atlas-web]\n    depends_on: [ch-02-gateway-sdk]\n".into(),
        delivery_override_json: None,
        created_at_ms: BASE_TS + 41_000,
        approved_at_ms: Some(BASE_TS + 42_000),
    })?;

    let mk_ws = |root: &str, rid: &str, slug: &str, branch: &str, base: &str| {
        RequirementWorkspace::new(
            root,
            vec![RepoWorktree {
                repo_id: rid.into(),
                slug: slug.into(),
                path: format!("{root}/repos/{slug}"),
                branch: branch.into(),
                base_ref: base.into(),
            }],
        )
        .expect("valid change ws")
    };
    for ch in [
        Change {
            id: "ch-gw-v1-api".into(),
            run_id: "run-atlas-stacked-v2".into(),
            plan_id: "plan-atlas-gw-v1".into(),
            slug: "ch-01-gateway-api".into(),
            title: "Payment Gateway v2 API endpoints".into(),
            target_repos: vec!["repo-atlas-api".into()],
            depends_on: vec![],
            acceptance_criteria: vec!["POST /v2/payments idempotent".into()],
            workspace: mk_ws(
                "/work/atlas/ch-gw-v1-api",
                "repo-atlas-api",
                "api",
                "factory/gw-ch01-a1b2c3",
                "main",
            ),
            branch_strategy: BranchStrategy::Stacked,
            status: ChangeStatus::Merged,
            current_stage: Some("merge".into()),
            review_cycle_count: 1,
            created_at_ms: BASE_TS + 35_100,
            updated_at_ms: BASE_TS + 40_000,
            merged_at_ms: Some(BASE_TS + 40_000),
        },
        Change {
            id: "ch-gw-v1-client".into(),
            run_id: "run-atlas-stacked-v2".into(),
            plan_id: "plan-atlas-gw-v1".into(),
            slug: "ch-02-gateway-client".into(),
            title: "Combined SDK & Web migration".into(),
            target_repos: vec!["repo-atlas-sdk".into(), "repo-atlas-web".into()],
            depends_on: vec!["ch-01-gateway-api".into()],
            acceptance_criteria: vec![],
            workspace: mk_ws(
                "/work/atlas/ch-gw-v1-client",
                "repo-atlas-sdk",
                "sdk",
                "factory/gw-ch02-old",
                "main",
            ),
            branch_strategy: BranchStrategy::Stacked,
            status: ChangeStatus::Superseded,
            current_stage: Some("implement".into()),
            review_cycle_count: 0,
            created_at_ms: BASE_TS + 35_200,
            updated_at_ms: BASE_TS + 41_000,
            merged_at_ms: None,
        },
        Change {
            id: "ch-gw-v2-api".into(),
            run_id: "run-atlas-stacked-v2".into(),
            plan_id: "plan-atlas-gw-v2".into(),
            slug: "ch-01-gateway-api".into(),
            title: "Payment Gateway v2 API endpoints (merged)".into(),
            target_repos: vec!["repo-atlas-api".into()],
            depends_on: vec![],
            acceptance_criteria: vec!["POST /v2/payments idempotent".into()],
            workspace: mk_ws(
                "/work/atlas/ch-gw-v1-api",
                "repo-atlas-api",
                "api",
                "factory/gw-ch01-a1b2c3",
                "main",
            ),
            branch_strategy: BranchStrategy::Stacked,
            status: ChangeStatus::Merged,
            current_stage: Some("merge".into()),
            review_cycle_count: 1,
            created_at_ms: BASE_TS + 42_000,
            updated_at_ms: BASE_TS + 42_000,
            merged_at_ms: Some(BASE_TS + 40_000),
        },
        Change {
            id: "ch-gw-v2-sdk".into(),
            run_id: "run-atlas-stacked-v2".into(),
            plan_id: "plan-atlas-gw-v2".into(),
            slug: "ch-02-gateway-sdk".into(),
            title: "Typed Gateway v2 SDK client & retry adapter".into(),
            target_repos: vec!["repo-atlas-sdk".into()],
            depends_on: vec!["ch-01-gateway-api".into()],
            acceptance_criteria: vec!["Zero breaking v1 exports".into()],
            workspace: mk_ws(
                "/work/atlas/ch-gw-v2-sdk",
                "repo-atlas-sdk",
                "sdk",
                "factory/gw-ch02-sdk-d4e5f6",
                "main",
            ),
            branch_strategy: BranchStrategy::Stacked,
            status: ChangeStatus::WaitingForExternal,
            current_stage: Some("pr_review_wait".into()),
            review_cycle_count: 2,
            created_at_ms: BASE_TS + 42_100,
            updated_at_ms: BASE_TS + 58_000,
            merged_at_ms: None,
        },
        Change {
            id: "ch-gw-v2-web".into(),
            run_id: "run-atlas-stacked-v2".into(),
            plan_id: "plan-atlas-gw-v2".into(),
            slug: "ch-03-gateway-web".into(),
            title: "Checkout UI Gateway v2 wiring & SDK export hook".into(),
            target_repos: vec!["repo-atlas-sdk".into(), "repo-atlas-web".into()],
            depends_on: vec!["ch-02-gateway-sdk".into()],
            acceptance_criteria: vec!["Playwright checkout happy path".into()],
            workspace: RequirementWorkspace::new(
                "/work/atlas/ch-gw-v2-web",
                vec![
                    RepoWorktree {
                        repo_id: "repo-atlas-sdk".into(),
                        slug: "sdk".into(),
                        path: "/work/atlas/ch-gw-v2-web/repos/sdk".into(),
                        branch: "factory/gw-ch03-web-7a8b9c".into(),
                        base_ref: "factory/gw-ch02-sdk-d4e5f6".into(),
                    },
                    RepoWorktree {
                        repo_id: "repo-atlas-web".into(),
                        slug: "web".into(),
                        path: "/work/atlas/ch-gw-v2-web/repos/web".into(),
                        branch: "factory/gw-ch03-web-7a8b9c".into(),
                        base_ref: "main".into(),
                    },
                ],
            )
            .expect("valid stacked web change ws"),
            branch_strategy: BranchStrategy::Stacked,
            status: ChangeStatus::WaitingForHuman,
            current_stage: Some("pr_signoff".into()),
            review_cycle_count: 1,
            created_at_ms: BASE_TS + 42_200,
            updated_at_ms: BASE_TS + 62_000,
            merged_at_ms: None,
        },
    ] {
        store.upsert_change(&ch)?;
    }

    store.upsert_change_repo_pr(&ChangeRepoPr {
        id: "pr-gw-api".into(),
        run_id: "run-atlas-stacked-v2".into(),
        plan_id: "plan-atlas-gw-v2".into(),
        change_id: "ch-gw-v2-api".into(),
        repo_id: "repo-atlas-api".into(),
        repo_slug: "api".into(),
        branch: "factory/gw-ch01-a1b2c3".into(),
        base_branch: "main".into(),
        merge_order: 0,
        pr_number: Some(101),
        pr_url: Some("https://github.com/atlas-commerce/api/pull/101".into()),
        expected_head_sha: Some("9f8e7d6c5b4a32109f8e7d6c5b4a32109f8e7d6c".into()),
        remote_head_sha: Some("9f8e7d6c5b4a32109f8e7d6c5b4a32109f8e7d6c".into()),
        pre_push_remote_sha: None,
        pending_push_head_sha: None,
        parent_change_id: None,
        branch_point_sha: None,
        restack_state: RestackState::Idle,
        merge_commit_sha: Some("a1b2c3d4e5f60718293a4b5c6d7e8f9012345678".into()),
        state: ChangePrState::Merged,
        cursor_json: "{}".into(),
        hidden_at_ms: None,
        updated_at_ms: BASE_TS + 40_000,
        pr_title: None,
        checks_summary: None,
        mergeable_state: None,
        last_polled_at_ms: None,
        last_poll_error: None,
        delivery_mode: Default::default(),
    })?;
    store.upsert_change_repo_pr(&ChangeRepoPr {
        id: "pr-gw-sdk".into(),
        run_id: "run-atlas-stacked-v2".into(),
        plan_id: "plan-atlas-gw-v2".into(),
        change_id: "ch-gw-v2-sdk".into(),
        repo_id: "repo-atlas-sdk".into(),
        repo_slug: "sdk".into(),
        branch: "factory/gw-ch02-sdk-d4e5f6".into(),
        base_branch: "main".into(),
        merge_order: 1,
        pr_number: Some(102),
        pr_url: Some("https://github.com/atlas-commerce/sdk/pull/102".into()),
        expected_head_sha: Some("4c3b2a109f8e7d6c5b4a32109f8e7d6c5b4a3210".into()),
        remote_head_sha: Some("4c3b2a109f8e7d6c5b4a32109f8e7d6c5b4a3210".into()),
        pre_push_remote_sha: None,
        pending_push_head_sha: None,
        parent_change_id: None,
        branch_point_sha: Some("a1b2c3d4e5f60718293a4b5c6d7e8f9012345678".into()),
        restack_state: RestackState::Idle,
        merge_commit_sha: None,
        state: ChangePrState::Open,
        cursor_json: r#"{"poll_interval_secs":90}"#.into(),
        hidden_at_ms: None,
        updated_at_ms: BASE_TS + 58_000,
        pr_title: None,
        checks_summary: None,
        mergeable_state: None,
        last_polled_at_ms: None,
        last_poll_error: None,
        delivery_mode: Default::default(),
    })?;
    store.upsert_change_repo_pr(&ChangeRepoPr {
        id: "pr-gw-web-sdk".into(),
        run_id: "run-atlas-stacked-v2".into(),
        plan_id: "plan-atlas-gw-v2".into(),
        change_id: "ch-gw-v2-web".into(),
        repo_id: "repo-atlas-sdk".into(),
        repo_slug: "sdk".into(),
        branch: "factory/gw-ch03-web-7a8b9c".into(),
        base_branch: "factory/gw-ch02-sdk-d4e5f6".into(),
        merge_order: 1,
        pr_number: None,
        pr_url: None,
        expected_head_sha: None,
        remote_head_sha: None,
        pre_push_remote_sha: None,
        pending_push_head_sha: None,
        parent_change_id: Some("ch-gw-v2-sdk".into()),
        branch_point_sha: Some("4c3b2a109f8e7d6c5b4a32109f8e7d6c5b4a3210".into()),
        restack_state: RestackState::Idle,
        merge_commit_sha: None,
        state: ChangePrState::Draft,
        cursor_json: "{}".into(),
        hidden_at_ms: None,
        updated_at_ms: BASE_TS + 61_500,
        pr_title: None,
        checks_summary: None,
        mergeable_state: None,
        last_polled_at_ms: None,
        last_poll_error: None,
        delivery_mode: Default::default(),
    })?;

    for att in [
        StageAttempt {
            id: "att-gw-disc-1".into(),
            run_id: "run-atlas-stacked-v2".into(),
            change_id: None,
            stage_id: "discover".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Discover,
            stage_label: Some("Refactor Discovery".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: Some("initial_v2".into()),
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("staff-explorer".into()),
            mux_handle: None,
            last_event_offset: 800,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            intervention_reason: None,
            started_at_ms: BASE_TS + 30_200,
            ended_at_ms: Some(BASE_TS + 32_000),
        },
        StageAttempt {
            id: "att-gw-plan-1".into(),
            run_id: "run-atlas-stacked-v2".into(),
            change_id: None,
            stage_id: "plan".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Plan,
            stage_label: Some("Stacked Refactor Plan".into()),
            attempt_no: 1,
            parent_attempt_id: Some("att-gw-disc-1".into()),
            transition_reason: Some("pass".into()),
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("staff-architect".into()),
            mux_handle: None,
            last_event_offset: 1200,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            intervention_reason: None,
            started_at_ms: BASE_TS + 32_100,
            ended_at_ms: Some(BASE_TS + 34_000),
        },
        StageAttempt {
            id: "att-gw-signoff-1".into(),
            run_id: "run-atlas-stacked-v2".into(),
            change_id: None,
            stage_id: "plan_signoff".into(),
            stage_kind: StageKind::Human,
            board_column: SemanticBoardColumn::Plan,
            stage_label: Some("Plan Sign-Off".into()),
            attempt_no: 1,
            parent_attempt_id: Some("att-gw-plan-1".into()),
            transition_reason: Some("pass".into()),
            node_id: None,
            harness_id: None,
            persona_id: None,
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("approve".into()),
            intervention_reason: None,
            started_at_ms: BASE_TS + 34_100,
            ended_at_ms: Some(BASE_TS + 35_000),
        },
        StageAttempt {
            id: "att-gw-sdk-impl-1".into(),
            run_id: "run-atlas-stacked-v2".into(),
            change_id: Some("ch-gw-v2-sdk".into()),
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("Implement Stacked Change".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: Some("change_loop_start".into()),
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 2400,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            intervention_reason: None,
            started_at_ms: BASE_TS + 43_000,
            ended_at_ms: Some(BASE_TS + 46_000),
        },
        StageAttempt {
            id: "att-gw-sdk-cr-1".into(),
            run_id: "run-atlas-stacked-v2".into(),
            change_id: Some("ch-gw-v2-sdk".into()),
            stage_id: "conflict_resolve".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("Resolve Restack Conflict".into()),
            attempt_no: 1,
            parent_attempt_id: Some("att-gw-sdk-impl-1".into()),
            transition_reason: Some("restack_conflict:repo-atlas-sdk".into()),
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 1800,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            intervention_reason: None,
            started_at_ms: BASE_TS + 47_000,
            ended_at_ms: Some(BASE_TS + 50_000),
        },
        StageAttempt {
            id: "att-gw-sdk-mv-1".into(),
            run_id: "run-atlas-stacked-v2".into(),
            change_id: Some("ch-gw-v2-sdk".into()),
            stage_id: "merge_verify".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Verify,
            stage_label: Some("Verify Conflict Resolution".into()),
            attempt_no: 1,
            parent_attempt_id: Some("att-gw-sdk-cr-1".into()),
            transition_reason: Some("pass".into()),
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("merge-verifier".into()),
            mux_handle: None,
            last_event_offset: 1400,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            intervention_reason: None,
            started_at_ms: BASE_TS + 50_200,
            ended_at_ms: Some(BASE_TS + 53_000),
        },
        StageAttempt {
            id: "att-gw-sdk-push-1".into(),
            run_id: "run-atlas-stacked-v2".into(),
            change_id: Some("ch-gw-v2-sdk".into()),
            stage_id: "push_pr".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::PrAndMerge,
            stage_label: Some("Push Stacked PR".into()),
            attempt_no: 1,
            parent_attempt_id: Some("att-gw-sdk-mv-1".into()),
            transition_reason: Some("human:approve".into()),
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("release-operator".into()),
            mux_handle: None,
            last_event_offset: 600,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            intervention_reason: None,
            started_at_ms: BASE_TS + 54_000,
            ended_at_ms: Some(BASE_TS + 56_000),
        },
        StageAttempt {
            id: "att-gw-sdk-wait-1".into(),
            run_id: "run-atlas-stacked-v2".into(),
            change_id: Some("ch-gw-v2-sdk".into()),
            stage_id: "pr_review_wait".into(),
            stage_kind: StageKind::Wait,
            board_column: SemanticBoardColumn::PrAndMerge,
            stage_label: Some("PR Awaiting Review".into()),
            attempt_no: 1,
            parent_attempt_id: Some("att-gw-sdk-push-1".into()),
            transition_reason: Some("pass".into()),
            node_id: None,
            harness_id: None,
            persona_id: None,
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::WaitingForExternal,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: BASE_TS + 56_100,
            ended_at_ms: None,
        },
        StageAttempt {
            id: "att-gw-web-impl-1".into(),
            run_id: "run-atlas-stacked-v2".into(),
            change_id: Some("ch-gw-v2-web".into()),
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("Implement Stacked Change".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: Some("change_loop_start".into()),
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 2100,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            intervention_reason: None,
            started_at_ms: BASE_TS + 57_000,
            ended_at_ms: Some(BASE_TS + 59_500),
        },
        StageAttempt {
            id: "att-gw-web-tr-1".into(),
            run_id: "run-atlas-stacked-v2".into(),
            change_id: Some("ch-gw-v2-web".into()),
            stage_id: "test_review".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Verify,
            stage_label: Some("Verify & Strict Cross-Arch".into()),
            attempt_no: 1,
            parent_attempt_id: Some("att-gw-web-impl-1".into()),
            transition_reason: Some("pass".into()),
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("adversarial-reviewer".into()),
            mux_handle: None,
            last_event_offset: 1600,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            intervention_reason: None,
            started_at_ms: BASE_TS + 59_600,
            ended_at_ms: Some(BASE_TS + 61_500),
        },
        StageAttempt {
            id: "att-gw-web-signoff-1".into(),
            run_id: "run-atlas-stacked-v2".into(),
            change_id: Some("ch-gw-v2-web".into()),
            stage_id: "pr_signoff".into(),
            stage_kind: StageKind::Human,
            board_column: SemanticBoardColumn::PrAndMerge,
            stage_label: Some("Pre-PR Sign-Off".into()),
            attempt_no: 1,
            parent_attempt_id: Some("att-gw-web-tr-1".into()),
            transition_reason: Some("pass".into()),
            node_id: None,
            harness_id: None,
            persona_id: None,
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::WaitingForHuman,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: BASE_TS + 61_600,
            ended_at_ms: None,
        },
    ] {
        store.upsert_stage_attempt(&att)?;
    }

    store.upsert_artifact(&ArtifactRecord {
        id: "art-gw-merge-verify".into(),
        attempt_id: "att-gw-sdk-mv-1".into(),
        name: "merge-verify.md".into(),
        sha256: "4b227777d4dd1fc61c6f884f48641d02b4d121d3fd328cb08b5531fcacdabf8a".into(),
        rel_path: "artifacts/merge-verify.md".into(),
        mime_type: "text/markdown".into(),
        created_at_ms: BASE_TS + 52_800,
    })?;
    store.upsert_artifact(&ArtifactRecord {
        id: "art-gw-web-review".into(),
        attempt_id: "att-gw-web-tr-1".into(),
        name: "review.md".into(),
        sha256: "ef2d127de37b942baad06145e54b0c619a1f22327b2ebbcfbec78f5564afe39d".into(),
        rel_path: "artifacts/review.md".into(),
        mime_type: "text/markdown".into(),
        created_at_ms: BASE_TS + 61_200,
    })?;

    store.upsert_external_wait(&ExternalWait {
        id: "wait-gw-sdk-102".into(),
        run_id: "run-atlas-stacked-v2".into(),
        attempt_id: "att-gw-sdk-wait-1".into(),
        plugin_id: "github".into(),
        status: ExternalWaitStatus::Pending,
        sensor_config_json: r#"{"poll_interval_secs":90}"#.into(),
        created_at_ms: BASE_TS + 56_100,
        resolved_at_ms: None,
        consumed_at_ms: None,
    })?;

    store.register_gate_request(&GateRecord {
        id: "gate-gw-web-pr-signoff".into(),
        run_id: "run-atlas-stacked-v2".into(),
        attempt_id: "att-gw-web-signoff-1".into(),
        gate_type: GateType::HumanStageDecision,
        status: GateStatus::Pending,
        request: GatePayload::HumanStageDecision {
            stage_id: "pr_signoff".into(),
            stage_label: Some("Pre-PR Sign-Off (ch-03-gateway-web)".into()),
            prompt: Some("Review Checkout UI Gateway v2 diff stacked on PR #102.".into()),
            artifact_ids: vec!["art-gw-web-review".into()],
            transitions: vec!["approve".into(), "revise".into()],
            allow_plan_edit: false,
            concurrency_review_required: false,
        },
        response: None,
        created_at_ms: BASE_TS + 61_700,
        resolved_at_ms: None,
    })?;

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
        ephemeral: false,
        id: req_id.into(),
        project_id: project_id.into(),
        slug: slug.into(),
        title: title.into(),
        description: format!("Demo requirement for {title}."),
        target_repo_ids: vec![repo_id.into()],
        workflow_family: "feature-sdlc".into(),
        status: req_status,
        external_ref: None,
        work_kind: if slug.contains("bug") || slug.contains("fix") {
            RequirementWorkKind::Bug
        } else if slug.contains("doc") {
            RequirementWorkKind::Docs
        } else if slug.contains("refactor") {
            RequirementWorkKind::Refactor
        } else {
            RequirementWorkKind::Feature
        },
        priority: RequirementPriority::Normal,
        labels: vec![],
        preferred_workflow_id: None,
        preferred_harness_id: None,
        external_metadata_json: None,
        created_at_ms,
        preferred_workflow_params: Default::default(),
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
        ephemeral: false,
        id: run_id.into(),
        requirement_id: req_id.into(),
        workflow_id: "default-sdlc-v1".into(),
        workflow_yaml: DEFAULT_WORKFLOW_YAML.into(),
        auto_merge_when_green: false,
        harness_id: DEFAULT_HARNESS_ID.into(),
        node_id: NodeId::local(),
        node_group_id: None,
        pinned_work_root: None,
        status: run_status,
        current_stage: stage.into(),
        intervention_reason: None,
        workspace: ws,
        workspace_materialized: true,
        pr_set: vec![],
        archived_at_ms: None,
        parent_run_id: None,
        created_at_ms,
        updated_at_ms: created_at_ms + 5_000,
        workflow_params: Default::default(),
        pinned_delivery_modes: Default::default(),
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
        harness_id: None,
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
        intervention_reason: None,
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
        MemoryDoc {
            id: "mem-repo-factory-agents".into(),
            layer: MemoryLayer::Repository,
            source_kind: MemorySourceKind::InRepo,
            scope_id: "repo-factory".into(),
            rel_path: "AGENTS.md".into(),
            title: "In-Repo AGENTS.md (Read-Only Source)".into(),
            body: "Acyclic Cargo workspace layering: factory-domain -> base adapters -> factory-harness -> factory-engine -> daemon/tui.".into(),
            content_sha256: "9b74c9897bac770ffc029102a200c5de11111111111111111111111111111111".into(),
            updated_at_ms: BASE_TS + 3_200,
        },
        MemoryDoc {
            id: "mem-workflow-refactor-stacked".into(),
            layer: MemoryLayer::WorkflowType,
            source_kind: MemorySourceKind::FactoryRepo,
            scope_id: "refactor-stacked".into(),
            rel_path: "workflows/refactor-stacked/playbook-notes.md".into(),
            title: "Stacked Refactor Playbook Heuristics".into(),
            body: "Always record parent_head_sha before squash-merge so git rebase --onto drops superseded parent commits cleanly.".into(),
            content_sha256: "5e884898da28047151d0e56f8dc6292773603d0d6aabbdd62a11ef721d1542d8".into(),
            updated_at_ms: BASE_TS + 3_500,
        },
        MemoryDoc {
            id: "mem-persona-merge-verifier".into(),
            layer: MemoryLayer::Persona,
            source_kind: MemorySourceKind::FactoryRepo,
            scope_id: "merge-verifier".into(),
            rel_path: "personas/merge-verifier/heuristics.md".into(),
            title: "Merge Verifier Conflict-Audit Checklist".into(),
            body: "Verify exported TypeScript symbols and retry backoff jitter survive rebase conflict resolution without silent truncation.".into(),
            content_sha256: "6b86b273ff34fce19d6b804eff5a3f5747ada4eaa22f1d49c01e52ddb7875b4b".into(),
            updated_at_ms: BASE_TS + 3_800,
        },
        MemoryDoc {
            id: "mem-task-atlas-stacked".into(),
            layer: MemoryLayer::Task,
            source_kind: MemorySourceKind::FactoryRepo,
            scope_id: "req-atlas-stacked-v2".into(),
            rel_path: "tasks/req-atlas-stacked-v2/initiative-notes.md".into(),
            title: "Gateway v2 Initiative Shared Scratchpad".into(),
            body: "Plan v2 split SDK & Web into independent stacked PRs while freezing merged API PR #101.".into(),
            content_sha256: "d4735e3a265e16eee03f59718b9b5d03019c07d8b6c51f90da3a666eec13ab35".into(),
            updated_at_ms: BASE_TS + 4_100,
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

    store.upsert_memory_proposal(&MemoryProposal {
        id: "prop-mv-01".into(),
        run_id: "run-atlas-stacked-v2".into(),
        target_layer: MemoryLayer::Persona,
        scope_id: "merge-verifier".into(),
        target_path: "personas/merge-verifier/heuristics.md".into(),
        rationale: "Auto-promoted merge-verifier checklist rule after squash-merge restack audit."
            .into(),
        diff_markdown:
            "+ ## Squash-Merge Rebase Symbol Check\n+ Always diff exported SDK type declarations before signing off on restack resolutions."
                .into(),
        status: MemoryProposalStatus::Accepted,
        created_at_ms: BASE_TS + 53_000,
    })?;

    store.upsert_memory_proposal(&MemoryProposal {
        id: "prop-wf-02".into(),
        run_id: "run-atlas-stacked-v2".into(),
        target_layer: MemoryLayer::WorkflowType,
        scope_id: "refactor-stacked".into(),
        target_path: "workflows/refactor-stacked/playbook-notes.md".into(),
        rationale: "Auto-promoted stacked-refactor replanning heuristic from Plan v1 -> v2."
            .into(),
        diff_markdown:
            "+ ## Freeze Merged Prefix on Replan\n+ Carry merged parent Changes forward verbatim when superseding Plan v1 -> v2."
                .into(),
        status: MemoryProposalStatus::Accepted,
        created_at_ms: BASE_TS + 42_400,
    })?;

    store.upsert_memory_awareness_event(&MemoryAwarenessEvent {
        id: "aware-mv-01".into(),
        operation_id: "op-aware-mv-01".into(),
        revert_operation_id: None,
        proposal_id: "prop-mv-01".into(),
        run_id: "run-atlas-stacked-v2".into(),
        change_id: Some("ch-gw-v2-sdk".into()),
        persona_id: Some("merge-verifier".into()),
        target_layer: MemoryLayer::Persona,
        scope_id: "merge-verifier".into(),
        rel_path: "personas/merge-verifier/heuristics.md".into(),
        before_file_sha256: Some("aaaaaaaa11111111aaaaaaaa11111111aaaaaaaa11111111aaaaaaaa11111111".into()),
        after_file_sha256: Some("6b86b273ff34fce19d6b804eff5a3f5747ada4eaa22f1d49c01e52ddb7875b4b".into()),
        revert_expected_file_sha256: None,
        promoted_block_sha256: "ef2d127de37b942baad06145e54b0c619a1f22327b2ebbcfbec78f5564afe39d".into(),
        edited_block_sha256: None,
        commit_sha: Some("c4f81a9e2b7d".into()),
        revert_commit_sha: None,
        diff_markdown: "+ ## Squash-Merge Rebase Symbol Check\n+ Always diff exported SDK type declarations before signing off on restack resolutions.".into(),
        status: MemoryAwarenessStatus::Indexed,
        created_at_ms: BASE_TS + 53_100,
        acknowledged_at_ms: None,
        reverted_at_ms: None,
    })?;

    store.upsert_memory_awareness_event(&MemoryAwarenessEvent {
        id: "aware-wf-02".into(),
        operation_id: "op-aware-wf-02".into(),
        revert_operation_id: None,
        proposal_id: "prop-wf-02".into(),
        run_id: "run-atlas-stacked-v2".into(),
        change_id: None,
        persona_id: Some("staff-architect".into()),
        target_layer: MemoryLayer::WorkflowType,
        scope_id: "refactor-stacked".into(),
        rel_path: "workflows/refactor-stacked/playbook-notes.md".into(),
        before_file_sha256: Some("bbbbbbbb22222222bbbbbbbb22222222bbbbbbbb22222222bbbbbbbb22222222".into()),
        after_file_sha256: Some("5e884898da28047151d0e56f8dc6292773603d0d6aabbdd62a11ef721d1542d8".into()),
        revert_expected_file_sha256: None,
        promoted_block_sha256: "7902699be42c8a8e46fbbb4501726517e86b22c56a189f7625a6da49081b2451".into(),
        edited_block_sha256: None,
        commit_sha: Some("8a21d04f7c33".into()),
        revert_commit_sha: None,
        diff_markdown: "+ ## Freeze Merged Prefix on Replan\n+ Carry merged parent Changes forward verbatim when superseding Plan v1 -> v2.".into(),
        status: MemoryAwarenessStatus::Indexed,
        created_at_ms: BASE_TS + 42_500,
        acknowledged_at_ms: Some(BASE_TS + 44_000),
        reverted_at_ms: None,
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

fn seed_run_comments(store: &FactoryStore) -> StoreResult<()> {
    store.insert_run_comment(&RunComment {
        id: "rc-demo-1".into(),
        run_id: "run-atlas-checkout".into(),
        requirement_id: "req-atlas-checkout".into(),
        stage_id: Some("plan_signoff".into()),
        attempt_id: None,
        body: "Keep the Idempotency-Key header backward compatible — the SDK v1 client must not break."
            .into(),
        created_at_ms: BASE_TS + 51_000,
    })
}
