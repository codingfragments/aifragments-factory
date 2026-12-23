use std::collections::{BTreeMap, BTreeSet};

use factory_domain::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DagLineTone {
    Header,
    Muted,
    Normal,
    Success,
    Warning,
    Error,
    Accent,
    Stacked,
    Backtrack,
    Wait,
    Takeover,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagLine {
    pub text: String,
    pub tone: DagLineTone,
}

impl DagLine {
    fn new(tone: DagLineTone, text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tone,
        }
    }
}

/// Derive the canonical 7-column semantic board column for a Run (matching `web/src/lib/board.ts`).
pub fn resolve_run_semantic_column(
    snapshot: &FactorySnapshot,
    run: &Run,
) -> (SemanticBoardColumn, String, StageKind) {
    if run.status == RunStatus::Completed {
        let label = latest_attempt_for_run(snapshot, &run.id)
            .and_then(|a| a.stage_label.clone())
            .unwrap_or_else(|| run.current_stage.clone());
        let kind = latest_attempt_for_run(snapshot, &run.id)
            .map(|a| a.stage_kind)
            .unwrap_or(StageKind::Harness);
        return (SemanticBoardColumn::Done, label, kind);
    }

    if let Some(att) = latest_attempt_for_run(snapshot, &run.id) {
        let label = att
            .stage_label
            .clone()
            .unwrap_or_else(|| att.stage_id.clone());
        return (att.board_column, label, att.stage_kind);
    }

    (
        SemanticBoardColumn::from_legacy_stage_id(&run.current_stage),
        run.current_stage.clone(),
        StageKind::Harness,
    )
}

/// Return the latest `StageAttempt` for a run ordered chronologically (matching store order).
pub fn latest_attempt_for_run<'a>(
    snapshot: &'a FactorySnapshot,
    run_id: &str,
) -> Option<&'a StageAttempt> {
    snapshot
        .stage_attempts
        .iter()
        .filter(|a| a.run_id == run_id)
        .max_by_key(|a| (a.started_at_ms, a.attempt_no))
}

/// Find the best attempt on a Run to target for one-key Rex focus switching (`x`).
/// Prefers the latest active/waiting/takeover attempt that carries a `mux_handle`,
/// falling back to the most recent attempt with a `mux_handle`.
pub fn focusable_attempt_for_run<'a>(
    snapshot: &'a FactorySnapshot,
    run_id: &str,
) -> Option<&'a StageAttempt> {
    let mut with_mux: Vec<&StageAttempt> = snapshot
        .stage_attempts
        .iter()
        .filter(|a| a.run_id == run_id && a.mux_handle.is_some())
        .collect();
    with_mux.sort_by_key(|a| (a.started_at_ms, a.attempt_no));

    with_mux
        .iter()
        .rev()
        .copied()
        .find(|a| {
            matches!(
                a.status,
                StageAttemptStatus::PausedForTakeover
                    | StageAttemptStatus::WaitingForHuman
                    | StageAttemptStatus::Running
            )
        })
        .or_else(|| with_mux.last().copied())
}

/// Count whether a run needs operator attention (pending gates, takeover, intervention, or conflict).
pub fn run_needs_attention(snapshot: &FactorySnapshot, run: &Run) -> bool {
    if matches!(
        run.status,
        RunStatus::WaitingForHuman
            | RunStatus::PausedForTakeover
            | RunStatus::NeedsIntervention
            | RunStatus::Failed
    ) {
        return true;
    }
    if snapshot
        .gates
        .iter()
        .any(|g| g.run_id == run.id && g.status == GateStatus::Pending)
    {
        return true;
    }
    snapshot.change_repo_prs.iter().any(|pr| {
        pr.run_id == run.id
            && (pr.restack_state == RestackState::Conflict
                || matches!(
                    pr.state,
                    ChangePrState::ChecksFailed
                        | ChangePrState::ChangesRequested
                        | ChangePrState::ClosedWithoutMerge
                ))
    }) || snapshot.changes.iter().any(|c| {
        c.run_id == run.id
            && matches!(
                c.status,
                ChangeStatus::WaitingForHuman
                    | ChangeStatus::PausedForTakeover
                    | ChangeStatus::NeedsIntervention
            )
    })
}

/// Active Plan summary `(plan_version, merged_changes, total_changes)` if the Run has Plans.
pub fn active_plan_progress(
    snapshot: &FactorySnapshot,
    run_id: &str,
) -> Option<(u32, usize, usize)> {
    let mut plans: Vec<&Plan> = snapshot
        .plans
        .iter()
        .filter(|p| p.run_id == run_id)
        .collect();
    if plans.is_empty() {
        return None;
    }
    plans.sort_by_key(|p| p.version);
    let active = plans
        .iter()
        .rev()
        .copied()
        .find(|p| p.status == PlanStatus::Active)
        .or_else(|| plans.last().copied())?;
    let changes: Vec<&Change> = snapshot
        .changes
        .iter()
        .filter(|c| c.run_id == run_id && c.plan_id == active.id)
        .collect();
    let merged = changes
        .iter()
        .filter(|c| c.status == ChangeStatus::Merged)
        .count();
    Some((active.version, merged, changes.len()))
}

fn attempt_tone(att: &StageAttempt) -> DagLineTone {
    match att.status {
        StageAttemptStatus::Succeeded => DagLineTone::Success,
        StageAttemptStatus::WaitingForHuman => DagLineTone::Warning,
        StageAttemptStatus::WaitingForExternal => DagLineTone::Wait,
        StageAttemptStatus::PausedForTakeover => DagLineTone::Takeover,
        StageAttemptStatus::NeedsIntervention | StageAttemptStatus::Failed => DagLineTone::Error,
        StageAttemptStatus::Running | StageAttemptStatus::Queued => match att.stage_kind {
            StageKind::Wait => DagLineTone::Wait,
            StageKind::Human => DagLineTone::Warning,
            _ => DagLineTone::Accent,
        },
        StageAttemptStatus::Aborted => DagLineTone::Muted,
    }
}

fn is_backtrack_or_conflict(att: &StageAttempt) -> bool {
    att.attempt_no > 1
        || att.stage_id == "conflict_resolve"
        || att.transition_reason.as_deref().is_some_and(|r| {
            let lower = r.to_lowercase();
            lower.contains("backtrack")
                || lower.contains("conflict")
                || lower.contains("retry")
                || lower.contains("revise")
                || lower.contains("changes_requested")
        })
}

fn kind_tag(kind: StageKind) -> &'static str {
    match kind {
        StageKind::Harness => "HARNESS",
        StageKind::Human => "HUMAN",
        StageKind::Wait => "WAIT",
        StageKind::ChangeLoop => "LOOP",
    }
}

fn status_short(status: StageAttemptStatus) -> &'static str {
    match status {
        StageAttemptStatus::Queued => "queued",
        StageAttemptStatus::Running => "running",
        StageAttemptStatus::WaitingForHuman => "waiting_human",
        StageAttemptStatus::WaitingForExternal => "waiting_external",
        StageAttemptStatus::PausedForTakeover => "TAKEOVER",
        StageAttemptStatus::NeedsIntervention => "NEEDS_INTERVENTION",
        StageAttemptStatus::Succeeded => "succeeded",
        StageAttemptStatus::Failed => "failed",
        StageAttemptStatus::Aborted => "aborted",
    }
}

fn change_status_short(status: ChangeStatus) -> &'static str {
    match status {
        ChangeStatus::Queued => "queued",
        ChangeStatus::Running => "running",
        ChangeStatus::WaitingForHuman => "waiting_human",
        ChangeStatus::WaitingForExternal => "waiting_external",
        ChangeStatus::PausedForTakeover => "TAKEOVER",
        ChangeStatus::NeedsIntervention => "NEEDS_INTERVENTION",
        ChangeStatus::Merged => "merged",
        ChangeStatus::Superseded => "superseded",
        ChangeStatus::Cancelled => "cancelled",
    }
}

fn plan_status_short(status: PlanStatus) -> &'static str {
    match status {
        PlanStatus::Draft => "DRAFT",
        PlanStatus::Active => "ACTIVE",
        PlanStatus::Superseded => "SUPERSEDED",
        PlanStatus::Completed => "COMPLETED",
    }
}

fn format_attempt_line(prefix: &str, att: &StageAttempt) -> DagLine {
    let label = att.stage_label.as_deref().unwrap_or(&att.stage_id);
    let actor = att
        .persona_id
        .as_deref()
        .map(|p| format!(" @{p}"))
        .unwrap_or_default();
    let verdict = att
        .verdict
        .map(|v| format!(" [{v:?}]").to_lowercase())
        .unwrap_or_default();
    let backtrack = if is_backtrack_or_conflict(att) {
        let reason = att.transition_reason.as_deref().unwrap_or("retry");
        format!("  ↩ {reason}")
    } else {
        String::new()
    };
    let tone = if is_backtrack_or_conflict(att) && att.status != StageAttemptStatus::Succeeded {
        DagLineTone::Backtrack
    } else {
        attempt_tone(att)
    };
    DagLine::new(
        tone,
        format!(
            "{prefix}[{}] {} ({} #{}) · {}{}{}{}",
            kind_tag(att.stage_kind),
            label,
            att.stage_id,
            att.attempt_no,
            status_short(att.status),
            actor,
            verdict,
            backtrack,
        ),
    )
}

/// Split outer attempts (`change_id == None`) into pre-Plan stages and post-Plan closing stages.
///
/// Primary rule (P1-8): an outer attempt is a closing stage if its `transition_reason` is
/// `"all_changes_merged"` or `"all_merged"`, OR if it descends via `parent_attempt_id` from
/// a closing stage attempt (handles arbitrary custom closing stage names, fast runs, and replans).
///
/// Documented legacy fallback: when no outer attempt records `all_changes_merged`/`all_merged`
/// AND all changes in the active Plan are already `Merged`, any outer attempt whose
/// `started_at_ms` is strictly after the latest Change attempt timestamp is attributed as closing.
fn split_outer_attempts_by_lineage<'a>(
    outer_attempts: Vec<&'a StageAttempt>,
    snapshot: &FactorySnapshot,
    run_id: &str,
    all_plans: &[&Plan],
) -> (Vec<&'a StageAttempt>, Vec<&'a StageAttempt>) {
    if all_plans.is_empty() {
        return (outer_attempts, Vec::new());
    }

    let mut closing_ids: BTreeSet<&str> = BTreeSet::new();
    for att in &outer_attempts {
        if att
            .transition_reason
            .as_deref()
            .is_some_and(|r| r == "all_changes_merged" || r == "all_merged")
        {
            closing_ids.insert(att.id.as_str());
        }
    }

    // Propagate closing classification to outer descendants (e.g. closing stage retries or follow-on closing gates)
    if !closing_ids.is_empty() {
        let mut changed = true;
        while changed {
            changed = false;
            for att in &outer_attempts {
                if !closing_ids.contains(att.id.as_str())
                    && att
                        .parent_attempt_id
                        .as_deref()
                        .is_some_and(|pid| closing_ids.contains(pid))
                {
                    closing_ids.insert(att.id.as_str());
                    changed = true;
                }
            }
        }
    } else {
        // Legacy fallback strictly when active plan's changes are all merged
        if let Some(active_plan) = all_plans
            .iter()
            .rev()
            .copied()
            .find(|p| matches!(p.status, PlanStatus::Active | PlanStatus::Completed))
        {
            let plan_changes: Vec<&Change> = snapshot
                .changes
                .iter()
                .filter(|c| c.run_id == run_id && c.plan_id == active_plan.id)
                .collect();
            let all_merged = !plan_changes.is_empty()
                && plan_changes
                    .iter()
                    .all(|c| c.status == ChangeStatus::Merged);
            if all_merged {
                let latest_change_ts = snapshot
                    .stage_attempts
                    .iter()
                    .filter(|a| a.run_id == run_id && a.change_id.is_some())
                    .map(|a| a.ended_at_ms.unwrap_or(a.started_at_ms))
                    .max()
                    .unwrap_or(active_plan.created_at_ms);
                for att in &outer_attempts {
                    if att.started_at_ms > latest_change_ts {
                        closing_ids.insert(att.id.as_str());
                    }
                }
            }
        }
    }

    let mut pre = Vec::new();
    let mut post = Vec::new();
    for att in outer_attempts {
        if closing_ids.contains(att.id.as_str()) {
            post.push(att);
        } else {
            pre.push(att);
        }
    }
    (pre, post)
}

/// Build the ASCII branching Task-History DAG for a Run (`Run -> Outer Stages -> Plans -> Changes -> StageAttempts`).
/// Separates logical `depends_on` edges from actual same-repo Git stacked PR lineage (`change_repo_prs.parent_change_id`).
pub fn build_ascii_dag_lines(
    snapshot: &FactorySnapshot,
    run_id: &str,
    show_superseded_plans: bool,
) -> Vec<DagLine> {
    let Some(run) = snapshot.runs.iter().find(|r| r.id == run_id) else {
        return vec![DagLine::new(
            DagLineTone::Muted,
            format!("Run `{run_id}` not found."),
        )];
    };

    let req = snapshot
        .requirements
        .iter()
        .find(|r| r.id == run.requirement_id);
    let (col, stage_label, _) = resolve_run_semantic_column(snapshot, run);
    let title = req.map(|r| r.title.as_str()).unwrap_or(&run.id);

    let mut lines = Vec::new();
    lines.push(DagLine::new(DagLineTone::Header, format!("RUN  {title}")));
    lines.push(DagLine::new(
        DagLineTone::Muted,
        format!(
            "     id={} · wf={} · status={:?} · col={:?} ({}) · {} repo(s)",
            run.id,
            run.workflow_id,
            run.status,
            col,
            stage_label,
            run.workspace.repos.len()
        ),
    ));

    let mut outer_attempts: Vec<&StageAttempt> = snapshot
        .stage_attempts
        .iter()
        .filter(|a| a.run_id == run_id && a.change_id.is_none())
        .collect();
    outer_attempts.sort_by_key(|a| (a.started_at_ms, a.attempt_no));

    let mut all_plans: Vec<&Plan> = snapshot
        .plans
        .iter()
        .filter(|p| p.run_id == run_id)
        .collect();
    all_plans.sort_by_key(|p| p.version);

    let suppressed_count = all_plans
        .iter()
        .filter(|p| p.status == PlanStatus::Superseded)
        .count();

    let (pre_plan_outer, post_plan_outer) =
        split_outer_attempts_by_lineage(outer_attempts, snapshot, run_id, &all_plans);

    // Outer Stages section
    if !pre_plan_outer.is_empty() {
        lines.push(DagLine::new(DagLineTone::Muted, "│"));
        lines.push(DagLine::new(DagLineTone::Accent, "├─ OUTER STAGES"));
        for (idx, att) in pre_plan_outer.iter().enumerate() {
            let connector = if idx + 1 == pre_plan_outer.len() && all_plans.is_empty() {
                "│  └─ "
            } else {
                "│  ├─ "
            };
            lines.push(format_attempt_line(connector, att));
        }
    }

    let repo_slug_by_id: BTreeMap<&str, &str> = snapshot
        .repositories
        .iter()
        .map(|r| (r.id.as_str(), r.slug.as_str()))
        .collect();

    // Plans -> Changes -> Change Attempts & PRs
    if !all_plans.is_empty() {
        lines.push(DagLine::new(DagLineTone::Muted, "│"));
        let hidden_note = if !show_superseded_plans && suppressed_count > 0 {
            format!(" ({suppressed_count} superseded hidden — press 's' to toggle)")
        } else {
            String::new()
        };
        lines.push(DagLine::new(
            DagLineTone::Accent,
            format!("├─ PLANS ({}){hidden_note}", all_plans.len()),
        ));

        let visible_plans: Vec<&Plan> = all_plans
            .iter()
            .copied()
            .filter(|p| show_superseded_plans || p.status != PlanStatus::Superseded)
            .collect();

        for (p_idx, plan) in visible_plans.iter().enumerate() {
            if p_idx > 0 {
                lines.push(DagLine::new(
                    DagLineTone::Wait,
                    format!("│  ⇣ replan v{}", plan.version),
                ));
            }
            let plan_tone = match plan.status {
                PlanStatus::Active | PlanStatus::Completed => DagLineTone::Success,
                PlanStatus::Superseded => DagLineTone::Muted,
                PlanStatus::Draft => DagLineTone::Warning,
            };
            lines.push(DagLine::new(
                plan_tone,
                format!(
                    "│  ◆ Plan v{} [{}] — {}",
                    plan.version,
                    plan_status_short(plan.status),
                    plan.summary
                ),
            ));

            let plan_changes: Vec<&Change> = snapshot
                .changes
                .iter()
                .filter(|c| c.run_id == run_id && c.plan_id == plan.id)
                .collect();

            let change_slug_by_id: BTreeMap<&str, &str> = plan_changes
                .iter()
                .map(|c| (c.id.as_str(), c.slug.as_str()))
                .collect();

            for (c_idx, ch) in plan_changes.iter().enumerate() {
                let is_last_ch = c_idx + 1 == plan_changes.len();
                let ch_branch = if is_last_ch {
                    "│     └─ "
                } else {
                    "│     ├─ "
                };
                let ch_indent = if is_last_ch {
                    "│        "
                } else {
                    "│     │  "
                };

                let ch_prs: Vec<&ChangeRepoPr> = snapshot
                    .change_repo_prs
                    .iter()
                    .filter(|pr| pr.run_id == run_id && pr.change_id == ch.id)
                    .collect();

                let strategy = match ch.branch_strategy {
                    BranchStrategy::Stacked => "stacked",
                    BranchStrategy::RebaseOnMain => "rebase_on_main",
                };
                let ch_tone = match ch.status {
                    ChangeStatus::Merged => DagLineTone::Success,
                    ChangeStatus::NeedsIntervention => DagLineTone::Error,
                    ChangeStatus::WaitingForHuman => DagLineTone::Warning,
                    ChangeStatus::WaitingForExternal => DagLineTone::Wait,
                    ChangeStatus::PausedForTakeover => DagLineTone::Takeover,
                    ChangeStatus::Running => DagLineTone::Accent,
                    ChangeStatus::Queued | ChangeStatus::Superseded | ChangeStatus::Cancelled => {
                        DagLineTone::Muted
                    }
                };
                lines.push(DagLine::new(
                    ch_tone,
                    format!(
                        "{ch_branch}▸ {} [{}] ({strategy}) — {}",
                        ch.slug,
                        change_status_short(ch.status),
                        ch.title
                    ),
                ));

                if !ch.depends_on.is_empty() {
                    let dep_labels: Vec<&str> = ch
                        .depends_on
                        .iter()
                        .map(|d| {
                            change_slug_by_id
                                .get(d.as_str())
                                .copied()
                                .unwrap_or(d.as_str())
                        })
                        .collect();
                    lines.push(DagLine::new(
                        DagLineTone::Muted,
                        format!(
                            "{ch_indent}· depends_on (logical): {}",
                            dep_labels.join(", ")
                        ),
                    ));
                }

                let mut stack_links: BTreeSet<String> = BTreeSet::new();
                for pr in &ch_prs {
                    if let Some(ref parent_cid) = pr.parent_change_id {
                        let parent_slug = change_slug_by_id
                            .get(parent_cid.as_str())
                            .copied()
                            .unwrap_or(parent_cid.as_str());
                        let repo_slug = repo_slug_by_id
                            .get(pr.repo_id.as_str())
                            .copied()
                            .unwrap_or(pr.repo_id.as_str());
                        stack_links.insert(format!("{parent_slug} ({repo_slug})"));
                    }
                }
                if !stack_links.is_empty() {
                    lines.push(DagLine::new(
                        DagLineTone::Stacked,
                        format!(
                            "{ch_indent}⇢ git stacked-on: {}",
                            stack_links.into_iter().collect::<Vec<_>>().join(", ")
                        ),
                    ));
                }

                let mut ch_attempts: Vec<&StageAttempt> = snapshot
                    .stage_attempts
                    .iter()
                    .filter(|a| {
                        a.run_id == run_id && a.change_id.as_deref() == Some(ch.id.as_str())
                    })
                    .collect();
                ch_attempts.sort_by_key(|a| (a.started_at_ms, a.attempt_no));

                for (a_idx, att) in ch_attempts.iter().enumerate() {
                    let a_prefix = if a_idx + 1 == ch_attempts.len() && ch_prs.is_empty() {
                        format!("{ch_indent}└─ ")
                    } else {
                        format!("{ch_indent}├─ ")
                    };
                    lines.push(format_attempt_line(&a_prefix, att));
                }

                for (pr_idx, pr) in ch_prs.iter().enumerate() {
                    let pr_prefix = if pr_idx + 1 == ch_prs.len() {
                        format!("{ch_indent}└─ ")
                    } else {
                        format!("{ch_indent}├─ ")
                    };
                    let repo_slug = repo_slug_by_id
                        .get(pr.repo_id.as_str())
                        .copied()
                        .unwrap_or(pr.repo_id.as_str());
                    let pr_num = pr
                        .pr_number
                        .map(|n| format!("PR #{n}"))
                        .unwrap_or_else(|| "PR pending".into());
                    let pr_tone = match pr.state {
                        ChangePrState::Merged | ChangePrState::Approved => DagLineTone::Success,
                        ChangePrState::Open | ChangePrState::Draft => DagLineTone::Stacked,
                        ChangePrState::ChangesRequested => DagLineTone::Warning,
                        ChangePrState::ChecksFailed | ChangePrState::ClosedWithoutMerge => {
                            DagLineTone::Error
                        }
                    };
                    let restack_tag = if pr.restack_state != RestackState::Idle {
                        format!(" [restack:{:?}]", pr.restack_state)
                    } else {
                        String::new()
                    };
                    lines.push(DagLine::new(
                        pr_tone,
                        format!(
                            "{pr_prefix}PR [{repo_slug}] {pr_num} ({:?}){restack_tag} {} -> {}",
                            pr.state, pr.branch, pr.base_branch
                        ),
                    ));
                }
            }
        }
    }

    if !post_plan_outer.is_empty() {
        lines.push(DagLine::new(DagLineTone::Muted, "│"));
        lines.push(DagLine::new(DagLineTone::Accent, "├─ CLOSING STAGES"));
        for (idx, att) in post_plan_outer.iter().enumerate() {
            let connector = if idx + 1 == post_plan_outer.len() {
                "│  └─ "
            } else {
                "│  ├─ "
            };
            lines.push(format_attempt_line(connector, att));
        }
    }

    let pending_gates: Vec<&GateRecord> = snapshot
        .gates
        .iter()
        .filter(|g| g.run_id == run_id && g.status == GateStatus::Pending)
        .collect();
    let pending_waits: Vec<&ExternalWait> = snapshot
        .external_waits
        .iter()
        .filter(|w| w.run_id == run_id && w.status == ExternalWaitStatus::Pending)
        .collect();

    if !pending_gates.is_empty() || !pending_waits.is_empty() {
        lines.push(DagLine::new(DagLineTone::Muted, "│"));
        lines.push(DagLine::new(
            DagLineTone::Warning,
            format!(
                "└─ ACTIVE BLOCKERS ({} gate(s), {} wait sensor(s))",
                pending_gates.len(),
                pending_waits.len()
            ),
        ));
        for g in pending_gates {
            lines.push(DagLine::new(
                DagLineTone::Warning,
                format!(
                    "   • [GATE {:?}] {} — press 'g' to resolve",
                    g.gate_type, g.id
                ),
            ));
        }
        for w in pending_waits {
            lines.push(DagLine::new(
                DagLineTone::Wait,
                format!(
                    "   • [WAIT {}] {} (attempt={})",
                    w.plugin_id, w.id, w.attempt_id
                ),
            ));
        }
    }

    lines
}

#[cfg(test)]
mod tests {
    use factory_store::FactoryStore;

    use super::*;

    #[test]
    fn ascii_dag_renders_v2_plans_stacked_lineage_conflict_backtrack_and_blockers() {
        let store = FactoryStore::open_in_memory().unwrap();
        factory_store::demo::seed_demo(&store).unwrap();
        let snap = store.load_snapshot(true).unwrap();

        let lines_all = build_ascii_dag_lines(&snap, "run-atlas-stacked-v2", true);
        let full_text: String = lines_all
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");

        assert!(full_text.contains("Plan v1 [SUPERSEDED]"));
        assert!(full_text.contains("replan v2"));
        assert!(full_text.contains("Plan v2 [ACTIVE]"));
        assert!(full_text.contains("depends_on (logical)"));
        assert!(full_text.contains("git stacked-on: ch-02-gateway-sdk (sdk)"));
        assert!(full_text.contains("Resolve Restack Conflict"));
        assert!(full_text.contains("Verify Conflict Resolution"));
        assert!(full_text.contains("ACTIVE BLOCKERS"));
        assert!(full_text.contains("gate-gw-web-pr-signoff"));

        let lines_active = build_ascii_dag_lines(&snap, "run-atlas-stacked-v2", false);
        let active_text: String = lines_active
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!active_text.contains("Plan v1 [SUPERSEDED]"));
        assert!(active_text.contains("1 superseded hidden"));
        assert!(active_text.contains("Plan v2 [ACTIVE]"));
    }

    #[test]
    fn closing_stage_attribution_uses_transition_reason_lineage_not_wallclock_heuristics() {
        let store = FactoryStore::open_in_memory().unwrap();
        factory_store::demo::seed_demo(&store).unwrap();
        let mut snap = store.load_snapshot(true).unwrap();

        let first_plan_ts = snap
            .plans
            .iter()
            .filter(|p| p.run_id == "run-atlas-stacked-v2")
            .map(|p| p.created_at_ms)
            .min()
            .unwrap();

        // 1. Late replan outer stage (30s after plan v1) MUST stay in OUTER STAGES, not CLOSING STAGES!
        snap.stage_attempts.push(StageAttempt {
            id: "att-replan-v2-outer".into(),
            run_id: "run-atlas-stacked-v2".into(),
            change_id: None,
            stage_id: "custom_replan_review".into(),
            stage_kind: StageKind::Human,
            board_column: SemanticBoardColumn::Plan,
            stage_label: Some("Custom Replan Review".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: Some("plan_invalidated".into()),
            node_id: None,
            harness_id: None,
            persona_id: None,
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Succeeded,
            verdict: None,
            outcome_transition: Some("approve".into()),
            intervention_reason: None,
            started_at_ms: first_plan_ts + 30_000,
            ended_at_ms: Some(first_plan_ts + 30_500),
        });

        // 2. Fast custom closing stage (only 2ms after plan creation!) + its descendant MUST appear in CLOSING STAGES!
        snap.stage_attempts.push(StageAttempt {
            id: "att-fast-close-1".into(),
            run_id: "run-atlas-stacked-v2".into(),
            change_id: None,
            stage_id: "publish_release".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Done,
            stage_label: Some("Publish Release Notes".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: Some("all_changes_merged".into()),
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("docs-curator".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            intervention_reason: None,
            started_at_ms: first_plan_ts + 2,
            ended_at_ms: Some(first_plan_ts + 3),
        });
        snap.stage_attempts.push(StageAttempt {
            id: "att-fast-close-2".into(),
            run_id: "run-atlas-stacked-v2".into(),
            change_id: None,
            stage_id: "release_signoff".into(),
            stage_kind: StageKind::Human,
            board_column: SemanticBoardColumn::Done,
            stage_label: Some("Final Release Sign-Off".into()),
            attempt_no: 1,
            parent_attempt_id: Some("att-fast-close-1".into()),
            transition_reason: Some("pass".into()),
            node_id: None,
            harness_id: None,
            persona_id: None,
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Succeeded,
            verdict: None,
            outcome_transition: Some("approve".into()),
            intervention_reason: None,
            started_at_ms: first_plan_ts + 4,
            ended_at_ms: Some(first_plan_ts + 5),
        });

        let lines = build_ascii_dag_lines(&snap, "run-atlas-stacked-v2", true);
        let text: String = lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");

        let outer_pos = text.find("OUTER STAGES").unwrap();
        let plans_pos = text.find("PLANS (2)").unwrap();
        let closing_pos = text.find("CLOSING STAGES").unwrap();
        let replan_pos = text.find("custom_replan_review #1").unwrap();
        let close1_pos = text.find("publish_release #1").unwrap();
        let close2_pos = text.find("release_signoff #1").unwrap();

        assert!(outer_pos < replan_pos && replan_pos < plans_pos);
        assert!(plans_pos < closing_pos && closing_pos < close1_pos && close1_pos < close2_pos);
    }

    #[test]
    fn focusable_attempt_prefers_active_or_takeover_mux_handle() {
        let store = FactoryStore::open_in_memory().unwrap();
        factory_store::demo::seed_demo(&store).unwrap();
        let snap = store.load_snapshot(true).unwrap();

        let tui_att = focusable_attempt_for_run(&snap, "run-m1b-tui").unwrap();
        assert_eq!(tui_att.status, StageAttemptStatus::PausedForTakeover);
        assert!(tui_att.mux_handle.is_some());
    }
}
