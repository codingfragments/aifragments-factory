use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use factory_domain::*;
use factory_harness::HarnessAdapter;
use factory_memory::{
    DEFAULT_MEMORY_SLICE_MAX_CHARS, MemoryRepository, ScopeRef, TopologyConfig,
    compile_memory_slice, sha256_hex,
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
/// `HarnessAdapter`, `FactoryStore` (via short-lived `Mutex` guards — never held across `.await`),
/// and `MemoryRepository` (RFC-003).
pub struct FactoryEngine {
    transport: Arc<dyn NodeTransport>,
    mux: Arc<dyn MultiplexerAdapter>,
    harness: Arc<dyn HarnessAdapter>,
    work_root: PathBuf,
    local_registry_root: Option<PathBuf>,
}

fn with_store<T>(
    store: &Mutex<FactoryStore>,
    f: impl FnOnce(&FactoryStore) -> EngineResult<T>,
) -> EngineResult<T> {
    let guard = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;
    f(&guard)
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

    /// Start a new concurrent Requirement across 1..N repositories with isolated git worktrees
    /// and a full 6-stage state-machine DAG.
    pub async fn start_requirement(
        &self,
        store: &Mutex<FactoryStore>,
        input: StartRequirementInput,
    ) -> EngineResult<StartedRun> {
        if input.title.trim().is_empty() || input.description.trim().is_empty() {
            return Err(EngineError::InvalidState(
                "requirement title and description must be non-empty".into(),
            ));
        }

        let workflow_yaml = input
            .workflow_yaml
            .unwrap_or_else(|| DEFAULT_WORKFLOW_YAML.to_string());
        let workflow = parse_and_validate_workflow(&workflow_yaml)?;
        let first_stage = workflow.stages[0].clone();

        let (project, target_repos, first_persona) = with_store(store, |s| {
            let project = s
                .list_projects()?
                .into_iter()
                .find(|p| p.id == input.project_id)
                .ok_or_else(|| EngineError::NotFound {
                    entity: "project",
                    id: input.project_id.clone(),
                })?;

            let all_repos = s.list_repositories()?;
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

            // Validate EVERY workflow stage Persona before creating worktrees.
            for stage in &workflow.stages {
                let _ = resolve_persona_strict(s, &stage.persona)?;
            }
            let first_persona = resolve_persona_strict(s, &first_stage.persona)?;
            Ok((project, target_repos, first_persona))
        })?;

        let topology = load_optional_topology(&project)?;

        let now_ms = chrono::Utc::now().timestamp_millis();
        let req_uuid = Uuid::new_v4().simple().to_string();
        let run_uuid = Uuid::new_v4().simple().to_string();
        let att_uuid = Uuid::new_v4().simple().to_string();

        let req_id = format!("req-{req_uuid}");
        let req_slug = format!("{}-{}", slugify_short(&input.title), &req_uuid[..8]);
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

        let requirement = Requirement {
            id: req_id.clone(),
            project_id: project.id.clone(),
            slug: req_slug.clone(),
            title: input.title.trim().to_string(),
            description: input.description.trim().to_string(),
            target_repo_ids: input.target_repo_ids,
            workflow_family: "feature-sdlc".into(),
            status: RequirementStatus::Active,
            created_at_ms: now_ms,
        };
        let run_id = format!("run-{run_uuid}");
        let run = Run {
            id: run_id.clone(),
            requirement_id: req_id.clone(),
            workflow_id: workflow.id.clone(),
            workflow_yaml,
            status: RunStatus::Queued,
            current_stage: first_stage.id.clone(),
            workspace: workspace.clone(),
            pr_set: Vec::new(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };
        let attempt_id = format!("att-{att_uuid}");
        let attempt = StageAttempt {
            id: attempt_id.clone(),
            run_id: run_id.clone(),
            change_id: None,
            stage_id: first_stage.id.clone(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::from_legacy_stage_id(&first_stage.id),
            stage_label: Some(first_stage.id.clone()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: Some("initial".into()),
            node_id: Some(self.transport.node_id().clone()),
            persona_id: Some(first_persona.id.clone()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
            started_at_ms: now_ms,
            ended_at_ms: None,
        };

        if let Err(err) = with_store(store, |s| {
            Ok(s.create_requirement_run_intent(&requirement, &run, &attempt)?)
        }) {
            let _ = wt_mgr
                .cleanup_workspace(self.transport.as_ref(), &workspace, &target_repos)
                .await;
            return Err(err);
        }

        let launch_res = self
            .launch_stage_attempt(
                store,
                &project,
                &requirement,
                &run,
                &attempt,
                &first_persona,
                &format!(
                    "# Stage: {}\n\n## Requirement: {}\n\n{}\n",
                    first_stage.id, requirement.title, requirement.description
                ),
            )
            .await;

        let (finalized_attempt, bundle_hash) = match launch_res {
            Ok(ok) => ok,
            Err(err) => {
                let _ = with_store(store, |s| {
                    Ok(s.record_attempt_launch_failure(
                        &run_id,
                        &attempt_id,
                        chrono::Utc::now().timestamp_millis(),
                    )?)
                });
                return Err(err);
            }
        };

        let updated_run = with_store(store, |s| {
            Ok(s.list_runs()?
                .into_iter()
                .find(|r| r.id == run_id)
                .unwrap_or(run))
        })?;

        Ok(StartedRun {
            requirement,
            run: updated_run,
            initial_attempt: finalized_attempt,
            bundle_hash,
        })
    }

    /// Evaluate checks and atomically advance (or gate/backtrack/complete) a Run after stage completion.
    pub async fn advance_after_stage_completion(
        &self,
        store: &Mutex<FactoryStore>,
        run_id: &str,
        attempt_id: &str,
        llm_arch_report: Option<ArchCheckReport>,
        docs_diff_artifact: Option<&str>,
        memory_proposals_json: Option<&str>,
    ) -> EngineResult<StageAdvanceOutcome> {
        let (project, requirement, run, prior_attempts, completed_attempt) =
            with_store(store, |s| {
                let ctx = load_run_context(s, run_id, attempt_id)?;
                if ctx.2.status != RunStatus::PausedForTakeover
                    && ctx.4.status != StageAttemptStatus::PausedForTakeover
                {
                    s.check_attempt_consumable(run_id, attempt_id)?;
                }
                Ok(ctx)
            })?;

        if run.status == RunStatus::PausedForTakeover
            || completed_attempt.status == StageAttemptStatus::PausedForTakeover
        {
            return Ok(StageAdvanceOutcome {
                decision: DagDecision::HoldForTakeover,
                launched_attempt: None,
                opened_gate: None,
                arch_report: None,
                docs_summary: None,
            });
        }

        let workflow = parse_and_validate_workflow(&run.workflow_yaml)?;
        let stage = find_stage(&workflow, &completed_attempt.stage_id)?;

        let mut arch_report = None;
        let mut docs_summary = None;
        let mut evaluated_artifacts: Vec<ArtifactRecord> = Vec::new();
        let mut reconciled_pr_set: Option<Vec<PrSetEntry>> = None;
        let now_ms = chrono::Utc::now().timestamp_millis();

        let wants_arch = stage.checks.iter().any(|c| c == "cross-arch");
        let wants_docs = stage.checks.iter().any(|c| c == "living-docs");
        if wants_arch || wants_docs {
            let wt_mgr = WorktreeManager::new(self.work_root.clone());
            let diffs = wt_mgr
                .collect_workspace_diffs(self.transport.as_ref(), &run.workspace)
                .await?;
            let changed_files = diffs.all_changed_files();
            let changed_entries = diffs.all_changed_entries();
            let incomplete_reasons = diffs.incomplete_coverage_reasons();
            let topology = load_optional_topology(&project)?;

            let dirty_slugs = diffs.dirty_repo_slugs();
            let mut pr_set: Vec<PrSetEntry> = run
                .workspace
                .repos
                .iter()
                .filter(|wt| dirty_slugs.contains(&wt.slug))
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
            reconciled_pr_set = Some(pr_set);

            let stage_artifacts_dir = self
                .work_root
                .join("stages")
                .join(&completed_attempt.id)
                .join("artifacts");

            if wants_arch {
                let report = run_cross_arch_check(
                    topology.as_ref(),
                    &changed_files,
                    &incomplete_reasons,
                    llm_arch_report,
                );
                let bytes = serde_json::to_vec_pretty(&report)?;
                let sha = sha256_hex(&bytes);
                let file_name = format!("engine-arch-check-{}.json", &sha[..16]);
                let rel_path = format!("artifacts/{file_name}");
                let art_id = format!(
                    "art-arch-{}",
                    &sha256_hex(format!("{}:{sha}", completed_attempt.id).as_bytes())[..16]
                );
                self.transport
                    .write_file_atomic(&stage_artifacts_dir.join(&file_name), &bytes)
                    .await?;
                evaluated_artifacts.push(ArtifactRecord {
                    id: art_id,
                    attempt_id: completed_attempt.id.clone(),
                    name: "engine-arch-check.json".into(),
                    sha256: sha,
                    rel_path,
                    mime_type: "application/json".into(),
                    created_at_ms: now_ms,
                });
                arch_report = Some(report);
            }
            if wants_docs {
                let summary = evaluate_living_docs(&changed_entries, docs_diff_artifact);
                let bytes = serde_json::to_vec_pretty(&summary)?;
                let sha = sha256_hex(&bytes);
                let file_name = format!("engine-docs-check-{}.json", &sha[..16]);
                let rel_path = format!("artifacts/{file_name}");
                let art_id = format!(
                    "art-docs-{}",
                    &sha256_hex(format!("{}:{sha}", completed_attempt.id).as_bytes())[..16]
                );
                self.transport
                    .write_file_atomic(&stage_artifacts_dir.join(&file_name), &bytes)
                    .await?;
                evaluated_artifacts.push(ArtifactRecord {
                    id: art_id,
                    attempt_id: completed_attempt.id.clone(),
                    name: "docs-check.json".into(),
                    sha256: sha,
                    rel_path,
                    mime_type: "application/json".into(),
                    created_at_ms: now_ms,
                });
                docs_summary = Some(summary);
            }
        }

        let decision = decide_stage_completion(
            &workflow,
            &completed_attempt,
            &prior_attempts,
            arch_report.as_ref(),
            project.strict_arch_blocking,
        )?;

        if decision == DagDecision::HoldForTakeover {
            return Ok(StageAdvanceOutcome {
                decision,
                launched_attempt: None,
                opened_gate: None,
                arch_report,
                docs_summary,
            });
        }

        let parsed_proposals = if let Some(raw_proposals) = memory_proposals_json
            && !raw_proposals.trim().is_empty()
        {
            parse_memory_proposals(raw_proposals, run_id, &completed_attempt.id, now_ms)?
        } else {
            Vec::new()
        };

        self.apply_completion_decision(
            store,
            &project,
            &requirement,
            &run,
            &workflow,
            &completed_attempt,
            decision,
            reconciled_pr_set.as_deref(),
            &evaluated_artifacts,
            &parsed_proposals,
            arch_report,
            docs_summary,
        )
        .await
    }

    /// Advance or revise a Run strictly from a persisted, resolved, unconsumed `StageApproval` gate.
    pub async fn advance_after_stage_gate(
        &self,
        store: &Mutex<FactoryStore>,
        run_id: &str,
        gate_id: &str,
    ) -> EngineResult<StageAdvanceOutcome> {
        let (approved, project, requirement, run, prior_attempts, gated_attempt) =
            with_store(store, |s| {
                let (gate, approved) = s.load_consumable_stage_approval_gate(run_id, gate_id)?;
                let (p, req, r, prior, att) = load_run_context(s, run_id, &gate.attempt_id)?;
                Ok((approved, p, req, r, prior, att))
            })?;

        if run.status == RunStatus::PausedForTakeover
            || gated_attempt.status == StageAttemptStatus::PausedForTakeover
        {
            return Ok(StageAdvanceOutcome {
                decision: DagDecision::HoldForTakeover,
                launched_attempt: None,
                opened_gate: None,
                arch_report: None,
                docs_summary: None,
            });
        }

        let workflow = parse_and_validate_workflow(&run.workflow_yaml)?;
        let decision = decide_stage_gate_resolution(
            &workflow,
            &gated_attempt.stage_id,
            &prior_attempts,
            approved,
        )?;
        let now_ms = chrono::Utc::now().timestamp_millis();

        match &decision {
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
                let target_stage = find_stage(&workflow, target_stage_id)?;
                let (persona, next_attempt) = with_store(store, |s| {
                    let persona = resolve_persona_strict(s, &target_stage.persona)?;
                    let next_attempt = StageAttempt {
                        id: format!("att-{}", Uuid::new_v4().simple()),
                        run_id: run.id.clone(),
                        change_id: gated_attempt.change_id.clone(),
                        stage_id: target_stage_id.clone(),
                        stage_kind: StageKind::Harness,
                        board_column: SemanticBoardColumn::from_legacy_stage_id(target_stage_id),
                        stage_label: Some(target_stage_id.clone()),
                        attempt_no: *next_attempt_no,
                        parent_attempt_id: Some(gated_attempt.id.clone()),
                        transition_reason: Some(reason.clone()),
                        node_id: Some(self.transport.node_id().clone()),
                        persona_id: Some(persona.id.clone()),
                        mux_handle: None,
                        last_event_offset: 0,
                        status: StageAttemptStatus::Queued,
                        verdict: None,
                        outcome_transition: None,
                        started_at_ms: now_ms,
                        ended_at_ms: None,
                    };
                    s.consume_stage_gate_and_transition(
                        run_id,
                        gate_id,
                        Some(&next_attempt),
                        now_ms,
                    )?;
                    Ok((persona, next_attempt))
                })?;

                let prompt = format!(
                    "# Stage: {} (Attempt #{})\nTransition: {}\n\n## Requirement: {}\n\n{}\n",
                    target_stage_id,
                    next_attempt_no,
                    reason,
                    requirement.title,
                    requirement.description
                );
                let launched = match self
                    .launch_stage_attempt(
                        store,
                        &project,
                        &requirement,
                        &run,
                        &next_attempt,
                        &persona,
                        &prompt,
                    )
                    .await
                {
                    Ok((att, _)) => att,
                    Err(err) => {
                        let _ = with_store(store, |s| {
                            Ok(s.record_attempt_launch_failure(
                                &run.id,
                                &next_attempt.id,
                                chrono::Utc::now().timestamp_millis(),
                            )?)
                        });
                        return Err(err);
                    }
                };

                Ok(StageAdvanceOutcome {
                    decision,
                    launched_attempt: Some(launched),
                    opened_gate: None,
                    arch_report: None,
                    docs_summary: None,
                })
            }
            DagDecision::CompleteRun => {
                with_store(store, |s| {
                    Ok(s.consume_stage_gate_and_transition(run_id, gate_id, None, now_ms)?)
                })?;
                Ok(StageAdvanceOutcome {
                    decision,
                    launched_attempt: None,
                    opened_gate: None,
                    arch_report: None,
                    docs_summary: None,
                })
            }
            other => Err(EngineError::InvalidState(format!(
                "unexpected gate resolution decision `{other:?}`"
            ))),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn apply_completion_decision(
        &self,
        store: &Mutex<FactoryStore>,
        project: &Project,
        requirement: &Requirement,
        run: &Run,
        workflow: &WorkflowSpec,
        parent_attempt: &StageAttempt,
        decision: DagDecision,
        pr_set: Option<&[PrSetEntry]>,
        artifacts: &[ArtifactRecord],
        proposals: &[MemoryProposal],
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
                let record = with_store(store, |s| {
                    let mut artifact_ids: Vec<String> = s
                        .list_artifacts()?
                        .into_iter()
                        .filter(|a| a.attempt_id == parent_attempt.id)
                        .map(|a| a.id)
                        .collect();
                    for art in artifacts {
                        if !artifact_ids.contains(&art.id) {
                            artifact_ids.push(art.id.clone());
                        }
                    }
                    let proposal_ids: Vec<String> =
                        proposals.iter().map(|p| p.id.clone()).collect();
                    let gate = GateRecord {
                        id: format!("gate-{}", Uuid::new_v4().simple()),
                        run_id: run.id.clone(),
                        attempt_id: parent_attempt.id.clone(),
                        gate_type: GateType::StageApproval,
                        status: GateStatus::Pending,
                        request: GatePayload::StageApproval {
                            stage_id: stage_id.clone(),
                            artifact_ids,
                            memory_proposal_ids: proposal_ids,
                        },
                        response: None,
                        created_at_ms: now_ms,
                        resolved_at_ms: None,
                    };
                    Ok(s.transition_completed_attempt_to_gate(
                        &run.id,
                        &parent_attempt.id,
                        &gate,
                        pr_set,
                        artifacts,
                        proposals,
                        now_ms,
                    )?)
                })?;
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
                let (persona, next_attempt) = with_store(store, |s| {
                    let persona = resolve_persona_strict(s, &target_stage.persona)?;
                    let next_attempt = StageAttempt {
                        id: format!("att-{}", Uuid::new_v4().simple()),
                        run_id: run.id.clone(),
                        change_id: parent_attempt.change_id.clone(),
                        stage_id: target_stage_id.clone(),
                        stage_kind: StageKind::Harness,
                        board_column: SemanticBoardColumn::from_legacy_stage_id(target_stage_id),
                        stage_label: Some(target_stage_id.clone()),
                        attempt_no: *next_attempt_no,
                        parent_attempt_id: Some(parent_attempt.id.clone()),
                        transition_reason: Some(reason.clone()),
                        node_id: Some(self.transport.node_id().clone()),
                        persona_id: Some(persona.id.clone()),
                        mux_handle: None,
                        last_event_offset: 0,
                        status: StageAttemptStatus::Queued,
                        verdict: None,
                        outcome_transition: None,
                        started_at_ms: now_ms,
                        ended_at_ms: None,
                    };
                    s.transition_completed_attempt_to_next(
                        &run.id,
                        &parent_attempt.id,
                        &next_attempt,
                        pr_set,
                        artifacts,
                        proposals,
                        now_ms,
                    )?;
                    Ok((persona, next_attempt))
                })?;

                let prompt = format!(
                    "# Stage: {} (Attempt #{})\nTransition: {}\n\n## Requirement: {}\n\n{}\n",
                    target_stage_id,
                    next_attempt_no,
                    reason,
                    requirement.title,
                    requirement.description
                );
                let launched = match self
                    .launch_stage_attempt(
                        store,
                        project,
                        requirement,
                        run,
                        &next_attempt,
                        &persona,
                        &prompt,
                    )
                    .await
                {
                    Ok((att, _)) => att,
                    Err(err) => {
                        let _ = with_store(store, |s| {
                            Ok(s.record_attempt_launch_failure(
                                &run.id,
                                &next_attempt.id,
                                chrono::Utc::now().timestamp_millis(),
                            )?)
                        });
                        return Err(err);
                    }
                };

                Ok(StageAdvanceOutcome {
                    decision,
                    launched_attempt: Some(launched),
                    opened_gate: None,
                    arch_report,
                    docs_summary,
                })
            }
            DagDecision::EscalateRetryExhausted { .. }
            | DagDecision::EscalateUnroutableBlocker { .. } => {
                with_store(store, |s| {
                    Ok(s.transition_completed_attempt_terminal(
                        &run.id,
                        &parent_attempt.id,
                        RunStatus::NeedsIntervention,
                        RequirementStatus::WaitingForHuman,
                        pr_set,
                        artifacts,
                        proposals,
                        now_ms,
                    )?)
                })?;
                Ok(StageAdvanceOutcome {
                    decision,
                    launched_attempt: None,
                    opened_gate: None,
                    arch_report,
                    docs_summary,
                })
            }
            DagDecision::EscalateNeedsHuman { .. } => {
                with_store(store, |s| {
                    Ok(s.transition_completed_attempt_terminal(
                        &run.id,
                        &parent_attempt.id,
                        RunStatus::WaitingForHuman,
                        RequirementStatus::WaitingForHuman,
                        pr_set,
                        artifacts,
                        proposals,
                        now_ms,
                    )?)
                })?;
                Ok(StageAdvanceOutcome {
                    decision,
                    launched_attempt: None,
                    opened_gate: None,
                    arch_report,
                    docs_summary,
                })
            }
            DagDecision::CompleteRun => {
                with_store(store, |s| {
                    Ok(s.transition_completed_attempt_terminal(
                        &run.id,
                        &parent_attempt.id,
                        RunStatus::Completed,
                        RequirementStatus::Completed,
                        pr_set,
                        artifacts,
                        proposals,
                        now_ms,
                    )?)
                })?;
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
        store: &Mutex<FactoryStore>,
        project: &Project,
        requirement: &Requirement,
        run: &Run,
        attempt: &StageAttempt,
        persona: &ResolvedPersona,
        stage_prompt: &str,
    ) -> EngineResult<(StageAttempt, String)> {
        let (all_docs, fts_hits) = with_store(store, |s| {
            let all_docs = s.list_memory_docs()?;
            let combined_query_text = format!("{} {}", requirement.title, requirement.description);
            let fts_query = sanitize_fts_query(&combined_query_text);
            let fts_hits = if fts_query.is_empty() {
                Vec::new()
            } else {
                s.search_memory(&fts_query, 5)?
            };
            Ok((all_docs, fts_hits))
        })?;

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
        let finalized = with_store(store, |s| {
            s.finalize_stage_launch(&run.id, &attempt.id, &mux_handle, started_ts)?;
            Ok(s.list_stage_attempts(Some(&run.id))?
                .into_iter()
                .find(|a| a.id == attempt.id)
                .unwrap_or_else(|| {
                    let mut a = attempt.clone();
                    a.mux_handle = Some(mux_handle);
                    a.status = StageAttemptStatus::Running;
                    a
                }))
        })?;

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

fn resolve_persona_strict(store: &FactoryStore, persona_id: &str) -> EngineResult<ResolvedPersona> {
    store
        .list_personas()?
        .into_iter()
        .find(|p| p.id == persona_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "persona",
            id: persona_id.to_string(),
        })
}

fn load_optional_topology(project: &Project) -> EngineResult<Option<TopologyConfig>> {
    if project.memory_root.trim().is_empty() {
        return Ok(None);
    }
    let root_path = std::path::Path::new(&project.memory_root);
    if !root_path.exists() {
        return Ok(None);
    }
    let repo = MemoryRepository::open(root_path)?;
    Ok(TopologyConfig::load_from_repo(&repo, &project.slug)?)
}

fn sanitize_fts_query(text: &str) -> String {
    let mut seen = std::collections::BTreeSet::new();
    let mut terms = Vec::new();
    for tok in text.split(|c: char| !c.is_ascii_alphanumeric()) {
        let lower = tok.to_ascii_lowercase();
        if lower.len() >= 3 && seen.insert(lower.clone()) {
            terms.push(lower);
            if terms.len() >= 8 {
                break;
            }
        }
    }
    terms.join(" OR ")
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
