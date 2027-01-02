//! Vendor-neutral External PR Sensor evaluator (RFC-004 §5.2 & §6):
//! - Single-transaction `BEGIN IMMEDIATE` compare-and-consume via `commit_external_wait_evaluation_atomic`
//! - Deferred takeover observations remain `consumed_by_wait_id = NULL` and replay automatically after handback!
//! - Strict PR ownership, complete `change.target_repos` coverage, fail-closed live head & approval checks
//! - Non-final stacked merges escalate BOTH child AND same-repo parent Change + Run!
//! - Respects stage-declared transitions (skips `approved_and_green` on workflows like `doc-sync-v2`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use factory_domain::*;
use factory_memory::sha256_hex;
use factory_plugins::{PrPluginRegistry, PrPollRequest, PrPollResponse, PrSensorPlugin};
use factory_store::FactoryStore;
use factory_transport::NodeTransport;
use uuid::Uuid;

/// Check ancestry and exclude non-default non-merge commits (not merge-tree edits).
/// A merge-commit integration makes
/// *all* PR commits reachable from today's origin/default, so exclude only the default
/// history BEFORE integration (the first parent), never the current tip.
pub(crate) async fn verify_branch_update(
    transport: &dyn NodeTransport,
    path: &str,
    branch: &str,
    head_branch: &str,
    expected: &str,
    live: &str,
    merged: &str,
) -> Option<()> {
    let oid = |s: &str| matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit());
    if ![expected, live, merged].into_iter().all(oid) || expected == live {
        return None;
    }
    let git = async |args: &[&str]| {
        let argv = ["git", "--no-replace-objects"]
            .into_iter()
            .chain(args.iter().copied())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let out = transport
            .exec(&argv, Some(Path::new(path)), Duration::from_secs(30))
            .await
            .ok()?;
        (out.exit_code == 0).then(|| out.stdout.trim().to_owned())
    };
    let source = format!("refs/heads/{branch}");
    let target = format!("refs/remotes/origin/{branch}");
    git(&["check-ref-format", &source]).await?;
    git(&[
        "fetch",
        "--no-tags",
        "origin",
        &format!("+{source}:{target}"),
    ])
    .await?;
    git(&["merge-base", "--is-ancestor", merged, &target]).await?;
    // Squashes may leave the PR objects unreachable from default. Some servers
    // allow requesting only advertised refs, so retry by branch but pin the ID.
    let live_commit = format!("{live}^{{commit}}");
    if git(&["cat-file", "-e", &live_commit]).await.is_none() {
        let _ = git(&["fetch", "--no-tags", "origin", live]).await;
        if git(&["cat-file", "-e", &live_commit]).await.is_none() {
            let head_ref = format!("refs/heads/{head_branch}");
            git(&["check-ref-format", &head_ref]).await?;
            git(&["fetch", "--no-tags", "origin", &head_ref]).await?;
            git(&["cat-file", "-e", &live_commit]).await?;
        }
    }
    git(&["cat-file", "-e", &format!("{expected}^{{commit}}")]).await?;
    let parents = git(&["show", "-s", "--format=%P", merged]).await?;
    let parents = parents.split_whitespace().collect::<Vec<_>>();
    let base = match parents.as_slice() {
        [base] => *base, // squash
        [base, head] => {
            // A queue may wrap the PR tip in another merge before integration.
            git(&["merge-base", "--is-ancestor", live, head]).await?;
            *base
        }
        _ => return None,
    };
    git(&["merge-base", "--is-ancestor", expected, live]).await?;
    if !git(&[
        "rev-list",
        "--no-merges",
        "-1",
        &format!("{expected}..{live}"),
        &format!("^{base}"),
    ])
    .await?
    .is_empty()
    {
        return None;
    }
    Some(())
}

/// Find the owned integration, never a sibling PR's event in the same poll.
pub(crate) fn owned_merge<'a>(
    pr: &ChangeRepoPr,
    poll: &'a PrPollResponse,
) -> Option<(&'a str, &'a str)> {
    poll.events
        .iter()
        .find_map(|event| owned_merge_event(pr, event))
}

fn owned_merge_event<'a>(
    pr: &ChangeRepoPr,
    event: &'a ExternalEvent,
) -> Option<(&'a str, &'a str)> {
    match event {
        ExternalEvent::PrMerged {
            change_id,
            repo_id,
            pr_number,
            merged_into_branch,
            merge_commit_sha,
            ..
        } if change_id == &pr.change_id
            && repo_id == &pr.repo_id
            && Some(*pr_number) == pr.pr_number =>
        {
            Some((merged_into_branch.as_str(), merge_commit_sha.as_str()))
        }
        _ => None,
    }
}

// A cursor-aware provider need not emit the merge again after takeover or pending CI.
fn merge_for_verification(
    store: &Mutex<FactoryStore>,
    provider: &str,
    pr: &ChangeRepoPr,
    poll: &PrPollResponse,
) -> EngineResult<Option<(String, String)>> {
    if let Some((branch, sha)) = owned_merge(pr, poll) {
        return Ok(Some((branch.into(), sha.into())));
    }
    let Some(number) = pr.pr_number else {
        return Ok(None);
    };
    let rows = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?
        .list_unconsumed_external_events_for_pr(provider, &pr.repo_id, number)?;
    Ok(rows.into_iter().find_map(|row| {
        let event = serde_json::from_str(&row.payload_json).ok()?;
        let (branch, sha) = owned_merge_event(pr, &event)?;
        Some((branch.into(), sha.into()))
    }))
}

struct VerifiedUpdate {
    repo_id: String,
    expected: String,
    live: String,
    branch: String,
    merged: String,
    number: u32,
}

/// Transport-neutral, non-blocking origin URL probe (Phase D6 P1):
/// executes `git remote get-url origin` strictly through `NodeTransport::exec` against the
/// authoritative resolved repo path (never coordinator-local `Path::exists()` or blocking `Command`)
/// and ONLY runs when `PrPluginRegistry::needs_remote_probe` says an origin probe is actually needed!
pub(crate) async fn resolve_pr_plugin_for_repo_via_transport(
    transport: &dyn NodeTransport,
    registry: &PrPluginRegistry,
    project: Option<&Project>,
    repo: Option<&Repository>,
    resolved_git_dir: Option<&str>,
) -> EngineResult<Option<Arc<dyn PrSensorPlugin>>> {
    let probed_remote = if registry.needs_remote_probe(project, repo)
        && let Some(dir) = resolved_git_dir.map(str::trim).filter(|s| !s.is_empty())
    {
        let argv = [
            "git".to_string(),
            "remote".to_string(),
            "get-url".to_string(),
            "origin".to_string(),
        ];
        match transport
            .exec(&argv, Some(Path::new(dir)), Duration::from_secs(5))
            .await
        {
            Ok(out) if out.exit_code == 0 => {
                let u = out.stdout.trim().to_string();
                if u.is_empty() { None } else { Some(u) }
            }
            _ => None,
        }
    } else {
        None
    };
    Ok(registry.resolve_for_repo(project, repo, probed_remote.as_deref())?)
}

use crate::error::{EngineError, EngineResult};
use crate::v2_runtime::{
    V2TransitionTarget, build_human_stage_and_gate, build_wait_stage_and_external_wait,
    find_stage_v2, resolve_transition_target_from_key, stage_requires_concurrency_review,
};
use crate::workflow_v2::{is_legacy_v1_yaml, parse_and_validate_workflow_v2};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedbackAckTarget {
    pub repo_id: String,
    pub pr_number: u32,
    pub authors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SensorEvaluationOutcome {
    StaleWaitRejected {
        reason: String,
    },
    DeferredForTakeover {
        observed_new_events: usize,
    },
    StillWaiting {
        observed_new_events: usize,
        merged_repo_count: usize,
        total_repo_count: usize,
    },
    EscalatedIntervention {
        reason: String,
    },
    TransitionTriggered {
        transition_key: String,
        coalesced_comments: usize,
        feedback_targets: Vec<FeedbackAckTarget>,
    },
}

/// Poll all unmerged repository PRs of a `Change` via the vendor-neutral `PrSensorPlugin`
/// and evaluate the aggregated sensor decision atomically (RFC-004 §5.2 & §6).
pub async fn poll_and_evaluate_external_wait(
    store: &Mutex<FactoryStore>,
    plugin: &dyn PrSensorPlugin,
    run_id: &str,
    wait_id: &str,
    declared_transitions: Option<&BTreeMap<String, String>>,
    now_ms: i64,
) -> EngineResult<SensorEvaluationOutcome> {
    poll_and_evaluate_external_wait_on_node(
        store,
        plugin,
        run_id,
        wait_id,
        declared_transitions,
        &NodeId::local(),
        now_ms,
    )
    .await
}

/// Transport-neutral sensor polling & evaluation threading the engine's configured `target_node_id`
/// into every generated Harness successor attempt (never hardcoding `NodeId::local()` — P1 #2).
pub async fn poll_and_evaluate_external_wait_on_node(
    store: &Mutex<FactoryStore>,
    plugin: &dyn PrSensorPlugin,
    run_id: &str,
    wait_id: &str,
    declared_transitions: Option<&BTreeMap<String, String>>,
    target_node_id: &NodeId,
    now_ms: i64,
) -> EngineResult<SensorEvaluationOutcome> {
    poll_and_evaluate_external_wait_inner(
        store,
        None,
        None,
        Some(plugin),
        run_id,
        wait_id,
        declared_transitions,
        target_node_id,
        now_ms,
    )
    .await
}

/// Multi-profile registry variant of [`poll_and_evaluate_external_wait_on_node`] (Phase D6):
/// resolves the PR plugin independently per Repository (`Repository` -> `Project` -> `match_repos` -> default)
/// over `NodeTransport` and records/replays each PR's ledger events under THAT repository's provider ID!
#[allow(clippy::too_many_arguments)]
pub async fn poll_and_evaluate_external_wait_with_registry(
    store: &Mutex<FactoryStore>,
    transport: &dyn NodeTransport,
    registry: &PrPluginRegistry,
    run_id: &str,
    wait_id: &str,
    declared_transitions: Option<&BTreeMap<String, String>>,
    target_node_id: &NodeId,
    now_ms: i64,
) -> EngineResult<SensorEvaluationOutcome> {
    poll_and_evaluate_external_wait_inner(
        store,
        Some(transport),
        Some(registry),
        None,
        run_id,
        wait_id,
        declared_transitions,
        target_node_id,
        now_ms,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn poll_and_evaluate_external_wait_inner(
    store: &Mutex<FactoryStore>,
    transport: Option<&dyn NodeTransport>,
    registry: Option<&PrPluginRegistry>,
    single_plugin: Option<&dyn PrSensorPlugin>,
    run_id: &str,
    wait_id: &str,
    declared_transitions: Option<&BTreeMap<String, String>>,
    target_node_id: &NodeId,
    now_ms: i64,
) -> EngineResult<SensorEvaluationOutcome> {
    let (wait, attempt, change, project, repo_prs, repos_by_id, is_local_node) = {
        let s = store
            .lock()
            .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;
        let wait = s
            .list_external_waits(Some(run_id), false)?
            .into_iter()
            .find(|w| w.id == wait_id)
            .ok_or_else(|| EngineError::NotFound {
                entity: "external_wait",
                id: wait_id.to_string(),
            })?;
        if wait.status != ExternalWaitStatus::Pending || wait.consumed_at_ms.is_some() {
            return Ok(SensorEvaluationOutcome::StaleWaitRejected {
                reason: format!(
                    "wait `{wait_id}` is already `{:?}` or consumed",
                    wait.status
                ),
            });
        }
        if !s.is_attempt_current_and_unconsumed(run_id, &wait.attempt_id)? {
            return Ok(SensorEvaluationOutcome::StaleWaitRejected {
                reason: format!(
                    "wait attempt `{}` is not current/unconsumed",
                    wait.attempt_id
                ),
            });
        }

        let attempt = s
            .list_stage_attempts(Some(run_id))?
            .into_iter()
            .find(|a| a.id == wait.attempt_id)
            .ok_or_else(|| EngineError::NotFound {
                entity: "stage_attempt",
                id: wait.attempt_id.clone(),
            })?;
        if attempt.stage_kind != StageKind::Wait
            || !matches!(
                attempt.status,
                StageAttemptStatus::WaitingForExternal | StageAttemptStatus::PausedForTakeover
            )
        {
            return Ok(SensorEvaluationOutcome::StaleWaitRejected {
                reason: format!(
                    "attempt `{}` is not an active WaitingForExternal wait stage",
                    attempt.id
                ),
            });
        }
        let Some(ref change_id) = attempt.change_id else {
            return Ok(SensorEvaluationOutcome::StaleWaitRejected {
                reason: "external wait attempt has no Change owner".into(),
            });
        };
        let active_plan = s.get_active_plan(run_id)?;
        let change = s
            .list_changes(Some(run_id), None)?
            .into_iter()
            .find(|c| c.id == *change_id)
            .ok_or_else(|| EngineError::NotFound {
                entity: "change",
                id: change_id.clone(),
            })?;
        if active_plan.as_ref().map(|p| p.id.as_str()) != Some(change.plan_id.as_str())
            || matches!(
                change.status,
                ChangeStatus::Superseded | ChangeStatus::Cancelled | ChangeStatus::Merged
            )
        {
            return Ok(SensorEvaluationOutcome::StaleWaitRejected {
                reason: format!(
                    "change `{}` belongs to non-active plan `{}` or terminal status `{:?}`",
                    change.id, change.plan_id, change.status
                ),
            });
        }

        let repo_prs = s.list_change_repo_prs(Some(&change.id))?;
        let repos_by_id: BTreeMap<String, Repository> = s
            .list_repositories()?
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();
        let run = s
            .list_runs()?
            .into_iter()
            .find(|r| r.id == run_id)
            .ok_or_else(|| EngineError::NotFound {
                entity: "run",
                id: run_id.to_string(),
            })?;
        let req = s
            .list_requirements()?
            .into_iter()
            .find(|req| req.id == run.requirement_id)
            .ok_or_else(|| EngineError::NotFound {
                entity: "requirement",
                id: run.requirement_id.clone(),
            })?;
        let project = s
            .list_projects()?
            .into_iter()
            .find(|p| p.id == req.project_id)
            .ok_or_else(|| EngineError::NotFound {
                entity: "project",
                id: req.project_id.clone(),
            })?;
        // P1 #3: Determine locality strictly from the authoritative Node record's `transport_kind`
        // (supporting custom-ID local transports AND refusing local fallback for non-local nodes!).
        let is_local_node = s
            .list_nodes()?
            .into_iter()
            .find(|n| &n.id == target_node_id)
            .map(|n| n.transport_kind == TransportKind::Local)
            .unwrap_or_else(|| target_node_id == &NodeId::local());
        (
            wait,
            attempt,
            change,
            Some(project),
            repo_prs,
            repos_by_id,
            is_local_node,
        )
    };

    if repo_prs.is_empty() {
        return Ok(SensorEvaluationOutcome::StillWaiting {
            observed_new_events: 0,
            merged_repo_count: 0,
            total_repo_count: change.target_repos.len(),
        });
    }

    let sensor_cfg: serde_json::Value =
        serde_json::from_str(&wait.sensor_config_json).unwrap_or_else(|_| serde_json::json!({}));

    let mut resolved_plugins_by_repo: BTreeMap<String, Arc<dyn PrSensorPlugin>> = BTreeMap::new();
    let mut providers_by_pr_id: BTreeMap<String, String> = BTreeMap::new();
    let fallback_provider: String = single_plugin
        .map(|p| p.plugin_id().to_string())
        .unwrap_or_else(|| wait.plugin_id.clone());

    let mut poll_results: Vec<(String, PrPollResponse)> = Vec::new();
    let mut updates = BTreeMap::new();
    for pr in &repo_prs {
        let repo_opt = repos_by_id.get(&pr.repo_id);
        let repo_path_opt = crate::repo_resolver::resolve_change_pr_repo_path(
            &change,
            &pr.repo_id,
            repo_opt,
            is_local_node,
        )
        .ok();

        // Always resolve the provider ID for EVERY PR (even already-merged PRs) so deferred
        // ledger replay on remaining PRs NEVER shifts provider identity (Phase D6 P1)!
        let resolved_for_pr: Option<Arc<dyn PrSensorPlugin>> = if let Some(reg) = registry {
            let p = if let Some(tr) = transport {
                resolve_pr_plugin_for_repo_via_transport(
                    tr,
                    reg,
                    project.as_ref(),
                    repo_opt,
                    repo_path_opt.as_deref(),
                )
                .await?
            } else {
                reg.resolve_for_repo(project.as_ref(), repo_opt, None)?
            };
            if let Some(ref arc_p) = p {
                providers_by_pr_id.insert(pr.id.clone(), arc_p.plugin_id().to_string());
                resolved_plugins_by_repo.insert(pr.repo_id.clone(), Arc::clone(arc_p));
            }
            p
        } else {
            providers_by_pr_id.insert(pr.id.clone(), fallback_provider.clone());
            None
        };

        if pr.state == ChangePrState::Merged {
            continue;
        }
        let Some(pr_number) = pr.pr_number else {
            continue;
        };
        let repo_path = crate::repo_resolver::resolve_change_pr_repo_path(
            &change,
            &pr.repo_id,
            repo_opt,
            is_local_node,
        )?;

        let poll_req = PrPollRequest {
            change_id: change.id.clone(),
            repo_id: pr.repo_id.clone(),
            repo_path,
            pr_number,
            cursor_json: pr.cursor_json.clone(),
            config: sensor_cfg.clone(),
        };

        let resp_res = if registry.is_some() {
            let resolved = resolved_for_pr.ok_or_else(|| {
                EngineError::InvalidState(format!(
                    "no PR sensor plugin matched repository `{}` (bind a plugin in Project/Repo settings or configure a default in plugins/*.yaml)",
                    pr.repo_slug
                ))
            })?;
            resolved.poll_pr(&poll_req).await
        } else if let Some(p) = single_plugin {
            p.poll_pr(&poll_req).await
        } else {
            return Err(EngineError::InvalidState(
                "no PR sensor plugin available".into(),
            ));
        };

        let resp = match resp_res {
            Ok(resp) => resp,
            Err(err) => {
                // Record durable poll failure metadata on the PR row without masking the error!
                if let Ok(s) = store.lock()
                    && let Ok(Some(mut failed_pr)) = s.get_change_repo_pr(&pr.id)
                {
                    failed_pr.last_polled_at_ms = Some(now_ms);
                    failed_pr.last_poll_error = Some(err.to_string());
                    failed_pr.updated_at_ms = now_ms;
                    let _ = s.upsert_change_repo_pr(&failed_pr);
                }
                return Err(err.into());
            }
        };
        // Do all network and Git work before the atomic evaluator takes the store lock.
        if let (Some(tr), Some(repo), Some(expected), Some(live)) = (
            transport,
            repo_opt,
            pr.expected_head_sha.as_deref(),
            resp.live_head_sha.as_deref(),
        ) && expected != live
            && resp.live_state == Some(ChangePrState::Merged)
            && resp.live_base_branch.as_ref() == Some(&repo.default_branch)
            && classify_external_merge_policy(repo.approval_policy, &resp)
                != ExternalMergeCheckDecision::Reject
            && let Some((destination, merged)) = merge_for_verification(
                store,
                providers_by_pr_id.get(&pr.id).unwrap_or(&fallback_provider),
                pr,
                &resp,
            )?
            && destination == repo.default_branch
            && verify_branch_update(
                tr,
                &poll_req.repo_path,
                &repo.default_branch,
                &pr.branch,
                expected,
                live,
                &merged,
            )
            .await
            .is_some()
        {
            updates.insert(
                pr.id.clone(),
                VerifiedUpdate {
                    expected: expected.into(),
                    live: live.into(),
                    branch: repo.default_branch.clone(),
                    merged,
                    repo_id: pr.repo_id.clone(),
                    number: pr_number,
                },
            );
        }
        poll_results.push((pr.id.clone(), resp));
    }

    let outcome = evaluate_verified_batch(
        &updates,
        store,
        &fallback_provider,
        &providers_by_pr_id,
        run_id,
        &wait.id,
        &attempt.id,
        &change.id,
        &poll_results,
        declared_transitions,
        target_node_id,
        now_ms,
    )?;

    // Phase D2 #11: Vendor-neutral `pr.comment` auto-reply Ack on pickup!
    if let SensorEvaluationOutcome::TransitionTriggered {
        ref feedback_targets,
        ..
    } = outcome
    {
        for target in feedback_targets {
            if let Ok(repo_path) = crate::repo_resolver::resolve_change_pr_repo_path(
                &change,
                &target.repo_id,
                repos_by_id.get(&target.repo_id),
                is_local_node,
            ) {
                let who = target
                    .authors
                    .iter()
                    .map(|a| format!("@{a}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let body = format!(
                    "Factory picked up PR review feedback from {who} and started remediation (run `{run_id}`).\n\n<!-- factory:bot-reply -->"
                );
                let comment_req = factory_plugins::PrCommentRequest {
                    repo_path: repo_path.clone(),
                    pr_number: target.pr_number,
                    body,
                    config: sensor_cfg.clone(),
                };
                if let Some(p) = resolved_plugins_by_repo.get(&target.repo_id) {
                    let _ = p.post_pr_comment(&comment_req).await;
                } else if let (Some(reg), Some(tr)) = (registry, transport) {
                    if let Ok(Some(p)) = resolve_pr_plugin_for_repo_via_transport(
                        tr,
                        reg,
                        project.as_ref(),
                        repos_by_id.get(&target.repo_id),
                        Some(repo_path.as_str()),
                    )
                    .await
                    {
                        let _ = p.post_pr_comment(&comment_req).await;
                    }
                } else if let Some(p) = single_plugin {
                    let _ = p.post_pr_comment(&comment_req).await;
                }
            }
        }
    }

    Ok(outcome)
}

/// Atomic store-backed evaluation of polled external events (P0 #2, P1 #8, P2 #3).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_poll_batch_in_store(
    store: &Mutex<FactoryStore>,
    provider: &str,
    run_id: &str,
    wait_id: &str,
    attempt_id: &str,
    change_id: &str,
    poll_results: &[(String, PrPollResponse)],
    declared_transitions: Option<&BTreeMap<String, String>>,
    now_ms: i64,
) -> EngineResult<SensorEvaluationOutcome> {
    evaluate_poll_batch_in_store_on_node(
        store,
        provider,
        run_id,
        wait_id,
        attempt_id,
        change_id,
        poll_results,
        declared_transitions,
        &NodeId::local(),
        now_ms,
    )
}

/// Transport-neutral atomic store-backed sensor evaluator assigning `target_node_id` to all
/// generated Harness successors (both Change-scoped and outer `all_merged` stages — P1 #2).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_poll_batch_in_store_on_node(
    store: &Mutex<FactoryStore>,
    provider: &str,
    run_id: &str,
    wait_id: &str,
    attempt_id: &str,
    change_id: &str,
    poll_results: &[(String, PrPollResponse)],
    declared_transitions: Option<&BTreeMap<String, String>>,
    target_node_id: &NodeId,
    now_ms: i64,
) -> EngineResult<SensorEvaluationOutcome> {
    let empty_map = BTreeMap::new();
    evaluate_poll_batch_in_store_with_providers_on_node(
        store,
        provider,
        &empty_map,
        run_id,
        wait_id,
        attempt_id,
        change_id,
        poll_results,
        declared_transitions,
        target_node_id,
        now_ms,
    )
}

/// Outcome of evaluating CI checks + review approval on an **already-merged** external PR
/// under a repository's configured `RepoApprovalPolicy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExternalMergeCheckDecision {
    /// Checks & review satisfy policy — OR under Solo/Default (`AllowGreenWithoutReviewRule`),
    /// the operator merged externally while CI checks are merely `IN_PROGRESS` (`pending > 0 && failed == 0`).
    Accept,
    /// Under Strict (`RequireApproved`), review is `Approved` and zero checks failed, but CI checks
    /// are still `IN_PROGRESS` (`pending > 0 && failed == 0`). Keep `ExternalWait` open in
    /// `WaitingForExternal` and re-evaluate on the next poll instead of escalating prematurely.
    DeferPendingChecks,
    /// Policy or checks failed (failed/cancelled/unverifiable checks, missing required approval,
    /// or `ChangesRequested`/`ReviewRequired`).
    Reject,
}

/// Evaluate whether an **already externally merged** PR's live check & review status should be
/// accepted, deferred while pending CI finishes, or rejected under `repo_policy`.
pub(crate) fn classify_external_merge_policy(
    repo_policy: RepoApprovalPolicy,
    resp: &PrPollResponse,
) -> ExternalMergeCheckDecision {
    // Legacy aggregate-only fallback when BOTH normalized fields are absent (`None`):
    if resp.review_status.is_none() && resp.checks_green.is_none() {
        return if resp.approved_and_green_for_head_and_base {
            ExternalMergeCheckDecision::Accept
        } else {
            ExternalMergeCheckDecision::Reject
        };
    }

    let review_st = resp.review_status.unwrap_or(PrReviewStatus::Unknown);
    let review_ok = matches!(
        (repo_policy, review_st),
        (
            RepoApprovalPolicy::AllowGreenWithoutReviewRule,
            PrReviewStatus::Approved | PrReviewStatus::None,
        ) | (
            RepoApprovalPolicy::RequireApproved,
            PrReviewStatus::Approved
        )
    );
    if !review_ok {
        return ExternalMergeCheckDecision::Reject;
    }

    if resp.checks_green.unwrap_or(false) {
        return ExternalMergeCheckDecision::Accept;
    }

    let pending_only = resp
        .checks_summary
        .as_ref()
        .is_some_and(|cs| cs.pending > 0 && cs.failed == 0);
    if pending_only {
        match repo_policy {
            RepoApprovalPolicy::AllowGreenWithoutReviewRule => ExternalMergeCheckDecision::Accept,
            RepoApprovalPolicy::RequireApproved => ExternalMergeCheckDecision::DeferPendingChecks,
        }
    } else {
        ExternalMergeCheckDecision::Reject
    }
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_poll_batch_in_store_with_providers_on_node(
    store: &Mutex<FactoryStore>,
    fallback_provider: &str,
    providers_by_pr_id: &BTreeMap<String, String>,
    run_id: &str,
    wait_id: &str,
    attempt_id: &str,
    change_id: &str,
    poll_results: &[(String, PrPollResponse)],
    declared_transitions: Option<&BTreeMap<String, String>>,
    target_node_id: &NodeId,
    now_ms: i64,
) -> EngineResult<SensorEvaluationOutcome> {
    evaluate_verified_batch(
        &BTreeMap::new(),
        store,
        fallback_provider,
        providers_by_pr_id,
        run_id,
        wait_id,
        attempt_id,
        change_id,
        poll_results,
        declared_transitions,
        target_node_id,
        now_ms,
    )
}

#[allow(clippy::too_many_arguments)]
fn evaluate_verified_batch(
    updates: &BTreeMap<String, VerifiedUpdate>,
    store: &Mutex<FactoryStore>,
    fallback_provider: &str,
    providers_by_pr_id: &BTreeMap<String, String>,
    run_id: &str,
    wait_id: &str,
    attempt_id: &str,
    change_id: &str,
    poll_results: &[(String, PrPollResponse)],
    declared_transitions: Option<&BTreeMap<String, String>>,
    target_node_id: &NodeId,
    now_ms: i64,
) -> EngineResult<SensorEvaluationOutcome> {
    let s = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;

    // 1. Strict current-wait + active-Plan + Wait-kind validation (P1 #8)
    let wait = s
        .list_external_waits(Some(run_id), false)?
        .into_iter()
        .find(|w| w.id == wait_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "external_wait",
            id: wait_id.to_string(),
        })?;
    if wait.status != ExternalWaitStatus::Pending
        || wait.consumed_at_ms.is_some()
        || wait.attempt_id != attempt_id
    {
        return Ok(SensorEvaluationOutcome::StaleWaitRejected {
            reason: format!("wait `{wait_id}` is no longer pending/current"),
        });
    }
    if !s.is_attempt_current_and_unconsumed(run_id, attempt_id)? {
        return Ok(SensorEvaluationOutcome::StaleWaitRejected {
            reason: format!("wait attempt `{attempt_id}` is stale or consumed"),
        });
    }
    let attempt = s
        .list_stage_attempts(Some(run_id))?
        .into_iter()
        .find(|a| a.id == attempt_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "stage_attempt",
            id: attempt_id.to_string(),
        })?;
    if attempt.change_id.as_deref() != Some(change_id)
        || attempt.stage_kind != StageKind::Wait
        || !matches!(
            attempt.status,
            StageAttemptStatus::WaitingForExternal | StageAttemptStatus::PausedForTakeover
        )
    {
        return Ok(SensorEvaluationOutcome::StaleWaitRejected {
            reason: format!(
                "attempt `{attempt_id}` is not a WaitingForExternal wait owned by change `{change_id}`"
            ),
        });
    }
    let active_plan = s.get_active_plan(run_id)?;
    let change = s
        .list_changes(Some(run_id), None)?
        .into_iter()
        .find(|c| c.id == change_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "change",
            id: change_id.to_string(),
        })?;
    if active_plan.as_ref().map(|p| p.id.as_str()) != Some(change.plan_id.as_str())
        || matches!(
            change.status,
            ChangeStatus::Superseded | ChangeStatus::Cancelled | ChangeStatus::Merged
        )
    {
        return Ok(SensorEvaluationOutcome::StaleWaitRejected {
            reason: format!("change `{change_id}` is superseded or not in active plan"),
        });
    }
    let run = s
        .list_runs()?
        .into_iter()
        .find(|r| r.id == run_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "run",
            id: run_id.to_string(),
        })?;

    let all_plan_prs = s.list_change_repo_prs(None)?;
    let mut change_prs: Vec<ChangeRepoPr> = all_plan_prs
        .iter()
        .filter(|p| p.change_id == change_id)
        .cloned()
        .collect();
    let repos_by_id: BTreeMap<String, Repository> = s
        .list_repositories()?
        .into_iter()
        .map(|r| (r.id.clone(), r))
        .collect();

    // 2. Load any previously deferred unconsumed ledger rows (`consumed_by_wait_id IS NULL`) for
    //    this Change's PRs so observations recorded during takeover replay cleanly on handback (P0 #2)!
    let mut candidate_events: Vec<(String, ExternalEvent)> = Vec::new();
    let mut seen_event_keys: BTreeSet<(String, u32, String)> = BTreeSet::new();
    for pr in &change_prs {
        if let Some(pr_num) = pr.pr_number {
            let pr_provider = providers_by_pr_id
                .get(&pr.id)
                .map(String::as_str)
                .unwrap_or(fallback_provider);
            for deferred in
                s.list_unconsumed_external_events_for_pr(pr_provider, &pr.repo_id, pr_num)?
            {
                if let Ok(ev) = serde_json::from_str::<ExternalEvent>(&deferred.payload_json) {
                    // P1 #7: Revalidate embedded Change/Repo/PR ownership on replay!
                    if event_change_id(&ev) != change_id
                        || ev.repo_id() != pr.repo_id
                        || Some(ev.pr_number()) != pr.pr_number
                    {
                        continue;
                    }
                    let key = (
                        deferred.repo_id.clone(),
                        deferred.pr_number,
                        deferred.external_event_id.clone(),
                    );
                    if seen_event_keys.insert(key) {
                        candidate_events.push((deferred.id, ev));
                    }
                }
            }
        }
    }

    let mut new_ledger_entries: Vec<ExternalEventLedgerEntry> = Vec::new();
    let mut approved_verified_by_pr_id: BTreeMap<String, bool> = BTreeMap::new();
    let mut external_merge_decision_by_pr_id: BTreeMap<String, ExternalMergeCheckDecision> =
        BTreeMap::new();
    let mut live_head_by_pr_id: BTreeMap<String, String> = BTreeMap::new();
    let mut live_base_by_pr_id: BTreeMap<String, String> = BTreeMap::new();
    let mut live_closed_pr_ids: BTreeSet<String> = BTreeSet::new();
    let mut updated_pr_ids: BTreeSet<String> = BTreeSet::new();
    let mut observed_new_count = 0usize;

    // 3. Validate each poll result strictly against an existing ChangeRepoPr row of THIS Change (P1 #8)!
    for (pr_row_id, resp) in poll_results {
        let Some(pr_row) = change_prs.iter_mut().find(|p| p.id == *pr_row_id) else {
            // Reject poll responses whose PR row ID does not belong to `change_id`!
            continue;
        };
        pr_row.cursor_json = resp.next_cursor_json.clone();
        pr_row.mergeable_state = resp.mergeable_state;
        if let Some(ref title) = resp.pr_title {
            pr_row.pr_title = Some(title.clone());
        }
        if let Some(ref checks) = resp.checks_summary {
            pr_row.checks_summary = Some(checks.clone());
        } else if resp.checks_green == Some(false) {
            // Explicitly unverifiable check rollup: clear any stale green summary so `/prs` never lies!
            pr_row.checks_summary = None;
        }
        pr_row.last_polled_at_ms = Some(now_ms);
        pr_row.last_poll_error = None;
        if let Some(ref base) = resp.live_base_branch {
            pr_row.base_branch = base.clone();
            live_base_by_pr_id.insert(pr_row.id.clone(), base.clone());
        }
        if let Some(ref head) = resp.live_head_sha {
            pr_row.remote_head_sha = Some(head.clone());
            live_head_by_pr_id.insert(pr_row.id.clone(), head.clone());
        }
        if let Some(st) = resp.live_state
            && pr_row.state != ChangePrState::Merged
            && st != ChangePrState::Merged
        {
            pr_row.state = st;
        }
        if resp.live_state == Some(ChangePrState::ClosedWithoutMerge) {
            live_closed_pr_ids.insert(pr_row.id.clone());
        }
        let repo_policy = repos_by_id
            .get(&pr_row.repo_id)
            .map(|r| r.approval_policy)
            .unwrap_or_default();
        // Strict verification for OPEN PR `approved_and_green` / automated merge (NEVER allows pending checks!):
        let open_pr_approved_green = if resp.review_status.is_none() && resp.checks_green.is_none()
        {
            resp.approved_and_green_for_head_and_base
        } else {
            let checks_ok = resp.checks_green.unwrap_or(false);
            let review_st = resp.review_status.unwrap_or(PrReviewStatus::Unknown);
            let review_ok = matches!(
                (repo_policy, review_st),
                (
                    RepoApprovalPolicy::AllowGreenWithoutReviewRule,
                    PrReviewStatus::Approved | PrReviewStatus::None,
                ) | (
                    RepoApprovalPolicy::RequireApproved,
                    PrReviewStatus::Approved
                )
            );
            checks_ok && review_ok
        };
        approved_verified_by_pr_id.insert(pr_row.id.clone(), open_pr_approved_green);
        // Hybrid classification strictly for ALREADY-MERGED external `PrMerged` events:
        let merge_decision = classify_external_merge_policy(repo_policy, resp);
        external_merge_decision_by_pr_id.insert(pr_row.id.clone(), merge_decision);
        pr_row.updated_at_ms = now_ms;
        updated_pr_ids.insert(pr_row.id.clone());

        let expected_repo_id = pr_row.repo_id.clone();
        let expected_pr_num = pr_row.pr_number;
        let pr_provider = providers_by_pr_id
            .get(&pr_row.id)
            .map(String::as_str)
            .unwrap_or(fallback_provider);

        for ev in &resp.events {
            // Verify strict event ownership: `(change_id, repo_id, pr_number)` MUST match!
            let ev_ch_id = event_change_id(ev);
            if ev_ch_id != change_id
                || ev.repo_id() != expected_repo_id
                || expected_pr_num != Some(ev.pr_number())
            {
                continue;
            }
            let key = (
                ev.repo_id().to_string(),
                ev.pr_number(),
                ev.external_event_id().to_string(),
            );
            if !seen_event_keys.insert(key) {
                continue;
            }
            let lid = format!("eel-{}", Uuid::new_v4().simple());
            let entry = ExternalEventLedgerEntry {
                id: lid.clone(),
                provider: pr_provider.to_string(),
                repo_id: ev.repo_id().to_string(),
                pr_number: ev.pr_number(),
                external_event_id: ev.external_event_id().to_string(),
                event_type: ev.transition_key().to_string(),
                head_sha: ev.head_sha().map(str::to_string),
                payload_json: serde_json::to_string(ev)?,
                observed_at_ms: now_ms,
                // Always insert unconsumed first; ONLY marked consumed inside atomic tx when transition fires!
                consumed_by_wait_id: None,
            };
            // Check read-only whether this exact `(provider, repo_id, pr_number, external_event_id)`
            // was ALREADY recorded in ANY prior poll or wait generation; actual INSERT happens strictly
            // inside `commit_external_wait_evaluation_atomic`!
            if !s.has_external_event(
                pr_provider,
                ev.repo_id(),
                ev.pr_number(),
                ev.external_event_id(),
            )? {
                observed_new_count += 1;
                new_ledger_entries.push(entry);
                candidate_events.push((lid, ev.clone()));
            }
        }
    }

    // 4. Human Agency Always Wins: persist PR cursors + unconsumed ledger observations, defer ALL transitions!
    if run.status == RunStatus::PausedForTakeover
        || s.list_changes(Some(run_id), None)?
            .iter()
            .any(|c| c.status == ChangeStatus::PausedForTakeover)
        || s.list_stage_attempts(Some(run_id))?
            .iter()
            .any(|a| a.status == StageAttemptStatus::PausedForTakeover)
    {
        let updated_prs: Vec<ChangeRepoPr> = change_prs
            .iter()
            .filter(|p| updated_pr_ids.contains(&p.id))
            .cloned()
            .collect();
        s.commit_external_wait_evaluation_atomic(
            run_id,
            wait_id,
            attempt_id,
            change_id,
            &updated_prs,
            &new_ledger_entries,
            &[],
            None,
            None,
            None,
            None,
            None,
            None,
            &[],
            None,
            now_ms,
        )?;
        return Ok(SensorEvaluationOutcome::DeferredForTakeover {
            observed_new_events: observed_new_count,
        });
    }

    // 5. Evaluate `PrMerged` events strictly under RFC-004 §5.2 structural merge invariants +
    //    Hybrid `RepoApprovalPolicy` handling for externally merged PRs whose CI checks are still
    //    `IN_PROGRESS` (`pending > 0 && failed == 0`).
    let mut non_final_merge_violation: Option<(String, Vec<String>)> = None;
    let mut consumed_ledger_ids: Vec<String> = Vec::new();
    let mut deferred_merged_pr_ids: BTreeSet<String> = BTreeSet::new();

    for (lid, ev) in &candidate_events {
        if let ExternalEvent::PrMerged {
            repo_id,
            merged_into_branch,
            merge_commit_sha,
            ..
        } = ev
            && let Some(pr_row) = change_prs.iter_mut().find(|p| p.repo_id == *repo_id)
        {
            if pr_row.state == ChangePrState::Merged {
                consumed_ledger_ids.push(lid.clone());
                continue;
            }
            let default_branch = repos_by_id
                .get(repo_id)
                .map(|r| r.default_branch.as_str())
                .unwrap_or("main");
            let parent_state = pr_row.parent_change_id.as_deref().and_then(|pid| {
                all_plan_prs
                    .iter()
                    .find(|p| {
                        p.plan_id == pr_row.plan_id && p.change_id == pid && p.repo_id == *repo_id
                    })
                    .map(|p| p.state)
            });
            // P1 #6 / P1 #8: Fail closed — require non-empty merge_commit_sha, matching LIVE base
            // branch AND matching event destination, real live head SHA, and valid structural state!
            let live_head = live_head_by_pr_id
                .get(&pr_row.id)
                .map(String::as_str)
                .unwrap_or("");
            let live_base = live_base_by_pr_id
                .get(&pr_row.id)
                .map(String::as_str)
                .unwrap_or("");
            let merge_decision = external_merge_decision_by_pr_id
                .get(&pr_row.id)
                .copied()
                .unwrap_or(ExternalMergeCheckDecision::Reject);
            let live_base_matches =
                live_base == default_branch && merged_into_branch == default_branch;
            let has_merge_commit = !merge_commit_sha.trim().is_empty();
            let mut candidate = pr_row.clone();
            if let Some(proof) = updates.get(&pr_row.id)
                && pr_row.expected_head_sha.as_ref() == Some(&proof.expected)
                && pr_row.repo_id == proof.repo_id
                && pr_row.pr_number == Some(proof.number)
                && proof.branch == default_branch
                && proof.live == live_head
                && proof.merged == *merge_commit_sha
            {
                candidate.expected_head_sha = Some(proof.live.clone());
            }
            let structural_ok = has_merge_commit
                && live_base_matches
                && candidate.is_final_external_merge(
                    parent_state,
                    default_branch,
                    merged_into_branch,
                    live_head,
                    true,
                );

            if structural_ok && merge_decision == ExternalMergeCheckDecision::DeferPendingChecks {
                // Under Strict (`RequireApproved`): review is APPROVED and 0 checks failed, but
                // CI checks are still IN_PROGRESS. Keep ExternalWait open & re-evaluate next poll!
                deferred_merged_pr_ids.insert(pr_row.id.clone());
                continue;
            }

            let approved_green = merge_decision == ExternalMergeCheckDecision::Accept;
            if !structural_ok || !approved_green {
                let mut esc_ids = vec![change_id.to_string()];
                // P1 #8 (RFC-004 §5.2): Escalate affected same-repo parent ONLY when the parent is
                // NOT already cleanly integrated (`parent_state != Some(Merged)`) — never demote an
                // already-merged parent Change because of a child-only approval/check failure!
                if let Some(ref pid) = pr_row.parent_change_id
                    && parent_state != Some(ChangePrState::Merged)
                {
                    esc_ids.push(pid.clone());
                }
                non_final_merge_violation = Some((
                    format!(
                        "PR #{} for repo `{}` merged into `{merged_into_branch}` (expected `{default_branch}`, parent_state={parent_state:?}, restack={:?}, live_head=`{live_head}`, approved_green={approved_green})",
                        pr_row.pr_number.unwrap_or(0),
                        pr_row.repo_slug,
                        pr_row.restack_state
                    ),
                    esc_ids,
                ));
            } else {
                pr_row.expected_head_sha = candidate.expected_head_sha;
                pr_row.state = ChangePrState::Merged;
                pr_row.merge_commit_sha = Some(merge_commit_sha.clone());
                pr_row.updated_at_ms = now_ms;
                updated_pr_ids.insert(pr_row.id.clone());
                consumed_ledger_ids.push(lid.clone());
            }
        }
    }

    if let Some((reason, esc_ids)) = non_final_merge_violation {
        let updated_prs: Vec<ChangeRepoPr> = change_prs
            .iter()
            .filter(|p| updated_pr_ids.contains(&p.id))
            .cloned()
            .collect();
        s.commit_external_wait_evaluation_atomic(
            run_id,
            wait_id,
            attempt_id,
            change_id,
            &updated_prs,
            &new_ledger_entries,
            &[],
            None,
            None,
            None,
            None,
            None,
            None,
            &esc_ids,
            Some(&reason),
            now_ms,
        )?;
        return Ok(SensorEvaluationOutcome::EscalatedIntervention { reason });
    }

    // 6. Deterministic precedence + COMPLETE `change.target_repos` coverage check (P1 #8 & P2 #3)!
    let mut actionable: Vec<(&str, &ExternalEvent)> = Vec::new();
    let mut review_comments: Vec<&ExternalEvent> = Vec::new();
    let mut conflicts = Vec::new();

    for (lid, ev) in &candidate_events {
        let pr_row = change_prs.iter().find(|p| p.repo_id == ev.repo_id());
        // Never emit review/check backtrack transitions for a PR whose external merge is already
        // landed on GitHub and merely awaiting pending CI completion under `RequireApproved`!
        if pr_row.is_some_and(|p| deferred_merged_pr_ids.contains(&p.id)) {
            continue;
        }
        match ev {
            ExternalEvent::PrClosedWithoutMerge { .. } => {
                if let Some(p) = pr_row
                    && p.state != ChangePrState::Merged
                {
                    actionable.push((lid.as_str(), ev));
                }
            }
            ExternalEvent::PrReviewComment { .. } | ExternalEvent::PrChangesRequested { .. } => {
                if let Some(p) = pr_row
                    && p.state != ChangePrState::Merged
                {
                    review_comments.push(ev);
                    actionable.push((lid.as_str(), ev));
                }
            }
            ExternalEvent::PrChecksFailed { head_sha, .. } => {
                if let Some(p) = pr_row
                    && p.state != ChangePrState::Merged
                    && p.expected_head_sha.as_deref() == Some(head_sha.as_str())
                {
                    actionable.push((lid.as_str(), ev));
                }
            }
            ExternalEvent::PrApprovedAndGreen {
                head_sha,
                base_branch,
                ..
            } => {
                if let Some(p) = pr_row
                    && p.expected_head_sha.as_deref() == Some(head_sha.as_str())
                {
                    let def_br = repos_by_id
                        .get(&p.repo_id)
                        .map(|r| r.default_branch.as_str())
                        .unwrap_or("main");
                    let parent_state = p.parent_change_id.as_deref().and_then(|pid| {
                        all_plan_prs
                            .iter()
                            .find(|pp| {
                                pp.plan_id == p.plan_id
                                    && pp.change_id == pid
                                    && pp.repo_id == p.repo_id
                            })
                            .map(|pp| pp.state)
                    });
                    if p.is_merge_eligible(parent_state, def_br, base_branch, head_sha, true) {
                        actionable.push((lid.as_str(), ev));
                    }
                }
            }
            ExternalEvent::PrMergeConflict {
                head_sha,
                base_branch,
                ..
            } => {
                if let Some(p) = pr_row
                    && !matches!(
                        p.state,
                        ChangePrState::Merged | ChangePrState::ClosedWithoutMerge
                    )
                    && !head_sha.is_empty()
                    && p.expected_head_sha.as_ref() == Some(head_sha)
                    && live_head_by_pr_id.get(&p.id) == Some(head_sha)
                    && live_base_by_pr_id.get(&p.id) == Some(base_branch)
                    && (p.parent_change_id.is_some()
                        || repos_by_id
                            .get(&p.repo_id)
                            .is_some_and(|r| r.default_branch == *base_branch))
                    && matches!(
                        p.mergeable_state,
                        None | Some(PrMergeableState::Conflicting)
                    )
                    && !poll_results.iter().any(|(id, poll)| {
                        id == &p.id && poll.live_state == Some(ChangePrState::Merged)
                    })
                {
                    conflicts.push((lid, p.id.clone()));
                }
            }
            ExternalEvent::PrMerged { .. } => {}
        }
    }

    // Required PR set MUST cover EVERY repository in `change.target_repos`!
    let total_repo_count = change.target_repos.len();
    let merged_repo_count = change
        .target_repos
        .iter()
        .filter(|rid| {
            change_prs
                .iter()
                .any(|p| p.repo_id == **rid && p.state == ChangePrState::Merged)
        })
        .count();
    let all_required_prs_present = change
        .target_repos
        .iter()
        .all(|rid| change_prs.iter().any(|p| p.repo_id == *rid));

    let transition_declared = |key: &str| -> bool {
        declared_transitions
            .map(|m| m.contains_key(key))
            .unwrap_or(true)
    };

    // Authoritative LIVE closure from current poll responses ONLY (never stale persisted state
    // when a subsequent plugin response omits `live_state: None`!).
    let any_live_closed_without_merge = !live_closed_pr_ids.is_empty();

    let selected_transition: Option<&'static str> = if actionable
        .iter()
        .any(|(_, e)| matches!(e, ExternalEvent::PrClosedWithoutMerge { .. }))
        || any_live_closed_without_merge
    {
        Some("closed_without_merge")
    } else if all_required_prs_present
        && total_repo_count > 0
        && merged_repo_count == total_repo_count
    {
        Some("merged_externally")
    } else if actionable
        .iter()
        .any(|(_, e)| matches!(e, ExternalEvent::PrChangesRequested { .. }))
    {
        Some("changes_requested")
    } else if actionable
        .iter()
        .any(|(_, e)| matches!(e, ExternalEvent::PrReviewComment { .. }))
    {
        Some("review_comment")
    } else if actionable
        .iter()
        .any(|(_, e)| matches!(e, ExternalEvent::PrChecksFailed { .. }))
        && transition_declared("ci_failed")
    {
        Some("ci_failed")
    } else if !conflicts.is_empty() {
        // Consume the observation with the durable restack checkpoint, NOT the wait.
        // Higher-priority review/CI work leaves it available for a fresh-head replay.
        let enabled = parse_and_validate_workflow_v2(&run.workflow_yaml)
            .is_ok_and(|wf| wf.delivery.rebase_on_main.auto_rebase_on_main_drift != "never");
        for (lid, id) in conflicts {
            if let Some(pr) = change_prs.iter_mut().find(|p| p.id == id) {
                pr.mergeable_state = Some(PrMergeableState::Conflicting);
                if enabled && pr.restack_state == RestackState::Idle {
                    pr.restack_state = RestackState::Pending;
                }
                consumed_ledger_ids.push(lid.clone());
            }
        }
        None
    } else if all_required_prs_present
        && transition_declared("approved_and_green")
        // Track 2C P1 #5 & Pass 2 P0 #1: Suppress ordinary `approved_and_green -> merge` whenever
        // EITHER opt-in `run.auto_merge_when_green` is enabled (coordinator owns ordered stack merge)
        // OR a durable `control/post_restack_verify` obligation is still pending for this Change!
        // Higher-priority events (`PrMerged`, `PrClosedWithoutMerge`, `PrChangesRequested`,
        // `PrReviewComment`, `PrChecksFailed`) STILL fire immediately above!
        && !run.auto_merge_when_green
        && !s.has_pending_post_restack_verify(run_id, change_id)?
    {
        // P1 #7: Require authoritative LIVE base + LIVE head + verified approval/green status AND a
        // matching fresh `PrApprovedAndGreen` event for every unmerged PR (never fall back to stored base)!
        let unmerged_prs: Vec<&ChangeRepoPr> = change_prs
            .iter()
            .filter(|p| p.state != ChangePrState::Merged)
            .collect();
        let all_unmerged_eligible = !unmerged_prs.is_empty()
            && unmerged_prs.iter().all(|p| {
                let def_br = repos_by_id
                    .get(&p.repo_id)
                    .map(|r| r.default_branch.as_str())
                    .unwrap_or("main");
                let parent_state = p.parent_change_id.as_deref().and_then(|pid| {
                    all_plan_prs
                        .iter()
                        .find(|pp| {
                            pp.plan_id == p.plan_id
                                && pp.change_id == pid
                                && pp.repo_id == p.repo_id
                        })
                        .map(|pp| pp.state)
                });
                let Some(live_head) = live_head_by_pr_id.get(&p.id).map(String::as_str) else {
                    return false;
                };
                let Some(live_base) = live_base_by_pr_id.get(&p.id).map(String::as_str) else {
                    return false;
                };
                let verified = approved_verified_by_pr_id
                    .get(&p.id)
                    .copied()
                    .unwrap_or(false);
                let has_matching_event = actionable.iter().any(|(_, e)| {
                    matches!(
                        e,
                        ExternalEvent::PrApprovedAndGreen {
                            repo_id,
                            head_sha,
                            base_branch,
                            ..
                        } if *repo_id == p.repo_id && head_sha == live_head && base_branch == def_br
                    )
                });
                has_matching_event
                    && p.is_merge_eligible(parent_state, def_br, live_base, live_head, verified)
            });
        if all_unmerged_eligible {
            Some("approved_and_green")
        } else {
            None
        }
    } else {
        None
    };

    let updated_prs: Vec<ChangeRepoPr> = change_prs
        .iter()
        .filter(|p| updated_pr_ids.contains(&p.id))
        .cloned()
        .collect();

    let Some(transition_key) = selected_transition else {
        s.commit_external_wait_evaluation_atomic(
            run_id,
            wait_id,
            attempt_id,
            change_id,
            &updated_prs,
            &new_ledger_entries,
            &consumed_ledger_ids,
            None,
            None,
            None,
            None,
            None,
            None,
            &[],
            None,
            now_ms,
        )?;
        return Ok(SensorEvaluationOutcome::StillWaiting {
            observed_new_events: observed_new_count,
            merged_repo_count,
            total_repo_count,
        });
    };

    for (lid, _) in &actionable {
        consumed_ledger_ids.push((*lid).to_string());
    }

    let coalesced_comments = review_comments.len();
    let review_tm = if coalesced_comments > 0 {
        let json_body = serde_json::to_string_pretty(&review_comments)?;
        let sha = sha256_hex(json_body.as_bytes());
        Some(TaskMemoryEntry {
            id: format!("tm-{}", Uuid::new_v4().simple()),
            run_id: run_id.to_string(),
            change_id: Some(change_id.to_string()),
            scope_kind: TaskMemoryScopeKind::Change,
            mem_key: "review_comments".into(),
            revision: 1,
            content: json_body,
            content_sha256: sha,
            updated_at_ms: now_ms,
        })
    } else {
        None
    };

    commit_wait_transition(
        s,
        run,
        attempt,
        change_id,
        wait_id,
        transition_key,
        target_node_id,
        now_ms,
        WaitObservations {
            updated_prs,
            new_ledger_entries,
            consumed_ledger_ids,
            review_tm,
            coalesced_comments,
            actionable,
            change_prs,
        },
    )
}

#[derive(Default)]
struct WaitObservations<'a> {
    updated_prs: Vec<ChangeRepoPr>,
    new_ledger_entries: Vec<ExternalEventLedgerEntry>,
    consumed_ledger_ids: Vec<String>,
    review_tm: Option<TaskMemoryEntry>,
    coalesced_comments: usize,
    actionable: Vec<(&'a str, &'a ExternalEvent)>,
    change_prs: Vec<ChangeRepoPr>,
}

/// Apply a declared operator override without fabricating provider events or review replies.
pub fn override_external_wait(
    store: &Mutex<FactoryStore>,
    run_id: &str,
    wait_id: &str,
    key: &str,
    now_ms: i64,
) -> EngineResult<()> {
    let s = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;
    let run = s
        .list_runs()?
        .into_iter()
        .find(|r| r.id == run_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "run",
            id: run_id.into(),
        })?;
    let wait = s
        .list_external_waits(Some(run_id), true)?
        .into_iter()
        .find(|w| w.id == wait_id && w.consumed_at_ms.is_none())
        .ok_or_else(|| EngineError::NotFound {
            entity: "external_wait",
            id: wait_id.into(),
        })?;
    let attempt = s
        .list_stage_attempts(Some(run_id))?
        .into_iter()
        .find(|a| {
            a.id == wait.attempt_id
                && a.stage_kind == StageKind::Wait
                && a.status == StageAttemptStatus::WaitingForExternal
        })
        .ok_or_else(|| EngineError::InvalidState("not an active wait stage".into()))?;
    let change_id = attempt
        .change_id
        .clone()
        .ok_or_else(|| EngineError::InvalidState("expected a Change wait".into()))?;
    let wf = parse_and_validate_workflow_v2(&run.workflow_yaml)?;
    let stage = find_stage_v2(&wf, &attempt.stage_id, true)?;
    if stage.kind != StageKind::Wait || !stage.transitions.contains_key(key) {
        return Err(EngineError::InvalidState(format!(
            "undeclared wait transition `{key}`"
        )));
    }
    let plan = s
        .get_active_plan(run_id)?
        .ok_or_else(|| EngineError::InvalidState("no active plan".into()))?;
    if !s.is_run_advanceable(run_id)?
        || !s.is_attempt_current_and_unconsumed(run_id, &attempt.id)?
        || !s
            .list_changes(Some(run_id), Some(&plan.id))?
            .iter()
            .any(|c| {
                c.id == change_id
                    && !matches!(
                        c.status,
                        ChangeStatus::Merged | ChangeStatus::Cancelled | ChangeStatus::Superseded
                    )
            })
    {
        return Err(EngineError::InvalidState("stale or inactive wait".into()));
    }
    let node = run.node_id.clone();
    commit_wait_transition(
        s,
        run,
        attempt,
        &change_id,
        wait_id,
        key,
        &node,
        now_ms,
        WaitObservations::default(),
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn commit_wait_transition(
    s: std::sync::MutexGuard<'_, FactoryStore>,
    run: Run,
    attempt: StageAttempt,
    change_id: &str,
    wait_id: &str,
    transition_key: &str,
    target_node_id: &NodeId,
    now_ms: i64,
    observations: WaitObservations<'_>,
) -> EngineResult<SensorEvaluationOutcome> {
    let run_id = run.id.as_str();
    let attempt_id = attempt.id.as_str();
    let active_plan = s.get_active_plan(run_id)?;
    let WaitObservations {
        updated_prs,
        new_ledger_entries,
        consumed_ledger_ids,
        review_tm,
        coalesced_comments,
        actionable,
        change_prs,
    } = observations;
    // P0 #3: Resolve the Workflow v2 target and build the durable successor (Harness / Human / Wait
    // OR outer `all_merged` stage like `doc`!) AND durable control-action intent so NOTHING is ever
    // lost if the daemon crashes right after consuming the external wait!
    let mut successor_attempt: Option<StageAttempt> = None;
    let mut successor_gate: Option<GateRecord> = None;
    let mut successor_wait: Option<ExternalWait> = None;
    let mut pending_control_entry: Option<TaskMemoryEntry> = None;
    let mut extra_escalate: Vec<String> = Vec::new();
    let mut transition_escalation_reason: Option<String> = None;

    let mk_control = |payload: serde_json::Value| -> TaskMemoryEntry {
        let content = payload.to_string();
        TaskMemoryEntry {
            id: format!("tm-{}", Uuid::new_v4().simple()),
            run_id: run_id.to_string(),
            change_id: None,
            scope_kind: TaskMemoryScopeKind::Initiative,
            mem_key: format!("control/pending_action/{change_id}"),
            revision: 1,
            content_sha256: sha256_hex(content.as_bytes()),
            content,
            updated_at_ms: now_ms,
        }
    };

    if !is_legacy_v1_yaml(&run.workflow_yaml)
        && let Ok(wf) = parse_and_validate_workflow_v2(&run.workflow_yaml)
    {
        let prior_attempts = s.list_stage_attempts(Some(run_id))?;
        if let Ok(target) = resolve_transition_target_from_key(
            &wf,
            &prior_attempts,
            &attempt.stage_id,
            Some(change_id),
            Some(transition_key),
            Some(StageVerdict::Pass),
            attempt.transition_reason.as_deref(),
        ) {
            match target {
                V2TransitionTarget::Stage(next_stage_id) => {
                    if let Ok(next_stage) = find_stage_v2(&wf, &next_stage_id, true) {
                        match next_stage.kind {
                            StageKind::Harness => {
                                let next_no = prior_attempts
                                    .iter()
                                    .filter(|a| {
                                        a.stage_id == next_stage.id
                                            && a.change_id.as_deref() == Some(change_id)
                                    })
                                    .map(|a| a.attempt_no)
                                    .max()
                                    .unwrap_or(0)
                                    .saturating_add(1);
                                successor_attempt = Some(StageAttempt {
                                    id: format!("att-{}", Uuid::new_v4().simple()),
                                    run_id: run_id.to_string(),
                                    change_id: Some(change_id.to_string()),
                                    stage_id: next_stage.id.clone(),
                                    stage_kind: StageKind::Harness,
                                    board_column: next_stage.board_column,
                                    stage_label: next_stage
                                        .label
                                        .clone()
                                        .or_else(|| Some(next_stage.id.clone())),
                                    attempt_no: next_no,
                                    parent_attempt_id: Some(attempt_id.to_string()),
                                    transition_reason: Some(format!("sensor:{transition_key}")),
                                    node_id: Some(target_node_id.clone()),
                                    harness_id: None,
                                    persona_id: next_stage.persona.clone(),
                                    mux_handle: None,
                                    last_event_offset: 0,
                                    status: StageAttemptStatus::Queued,
                                    verdict: None,
                                    outcome_transition: None,
                                    intervention_reason: None,
                                    started_at_ms: now_ms,
                                    ended_at_ms: None,
                                });
                            }
                            StageKind::Human => {
                                let mut art_ids =
                                    crate::orchestrator::resolve_declared_review_artifact_ids(
                                        &s,
                                        run_id,
                                        Some(change_id),
                                        Some(attempt_id),
                                        &next_stage.review_artifacts,
                                        &[],
                                    )?;
                                crate::orchestrator::attach_existing_concurrency_artifact_if_needed(
                                    &s,
                                    run_id,
                                    &wf,
                                    next_stage,
                                    true,
                                    &mut art_ids,
                                )?;
                                let (att, gate) = build_human_stage_and_gate(
                                    &prior_attempts,
                                    run_id,
                                    Some(change_id),
                                    next_stage,
                                    Some(attempt_id),
                                    Some(&format!("sensor:{transition_key}")),
                                    art_ids,
                                    stage_requires_concurrency_review(&wf, next_stage, true),
                                    now_ms,
                                );
                                successor_attempt = Some(att);
                                successor_gate = Some(gate);
                            }
                            StageKind::Wait => {
                                if let Ok((att, nw)) = build_wait_stage_and_external_wait(
                                    &prior_attempts,
                                    run_id,
                                    Some(change_id),
                                    next_stage,
                                    Some(attempt_id),
                                    Some(&format!("sensor:{transition_key}")),
                                    now_ms,
                                ) {
                                    successor_attempt = Some(att);
                                    successor_wait = Some(nw);
                                }
                            }
                            StageKind::ChangeLoop => {}
                        }
                    }
                }
                V2TransitionTarget::NeedsIntervention { reason, .. } => {
                    extra_escalate.push(change_id.to_string());
                    transition_escalation_reason = Some(format!(
                        "External wait `{}` escalated via `{transition_key}`: {reason}",
                        attempt.stage_id
                    ));
                }
                V2TransitionTarget::ChangeDone => {
                    if transition_key == "merged_externally" {
                        // Check whether ALL active-Plan Changes are now Merged (including this one)!
                        let plan_changes = match active_plan {
                            Some(ref ap) => s.list_changes(Some(run_id), Some(&ap.id))?,
                            None => Vec::new(),
                        };
                        let all_now_merged = !plan_changes.is_empty()
                            && plan_changes.iter().all(|c| {
                                c.id == change_id
                                    || matches!(
                                        c.status,
                                        ChangeStatus::Merged
                                            | ChangeStatus::Superseded
                                            | ChangeStatus::Cancelled
                                    )
                            });
                        if all_now_merged {
                            let loop_target = wf
                                .stages
                                .iter()
                                .find(|st| st.kind == StageKind::ChangeLoop)
                                .and_then(|st| st.transitions.get("all_merged"))
                                .map(String::as_str)
                                .unwrap_or("$completed");
                            if loop_target == "$completed" {
                                pending_control_entry = Some(mk_control(serde_json::json!({
                                    "kind": "complete_after_merge",
                                    "change_id": change_id
                                })));
                            } else if let Ok(outer_stage) = find_stage_v2(&wf, loop_target, false) {
                                // Atomically persist the outer `all_merged` successor (e.g. `doc`)
                                // inside the EXACT SAME transaction!
                                match outer_stage.kind {
                                    StageKind::Harness => {
                                        let next_no = prior_attempts
                                            .iter()
                                            .filter(|a| {
                                                a.stage_id == outer_stage.id
                                                    && a.change_id.is_none()
                                            })
                                            .map(|a| a.attempt_no)
                                            .max()
                                            .unwrap_or(0)
                                            .saturating_add(1);
                                        successor_attempt = Some(StageAttempt {
                                            id: format!("att-{}", Uuid::new_v4().simple()),
                                            run_id: run_id.to_string(),
                                            change_id: None,
                                            stage_id: outer_stage.id.clone(),
                                            stage_kind: StageKind::Harness,
                                            board_column: outer_stage.board_column,
                                            stage_label: outer_stage
                                                .label
                                                .clone()
                                                .or_else(|| Some(outer_stage.id.clone())),
                                            attempt_no: next_no,
                                            parent_attempt_id: Some(attempt_id.to_string()),
                                            transition_reason: Some("all_changes_merged".into()),
                                            node_id: Some(target_node_id.clone()),
                                            harness_id: None,
                                            persona_id: outer_stage.persona.clone(),
                                            mux_handle: None,
                                            last_event_offset: 0,
                                            status: StageAttemptStatus::Queued,
                                            verdict: None,
                                            outcome_transition: None,
                                            intervention_reason: None,
                                            started_at_ms: now_ms,
                                            ended_at_ms: None,
                                        });
                                    }
                                    StageKind::Human => {
                                        let mut art_ids =
                                            crate::orchestrator::resolve_declared_review_artifact_ids(
                                                &s,
                                                run_id,
                                                None,
                                                Some(attempt_id),
                                                &outer_stage.review_artifacts,
                                                &[],
                                            )?;
                                        crate::orchestrator::attach_existing_concurrency_artifact_if_needed(
                                            &s,
                                            run_id,
                                            &wf,
                                            outer_stage,
                                            false,
                                            &mut art_ids,
                                        )?;
                                        let (att, gate) = build_human_stage_and_gate(
                                            &prior_attempts,
                                            run_id,
                                            None,
                                            outer_stage,
                                            Some(attempt_id),
                                            Some("all_changes_merged"),
                                            art_ids,
                                            stage_requires_concurrency_review(
                                                &wf,
                                                outer_stage,
                                                false,
                                            ),
                                            now_ms,
                                        );
                                        successor_attempt = Some(att);
                                        successor_gate = Some(gate);
                                    }
                                    StageKind::Wait | StageKind::ChangeLoop => {}
                                }
                            }
                        } else {
                            pending_control_entry = Some(mk_control(serde_json::json!({
                                "kind": "post_merge",
                                "change_id": change_id
                            })));
                        }
                    } else if transition_key == "approved_and_green" {
                        pending_control_entry = Some(mk_control(serde_json::json!({
                            "kind": "execute_merge",
                            "change_id": change_id
                        })));
                    }
                }
                V2TransitionTarget::Completed => {
                    pending_control_entry = Some(mk_control(serde_json::json!({
                        "kind": "complete_after_merge",
                        "change_id": change_id
                    })));
                }
                V2TransitionTarget::Cancelled => {
                    pending_control_entry = Some(mk_control(serde_json::json!({
                        "kind": "cancel_run",
                        "change_id": change_id
                    })));
                }
                V2TransitionTarget::Replan => {
                    pending_control_entry = Some(mk_control(serde_json::json!({
                        "kind": "replan",
                        "change_id": change_id
                    })));
                }
            }
        }
    }

    let extra_escalate_reason = if !extra_escalate.is_empty() {
        transition_escalation_reason.or_else(|| {
            Some(format!(
                "External wait `{}` escalated via transition `{transition_key}`",
                attempt.stage_id
            ))
        })
    } else {
        None
    };

    // Phase D2 #11: Derive exact deduplicated PR feedback auto-reply targets & durable pending
    // push-reply obligations STRICTLY when an actual remediation Harness successor is scheduled
    // (never when retry cap exhaustion or policy routes to `NeedsIntervention`/escalation!).
    let mut feedback_targets: Vec<FeedbackAckTarget> = Vec::new();
    let mut pending_feedback_reply_entries: Vec<TaskMemoryEntry> = Vec::new();
    let remediation_scheduled = extra_escalate.is_empty()
        && successor_attempt
            .as_ref()
            .is_some_and(|a| a.stage_kind == StageKind::Harness);
    if remediation_scheduled && matches!(transition_key, "review_comment" | "changes_requested") {
        let pr_auto_reply = s
            .list_requirements()
            .ok()
            .and_then(|reqs| {
                let req = reqs.into_iter().find(|rq| rq.id == run.requirement_id)?;
                s.list_projects()
                    .ok()?
                    .into_iter()
                    .find(|p| p.id == req.project_id)
                    .map(|p| p.pr_auto_reply)
            })
            .unwrap_or(true);
        if pr_auto_reply {
            let mut by_repo_pr: BTreeMap<(String, u32), (Vec<String>, Option<String>)> =
                BTreeMap::new();
            for (_, ev) in &actionable {
                match ev {
                    ExternalEvent::PrReviewComment {
                        repo_id,
                        pr_number,
                        head_sha,
                        author,
                        ..
                    }
                    | ExternalEvent::PrChangesRequested {
                        repo_id,
                        pr_number,
                        head_sha,
                        author,
                        ..
                    } => {
                        let clean_author = author.trim();
                        if clean_author.is_empty() {
                            continue;
                        }
                        let fallback_sha = updated_prs
                            .iter()
                            .chain(change_prs.iter())
                            .find(|p| p.repo_id == *repo_id && p.pr_number == Some(*pr_number))
                            .and_then(|p| {
                                p.remote_head_sha
                                    .as_deref()
                                    .or(p.expected_head_sha.as_deref())
                            })
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned);
                        let clean_sha = head_sha.trim();
                        let resolved_sha = if !clean_sha.is_empty() {
                            Some(clean_sha.to_string())
                        } else {
                            fallback_sha
                        };
                        let entry = by_repo_pr
                            .entry((repo_id.clone(), *pr_number))
                            .or_insert_with(|| (Vec::new(), resolved_sha.clone()));
                        if entry.1.is_none() && resolved_sha.is_some() {
                            entry.1 = resolved_sha;
                        }
                        if !entry.0.iter().any(|a| a == clean_author) {
                            entry.0.push(clean_author.to_string());
                        }
                    }
                    _ => {}
                }
            }
            for ((repo_id, pr_number), (authors, trigger_head_sha)) in by_repo_pr {
                if let Some(ref tsha) = trigger_head_sha {
                    let payload = serde_json::json!({
                        "pr_number": pr_number,
                        "repo_id": repo_id,
                        "trigger_head_sha": tsha,
                        "authors": authors,
                        "transition_key": transition_key,
                    })
                    .to_string();
                    pending_feedback_reply_entries.push(TaskMemoryEntry {
                        id: format!("tm-prrep-{}", Uuid::new_v4().simple()),
                        run_id: run_id.to_string(),
                        change_id: Some(change_id.to_string()),
                        scope_kind: TaskMemoryScopeKind::Change,
                        mem_key: format!("control/pending_pr_feedback_reply/{repo_id}"),
                        revision: 1,
                        content_sha256: sha256_hex(payload.as_bytes()),
                        content: payload,
                        updated_at_ms: now_ms,
                    });
                }
                feedback_targets.push(FeedbackAckTarget {
                    repo_id,
                    pr_number,
                    authors,
                });
            }
        }
    }

    // Single atomic `BEGIN IMMEDIATE` compare-and-consume + durable successor/control/reply commit!
    s.commit_external_wait_evaluation_with_extras_atomic(
        run_id,
        wait_id,
        attempt_id,
        change_id,
        &updated_prs,
        &new_ledger_entries,
        &consumed_ledger_ids,
        review_tm.as_ref(),
        pending_control_entry.as_ref(),
        &pending_feedback_reply_entries,
        Some(transition_key),
        successor_attempt.as_ref(),
        successor_gate.as_ref(),
        successor_wait.as_ref(),
        &extra_escalate,
        extra_escalate_reason.as_deref(),
        now_ms,
    )?;

    Ok(SensorEvaluationOutcome::TransitionTriggered {
        transition_key: transition_key.to_string(),
        coalesced_comments,
        feedback_targets,
    })
}

fn event_change_id(ev: &ExternalEvent) -> &str {
    match ev {
        ExternalEvent::PrReviewComment { change_id, .. }
        | ExternalEvent::PrChangesRequested { change_id, .. }
        | ExternalEvent::PrChecksFailed { change_id, .. }
        | ExternalEvent::PrMergeConflict { change_id, .. }
        | ExternalEvent::PrApprovedAndGreen { change_id, .. }
        | ExternalEvent::PrMerged { change_id, .. }
        | ExternalEvent::PrClosedWithoutMerge { change_id, .. } => change_id,
    }
}
