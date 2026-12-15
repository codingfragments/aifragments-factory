use std::path::PathBuf;
use std::sync::Arc;

use factory_domain::*;
use factory_harness::HarnessAdapter;
use factory_memory::{
    DEFAULT_MEMORY_SLICE_MAX_CHARS, MemoryRepository, ScopeRef, TopologyConfig,
    compile_memory_slice,
};
use factory_mux::MultiplexerAdapter;
use factory_store::FactoryStore;
use factory_transport::NodeTransport;
use uuid::Uuid;

use crate::bundles::BundleBuilder;
use crate::checks::{
    DocsCheckSummary, evaluate_living_docs, parse_memory_proposals, run_cross_arch_check,
};
use crate::dag::{
    DagDecision, decide_stage_completion, decide_stage_gate_resolution, find_stage,
    parse_and_validate_workflow,
};
use crate::error::{EngineError, EngineResult};
use crate::worktrees::{WorktreeManager, validate_safe_slug};

#[derive(Debug, Clone)]
pub struct StartRequirementInput {
    pub project_id: String,
    pub title: String,
    pub description: String,
    pub target_repo_ids: Vec<String>,
    pub workflow_yaml: Option<String>,
}

#[derive(Debug, Clone)]
pub struct StartedRun {
    pub requirement: Requirement,
    pub run: Run,
    pub initial_attempt: StageAttempt,
    pub bundle_hash: String,
}

#[derive(Debug, Clone)]
pub struct StageAdvanceOutcome {
    pub decision: DagDecision,
    pub launched_attempt: Option<StageAttempt>,
    pub opened_gate: Option<GateRecord>,
    pub arch_report: Option<ArchCheckReport>,
    pub docs_summary: Option<DocsCheckSummary>,
}

/// Trait-only Factory Orchestrator composing `NodeTransport`, `MultiplexerAdapter`,
/// `HarnessAdapter`, `FactoryStore`, and `MemoryRepository` (RFC-003).
pub struct FactoryEngine {
    transport: Arc<dyn NodeTransport>,
    mux: Arc<dyn MultiplexerAdapter>,
    harness: Arc<dyn HarnessAdapter>,
    work_root: PathBuf,
    local_registry_root: Option<PathBuf>,
}

impl FactoryEngine {
    pub fn new(
        transport: Arc<dyn NodeTransport>,
        mux: Arc<dyn MultiplexerAdapter>,
        harness: Arc<dyn HarnessAdapter>,
        work_root: PathBuf,
        local_registry_root: Option<PathBuf>,
    ) -> Self {
        Self {
            transport,
            mux,
            harness,
            work_root,
            local_registry_root,
        }
    }

    /// Start a new concurrent Requirement across 1..N repositories:
    /// 1. Resolve Project, Repositories, WorkflowSpec, and Layer 1 `topology.yaml`.
    /// 2. Prepare isolated git worktrees + `.factory-workspace.json`.
    /// 3. Persist Requirement, Run (`Queued`), and initial StageAttempt (`Queued`).
    /// 4. Compile Layer 0–2 + FTS5 `memory-slice.md` and publish immutable Execution Bundle.
    /// 5. Spawn initial stage inside Multiplexer via HarnessAdapter and finalize atomically.
    pub async fn start_requirement(
        &self,
        store: &FactoryStore,
        input: StartRequirementInput,
    ) -> EngineResult<StartedRun> {
        if input.title.trim().is_empty() || input.description.trim().is_empty() {
            return Err(EngineError::InvalidState(
                "requirement title and description must be non-empty".into(),
            ));
        }

        let project = store
            .list_projects()?
            .into_iter()
            .find(|p| p.id == input.project_id)
            .ok_or_else(|| EngineError::NotFound {
                entity: "project",
                id: input.project_id.clone(),
            })?;

        let all_repos = store.list_repositories()?;
        let mut target_repos = Vec::with_capacity(input.target_repo_ids.len());
        for rid in &input.target_repo_ids {
            let repo = all_repos
                .iter()
                .find(|r| r.id == *rid && r.project_id == project.id)
                .cloned()
                .ok_or_else(|| EngineError::NotFound {
                    entity: "repository",
                    id: rid.clone(),
                })?;
            target_repos.push(repo);
        }
        if target_repos.is_empty() {
            return Err(EngineError::Workspace(WorkspaceError::EmptyRepos));
        }

        let workflow_yaml = input
            .workflow_yaml
            .unwrap_or_else(|| DEFAULT_WORKFLOW_YAML.to_string());
        let workflow = parse_and_validate_workflow(&workflow_yaml)?;
        let first_stage = &workflow.stages[0];

        let persona = resolve_persona(store, &first_stage.persona)?;

        let topology = load_optional_topology(&project);

        let now_ms = chrono::Utc::now().timestamp_millis();
        let short_id = &Uuid::new_v4().simple().to_string()[..8];
        let req_id = format!("req-{short_id}");
        let req_slug = format!("{}-{short_id}", slugify_short(&input.title));
        validate_safe_slug("req_slug", &req_slug)?;

        let wt_mgr = WorktreeManager::new(self.work_root.clone());
        let workspace = wt_mgr
            .prepare_workspace(
                self.transport.as_ref(),
                &project.slug,
                &req_id,
                &req_slug,
                &target_repos,
                topology.as_ref(),
            )
            .await?;

        let mut pr_set: Vec<PrSetEntry> = workspace
            .repos
            .iter()
            .map(|wt| PrSetEntry {
                repo_id: wt.repo_id.clone(),
                repo_slug: wt.slug.clone(),
                branch: wt.branch.clone(),
                pr_number: None,
                url: None,
                state: PrState::Draft,
                merge_order: topology
                    .as_ref()
                    .map(|t| t.merge_order_for(&wt.slug))
                    .unwrap_or(u32::MAX),
            })
            .collect();
        pr_set.sort_by_key(|e| (e.merge_order, e.repo_slug.clone()));

        let requirement = Requirement {
            id: req_id.clone(),
            project_id: project.id.clone(),
            slug: req_slug.clone(),
            title: input.title.trim().to_string(),
            description: input.description.trim().to_string(),
            target_repo_ids: input.target_repo_ids,
            status: RequirementStatus::Active,
            created_at_ms: now_ms,
        };
        let run_id = format!("run-{short_id}");
        let run = Run {
            id: run_id.clone(),
            requirement_id: req_id.clone(),
            workflow_id: workflow.id.clone(),
            workflow_yaml,
            status: RunStatus::Queued,
            current_stage: first_stage.id.clone(),
            workspace: workspace.clone(),
            pr_set,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };
        let attempt_id = format!("att-{short_id}-1");
        let attempt = StageAttempt {
            id: attempt_id.clone(),
            run_id: run_id.clone(),
            stage_id: first_stage.id.clone(),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: Some("initial".into()),
            node_id: self.transport.node_id().clone(),
            persona_id: persona.id.clone(),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            started_at_ms: now_ms,
            ended_at_ms: None,
        };

        store.upsert_requirement(&requirement)?;
        store.upsert_run(&run)?;
        store.upsert_stage_attempt(&attempt)?;

        let (finalized_attempt, bundle_hash) = self
            .launch_stage_attempt(
                store,
                &project,
                &requirement,
                &run,
                &attempt,
                &persona,
                &format!(
                    "# Stage: {}\n\n## Requirement: {}\n\n{}\n",
                    first_stage.id, requirement.title, requirement.description
                ),
            )
            .await?;

        let updated_run = store
            .list_runs()?
            .into_iter()
            .find(|r| r.id == run_id)
            .unwrap_or(run);

        Ok(StartedRun {
            requirement,
            run: updated_run,
            initial_attempt: finalized_attempt,
            bundle_hash,
        })
    }

    /// Evaluate checks and advance (or gate/backtrack/complete) a Run after a stage attempt completes.
    pub async fn advance_after_stage_completion(
        &self,
        store: &FactoryStore,
        run_id: &str,
        attempt_id: &str,
        llm_arch_report: Option<ArchCheckReport>,
        docs_diff_artifact: Option<&str>,
        memory_proposals_json: Option<&str>,
    ) -> EngineResult<StageAdvanceOutcome> {
        let (project, requirement, run, prior_attempts, completed_attempt) =
            load_run_context(store, run_id, attempt_id)?;
        let workflow = parse_and_validate_workflow(&run.workflow_yaml)?;
        let stage = find_stage(&workflow, &completed_attempt.stage_id)?;

        let mut arch_report = None;
        let mut docs_summary = None;
        let mut created_proposal_ids = Vec::new();
        let now_ms = chrono::Utc::now().timestamp_millis();

        // Run Cross-Architecture & Living-Docs checks when configured on this stage (e.g. `review`)
        let wants_arch = stage.checks.iter().any(|c| c == "cross-arch");
        let wants_docs = stage.checks.iter().any(|c| c == "living-docs");
        if wants_arch || wants_docs {
            let wt_mgr = WorktreeManager::new(self.work_root.clone());
            let diffs = wt_mgr
                .collect_workspace_diffs(self.transport.as_ref(), &run.workspace)
                .await?;
            let changed_files = diffs.all_changed_files();

            if wants_arch {
                let topology = load_optional_topology(&project);
                arch_report = Some(run_cross_arch_check(
                    topology.as_ref(),
                    &changed_files,
                    llm_arch_report,
                ));
            }
            if wants_docs {
                docs_summary = Some(evaluate_living_docs(&changed_files, docs_diff_artifact));
            }
        }

        if let Some(raw_proposals) = memory_proposals_json
            && !raw_proposals.trim().is_empty()
        {
            let proposals = parse_memory_proposals(raw_proposals, run_id, now_ms)?;
            for prop in proposals {
                created_proposal_ids.push(prop.id.clone());
                store.upsert_memory_proposal(&prop)?;
            }
        }

        let decision = decide_stage_completion(
            &workflow,
            &completed_attempt,
            &prior_attempts,
            arch_report.as_ref(),
            project.strict_arch_blocking,
        )?;

        self.apply_decision(
            store,
            &project,
            &requirement,
            &run,
            &workflow,
            &completed_attempt,
            decision,
            created_proposal_ids,
            arch_report,
            docs_summary,
        )
        .await
    }

    /// Advance or revise a Run after a human resolves a `StageApproval` gate (Plan or PR Sign-Off).
    pub async fn advance_after_stage_gate(
        &self,
        store: &FactoryStore,
        run_id: &str,
        attempt_id: &str,
        approved: bool,
    ) -> EngineResult<StageAdvanceOutcome> {
        let (project, requirement, run, prior_attempts, gated_attempt) =
            load_run_context(store, run_id, attempt_id)?;
        let workflow = parse_and_validate_workflow(&run.workflow_yaml)?;

        let decision = decide_stage_gate_resolution(
            &workflow,
            &gated_attempt.stage_id,
            &prior_attempts,
            approved,
        )?;

        self.apply_decision(
            store,
            &project,
            &requirement,
            &run,
            &workflow,
            &gated_attempt,
            decision,
            Vec::new(),
            None,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn apply_decision(
        &self,
        store: &FactoryStore,
        project: &Project,
        requirement: &Requirement,
        run: &Run,
        workflow: &WorkflowSpec,
        parent_attempt: &StageAttempt,
        decision: DagDecision,
        memory_proposal_ids: Vec<String>,
        arch_report: Option<ArchCheckReport>,
        docs_summary: Option<DocsCheckSummary>,
    ) -> EngineResult<StageAdvanceOutcome> {
        let now_ms = chrono::Utc::now().timestamp_millis();

        match &decision {
            DagDecision::HoldForTakeover => Ok(StageAdvanceOutcome {
                decision,
                launched_attempt: None,
                opened_gate: None,
                arch_report,
                docs_summary,
            }),
            DagDecision::OpenStageGate { stage_id, .. } => {
                let artifact_ids: Vec<String> = store
                    .list_artifacts()?
                    .into_iter()
                    .filter(|a| a.attempt_id == parent_attempt.id)
                    .map(|a| a.id)
                    .collect();
                let gate = GateRecord {
                    id: format!(
                        "gate-{}-{}",
                        stage_id,
                        &Uuid::new_v4().simple().to_string()[..8]
                    ),
                    run_id: run.id.clone(),
                    attempt_id: parent_attempt.id.clone(),
                    gate_type: GateType::StageApproval,
                    status: GateStatus::Pending,
                    request: GatePayload::StageApproval {
                        stage_id: stage_id.clone(),
                        artifact_ids,
                        memory_proposal_ids,
                    },
                    response: None,
                    created_at_ms: now_ms,
                    resolved_at_ms: None,
                };
                let (record, _) = store.register_gate_and_transition(&gate, now_ms)?;
                Ok(StageAdvanceOutcome {
                    decision,
                    launched_attempt: None,
                    opened_gate: Some(record),
                    arch_report,
                    docs_summary,
                })
            }
            DagDecision::AdvanceStage {
                next_stage_id: target_stage_id,
                next_attempt_no,
                reason,
            }
            | DagDecision::BacktrackStage {
                target_stage_id,
                next_attempt_no,
                reason,
            } => {
                let target_stage = find_stage(workflow, target_stage_id)?;
                let persona = resolve_persona(store, &target_stage.persona)?;
                let new_attempt_id = format!(
                    "att-{}-{}-{}",
                    &Uuid::new_v4().simple().to_string()[..6],
                    target_stage_id,
                    next_attempt_no
                );
                let next_attempt = StageAttempt {
                    id: new_attempt_id,
                    run_id: run.id.clone(),
                    stage_id: target_stage_id.clone(),
                    attempt_no: *next_attempt_no,
                    parent_attempt_id: Some(parent_attempt.id.clone()),
                    transition_reason: Some(reason.clone()),
                    node_id: self.transport.node_id().clone(),
                    persona_id: persona.id.clone(),
                    mux_handle: None,
                    last_event_offset: 0,
                    status: StageAttemptStatus::Queued,
                    verdict: None,
                    started_at_ms: now_ms,
                    ended_at_ms: None,
                };
                store.upsert_stage_attempt(&next_attempt)?;
                store.update_run_status(
                    &run.id,
                    RunStatus::Queued,
                    Some(target_stage_id),
                    now_ms,
                )?;

                let prompt = format!(
                    "# Stage: {} (Attempt #{})\nTransition: {}\n\n## Requirement: {}\n\n{}\n",
                    target_stage_id,
                    next_attempt_no,
                    reason,
                    requirement.title,
                    requirement.description
                );
                let (launched, _) = self
                    .launch_stage_attempt(
                        store,
                        project,
                        requirement,
                        run,
                        &next_attempt,
                        &persona,
                        &prompt,
                    )
                    .await?;

                Ok(StageAdvanceOutcome {
                    decision,
                    launched_attempt: Some(launched),
                    opened_gate: None,
                    arch_report,
                    docs_summary,
                })
            }
            DagDecision::EscalateRetryExhausted { .. } => {
                store.update_run_status(&run.id, RunStatus::NeedsIntervention, None, now_ms)?;
                Ok(StageAdvanceOutcome {
                    decision,
                    launched_attempt: None,
                    opened_gate: None,
                    arch_report,
                    docs_summary,
                })
            }
            DagDecision::EscalateNeedsHuman { .. } => {
                store.update_run_status(&run.id, RunStatus::WaitingForHuman, None, now_ms)?;
                Ok(StageAdvanceOutcome {
                    decision,
                    launched_attempt: None,
                    opened_gate: None,
                    arch_report,
                    docs_summary,
                })
            }
            DagDecision::CompleteRun => {
                store.update_run_status(&run.id, RunStatus::Completed, None, now_ms)?;
                Ok(StageAdvanceOutcome {
                    decision,
                    launched_attempt: None,
                    opened_gate: None,
                    arch_report,
                    docs_summary,
                })
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn launch_stage_attempt(
        &self,
        store: &FactoryStore,
        project: &Project,
        requirement: &Requirement,
        run: &Run,
        attempt: &StageAttempt,
        persona: &ResolvedPersona,
        stage_prompt: &str,
    ) -> EngineResult<(StageAttempt, String)> {
        // Compile Layer 0–2 + FTS5 memory slice
        let all_docs = store.list_memory_docs()?;
        let fts_query = sanitize_fts_query(&requirement.title);
        let fts_hits = if fts_query.is_empty() {
            Vec::new()
        } else {
            store.search_memory(&fts_query, 5).unwrap_or_default()
        };
        let repo_scopes: Vec<ScopeRef> = run
            .workspace
            .repos
            .iter()
            .map(|wt| ScopeRef::new(&wt.repo_id, &wt.slug))
            .collect();
        let mem_slice = compile_memory_slice(
            &all_docs,
            &ScopeRef::new(&project.id, &project.slug),
            &repo_scopes,
            &fts_hits,
            DEFAULT_MEMORY_SLICE_MAX_CHARS,
        );

        // Build & push content-addressed Execution Bundle (with O(1) hash cache hit)
        let bundle_builder =
            BundleBuilder::new(self.work_root.clone(), self.local_registry_root.clone());
        let published = bundle_builder
            .build_and_publish(
                self.transport.as_ref(),
                persona,
                &mem_slice.markdown,
                &attempt.stage_id,
                stage_prompt,
            )
            .await?;

        let stage_dir = self.work_root.join("stages").join(&attempt.id);
        let launch_cfg = StageLaunchConfig {
            stage_run_id: attempt.id.clone(),
            workspace: run.workspace.clone(),
            bundle_dir: published.remote_dir.to_string_lossy().into_owned(),
            stage_dir: stage_dir.to_string_lossy().into_owned(),
            session_id: format!("pi-{}", attempt.id),
            persona: persona.clone(),
            initial_prompt: stage_prompt.to_string(),
            budget_cap_usd: persona.stage_budget_cap_usd,
            trust_project_pi: project.trust_project_pi,
        };

        let session_label = format!("{}-{}", project.slug, requirement.slug);
        let window_label = format!("{}-{}", attempt.stage_id, attempt.attempt_no);

        let prepared = self
            .harness
            .prepare_env(self.transport.as_ref(), &launch_cfg, &mem_slice.markdown)
            .await?;
        let spawn_spec =
            self.harness
                .build_spawn_spec(&launch_cfg, &prepared, &session_label, &window_label)?;
        let mux_session = self
            .mux
            .ensure_session(&session_label, &run.workspace.active_cwd)
            .await?;
        let mux_handle = self.mux.spawn_block(&mux_session, spawn_spec).await?;

        let started_ts = chrono::Utc::now().timestamp_millis();
        store.finalize_stage_launch(&run.id, &attempt.id, &mux_handle, started_ts)?;

        let finalized = store
            .list_stage_attempts(Some(&run.id))?
            .into_iter()
            .find(|a| a.id == attempt.id)
            .unwrap_or_else(|| {
                let mut a = attempt.clone();
                a.mux_handle = Some(mux_handle);
                a.status = StageAttemptStatus::Running;
                a
            });

        Ok((finalized, published.bundle_hash))
    }
}

fn load_run_context(
    store: &FactoryStore,
    run_id: &str,
    attempt_id: &str,
) -> EngineResult<(Project, Requirement, Run, Vec<StageAttempt>, StageAttempt)> {
    let run = store
        .list_runs()?
        .into_iter()
        .find(|r| r.id == run_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "run",
            id: run_id.to_string(),
        })?;
    let requirement = store
        .list_requirements()?
        .into_iter()
        .find(|r| r.id == run.requirement_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "requirement",
            id: run.requirement_id.clone(),
        })?;
    let project = store
        .list_projects()?
        .into_iter()
        .find(|p| p.id == requirement.project_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "project",
            id: requirement.project_id.clone(),
        })?;
    let prior_attempts = store.list_stage_attempts(Some(run_id))?;
    let attempt = prior_attempts
        .iter()
        .find(|a| a.id == attempt_id)
        .cloned()
        .ok_or_else(|| EngineError::NotFound {
            entity: "stage_attempt",
            id: attempt_id.to_string(),
        })?;
    Ok((project, requirement, run, prior_attempts, attempt))
}

fn resolve_persona(store: &FactoryStore, persona_id: &str) -> EngineResult<ResolvedPersona> {
    let personas = store.list_personas()?;
    personas
        .iter()
        .find(|p| p.id == persona_id)
        .cloned()
        .or_else(|| personas.into_iter().next())
        .ok_or_else(|| EngineError::NotFound {
            entity: "persona",
            id: persona_id.to_string(),
        })
}

fn load_optional_topology(project: &Project) -> Option<TopologyConfig> {
    let repo = MemoryRepository::open(&project.memory_root).ok()?;
    TopologyConfig::load_from_repo(&repo, &project.slug)
        .ok()
        .flatten()
}

fn sanitize_fts_query(title: &str) -> String {
    title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| tok.len() >= 3)
        .take(6)
        .collect::<Vec<_>>()
        .join(" OR ")
}

fn slugify_short(input: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "req".to_string()
    } else {
        trimmed.chars().take(32).collect()
    }
}
