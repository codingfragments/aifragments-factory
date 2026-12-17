use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use factory_domain::*;
use factory_harness::HarnessAdapter;
use factory_memory::{
    DEFAULT_MEMORY_SLICE_MAX_CHARS, MemoryRepository, ScopeRef, TopologyConfig,
    compile_memory_slice, sha256_hex,
};
use factory_mux::MultiplexerAdapter;
use factory_plugins::{PrMergeRequest, PrPollRequest, PrSensorPlugin};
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
use crate::plan_v2::{
    ReplanOutcome, order_changes_by_plan, parse_and_validate_plan_yaml, select_ready_changes,
    supersede_active_plan_for_replan,
};
use crate::restack::{
    RestackOutcome, materialize_resolved_diff_for_merge_verifier, restack_change_repo_pr,
};
use crate::sensor::{SensorEvaluationOutcome, poll_and_evaluate_external_wait};
use crate::v2_runtime::{
    V2TransitionTarget, build_human_stage_and_gate, build_wait_stage_and_external_wait,
    find_stage_v2, resolve_attempt_v2_transition_target, resolve_transition_target_from_key,
};
use crate::workflow_v2::{
    is_legacy_v1_yaml, parse_and_validate_workflow_v2, workflow_needs_implicit_singleton_change,
};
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
    pr_plugin: Option<Arc<dyn PrSensorPlugin>>,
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
            pr_plugin: None,
        }
    }

    pub fn with_pr_plugin(mut self, plugin: Arc<dyn PrSensorPlugin>) -> Self {
        self.pr_plugin = Some(plugin);
        self
    }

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
            .clone()
            .unwrap_or_else(|| DEFAULT_WORKFLOW_YAML.to_string());
        if !is_legacy_v1_yaml(&workflow_yaml) {
            return self.start_requirement_v2(store, input, workflow_yaml).await;
        }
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

        if !is_legacy_v1_yaml(&run.workflow_yaml) {
            return self
                .advance_after_stage_completion_v2(
                    store,
                    &project,
                    &requirement,
                    &run,
                    &prior_attempts,
                    &completed_attempt,
                )
                .await;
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

        // P1 #2: Resolve Change-isolated workspace when launching a Change-scoped attempt so
        // concurrent Changes execute in their own isolated git worktrees (NOT shared `run.workspace`)!
        let (active_workspace, change_slug_opt) = if let Some(ref cid) = attempt.change_id {
            with_store(store, |s| {
                let ch = s
                    .list_changes(Some(&run.id), None)?
                    .into_iter()
                    .find(|c| c.id == *cid);
                Ok(match ch {
                    Some(c) => (c.workspace, Some(c.slug)),
                    None => (run.workspace.clone(), None),
                })
            })?
        } else {
            (run.workspace.clone(), None)
        };

        let repo_scopes: Vec<ScopeRef> = active_workspace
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
            workspace: active_workspace.clone(),
            bundle_dir: published.remote_dir.to_string_lossy().into_owned(),
            stage_dir: stage_dir.to_string_lossy().into_owned(),
            session_id: format!("pi-{}", attempt.id),
            persona: persona.clone(),
            initial_prompt: stage_prompt.to_string(),
            budget_cap_usd: persona.stage_budget_cap_usd,
            trust_project_pi: project.trust_project_pi,
        };

        let session_label = format!("{}-{}", project.slug, requirement.slug);
        let window_label = match change_slug_opt {
            Some(slug) => format!("{slug}-{}-{}", attempt.stage_id, attempt.attempt_no),
            None => format!("{}-{}", attempt.stage_id, attempt.attempt_no),
        };

        let prepared = self
            .harness
            .prepare_env(self.transport.as_ref(), &launch_cfg, &mem_slice.markdown)
            .await?;
        let spawn_spec =
            self.harness
                .build_spawn_spec(&launch_cfg, &prepared, &session_label, &window_label)?;
        let mux_session = self
            .mux
            .ensure_session(&session_label, &active_workspace.active_cwd)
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

    // ---- RFC-004 Production Workflow v2 Execution, Human-Stage Dispatch, Sensor Polling & Merge ----

    async fn start_requirement_v2(
        &self,
        store: &Mutex<FactoryStore>,
        input: StartRequirementInput,
        workflow_yaml: String,
    ) -> EngineResult<StartedRun> {
        let workflow = parse_and_validate_workflow_v2(&workflow_yaml)?;
        let first_stage = workflow.stages[0].clone();

        let (project, target_repos, first_persona_opt) = with_store(store, |s| {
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
            for st in &workflow.stages {
                if st.kind == StageKind::Harness
                    && let Some(ref pid) = st.persona
                {
                    let _ = resolve_persona_strict(s, pid)?;
                }
                for inner in &st.stages {
                    if inner.kind == StageKind::Harness
                        && let Some(ref pid) = inner.persona
                    {
                        let _ = resolve_persona_strict(s, pid)?;
                    }
                }
            }
            let first_persona_opt = if first_stage.kind == StageKind::Harness {
                Some(resolve_persona_strict(
                    s,
                    first_stage.persona.as_deref().unwrap_or_default(),
                )?)
            } else {
                None
            };
            Ok((project, target_repos, first_persona_opt))
        })?;

        let topology = load_optional_topology(&project)?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        let req_uuid = Uuid::new_v4().simple().to_string();
        let run_uuid = Uuid::new_v4().simple().to_string();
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
            target_repo_ids: input.target_repo_ids.clone(),
            workflow_family: workflow.workflow_family.clone(),
            status: RequirementStatus::Active,
            created_at_ms: now_ms,
        };
        let run_id = format!("run-{run_uuid}");
        let needs_singleton = workflow_needs_implicit_singleton_change(&workflow);
        let singleton_change_id = if needs_singleton {
            Some(format!("ch-{}", Uuid::new_v4().simple()))
        } else {
            None
        };

        let initial_run_status = match first_stage.kind {
            StageKind::Human => RunStatus::WaitingForHuman,
            StageKind::Wait => RunStatus::WaitingForExternal,
            _ => RunStatus::Queued,
        };
        let run = Run {
            id: run_id.clone(),
            requirement_id: req_id.clone(),
            workflow_id: workflow.id.clone(),
            workflow_yaml,
            status: initial_run_status,
            current_stage: first_stage.id.clone(),
            workspace: workspace.clone(),
            pr_set: Vec::new(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };

        let (attempt, maybe_gate, maybe_wait) = match first_stage.kind {
            StageKind::Human => {
                let (att, gate) = build_human_stage_and_gate(
                    &[],
                    &run_id,
                    singleton_change_id.as_deref(),
                    &first_stage,
                    None,
                    Some("initial_v2"),
                    vec![],
                    now_ms,
                );
                (att, Some(gate), None)
            }
            StageKind::Wait => {
                let (att, wait) = build_wait_stage_and_external_wait(
                    &[],
                    &run_id,
                    singleton_change_id.as_deref(),
                    &first_stage,
                    None,
                    Some("initial_v2"),
                    now_ms,
                )?;
                (att, None, Some(wait))
            }
            StageKind::Harness => {
                let p = first_persona_opt.as_ref().unwrap();
                let att = StageAttempt {
                    id: format!("att-{}", Uuid::new_v4().simple()),
                    run_id: run_id.clone(),
                    change_id: singleton_change_id.clone(),
                    stage_id: first_stage.id.clone(),
                    stage_kind: StageKind::Harness,
                    board_column: first_stage.board_column,
                    stage_label: first_stage
                        .label
                        .clone()
                        .or_else(|| Some(first_stage.id.clone())),
                    attempt_no: 1,
                    parent_attempt_id: None,
                    transition_reason: Some("initial_v2".into()),
                    node_id: Some(self.transport.node_id().clone()),
                    persona_id: Some(p.id.clone()),
                    mux_handle: None,
                    last_event_offset: 0,
                    status: StageAttemptStatus::Queued,
                    verdict: None,
                    outcome_transition: None,
                    started_at_ms: now_ms,
                    ended_at_ms: None,
                };
                (att, None, None)
            }
            StageKind::ChangeLoop => {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: workflow.id,
                    reason:
                        "workflow cannot begin directly with `change_loop` before a Plan exists"
                            .into(),
                });
            }
        };

        with_store(store, |s| {
            s.upsert_requirement(&requirement)?;
            s.upsert_run(&run)?;
            if let Some(ref cid) = singleton_change_id {
                let plan_id = format!("plan-{}", Uuid::new_v4().simple());
                s.upsert_plan(&Plan {
                    id: plan_id.clone(),
                    run_id: run_id.clone(),
                    version: 1,
                    implicit: true,
                    status: PlanStatus::Active,
                    summary: requirement.title.clone(),
                    plan_yaml: format!(
                        "plan_version: 1\nsummary: {:?}\nchanges:\n  - id: default\n    title: {:?}\n    target_repos: {:?}\n",
                        requirement.title, requirement.title, input.target_repo_ids
                    ),
                    delivery_override_json: None,
                    created_at_ms: now_ms,
                    approved_at_ms: Some(now_ms),
                })?;
                s.upsert_change(&Change {
                    id: cid.clone(),
                    run_id: run_id.clone(),
                    plan_id,
                    slug: "default".into(),
                    title: requirement.title.clone(),
                    target_repos: input.target_repo_ids.clone(),
                    depends_on: vec![],
                    acceptance_criteria: vec![],
                    workspace: workspace.clone(),
                    branch_strategy: workflow.delivery.branch_strategy,
                    status: ChangeStatus::Running,
                    current_stage: Some(first_stage.id.clone()),
                    review_cycle_count: 0,
                    created_at_ms: now_ms,
                    updated_at_ms: now_ms,
                    merged_at_ms: None,
                })?;
            }
            if let Some(ref gate) = maybe_gate {
                s.open_human_stage_and_gate_atomic(&attempt, gate, now_ms)?;
            } else if let Some(ref wait) = maybe_wait {
                s.open_wait_stage_and_external_wait_atomic(&attempt, wait, now_ms)?;
            } else {
                s.upsert_stage_attempt(&attempt)?;
            }
            Ok(())
        })?;

        if let Some(persona) = first_persona_opt {
            let prompt = build_v2_stage_prompt(&requirement, &first_stage.id, None);
            let (finalized_attempt, bundle_hash) = self
                .launch_stage_attempt(
                    store,
                    &project,
                    &requirement,
                    &run,
                    &attempt,
                    &persona,
                    &prompt,
                )
                .await?;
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
        } else {
            Ok(StartedRun {
                requirement,
                run,
                initial_attempt: attempt,
                bundle_hash: String::new(),
            })
        }
    }

    async fn advance_after_stage_completion_v2(
        &self,
        store: &Mutex<FactoryStore>,
        project: &Project,
        requirement: &Requirement,
        run: &Run,
        prior_attempts: &[StageAttempt],
        completed_attempt: &StageAttempt,
    ) -> EngineResult<StageAdvanceOutcome> {
        let workflow = parse_and_validate_workflow_v2(&run.workflow_yaml)?;
        let now_ms = chrono::Utc::now().timestamp_millis();

        // P0 #1 & #2 & P1 #5: Ingest verified stage artifacts (`plan.yaml`, `pr-result.json`,
        // and `conflict_resolve` -> `resolved.diff`) BEFORE transitioning!
        let ingested_plan_yaml = self
            .ingest_v2_stage_artifacts(store, run, completed_attempt, now_ms)
            .await?;

        let target =
            resolve_attempt_v2_transition_target(store, &workflow, &run.id, &completed_attempt.id)?;

        match target {
            V2TransitionTarget::Completed => {
                with_store(store, |s| {
                    s.transition_completed_attempt_terminal(
                        &run.id,
                        &completed_attempt.id,
                        RunStatus::Completed,
                        RequirementStatus::Completed,
                        None,
                        &[],
                        &[],
                        now_ms,
                    )?;
                    Ok(())
                })?;
                Ok(StageAdvanceOutcome {
                    decision: DagDecision::CompleteRun,
                    launched_attempt: None,
                    opened_gate: None,
                    arch_report: None,
                    docs_summary: None,
                })
            }
            V2TransitionTarget::Cancelled => {
                with_store(store, |s| {
                    s.transition_completed_attempt_terminal(
                        &run.id,
                        &completed_attempt.id,
                        RunStatus::Cancelled,
                        RequirementStatus::Archived,
                        None,
                        &[],
                        &[],
                        now_ms,
                    )?;
                    Ok(())
                })?;
                Ok(StageAdvanceOutcome {
                    decision: DagDecision::EscalateUnroutableBlocker {
                        stage_id: completed_attempt.stage_id.clone(),
                        reason: "cancelled".into(),
                    },
                    launched_attempt: None,
                    opened_gate: None,
                    arch_report: None,
                    docs_summary: None,
                })
            }
            V2TransitionTarget::NeedsIntervention { reason } => {
                with_store(store, |s| {
                    s.transition_completed_attempt_terminal(
                        &run.id,
                        &completed_attempt.id,
                        RunStatus::NeedsIntervention,
                        RequirementStatus::WaitingForHuman,
                        None,
                        &[],
                        &[],
                        now_ms,
                    )?;
                    Ok(())
                })?;
                Ok(StageAdvanceOutcome {
                    decision: DagDecision::EscalateUnroutableBlocker {
                        stage_id: completed_attempt.stage_id.clone(),
                        reason,
                    },
                    launched_attempt: None,
                    opened_gate: None,
                    arch_report: None,
                    docs_summary: None,
                })
            }
            V2TransitionTarget::Replan => {
                // P1 #1: Dispatch `$replan` strictly according to `workflow.delivery.on_plan_invalidated`!
                if workflow.delivery.on_plan_invalidated == PlanInvalidationPolicy::AutoReplanV2 {
                    if let Some(new_plan_yaml) = ingested_plan_yaml.as_deref() {
                        match supersede_active_plan_for_replan(
                            store,
                            &run.id,
                            new_plan_yaml,
                            workflow.delivery.max_plan_revisions,
                            now_ms,
                        )? {
                            ReplanOutcome::BlockedByTakeover { .. } => {
                                return Ok(StageAdvanceOutcome {
                                    decision: DagDecision::HoldForTakeover,
                                    launched_attempt: None,
                                    opened_gate: None,
                                    arch_report: None,
                                    docs_summary: None,
                                });
                            }
                            ReplanOutcome::SupersededToNewPlan { .. } => {
                                return self
                                    .schedule_ready_changes_in_loop(
                                        store,
                                        project,
                                        requirement,
                                        run,
                                        &workflow,
                                        now_ms,
                                    )
                                    .await;
                            }
                        }
                    }
                    if let Ok(plan_stage) = find_stage_v2(&workflow, "plan", false) {
                        return self
                            .transition_to_v2_stage(
                                store,
                                project,
                                requirement,
                                run,
                                &workflow,
                                prior_attempts,
                                completed_attempt,
                                None,
                                plan_stage,
                                "auto_replan_v2",
                                now_ms,
                            )
                            .await;
                    }
                }
                let reason = format!(
                    "replan requested by stage `{}` ({:?})",
                    completed_attempt.stage_id, workflow.delivery.on_plan_invalidated
                );
                with_store(store, |s| {
                    s.transition_completed_attempt_terminal(
                        &run.id,
                        &completed_attempt.id,
                        RunStatus::NeedsIntervention,
                        RequirementStatus::WaitingForHuman,
                        None,
                        &[],
                        &[],
                        now_ms,
                    )?;
                    Ok(())
                })?;
                Ok(StageAdvanceOutcome {
                    decision: DagDecision::EscalateUnroutableBlocker {
                        stage_id: completed_attempt.stage_id.clone(),
                        reason,
                    },
                    launched_attempt: None,
                    opened_gate: None,
                    arch_report: None,
                    docs_summary: None,
                })
            }
            V2TransitionTarget::ChangeDone => {
                // P0 #5: NEVER derive `Merged` from a harness verdict alone! For PR-delivery workflows,
                // verify live/confirmed PR merge across ALL `change.target_repos` (executing live-verified
                // ordered merge if needed), else escalate to `NeedsIntervention`!
                if let Some(ref cid) = completed_attempt.change_id {
                    let verified = self
                        .verify_or_execute_change_merge_for_completion(
                            store, &workflow, &run.id, cid, now_ms,
                        )
                        .await?;
                    if !verified {
                        with_store(store, |s| {
                            s.transition_completed_attempt_terminal(
                                &run.id,
                                &completed_attempt.id,
                                RunStatus::NeedsIntervention,
                                RequirementStatus::WaitingForHuman,
                                None,
                                &[],
                                &[],
                                now_ms,
                            )?;
                            Ok(())
                        })?;
                        return Ok(StageAdvanceOutcome {
                            decision: DagDecision::EscalateUnroutableBlocker {
                                stage_id: completed_attempt.stage_id.clone(),
                                reason: format!(
                                    "change `{cid}` cannot complete without verified merged PRs for all target_repos"
                                ),
                            },
                            launched_attempt: None,
                            opened_gate: None,
                            arch_report: None,
                            docs_summary: None,
                        });
                    }
                    let _ = self
                        .restack_dependent_changes_after_parent_merge(store, &run.id, cid, now_ms)
                        .await?;
                }

                let all_merged = with_store(store, |s| {
                    let active_plan = s.get_active_plan(&run.id)?;
                    let changes = match active_plan {
                        Some(p) => s.list_changes(Some(&run.id), Some(&p.id))?,
                        None => Vec::new(),
                    };
                    let done = !changes.is_empty()
                        && changes.iter().all(|c| {
                            matches!(
                                c.status,
                                ChangeStatus::Merged
                                    | ChangeStatus::Superseded
                                    | ChangeStatus::Cancelled
                            )
                        });
                    Ok(done)
                })?;

                if all_merged {
                    let loop_target = workflow
                        .stages
                        .iter()
                        .find(|s| s.kind == StageKind::ChangeLoop)
                        .and_then(|s| s.transitions.get("all_merged"))
                        .map(String::as_str)
                        .unwrap_or("$completed");
                    if loop_target == "$completed" {
                        with_store(store, |s| {
                            s.transition_completed_attempt_terminal(
                                &run.id,
                                &completed_attempt.id,
                                RunStatus::Completed,
                                RequirementStatus::Completed,
                                None,
                                &[],
                                &[],
                                now_ms,
                            )?;
                            Ok(())
                        })?;
                        return Ok(StageAdvanceOutcome {
                            decision: DagDecision::CompleteRun,
                            launched_attempt: None,
                            opened_gate: None,
                            arch_report: None,
                            docs_summary: None,
                        });
                    }
                    let next_stage = find_stage_v2(&workflow, loop_target, false)?;
                    return self
                        .transition_to_v2_stage(
                            store,
                            project,
                            requirement,
                            run,
                            &workflow,
                            prior_attempts,
                            completed_attempt,
                            None,
                            next_stage,
                            "all_changes_merged",
                            now_ms,
                        )
                        .await;
                }

                // Mark completed attempt consumed before fanning out next ready Changes!
                with_store(store, |s| {
                    s.transition_completed_attempt_to_change_loop_atomic(
                        &run.id,
                        &completed_attempt.id,
                        None,
                        &[],
                        &[],
                        now_ms,
                    )?;
                    Ok(())
                })?;
                self.schedule_ready_changes_in_loop(
                    store,
                    project,
                    requirement,
                    run,
                    &workflow,
                    now_ms,
                )
                .await
            }
            V2TransitionTarget::Stage(next_stage_id) => {
                let in_change = completed_attempt.change_id.is_some();
                let next_stage = find_stage_v2(&workflow, &next_stage_id, in_change)?;
                let reason = completed_attempt
                    .outcome_transition
                    .as_deref()
                    .unwrap_or("pass");
                self.transition_to_v2_stage(
                    store,
                    project,
                    requirement,
                    run,
                    &workflow,
                    prior_attempts,
                    completed_attempt,
                    completed_attempt.change_id.as_deref(),
                    next_stage,
                    reason,
                    now_ms,
                )
                .await
            }
        }
    }

    pub async fn advance_after_human_stage_decision(
        &self,
        store: &Mutex<FactoryStore>,
        run_id: &str,
        gate_id: &str,
    ) -> EngineResult<StageAdvanceOutcome> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let (
            project,
            requirement,
            run,
            prior_attempts,
            gated_attempt,
            chosen_transition,
            edited_plan_yaml,
        ) = with_store(store, |s| {
            let gate = s
                .list_gates(false)?
                .into_iter()
                .find(|g| g.id == gate_id && g.run_id == run_id)
                .ok_or_else(|| EngineError::NotFound {
                    entity: "gate",
                    id: gate_id.to_string(),
                })?;
            let resp = gate.response.as_ref().ok_or_else(|| {
                EngineError::InvalidState(format!("gate `{gate_id}` is not resolved"))
            })?;
            let chosen = resp
                .get("transition")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    EngineError::InvalidState(
                        "HumanStageDecision response missing `transition`".into(),
                    )
                })?
                .to_string();
            let edited_plan = resp
                .get("plan_yaml")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let (p, req, r, prior, att) = load_run_context(s, run_id, &gate.attempt_id)?;
            Ok((p, req, r, prior, att, chosen, edited_plan))
        })?;

        if let Some(ref py) = edited_plan_yaml {
            let _ = parse_and_validate_plan_yaml(py)?;
        }

        let workflow = parse_and_validate_workflow_v2(&run.workflow_yaml)?;
        let target = resolve_transition_target_from_key(
            &workflow,
            &prior_attempts,
            &gated_attempt.stage_id,
            gated_attempt.change_id.as_deref(),
            Some(&chosen_transition),
            Some(StageVerdict::Pass),
        )?;

        match target {
            V2TransitionTarget::Completed => {
                with_store(store, |s| {
                    s.consume_human_stage_decision_and_transition_atomic(
                        run_id,
                        gate_id,
                        None,
                        None,
                        None,
                        Some(RunStatus::Completed),
                        edited_plan_yaml.as_deref(),
                        None,
                        &[],
                        &[],
                        now_ms,
                    )?;
                    Ok(())
                })?;
                Ok(StageAdvanceOutcome {
                    decision: DagDecision::CompleteRun,
                    launched_attempt: None,
                    opened_gate: None,
                    arch_report: None,
                    docs_summary: None,
                })
            }
            V2TransitionTarget::Cancelled => {
                with_store(store, |s| {
                    s.consume_human_stage_decision_and_transition_atomic(
                        run_id,
                        gate_id,
                        None,
                        None,
                        None,
                        Some(RunStatus::Cancelled),
                        edited_plan_yaml.as_deref(),
                        None,
                        &[],
                        &[],
                        now_ms,
                    )?;
                    Ok(())
                })?;
                Ok(StageAdvanceOutcome {
                    decision: DagDecision::EscalateUnroutableBlocker {
                        stage_id: gated_attempt.stage_id,
                        reason: "cancelled_by_human".into(),
                    },
                    launched_attempt: None,
                    opened_gate: None,
                    arch_report: None,
                    docs_summary: None,
                })
            }
            V2TransitionTarget::NeedsIntervention { reason } => {
                with_store(store, |s| {
                    s.consume_human_stage_decision_and_transition_atomic(
                        run_id,
                        gate_id,
                        None,
                        None,
                        None,
                        Some(RunStatus::NeedsIntervention),
                        edited_plan_yaml.as_deref(),
                        None,
                        &[],
                        &[],
                        now_ms,
                    )?;
                    Ok(())
                })?;
                Ok(StageAdvanceOutcome {
                    decision: DagDecision::EscalateUnroutableBlocker {
                        stage_id: gated_attempt.stage_id,
                        reason,
                    },
                    launched_attempt: None,
                    opened_gate: None,
                    arch_report: None,
                    docs_summary: None,
                })
            }
            V2TransitionTarget::Stage(next_stage_id) => {
                let in_change = gated_attempt.change_id.is_some();
                let next_stage = find_stage_v2(&workflow, &next_stage_id, in_change)?;
                match next_stage.kind {
                    StageKind::Harness => {
                        let (persona, next_att) = with_store(store, |s| {
                            let persona = resolve_persona_strict(
                                s,
                                next_stage.persona.as_deref().unwrap_or_default(),
                            )?;
                            let next_no = prior_attempts
                                .iter()
                                .filter(|a| {
                                    a.stage_id == next_stage.id
                                        && a.change_id == gated_attempt.change_id
                                })
                                .map(|a| a.attempt_no)
                                .max()
                                .unwrap_or(0)
                                .saturating_add(1);
                            let next_att = StageAttempt {
                                id: format!("att-{}", Uuid::new_v4().simple()),
                                run_id: run_id.to_string(),
                                change_id: gated_attempt.change_id.clone(),
                                stage_id: next_stage.id.clone(),
                                stage_kind: StageKind::Harness,
                                board_column: next_stage.board_column,
                                stage_label: next_stage
                                    .label
                                    .clone()
                                    .or_else(|| Some(next_stage.id.clone())),
                                attempt_no: next_no,
                                parent_attempt_id: Some(gated_attempt.id.clone()),
                                transition_reason: Some(format!("human:{chosen_transition}")),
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
                            s.consume_human_stage_decision_and_transition_atomic(
                                run_id,
                                gate_id,
                                Some(&next_att),
                                None,
                                None,
                                None,
                                edited_plan_yaml.as_deref(),
                                None,
                                &[],
                                &[],
                                now_ms,
                            )?;
                            Ok((persona, next_att))
                        })?;

                        let prompt = build_v2_stage_prompt(
                            &requirement,
                            &next_stage.id,
                            Some(&format!("human:{chosen_transition}")),
                        );
                        let (launched, _) = self
                            .launch_stage_attempt(
                                store,
                                &project,
                                &requirement,
                                &run,
                                &next_att,
                                &persona,
                                &prompt,
                            )
                            .await?;
                        Ok(StageAdvanceOutcome {
                            decision: DagDecision::AdvanceStage {
                                next_stage_id: next_stage.id.clone(),
                                next_attempt_no: launched.attempt_no,
                                reason: format!("human:{chosen_transition}"),
                            },
                            launched_attempt: Some(launched),
                            opened_gate: None,
                            arch_report: None,
                            docs_summary: None,
                        })
                    }
                    StageKind::Human => {
                        let (next_att, next_gate) = build_human_stage_and_gate(
                            &prior_attempts,
                            run_id,
                            gated_attempt.change_id.as_deref(),
                            next_stage,
                            Some(&gated_attempt.id),
                            Some(&format!("human:{chosen_transition}")),
                            vec![],
                            now_ms,
                        );
                        with_store(store, |s| {
                            s.consume_human_stage_decision_and_transition_atomic(
                                run_id,
                                gate_id,
                                Some(&next_att),
                                Some(&next_gate),
                                None,
                                None,
                                edited_plan_yaml.as_deref(),
                                None,
                                &[],
                                &[],
                                now_ms,
                            )?;
                            Ok(())
                        })?;
                        Ok(StageAdvanceOutcome {
                            decision: DagDecision::AdvanceStage {
                                next_stage_id: next_stage.id.clone(),
                                next_attempt_no: next_att.attempt_no,
                                reason: format!("human:{chosen_transition}"),
                            },
                            launched_attempt: Some(next_att),
                            opened_gate: Some(next_gate),
                            arch_report: None,
                            docs_summary: None,
                        })
                    }
                    StageKind::Wait => {
                        let (next_att, next_wait) = build_wait_stage_and_external_wait(
                            &prior_attempts,
                            run_id,
                            gated_attempt.change_id.as_deref(),
                            next_stage,
                            Some(&gated_attempt.id),
                            Some(&format!("human:{chosen_transition}")),
                            now_ms,
                        )?;
                        with_store(store, |s| {
                            s.consume_human_stage_decision_and_transition_atomic(
                                run_id,
                                gate_id,
                                Some(&next_att),
                                None,
                                Some(&next_wait),
                                None,
                                edited_plan_yaml.as_deref(),
                                None,
                                &[],
                                &[],
                                now_ms,
                            )?;
                            Ok(())
                        })?;
                        Ok(StageAdvanceOutcome {
                            decision: DagDecision::AdvanceStage {
                                next_stage_id: next_stage.id.clone(),
                                next_attempt_no: next_att.attempt_no,
                                reason: format!("human:{chosen_transition}"),
                            },
                            launched_attempt: Some(next_att),
                            opened_gate: None,
                            arch_report: None,
                            docs_summary: None,
                        })
                    }
                    StageKind::ChangeLoop => {
                        // P0 #2 & #4 & P1 #2/#3: Atomically activate Plan (edited or latest Draft/Active),
                        // materialize REAL isolated Change git worktrees, compute ALL ready Changes in
                        // deterministic Plan order, commit gate consumption + Plan + Changes + initial
                        // Queued attempts in ONE transaction, then launch EVERY ready Change!
                        let (plan_to_activate, materialized_changes, fanout_attempts) = self
                            .prepare_change_loop_entry(
                                store,
                                &project,
                                &requirement,
                                &run,
                                &workflow,
                                edited_plan_yaml.as_deref(),
                                now_ms,
                            )
                            .await?;

                        with_store(store, |s| {
                            s.consume_human_stage_decision_and_transition_atomic(
                                run_id,
                                gate_id,
                                None,
                                None,
                                None,
                                None,
                                None,
                                Some(&plan_to_activate),
                                &materialized_changes,
                                &fanout_attempts,
                                now_ms,
                            )?;
                            Ok(())
                        })?;

                        let mut first_launched = None;
                        for att in &fanout_attempts {
                            if self
                                .launch_queued_v2_attempt(store, run_id, &att.id)
                                .await?
                                && first_launched.is_none()
                            {
                                first_launched = with_store(store, |s| {
                                    Ok(s.list_stage_attempts(Some(run_id))?
                                        .into_iter()
                                        .find(|a| a.id == att.id))
                                })?;
                            }
                        }
                        let next_stage_id = fanout_attempts
                            .first()
                            .map(|a| a.stage_id.clone())
                            .unwrap_or_else(|| next_stage.id.clone());
                        Ok(StageAdvanceOutcome {
                            decision: DagDecision::AdvanceStage {
                                next_stage_id,
                                next_attempt_no: 1,
                                reason: format!("human:{chosen_transition}"),
                            },
                            launched_attempt: first_launched,
                            opened_gate: None,
                            arch_report: None,
                            docs_summary: None,
                        })
                    }
                }
            }
            V2TransitionTarget::ChangeDone => {
                // P0 #4 & #5: Verify PR merge invariant before closing Change from human decision!
                if let Some(ref cid) = gated_attempt.change_id {
                    let ok = self
                        .verify_or_execute_change_merge_for_completion(
                            store, &workflow, run_id, cid, now_ms,
                        )
                        .await?;
                    if !ok {
                        with_store(store, |s| {
                            s.consume_human_stage_decision_and_transition_atomic(
                                run_id,
                                gate_id,
                                None,
                                None,
                                None,
                                Some(RunStatus::NeedsIntervention),
                                edited_plan_yaml.as_deref(),
                                None,
                                &[],
                                &[],
                                now_ms,
                            )?;
                            Ok(())
                        })?;
                        return Ok(StageAdvanceOutcome {
                            decision: DagDecision::EscalateUnroutableBlocker {
                                stage_id: gated_attempt.stage_id,
                                reason: format!(
                                    "change `{cid}` lacks verified merged PRs for all target_repos"
                                ),
                            },
                            launched_attempt: None,
                            opened_gate: None,
                            arch_report: None,
                            docs_summary: None,
                        });
                    }
                    let _ = self
                        .restack_dependent_changes_after_parent_merge(store, run_id, cid, now_ms)
                        .await?;
                }
                let all_merged = with_store(store, |s| {
                    let active_plan = s.get_active_plan(run_id)?;
                    let chs = match active_plan {
                        Some(p) => s.list_changes(Some(run_id), Some(&p.id))?,
                        None => Vec::new(),
                    };
                    Ok(!chs.is_empty()
                        && chs.iter().all(|c| {
                            matches!(
                                c.status,
                                ChangeStatus::Merged
                                    | ChangeStatus::Superseded
                                    | ChangeStatus::Cancelled
                            )
                        }))
                })?;
                with_store(store, |s| {
                    s.consume_human_stage_decision_and_transition_atomic(
                        run_id,
                        gate_id,
                        None,
                        None,
                        None,
                        Some(if all_merged {
                            RunStatus::Completed
                        } else {
                            RunStatus::Running
                        }),
                        edited_plan_yaml.as_deref(),
                        None,
                        &[],
                        &[],
                        now_ms,
                    )?;
                    Ok(())
                })?;
                if all_merged {
                    Ok(StageAdvanceOutcome {
                        decision: DagDecision::CompleteRun,
                        launched_attempt: None,
                        opened_gate: None,
                        arch_report: None,
                        docs_summary: None,
                    })
                } else {
                    self.schedule_ready_changes_in_loop(
                        store,
                        &project,
                        &requirement,
                        &run,
                        &workflow,
                        now_ms,
                    )
                    .await
                }
            }
            V2TransitionTarget::Replan => {
                // P0 #4 & P1 #1: Honor `on_plan_invalidated` (supersede if edited YAML provided or route to `plan`)!
                if workflow.delivery.on_plan_invalidated == PlanInvalidationPolicy::AutoReplanV2
                    && let Some(ref py) = edited_plan_yaml
                {
                    with_store(store, |s| {
                        s.consume_human_stage_decision_and_transition_atomic(
                            run_id,
                            gate_id,
                            None,
                            None,
                            None,
                            Some(RunStatus::Running),
                            None,
                            None,
                            &[],
                            &[],
                            now_ms,
                        )?;
                        Ok(())
                    })?;
                    match supersede_active_plan_for_replan(
                        store,
                        run_id,
                        py,
                        workflow.delivery.max_plan_revisions,
                        now_ms,
                    )? {
                        ReplanOutcome::BlockedByTakeover { .. } => {
                            return Ok(StageAdvanceOutcome {
                                decision: DagDecision::HoldForTakeover,
                                launched_attempt: None,
                                opened_gate: None,
                                arch_report: None,
                                docs_summary: None,
                            });
                        }
                        ReplanOutcome::SupersededToNewPlan { .. } => {
                            return self
                                .schedule_ready_changes_in_loop(
                                    store,
                                    &project,
                                    &requirement,
                                    &run,
                                    &workflow,
                                    now_ms,
                                )
                                .await;
                        }
                    }
                }
                with_store(store, |s| {
                    s.consume_human_stage_decision_and_transition_atomic(
                        run_id,
                        gate_id,
                        None,
                        None,
                        None,
                        Some(RunStatus::NeedsIntervention),
                        None,
                        None,
                        &[],
                        &[],
                        now_ms,
                    )?;
                    Ok(())
                })?;
                Ok(StageAdvanceOutcome {
                    decision: DagDecision::EscalateUnroutableBlocker {
                        stage_id: gated_attempt.stage_id,
                        reason: format!(
                            "replan requested by human ({:?})",
                            workflow.delivery.on_plan_invalidated
                        ),
                    },
                    launched_attempt: None,
                    opened_gate: None,
                    arch_report: None,
                    docs_summary: None,
                })
            }
        }
    }

    /// Execute ordered, LIVE-VERIFIED multi-repo merge for a Change (P0 #5):
    /// - Rejects empty `target_repos` or incomplete `ChangeRepoPr` coverage.
    /// - Polls LIVE `head_sha`, `base_branch`, and `approved_and_green_for_head_and_base` BEFORE every merge.
    /// - Verifies post-merge `merged && !pending && merged_into_branch == Some(default_branch) && head_sha == Some(expected_head) && merge_commit_sha.is_some()`.
    /// - Marks Change `Merged` and automatically triggers stacked child restacks!
    pub async fn execute_ordered_change_merge(
        &self,
        store: &Mutex<FactoryStore>,
        run_id: &str,
        change_id: &str,
        now_ms: i64,
    ) -> EngineResult<bool> {
        let Some(ref plugin) = self.pr_plugin else {
            return Err(EngineError::InvalidState(
                "no PrSensorPlugin attached to FactoryEngine".into(),
            ));
        };
        let (change, all_plan_prs, change_prs, repos_by_id) = with_store(store, |s| {
            let change = s
                .list_changes(Some(run_id), None)?
                .into_iter()
                .find(|c| c.id == change_id)
                .ok_or_else(|| EngineError::NotFound {
                    entity: "change",
                    id: change_id.to_string(),
                })?;
            let all_prs = s.list_change_repo_prs(None)?;
            let mut ch_prs: Vec<ChangeRepoPr> = all_prs
                .iter()
                .filter(|p| p.change_id == change_id)
                .cloned()
                .collect();
            ch_prs.sort_by_key(|p| (p.merge_order, p.repo_slug.clone()));
            let repos_map: std::collections::BTreeMap<String, Repository> = s
                .list_repositories()?
                .into_iter()
                .map(|r| (r.id.clone(), r))
                .collect();
            Ok((change, all_prs, ch_prs, repos_map))
        })?;

        // P0 #5: Reject empty target_repos OR missing PR coverage for ANY target repo!
        if change.target_repos.is_empty()
            || !change
                .target_repos
                .iter()
                .all(|rid| change_prs.iter().any(|p| p.repo_id == *rid))
        {
            return Ok(false);
        }

        for mut pr in change_prs {
            if pr.state == ChangePrState::Merged {
                if pr.merge_commit_sha.is_none() {
                    return Ok(false);
                }
                continue;
            }
            let Some(pr_num) = pr.pr_number else {
                return Ok(false);
            };
            let Some(ref expected_head) = pr.expected_head_sha else {
                return Ok(false);
            };
            let repo = repos_by_id.get(&pr.repo_id);
            let default_branch = repo.map(|r| r.default_branch.as_str()).unwrap_or("main");
            let parent_state = pr.parent_change_id.as_deref().and_then(|pid| {
                all_plan_prs
                    .iter()
                    .find(|p| {
                        p.plan_id == pr.plan_id && p.change_id == pid && p.repo_id == pr.repo_id
                    })
                    .map(|p| p.state)
            });
            let repo_path = repo
                .map(|r| r.local_path.clone())
                .unwrap_or_else(|| change.workspace.active_cwd.clone());

            // P0 #5: Fresh LIVE eligibility check right before mutating!
            let live = plugin
                .poll_pr(&PrPollRequest {
                    repo_path: repo_path.clone(),
                    change_id: change.id.clone(),
                    repo_id: pr.repo_id.clone(),
                    pr_number: pr_num,
                    cursor_json: pr.cursor_json.clone(),
                    config: serde_json::json!({}),
                })
                .await?;
            let Some(live_head) = live.live_head_sha.as_deref() else {
                return Ok(false);
            };
            let Some(live_base) = live.live_base_branch.as_deref() else {
                return Ok(false);
            };
            if !pr.is_merge_eligible(
                parent_state,
                default_branch,
                live_base,
                live_head,
                live.approved_and_green_for_head_and_base,
            ) {
                return Ok(false);
            }

            let resp = plugin
                .merge_pr(&PrMergeRequest {
                    repo_path,
                    pr_number: pr_num,
                    merge_mode: MergeMode::Squash,
                    expected_head_sha: expected_head.clone(),
                    config: serde_json::json!({}),
                })
                .await?;
            // P0 #5: Require explicit matching base branch, head SHA, non-pending status, & merge commit SHA!
            if !resp.merged
                || resp.pending
                || resp.merge_commit_sha.is_none()
                || resp.merged_into_branch.as_deref() != Some(default_branch)
                || resp.head_sha.as_deref() != Some(expected_head.as_str())
            {
                return Ok(false);
            }
            pr.state = ChangePrState::Merged;
            pr.merge_commit_sha = resp.merge_commit_sha;
            pr.updated_at_ms = now_ms;
            with_store(store, |s| {
                s.upsert_change_repo_pr(&pr)?;
                Ok(())
            })?;
        }

        // All target_repos confirmed Merged -> persist Change::Merged!
        with_store(store, |s| {
            if let Some(mut ch) = s
                .list_changes(Some(run_id), None)?
                .into_iter()
                .find(|c| c.id == change_id)
            {
                ch.status = ChangeStatus::Merged;
                ch.merged_at_ms = Some(now_ms);
                ch.updated_at_ms = now_ms;
                s.upsert_change(&ch)?;
            }
            Ok(())
        })?;
        Ok(true)
    }

    /// Poll all pending external waits belonging to `run_id` (invoked under `state.run_lock(run_id)`!).
    /// Handles durable successor dispatch (`Queued` Harness launch, auto-merge via `execute_ordered_change_merge`,
    /// post-merge stacked child restacks, and Change-loop completion — P0 #1/#3/#5).
    pub async fn poll_external_waits_for_run(
        &self,
        store: &Mutex<FactoryStore>,
        run_id: &str,
        now_ms: i64,
    ) -> EngineResult<usize> {
        let Some(ref plugin) = self.pr_plugin else {
            return Ok(0);
        };
        let pending_waits = with_store(store, |s| Ok(s.list_external_waits(Some(run_id), true)?))?;
        let mut triggered = 0usize;
        for w in pending_waits {
            let (declared_transitions, change_id_opt, workflow_opt) = with_store(store, |s| {
                let run = s.list_runs()?.into_iter().find(|r| r.id == w.run_id);
                let att = s
                    .list_stage_attempts(Some(&w.run_id))?
                    .into_iter()
                    .find(|a| a.id == w.attempt_id);
                if let (Some(r), Some(a)) = (run, att)
                    && let Ok(wf) = parse_and_validate_workflow_v2(&r.workflow_yaml)
                    && let Ok(st) = find_stage_v2(&wf, &a.stage_id, a.change_id.is_some())
                {
                    return Ok((Some(st.transitions.clone()), a.change_id, Some(wf)));
                }
                Ok((None, None, None))
            })?;

            if let Ok(SensorEvaluationOutcome::TransitionTriggered { transition_key, .. }) =
                poll_and_evaluate_external_wait(
                    store,
                    plugin.as_ref(),
                    &w.run_id,
                    &w.id,
                    declared_transitions.as_ref(),
                    now_ms,
                )
                .await
            {
                triggered += 1;

                // 1. Launch any durably committed `Queued` Harness successor attempt immediately!
                let queued_for_run = with_store(store, |s| {
                    Ok(s.list_queued_harness_attempts()?
                        .into_iter()
                        .filter(|a| a.run_id == run_id)
                        .collect::<Vec<_>>())
                })?;
                for qa in &queued_for_run {
                    let _ = self.launch_queued_v2_attempt(store, run_id, &qa.id).await;
                }

                // 2. If `approved_and_green` transitions directly to `$change_done` (no intermediate
                //    human/harness stage), execute live-verified ordered merge right now!
                if let (Some(cid), Some(wf)) = (change_id_opt.as_deref(), workflow_opt.as_ref()) {
                    if transition_key == "approved_and_green"
                        && declared_transitions
                            .as_ref()
                            .and_then(|t| t.get("approved_and_green"))
                            .map(String::as_str)
                            == Some("$change_done")
                        && queued_for_run.is_empty()
                    {
                        if self
                            .execute_ordered_change_merge(store, run_id, cid, now_ms)
                            .await
                            .unwrap_or(false)
                        {
                            let _ = self
                                .restack_dependent_changes_after_parent_merge(
                                    store, run_id, cid, now_ms,
                                )
                                .await;
                            let _ = self
                                .advance_change_loop_after_merge(store, run_id, wf, now_ms)
                                .await;
                        }
                    } else if transition_key == "merged_externally" {
                        let _ = self
                            .restack_dependent_changes_after_parent_merge(
                                store, run_id, cid, now_ms,
                            )
                            .await;
                        let _ = self
                            .advance_change_loop_after_merge(store, run_id, wf, now_ms)
                            .await;
                    }
                }
            }
        }
        Ok(triggered)
    }

    pub async fn poll_pending_external_waits(
        &self,
        store: &Mutex<FactoryStore>,
        now_ms: i64,
    ) -> EngineResult<usize> {
        let run_ids: std::collections::BTreeSet<String> = with_store(store, |s| {
            Ok(s.list_external_waits(None, true)?
                .into_iter()
                .map(|w| w.run_id)
                .collect())
        })?;
        let mut total = 0usize;
        for rid in run_ids {
            total += self
                .poll_external_waits_for_run(store, &rid, now_ms)
                .await?;
        }
        Ok(total)
    }

    /// Recover any in-flight stacked restacks (`Pending`, `RebasedPendingPush`, `PushedPendingRetarget`)
    /// for `run_id` after daemon restart or takeover handback (P0 #1).
    pub async fn reconcile_pending_restacks_for_run(
        &self,
        store: &Mutex<FactoryStore>,
        run_id: &str,
        now_ms: i64,
    ) -> EngineResult<usize> {
        let Some(ref plugin) = self.pr_plugin else {
            return Ok(0);
        };
        let pending_prs: Vec<(ChangeRepoPr, String)> = with_store(store, |s| {
            let Some(active_plan) = s.get_active_plan(run_id)? else {
                return Ok(Vec::new());
            };
            let repos_map: std::collections::BTreeMap<String, Repository> = s
                .list_repositories()?
                .into_iter()
                .map(|r| (r.id.clone(), r))
                .collect();
            let mut out = Vec::new();
            for pr in s.list_change_repo_prs(None)? {
                if pr.run_id == run_id
                    && pr.plan_id == active_plan.id
                    && matches!(
                        pr.restack_state,
                        RestackState::Pending
                            | RestackState::RebasedPendingPush
                            | RestackState::PushedPendingRetarget
                    )
                {
                    let def_br = repos_map
                        .get(&pr.repo_id)
                        .map(|r| r.default_branch.clone())
                        .unwrap_or_else(|| "main".into());
                    out.push((pr, def_br));
                }
            }
            Ok(out)
        })?;

        let mut recovered = 0usize;
        for (pr, default_branch) in pending_prs {
            let new_base_ref = format!("origin/{default_branch}");
            let conflict_dir = self
                .work_root
                .join("stages")
                .join(format!("conflict-{}-{}", pr.change_id, now_ms));
            match restack_change_repo_pr(
                store,
                self.transport.as_ref(),
                plugin.as_ref(),
                run_id,
                &pr.change_id,
                &pr.repo_id,
                &default_branch,
                &new_base_ref,
                Some(&conflict_dir),
                now_ms,
            )
            .await
            {
                Ok(RestackOutcome::Completed { .. }) => recovered += 1,
                Ok(RestackOutcome::ConflictDetected { pinned_inputs, .. }) => {
                    self.record_conflict_and_queue_resolver(
                        store,
                        run_id,
                        &pr.change_id,
                        &conflict_dir,
                        &pinned_inputs.manifest_sha256,
                        &new_base_ref,
                        now_ms,
                    )?;
                    recovered += 1;
                }
                _ => {}
            }
        }
        Ok(recovered)
    }

    /// Automatically restack all active-Plan stacked child PRs whose `parent_change_id == merged_change_id`
    /// onto the repository's `default_branch` after their parent squash-merged (P0 #1 & P1 #5).
    pub async fn restack_dependent_changes_after_parent_merge(
        &self,
        store: &Mutex<FactoryStore>,
        run_id: &str,
        merged_change_id: &str,
        now_ms: i64,
    ) -> EngineResult<usize> {
        let Some(ref plugin) = self.pr_plugin else {
            return Ok(0);
        };
        let dependents: Vec<(ChangeRepoPr, String)> = with_store(store, |s| {
            let Some(active_plan) = s.get_active_plan(run_id)? else {
                return Ok(Vec::new());
            };
            let repos_map: std::collections::BTreeMap<String, Repository> = s
                .list_repositories()?
                .into_iter()
                .map(|r| (r.id.clone(), r))
                .collect();
            let mut out = Vec::new();
            for pr in s.list_change_repo_prs(None)? {
                if pr.run_id == run_id
                    && pr.plan_id == active_plan.id
                    && pr.parent_change_id.as_deref() == Some(merged_change_id)
                    && pr.state != ChangePrState::Merged
                {
                    let def_br = repos_map
                        .get(&pr.repo_id)
                        .map(|r| r.default_branch.clone())
                        .unwrap_or_else(|| "main".into());
                    out.push((pr, def_br));
                }
            }
            Ok(out)
        })?;

        let mut restacked = 0usize;
        for (child_pr, default_branch) in dependents {
            let new_base_ref = format!("origin/{default_branch}");
            let conflict_dir = self
                .work_root
                .join("stages")
                .join(format!("conflict-{}-{}", child_pr.change_id, now_ms));
            match restack_change_repo_pr(
                store,
                self.transport.as_ref(),
                plugin.as_ref(),
                run_id,
                &child_pr.change_id,
                &child_pr.repo_id,
                &default_branch,
                &new_base_ref,
                Some(&conflict_dir),
                now_ms,
            )
            .await
            {
                Ok(RestackOutcome::Completed { .. }) => restacked += 1,
                Ok(RestackOutcome::ConflictDetected { pinned_inputs, .. }) => {
                    self.record_conflict_and_queue_resolver(
                        store,
                        run_id,
                        &child_pr.change_id,
                        &conflict_dir,
                        &pinned_inputs.manifest_sha256,
                        &new_base_ref,
                        now_ms,
                    )?;
                    restacked += 1;
                }
                _ => {}
            }
        }
        Ok(restacked)
    }

    /// Launch a durably committed `Queued` Workflow v2 `StageKind::Harness` attempt (P0 #3).
    /// Returns `Ok(true)` if launched, `Ok(false)` if already launched or no longer `Queued`.
    pub async fn launch_queued_v2_attempt(
        &self,
        store: &Mutex<FactoryStore>,
        run_id: &str,
        attempt_id: &str,
    ) -> EngineResult<bool> {
        let maybe_ctx = with_store(store, |s| {
            let (project, requirement, run, _prior, attempt) =
                load_run_context(s, run_id, attempt_id)?;
            if attempt.stage_kind != StageKind::Harness
                || attempt.status != StageAttemptStatus::Queued
                || attempt.mux_handle.is_some()
            {
                return Ok(None);
            }
            let persona_id = attempt.persona_id.as_deref().ok_or_else(|| {
                EngineError::InvalidState(format!(
                    "queued harness attempt `{attempt_id}` missing persona_id"
                ))
            })?;
            let persona = resolve_persona_strict(s, persona_id)?;
            Ok(Some((project, requirement, run, attempt, persona)))
        })?;
        let Some((project, requirement, run, attempt, persona)) = maybe_ctx else {
            return Ok(false);
        };
        let prompt = build_v2_stage_prompt(
            &requirement,
            &attempt.stage_id,
            attempt.transition_reason.as_deref(),
        );
        let _ = self
            .launch_stage_attempt(
                store,
                &project,
                &requirement,
                &run,
                &attempt,
                &persona,
                &prompt,
            )
            .await?;
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    async fn transition_to_v2_stage(
        &self,
        store: &Mutex<FactoryStore>,
        project: &Project,
        requirement: &Requirement,
        run: &Run,
        workflow: &WorkflowSpecV2,
        prior_attempts: &[StageAttempt],
        parent_attempt: &StageAttempt,
        change_id: Option<&str>,
        next_stage: &WorkflowStageSpecV2,
        reason: &str,
        now_ms: i64,
    ) -> EngineResult<StageAdvanceOutcome> {
        match next_stage.kind {
            StageKind::Harness => {
                let (persona, next_attempt) = with_store(store, |s| {
                    let persona = resolve_persona_strict(
                        s,
                        next_stage.persona.as_deref().unwrap_or_default(),
                    )?;
                    let next_no = prior_attempts
                        .iter()
                        .filter(|a| {
                            a.stage_id == next_stage.id && a.change_id.as_deref() == change_id
                        })
                        .map(|a| a.attempt_no)
                        .max()
                        .unwrap_or(0)
                        .saturating_add(1);
                    let next_att = StageAttempt {
                        id: format!("att-{}", Uuid::new_v4().simple()),
                        run_id: run.id.clone(),
                        change_id: change_id.map(str::to_string),
                        stage_id: next_stage.id.clone(),
                        stage_kind: StageKind::Harness,
                        board_column: next_stage.board_column,
                        stage_label: next_stage
                            .label
                            .clone()
                            .or_else(|| Some(next_stage.id.clone())),
                        attempt_no: next_no,
                        parent_attempt_id: Some(parent_attempt.id.clone()),
                        transition_reason: Some(reason.to_string()),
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
                        &next_att,
                        None,
                        &[],
                        &[],
                        now_ms,
                    )?;
                    Ok((persona, next_att))
                })?;

                let prompt = build_v2_stage_prompt(requirement, &next_stage.id, Some(reason));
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
                    decision: DagDecision::AdvanceStage {
                        next_stage_id: next_stage.id.clone(),
                        next_attempt_no: launched.attempt_no,
                        reason: reason.to_string(),
                    },
                    launched_attempt: Some(launched),
                    opened_gate: None,
                    arch_report: None,
                    docs_summary: None,
                })
            }
            StageKind::Human => {
                // P0 #4: Single-transaction Harness -> Human transition + gate registration!
                let (next_att, gate) = build_human_stage_and_gate(
                    prior_attempts,
                    &run.id,
                    change_id,
                    next_stage,
                    Some(&parent_attempt.id),
                    Some(reason),
                    vec![],
                    now_ms,
                );
                with_store(store, |s| {
                    s.transition_completed_attempt_to_human_gate_atomic(
                        &run.id,
                        &parent_attempt.id,
                        &next_att,
                        &gate,
                        now_ms,
                    )?;
                    Ok(())
                })?;
                Ok(StageAdvanceOutcome {
                    decision: DagDecision::AdvanceStage {
                        next_stage_id: next_stage.id.clone(),
                        next_attempt_no: next_att.attempt_no,
                        reason: reason.to_string(),
                    },
                    launched_attempt: Some(next_att),
                    opened_gate: Some(gate),
                    arch_report: None,
                    docs_summary: None,
                })
            }
            StageKind::Wait => {
                // P0 #4: Single-transaction Harness -> Wait transition + external_wait registration!
                let (next_att, wait) = build_wait_stage_and_external_wait(
                    prior_attempts,
                    &run.id,
                    change_id,
                    next_stage,
                    Some(&parent_attempt.id),
                    Some(reason),
                    now_ms,
                )?;
                with_store(store, |s| {
                    s.transition_completed_attempt_to_external_wait_atomic(
                        &run.id,
                        &parent_attempt.id,
                        &next_att,
                        &wait,
                        now_ms,
                    )?;
                    Ok(())
                })?;
                Ok(StageAdvanceOutcome {
                    decision: DagDecision::AdvanceStage {
                        next_stage_id: next_stage.id.clone(),
                        next_attempt_no: next_att.attempt_no,
                        reason: reason.to_string(),
                    },
                    launched_attempt: Some(next_att),
                    opened_gate: None,
                    arch_report: None,
                    docs_summary: None,
                })
            }
            StageKind::ChangeLoop => {
                // P0 #2 & #4: Single-transaction Harness -> ChangeLoop activation + fan-out!
                let (plan_to_activate, materialized_changes, fanout_attempts) = self
                    .prepare_change_loop_entry(
                        store,
                        project,
                        requirement,
                        run,
                        workflow,
                        None,
                        now_ms,
                    )
                    .await?;
                with_store(store, |s| {
                    s.transition_completed_attempt_to_change_loop_atomic(
                        &run.id,
                        &parent_attempt.id,
                        Some(&plan_to_activate),
                        &materialized_changes,
                        &fanout_attempts,
                        now_ms,
                    )?;
                    Ok(())
                })?;
                let mut first_launched = None;
                for att in &fanout_attempts {
                    if self
                        .launch_queued_v2_attempt(store, &run.id, &att.id)
                        .await?
                        && first_launched.is_none()
                    {
                        first_launched = with_store(store, |s| {
                            Ok(s.list_stage_attempts(Some(&run.id))?
                                .into_iter()
                                .find(|a| a.id == att.id))
                        })?;
                    }
                }
                let next_stage_id = fanout_attempts
                    .first()
                    .map(|a| a.stage_id.clone())
                    .unwrap_or_else(|| next_stage.id.clone());
                Ok(StageAdvanceOutcome {
                    decision: DagDecision::AdvanceStage {
                        next_stage_id,
                        next_attempt_no: 1,
                        reason: reason.to_string(),
                    },
                    launched_attempt: first_launched,
                    opened_gate: None,
                    arch_report: None,
                    docs_summary: None,
                })
            }
        }
    }

    /// Resolve/activate the Plan, materialize REAL isolated git worktrees for every Change (P1 #2),
    /// sort deterministically by Plan YAML order (P1 #3), and build initial `Queued` `StageAttempt`s
    /// for EVERY ready Change in the DAG (P1 #2)!
    #[allow(clippy::too_many_arguments)]
    async fn prepare_change_loop_entry(
        &self,
        store: &Mutex<FactoryStore>,
        project: &Project,
        requirement: &Requirement,
        run: &Run,
        workflow: &WorkflowSpecV2,
        edited_plan_yaml: Option<&str>,
        now_ms: i64,
    ) -> EngineResult<(Plan, Vec<Change>, Vec<StageAttempt>)> {
        let Some(loop_stage) = workflow
            .stages
            .iter()
            .find(|s| s.kind == StageKind::ChangeLoop)
        else {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: workflow.id.clone(),
                reason: "workflow has no change_loop stage".into(),
            });
        };
        let first_inner = &loop_stage.stages[0];
        let exec_mode = loop_stage.execution.unwrap_or_default();

        let (plan_to_activate, existing_changes, existing_prs, all_repos, first_persona) =
            with_store(store, |s| {
                let first_persona =
                    resolve_persona_strict(s, first_inner.persona.as_deref().unwrap_or_default())?;
                let all_plans = s.list_plans(Some(&run.id))?;
                let latest_plan = all_plans
                    .iter()
                    .find(|p| p.status == PlanStatus::Active)
                    .or_else(|| {
                        all_plans
                            .iter()
                            .filter(|p| p.status == PlanStatus::Draft)
                            .max_by_key(|p| p.version)
                    })
                    .cloned();

                let mut plan = match (edited_plan_yaml, latest_plan) {
                    (Some(py), Some(mut p)) => {
                        let parsed = parse_and_validate_plan_yaml(py)?;
                        p.summary = parsed.summary;
                        p.plan_yaml = py.to_string();
                        p.status = PlanStatus::Active;
                        p.approved_at_ms = Some(now_ms);
                        p
                    }
                    (Some(py), None) => {
                        let parsed = parse_and_validate_plan_yaml(py)?;
                        Plan {
                            id: format!("plan-{}", Uuid::new_v4().simple()),
                            run_id: run.id.clone(),
                            version: 1,
                            implicit: false,
                            status: PlanStatus::Active,
                            summary: parsed.summary,
                            plan_yaml: py.to_string(),
                            delivery_override_json: None,
                            created_at_ms: now_ms,
                            approved_at_ms: Some(now_ms),
                        }
                    }
                    (None, Some(mut p)) => {
                        p.status = PlanStatus::Active;
                        p.approved_at_ms = Some(p.approved_at_ms.unwrap_or(now_ms));
                        p
                    }
                    (None, None) => {
                        return Err(EngineError::InvalidState(format!(
                            "cannot enter change_loop for run `{}`: no Draft or Active Plan exists",
                            run.id
                        )));
                    }
                };
                if plan.plan_yaml.trim().is_empty() {
                    return Err(EngineError::InvalidState("Plan has empty plan_yaml".into()));
                }
                let existing = s.list_changes(Some(&run.id), Some(&plan.id))?;
                let prs = s.list_change_repo_prs(None)?;
                let repos = s.list_repositories()?;
                plan.approved_at_ms = Some(plan.approved_at_ms.unwrap_or(now_ms));
                Ok((plan, existing, prs, repos, first_persona))
            })?;

        let parsed = parse_and_validate_plan_yaml(&plan_to_activate.plan_yaml)?;
        let topology = load_optional_topology(project)?;
        let wt_mgr = WorktreeManager::new(self.work_root.clone());

        let mut changes = existing_changes;
        let existing_slugs: std::collections::BTreeSet<String> =
            changes.iter().map(|c| c.slug.clone()).collect();

        for (idx, spec_ch) in parsed.changes.iter().enumerate() {
            if existing_slugs.contains(&spec_ch.id) {
                continue;
            }
            let target_repo_objs: Vec<Repository> = spec_ch
                .target_repos
                .iter()
                .map(|rid| {
                    all_repos
                        .iter()
                        .find(|r| r.id == *rid || r.slug == *rid)
                        .cloned()
                        .ok_or_else(|| EngineError::NotFound {
                            entity: "repository",
                            id: rid.clone(),
                        })
                })
                .collect::<EngineResult<Vec<_>>>()?;

            let ch_id = format!("ch-{}", Uuid::new_v4().simple());
            let ch_branch_slug = format!("{}-{}", requirement.slug, spec_ch.id);
            let ch_branch_slug_safe = slugify_short(&ch_branch_slug);
            validate_safe_slug("change_slug", &ch_branch_slug_safe)?;

            // P1 #2: Materialize a REAL isolated git worktree per Change via WorktreeManager!
            let ws = wt_mgr
                .prepare_workspace(
                    self.transport.as_ref(),
                    &project.slug,
                    &ch_id,
                    &ch_branch_slug_safe,
                    &target_repo_objs,
                    topology.as_ref(),
                )
                .await?;

            changes.push(Change {
                id: ch_id,
                run_id: run.id.clone(),
                plan_id: plan_to_activate.id.clone(),
                slug: spec_ch.id.clone(),
                title: spec_ch.title.clone(),
                target_repos: target_repo_objs.into_iter().map(|r| r.id).collect(),
                depends_on: spec_ch.depends_on.clone(),
                acceptance_criteria: spec_ch.acceptance_criteria.clone(),
                workspace: ws,
                branch_strategy: workflow.delivery.branch_strategy,
                status: ChangeStatus::Queued,
                current_stage: None,
                review_cycle_count: 0,
                created_at_ms: now_ms.saturating_add(idx as i64),
                updated_at_ms: now_ms,
                merged_at_ms: None,
            });
        }

        // P1 #3: Enforce deterministic Plan YAML order before selecting ALL ready Changes!
        order_changes_by_plan(&plan_to_activate.plan_yaml, &mut changes);
        let ready_ids: std::collections::BTreeSet<String> =
            select_ready_changes(&changes, &existing_prs, exec_mode, &workflow.delivery)
                .into_iter()
                .map(|c| c.id.clone())
                .collect();

        let mut fanout_attempts = Vec::new();
        for ch in &mut changes {
            if ready_ids.contains(&ch.id) {
                ch.status = ChangeStatus::Running;
                ch.current_stage = Some(first_inner.id.clone());
                ch.updated_at_ms = now_ms;
                fanout_attempts.push(StageAttempt {
                    id: format!("att-{}", Uuid::new_v4().simple()),
                    run_id: run.id.clone(),
                    change_id: Some(ch.id.clone()),
                    stage_id: first_inner.id.clone(),
                    stage_kind: StageKind::Harness,
                    board_column: first_inner.board_column,
                    stage_label: first_inner
                        .label
                        .clone()
                        .or_else(|| Some(first_inner.id.clone())),
                    attempt_no: 1,
                    parent_attempt_id: None,
                    transition_reason: Some("change_loop_start".into()),
                    node_id: Some(self.transport.node_id().clone()),
                    persona_id: Some(first_persona.id.clone()),
                    mux_handle: None,
                    last_event_offset: 0,
                    status: StageAttemptStatus::Queued,
                    verdict: None,
                    outcome_transition: None,
                    started_at_ms: now_ms,
                    ended_at_ms: None,
                });
            }
        }

        Ok((plan_to_activate, changes, fanout_attempts))
    }

    async fn schedule_ready_changes_in_loop(
        &self,
        store: &Mutex<FactoryStore>,
        project: &Project,
        requirement: &Requirement,
        run: &Run,
        workflow: &WorkflowSpecV2,
        now_ms: i64,
    ) -> EngineResult<StageAdvanceOutcome> {
        let (plan_to_activate, materialized_changes, fanout_attempts) = self
            .prepare_change_loop_entry(store, project, requirement, run, workflow, None, now_ms)
            .await?;

        if fanout_attempts.is_empty() {
            return Ok(StageAdvanceOutcome {
                decision: DagDecision::HoldForTakeover,
                launched_attempt: None,
                opened_gate: None,
                arch_report: None,
                docs_summary: None,
            });
        }

        with_store(store, |s| {
            s.upsert_plan(&plan_to_activate)?;
            for ch in &materialized_changes {
                s.upsert_change(ch)?;
            }
            for att in &fanout_attempts {
                s.upsert_stage_attempt(att)?;
            }
            Ok(())
        })?;

        let mut first_launched = None;
        for att in &fanout_attempts {
            if self
                .launch_queued_v2_attempt(store, &run.id, &att.id)
                .await?
                && first_launched.is_none()
            {
                first_launched = with_store(store, |s| {
                    Ok(s.list_stage_attempts(Some(&run.id))?
                        .into_iter()
                        .find(|a| a.id == att.id))
                })?;
            }
        }

        let next_stage_id = fanout_attempts[0].stage_id.clone();
        Ok(StageAdvanceOutcome {
            decision: DagDecision::AdvanceStage {
                next_stage_id,
                next_attempt_no: 1,
                reason: "change_loop_start".into(),
            },
            launched_attempt: first_launched,
            opened_gate: None,
            arch_report: None,
            docs_summary: None,
        })
    }

    async fn advance_change_loop_after_merge(
        &self,
        store: &Mutex<FactoryStore>,
        run_id: &str,
        workflow: &WorkflowSpecV2,
        now_ms: i64,
    ) -> EngineResult<()> {
        let (all_merged, ctx_opt) = with_store(store, |s| {
            let Some(active_plan) = s.get_active_plan(run_id)? else {
                return Ok((false, None));
            };
            let chs = s.list_changes(Some(run_id), Some(&active_plan.id))?;
            let done = !chs.is_empty()
                && chs.iter().all(|c| {
                    matches!(
                        c.status,
                        ChangeStatus::Merged | ChangeStatus::Superseded | ChangeStatus::Cancelled
                    )
                });
            let run = s.list_runs()?.into_iter().find(|r| r.id == run_id);
            let req = run.as_ref().and_then(|r| {
                s.list_requirements()
                    .ok()?
                    .into_iter()
                    .find(|rq| rq.id == r.requirement_id)
            });
            let proj = req.as_ref().and_then(|rq| {
                s.list_projects()
                    .ok()?
                    .into_iter()
                    .find(|p| p.id == rq.project_id)
            });
            Ok((done, proj.zip(req).zip(run)))
        })?;

        if all_merged {
            let loop_target = workflow
                .stages
                .iter()
                .find(|s| s.kind == StageKind::ChangeLoop)
                .and_then(|s| s.transitions.get("all_merged"))
                .map(String::as_str)
                .unwrap_or("$completed");
            if loop_target == "$completed" {
                with_store(store, |s| {
                    s.update_run_status(run_id, RunStatus::Completed, None, now_ms)?;
                    Ok(())
                })?;
            }
            return Ok(());
        }

        if let Some(((project, requirement), run)) = ctx_opt {
            let _ = self
                .schedule_ready_changes_in_loop(
                    store,
                    &project,
                    &requirement,
                    &run,
                    workflow,
                    now_ms,
                )
                .await;
        }
        Ok(())
    }

    async fn verify_or_execute_change_merge_for_completion(
        &self,
        store: &Mutex<FactoryStore>,
        workflow: &WorkflowSpecV2,
        run_id: &str,
        change_id: &str,
        now_ms: i64,
    ) -> EngineResult<bool> {
        let (has_pr_delivery, change, change_prs) = with_store(store, |s| {
            let ch = s
                .list_changes(Some(run_id), None)?
                .into_iter()
                .find(|c| c.id == change_id)
                .ok_or_else(|| EngineError::NotFound {
                    entity: "change",
                    id: change_id.to_string(),
                })?;
            let prs = s.list_change_repo_prs(Some(change_id))?;
            Ok((
                workflow_has_pr_delivery(workflow) || !prs.is_empty(),
                ch,
                prs,
            ))
        })?;

        if !has_pr_delivery {
            // Non-PR workflow (e.g. research spike): safe to mark Change Merged directly.
            with_store(store, |s| {
                let mut ch = change;
                ch.status = ChangeStatus::Merged;
                ch.merged_at_ms = Some(now_ms);
                ch.updated_at_ms = now_ms;
                s.upsert_change(&ch)?;
                Ok(())
            })?;
            return Ok(true);
        }

        if change.target_repos.is_empty() {
            return Ok(false);
        }
        let all_already_merged = change.target_repos.iter().all(|rid| {
            change_prs.iter().any(|p| {
                p.repo_id == *rid
                    && p.state == ChangePrState::Merged
                    && p.merge_commit_sha.is_some()
            })
        });
        if all_already_merged {
            with_store(store, |s| {
                let mut ch = change;
                ch.status = ChangeStatus::Merged;
                ch.merged_at_ms = Some(ch.merged_at_ms.unwrap_or(now_ms));
                ch.updated_at_ms = now_ms;
                s.upsert_change(&ch)?;
                Ok(())
            })?;
            return Ok(true);
        }
        if self.pr_plugin.is_some() {
            return self
                .execute_ordered_change_merge(store, run_id, change_id, now_ms)
                .await;
        }
        Ok(false)
    }

    /// Ingest validated v2 stage artifacts (`plan.yaml`, `pr-result.json`, and `conflict_resolve`
    /// `resolved.diff` materialization for `merge-verifier`) via `NodeTransport` (P0 #1/#2, P1 #5).
    async fn ingest_v2_stage_artifacts(
        &self,
        store: &Mutex<FactoryStore>,
        run: &Run,
        completed_attempt: &StageAttempt,
        now_ms: i64,
    ) -> EngineResult<Option<String>> {
        let artifacts_root = self
            .work_root
            .join("stages")
            .join(&completed_attempt.id)
            .join("artifacts");
        let mut ingested_plan_yaml = None;

        // 1. Ingest `plan.yaml` (if emitted by planning stage) -> persist validated Draft Plan!
        if self
            .transport
            .path_exists(&artifacts_root.join("plan.yaml"))
            .await
            .unwrap_or(false)
            && let Ok(Some((bytes, truncated))) = self
                .transport
                .read_bounded_contained_file(&artifacts_root, "plan.yaml", 256 * 1024)
                .await
            && !truncated
            && let Ok(yaml_str) = String::from_utf8(bytes)
        {
            let parsed = parse_and_validate_plan_yaml(&yaml_str)?;
            with_store(store, |s| {
                let next_ver = s
                    .list_plans(Some(&run.id))?
                    .iter()
                    .map(|p| p.version)
                    .max()
                    .unwrap_or(0)
                    .saturating_add(1);
                let draft = Plan {
                    id: format!("plan-{}", Uuid::new_v4().simple()),
                    run_id: run.id.clone(),
                    version: next_ver,
                    implicit: false,
                    status: PlanStatus::Draft,
                    summary: parsed.summary,
                    plan_yaml: yaml_str.clone(),
                    delivery_override_json: None,
                    created_at_ms: now_ms,
                    approved_at_ms: None,
                };
                s.upsert_plan(&draft)?;
                Ok(())
            })?;
            ingested_plan_yaml = Some(yaml_str);
        }

        // 2. Ingest `pr-result.json` on Change-scoped stages (e.g. `push_pr`) -> validate & persist `ChangeRepoPr` rows!
        if let Some(ref cid) = completed_attempt.change_id
            && self
                .transport
                .path_exists(&artifacts_root.join("pr-result.json"))
                .await
                .unwrap_or(false)
            && let Ok(Some((bytes, truncated))) = self
                .transport
                .read_bounded_contained_file(&artifacts_root, "pr-result.json", 256 * 1024)
                .await
            && !truncated
        {
            #[derive(serde::Deserialize)]
            #[serde(untagged)]
            enum PrResultFile {
                List(Vec<PrResultEntry>),
                Wrapped { prs: Vec<PrResultEntry> },
            }
            #[derive(serde::Deserialize)]
            struct PrResultEntry {
                repo_id: String,
                branch: String,
                base_branch: String,
                pr_number: u32,
                #[serde(default)]
                pr_url: Option<String>,
                head_sha: String,
                #[serde(default)]
                merge_order: u32,
                #[serde(default)]
                parent_change_id: Option<String>,
                #[serde(default)]
                branch_point_sha: Option<String>,
            }
            let parsed: PrResultFile = serde_json::from_slice(&bytes)
                .map_err(|e| EngineError::InvalidState(format!("malformed pr-result.json: {e}")))?;
            let entries = match parsed {
                PrResultFile::List(v) => v,
                PrResultFile::Wrapped { prs } => prs,
            };
            with_store(store, |s| {
                let change = s
                    .list_changes(Some(&run.id), None)?
                    .into_iter()
                    .find(|c| c.id == *cid)
                    .ok_or_else(|| EngineError::NotFound {
                        entity: "change",
                        id: cid.clone(),
                    })?;
                let repos = s.list_repositories()?;
                let existing_prs = s.list_change_repo_prs(Some(cid))?;
                for entry in entries {
                    if entry.head_sha.trim().is_empty() {
                        return Err(EngineError::InvalidState(
                            "pr-result.json entry missing non-empty `head_sha`".into(),
                        ));
                    }
                    let repo = repos
                        .iter()
                        .find(|r| r.id == entry.repo_id || r.slug == entry.repo_id)
                        .ok_or_else(|| EngineError::NotFound {
                            entity: "repository",
                            id: entry.repo_id.clone(),
                        })?;
                    if !change.target_repos.iter().any(|rid| rid == &repo.id) {
                        return Err(EngineError::InvalidState(format!(
                            "pr-result.json repo `{}` is not in change `{}` target_repos",
                            repo.id, cid
                        )));
                    }
                    let existing_id = existing_prs
                        .iter()
                        .find(|p| p.repo_id == repo.id)
                        .map(|p| p.id.clone())
                        .unwrap_or_else(|| format!("pr-{}", Uuid::new_v4().simple()));
                    s.upsert_change_repo_pr(&ChangeRepoPr {
                        id: existing_id,
                        run_id: run.id.clone(),
                        plan_id: change.plan_id.clone(),
                        change_id: change.id.clone(),
                        repo_id: repo.id.clone(),
                        repo_slug: repo.slug.clone(),
                        branch: entry.branch,
                        base_branch: entry.base_branch,
                        merge_order: entry.merge_order,
                        pr_number: Some(entry.pr_number),
                        pr_url: entry.pr_url,
                        expected_head_sha: Some(entry.head_sha.clone()),
                        remote_head_sha: Some(entry.head_sha),
                        pre_push_remote_sha: None,
                        pending_push_head_sha: None,
                        parent_change_id: entry.parent_change_id,
                        branch_point_sha: entry.branch_point_sha,
                        restack_state: RestackState::Idle,
                        merge_commit_sha: None,
                        state: ChangePrState::Open,
                        cursor_json: "{}".into(),
                        updated_at_ms: now_ms,
                    })?;
                }
                Ok(())
            })?;
        }

        // 3. P1 #5: When `conflict_resolve` finishes, materialize `resolved.diff` and independently
        //    persist the 4-file `merge_verify/manifest-sha256` pin in coordinator SQLite!
        if completed_attempt.stage_id == "conflict_resolve"
            && let Some(ref cid) = completed_attempt.change_id
        {
            let maybe_pin = with_store(store, |s| {
                let entries = s.list_task_memory_entries(&run.id, Some(cid))?;
                let sha = entries
                    .iter()
                    .find(|e| e.mem_key == "conflict/manifest-sha256")
                    .map(|e| e.content.clone());
                let dir = entries
                    .iter()
                    .find(|e| e.mem_key == "conflict/stage-dir")
                    .map(|e| e.content.clone());
                let base = entries
                    .iter()
                    .find(|e| e.mem_key == "conflict/new-base-ref")
                    .map(|e| e.content.clone());
                let wt = s
                    .list_changes(Some(&run.id), None)?
                    .into_iter()
                    .find(|c| c.id == *cid)
                    .map(|c| c.workspace.active_cwd);
                Ok(sha.zip(dir).zip(base).zip(wt))
            })?;
            if let Some((((prior_sha, prior_dir), new_base_ref), wt_path)) = maybe_pin {
                let verifier_dir = self
                    .work_root
                    .join("stages")
                    .join(format!("verify-{cid}-{now_ms}"));
                let pinned = materialize_resolved_diff_for_merge_verifier(
                    self.transport.as_ref(),
                    Path::new(&wt_path),
                    &new_base_ref,
                    Path::new(&prior_dir),
                    &prior_sha,
                    &verifier_dir,
                )
                .await?;
                with_store(store, |s| {
                    for (k, v) in [
                        ("merge_verify/manifest-sha256", pinned.manifest_sha256),
                        (
                            "merge_verify/stage-dir",
                            verifier_dir.to_string_lossy().into_owned(),
                        ),
                    ] {
                        s.upsert_task_memory_entry(&TaskMemoryEntry {
                            id: format!("tm-{}", Uuid::new_v4().simple()),
                            run_id: run.id.clone(),
                            change_id: Some(cid.clone()),
                            scope_kind: TaskMemoryScopeKind::Change,
                            mem_key: k.into(),
                            revision: 1,
                            content_sha256: factory_memory::sha256_hex(v.as_bytes()),
                            content: v,
                            updated_at_ms: now_ms,
                        })?;
                    }
                    Ok(())
                })?;
            }
        }

        Ok(ingested_plan_yaml)
    }

    #[allow(clippy::too_many_arguments)]
    fn record_conflict_and_queue_resolver(
        &self,
        store: &Mutex<FactoryStore>,
        run_id: &str,
        change_id: &str,
        conflict_dir: &Path,
        manifest_sha256: &str,
        new_base_ref: &str,
        now_ms: i64,
    ) -> EngineResult<()> {
        with_store(store, |s| {
            for (k, v) in [
                ("conflict/manifest-sha256", manifest_sha256.to_string()),
                (
                    "conflict/stage-dir",
                    conflict_dir.to_string_lossy().into_owned(),
                ),
                ("conflict/new-base-ref", new_base_ref.to_string()),
            ] {
                s.upsert_task_memory_entry(&TaskMemoryEntry {
                    id: format!("tm-{}", Uuid::new_v4().simple()),
                    run_id: run_id.to_string(),
                    change_id: Some(change_id.to_string()),
                    scope_kind: TaskMemoryScopeKind::Change,
                    mem_key: k.into(),
                    revision: 1,
                    content_sha256: factory_memory::sha256_hex(v.as_bytes()),
                    content: v,
                    updated_at_ms: now_ms,
                })?;
            }
            if let Some(run) = s.list_runs()?.into_iter().find(|r| r.id == run_id)
                && let Ok(wf) = parse_and_validate_workflow_v2(&run.workflow_yaml)
                && let Ok(cr_stage) = find_stage_v2(&wf, "conflict_resolve", true)
            {
                let prior = s.list_stage_attempts(Some(run_id))?;
                let next_no = prior
                    .iter()
                    .filter(|a| {
                        a.stage_id == "conflict_resolve"
                            && a.change_id.as_deref() == Some(change_id)
                    })
                    .map(|a| a.attempt_no)
                    .max()
                    .unwrap_or(0)
                    .saturating_add(1);
                s.upsert_stage_attempt(&StageAttempt {
                    id: format!("att-{}", Uuid::new_v4().simple()),
                    run_id: run_id.to_string(),
                    change_id: Some(change_id.to_string()),
                    stage_id: cr_stage.id.clone(),
                    stage_kind: StageKind::Harness,
                    board_column: cr_stage.board_column,
                    stage_label: cr_stage.label.clone().or_else(|| Some(cr_stage.id.clone())),
                    attempt_no: next_no,
                    parent_attempt_id: None,
                    transition_reason: Some("restack_conflict".into()),
                    node_id: Some(self.transport.node_id().clone()),
                    persona_id: cr_stage.persona.clone(),
                    mux_handle: None,
                    last_event_offset: 0,
                    status: StageAttemptStatus::Queued,
                    verdict: None,
                    outcome_transition: None,
                    started_at_ms: now_ms,
                    ended_at_ms: None,
                })?;
            }
            Ok(())
        })
    }
}

fn workflow_has_pr_delivery(wf: &WorkflowSpecV2) -> bool {
    let check_stage =
        |s: &WorkflowStageSpecV2| s.kind == StageKind::Wait || s.id == "push_pr" || s.id == "merge";
    wf.stages
        .iter()
        .any(|s| check_stage(s) || s.stages.iter().any(check_stage))
}

fn build_v2_stage_prompt(req: &Requirement, stage_id: &str, reason: Option<&str>) -> String {
    match reason {
        Some(r) => format!(
            "Execute stage `{stage_id}` (transition: {r}) for requirement `{}`: {}\n\n{}",
            req.slug, req.title, req.description
        ),
        None => format!(
            "Execute stage `{stage_id}` for requirement `{}`: {}\n\n{}",
            req.slug, req.title, req.description
        ),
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
