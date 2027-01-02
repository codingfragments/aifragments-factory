//! RFC-004 Workflow v2 persistence methods on `FactoryStore`:
//! Plans, Changes, per-repository PR state (`change_repo_prs`), External Waits & Event Ledger,
//! workflow-configured Task Memory, and Crash-Safe Memory Awareness Journal.

use factory_domain::*;
use rusqlite::{ErrorCode, OptionalExtension, params};

use crate::{FactoryStore, StoreError, StoreResult, collect_rows, decode_enum, encode_enum};

/// Returns `true` when `att` enters an `implement` remediation cycle (backtrack, human revise,
/// PR review comment, requested changes, or CI failure) so `changes.review_cycle_count` increments
/// accurately (Phase D1 #28).
pub(crate) fn is_remediation_implement_attempt(att: &StageAttempt) -> bool {
    if att.stage_id != "implement" {
        return false;
    }
    let Some(raw) = att.transition_reason.as_deref() else {
        return false;
    };
    let norm = raw.strip_prefix("sensor:").unwrap_or(raw);
    matches!(
        norm,
        "backtrack_implement"
            | "fail"
            | "human:revise"
            | "review_comment"
            | "changes_requested"
            | "ci_failed"
    )
}

impl FactoryStore {
    /// Caller holds the run lock through resource teardown. Recheck eligibility in the
    /// transaction; never follow a target PR pointer into another run's plan.
    pub fn delete_ephemeral_run_atomic(&self, id: &str) -> StoreResult<()> {
        self.with_write_tx(|tx| {
            let req_id: Option<String> = tx.query_row(
                "SELECT requirement_id FROM runs WHERE id=?1 AND ephemeral=1
                 AND status IN ('completed','failed','cancelled')
                 AND NOT EXISTS (SELECT 1 FROM changes WHERE run_id=?1 AND status='paused_for_takeover')
                 AND NOT EXISTS (SELECT 1 FROM stage_attempts WHERE run_id=?1 AND status='paused_for_takeover')",
                [id], |r| r.get(0)).optional()?;
            let req_id = req_id.ok_or_else(|| StoreError::TransitionConflict(
                format!("run `{id}` is not a deletable terminal ephemeral run")))?;
            // Break RESTRICT edges before cascading the owned plan and attempt trees.
            for sql in [
                "UPDATE stage_attempts SET parent_attempt_id=NULL WHERE run_id=?1",
                "UPDATE change_repo_prs SET parent_change_id=NULL WHERE run_id=?1",
                "UPDATE external_event_ledger SET consumed_by_wait_id=NULL WHERE consumed_by_wait_id IN
                    (SELECT id FROM external_waits WHERE run_id=?1)",
                "UPDATE feedback_items SET run_id=NULL, stage_id=NULL WHERE run_id=?1",
                "DELETE FROM run_comments WHERE run_id=?1",
                "DELETE FROM runs WHERE id=?1",
            ] {
                tx.execute(sql, [id])?;
            }
            tx.execute("DELETE FROM requirements WHERE id=?1 AND ephemeral=1
                        AND NOT EXISTS (SELECT 1 FROM runs WHERE requirement_id=?1)", [req_id])?;
            Ok(())
        })
    }

    // ---- Plans ----

    pub fn upsert_plan(&self, plan: &Plan) -> StoreResult<()> {
        let status_s = encode_enum(&plan.status)?;
        self.with_write_tx(|tx| {
            // P2 #2: Reject primary-key collision with a different immutable owner (`run_id`, `version`)!
            let existing: Option<(String, u32)> = tx
                .query_row(
                    "SELECT run_id, version FROM plans WHERE id = ?1",
                    params![plan.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((prev_run, prev_ver)) = existing
                && (prev_run != plan.run_id || prev_ver != plan.version)
            {
                return Err(StoreError::TransitionConflict(format!(
                    "plan `{}` already belongs to run `{prev_run}` version {prev_ver}",
                    plan.id
                )));
            }
            tx.execute(
                "INSERT INTO plans (id, run_id, version, implicit, status, summary, plan_yaml, delivery_override_json, created_at_ms, approved_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(id) DO UPDATE SET
                   status = excluded.status,
                   summary = excluded.summary,
                   plan_yaml = excluded.plan_yaml,
                   delivery_override_json = excluded.delivery_override_json,
                   approved_at_ms = COALESCE(excluded.approved_at_ms, plans.approved_at_ms)",
                params![
                    plan.id,
                    plan.run_id,
                    plan.version,
                    if plan.implicit { 1i64 } else { 0i64 },
                    status_s,
                    plan.summary,
                    plan.plan_yaml,
                    plan.delivery_override_json,
                    plan.created_at_ms,
                    plan.approved_at_ms,
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_plans(&self, run_id: Option<&str>) -> StoreResult<Vec<Plan>> {
        let sql = if run_id.is_some() {
            "SELECT id, run_id, version, implicit, status, summary, plan_yaml, delivery_override_json, created_at_ms, approved_at_ms
             FROM plans WHERE run_id = ?1 ORDER BY version ASC"
        } else {
            "SELECT id, run_id, version, implicit, status, summary, plan_yaml, delivery_override_json, created_at_ms, approved_at_ms
             FROM plans ORDER BY created_at_ms ASC, version ASC"
        };
        let mut stmt = self.conn.prepare(sql)?;
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<PlanRow> {
            Ok(PlanRow {
                id: row.get(0)?,
                run_id: row.get(1)?,
                version: row.get(2)?,
                implicit: row.get(3)?,
                status: row.get(4)?,
                summary: row.get(5)?,
                plan_yaml: row.get(6)?,
                delivery_override_json: row.get(7)?,
                created_at_ms: row.get(8)?,
                approved_at_ms: row.get(9)?,
            })
        };
        let raw = if let Some(rid) = run_id {
            collect_rows(stmt.query_map(params![rid], map_row)?)?
        } else {
            collect_rows(stmt.query_map([], map_row)?)?
        };
        let mut out = Vec::with_capacity(raw.len());
        for r in raw {
            out.push(Plan {
                id: r.id,
                run_id: r.run_id,
                version: r.version,
                implicit: r.implicit != 0,
                status: decode_enum("plans.status", &r.status)?,
                summary: r.summary,
                plan_yaml: r.plan_yaml,
                delivery_override_json: r.delivery_override_json,
                created_at_ms: r.created_at_ms,
                approved_at_ms: r.approved_at_ms,
            });
        }
        Ok(out)
    }

    pub fn get_active_plan(&self, run_id: &str) -> StoreResult<Option<Plan>> {
        Ok(self
            .list_plans(Some(run_id))?
            .into_iter()
            .find(|p| p.status == PlanStatus::Active))
    }

    // ---- Changes ----

    pub fn upsert_change(&self, change: &Change) -> StoreResult<()> {
        change.workspace.validate()?;
        let target_repos_json = serde_json::to_string(&change.target_repos)?;
        let depends_on_json = serde_json::to_string(&change.depends_on)?;
        let acceptance_json = serde_json::to_string(&change.acceptance_criteria)?;
        let workspace_json = serde_json::to_string(&change.workspace)?;
        let branch_strategy_s = encode_enum(&change.branch_strategy)?;
        let status_s = encode_enum(&change.status)?;

        self.with_write_tx(|tx| {
            let existing: Option<(String, String, String)> = tx
                .query_row(
                    "SELECT run_id, plan_id, slug FROM changes WHERE id = ?1",
                    params![change.id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            if let Some((prev_run, prev_plan, prev_slug)) = existing
                && (prev_run != change.run_id
                    || prev_plan != change.plan_id
                    || prev_slug != change.slug)
            {
                return Err(StoreError::TransitionConflict(format!(
                    "change `{}` already owned by ({prev_run}, {prev_plan}, {prev_slug})",
                    change.id
                )));
            }
            tx.execute(
                "INSERT INTO changes (id, run_id, plan_id, slug, title, target_repos_json, depends_on_json, acceptance_criteria_json, workspace_json, branch_strategy, status, current_stage, review_cycle_count, created_at_ms, updated_at_ms, merged_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                 ON CONFLICT(id) DO UPDATE SET
                   title = excluded.title,
                   target_repos_json = excluded.target_repos_json,
                   workspace_json = excluded.workspace_json,
                   branch_strategy = excluded.branch_strategy,
                   status = excluded.status,
                   current_stage = excluded.current_stage,
                   review_cycle_count = excluded.review_cycle_count,
                   updated_at_ms = excluded.updated_at_ms,
                   merged_at_ms = COALESCE(excluded.merged_at_ms, changes.merged_at_ms)",
                params![
                    change.id,
                    change.run_id,
                    change.plan_id,
                    change.slug,
                    change.title,
                    target_repos_json,
                    depends_on_json,
                    acceptance_json,
                    workspace_json,
                    branch_strategy_s,
                    status_s,
                    change.current_stage,
                    change.review_cycle_count,
                    change.created_at_ms,
                    change.updated_at_ms,
                    change.merged_at_ms,
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_changes(
        &self,
        run_id: Option<&str>,
        plan_id: Option<&str>,
    ) -> StoreResult<Vec<Change>> {
        let mut out = Vec::new();
        let mut stmt = match (run_id, plan_id) {
            (Some(_), Some(_)) => self.conn.prepare(
                "SELECT id, run_id, plan_id, slug, title, target_repos_json, depends_on_json, acceptance_criteria_json, workspace_json, branch_strategy, status, current_stage, review_cycle_count, created_at_ms, updated_at_ms, merged_at_ms
                 FROM changes WHERE run_id = ?1 AND plan_id = ?2 ORDER BY created_at_ms ASC, id ASC",
            )?,
            (Some(_), None) => self.conn.prepare(
                "SELECT id, run_id, plan_id, slug, title, target_repos_json, depends_on_json, acceptance_criteria_json, workspace_json, branch_strategy, status, current_stage, review_cycle_count, created_at_ms, updated_at_ms, merged_at_ms
                 FROM changes WHERE run_id = ?1 ORDER BY created_at_ms ASC, id ASC",
            )?,
            (None, Some(_)) => self.conn.prepare(
                "SELECT id, run_id, plan_id, slug, title, target_repos_json, depends_on_json, acceptance_criteria_json, workspace_json, branch_strategy, status, current_stage, review_cycle_count, created_at_ms, updated_at_ms, merged_at_ms
                 FROM changes WHERE plan_id = ?1 ORDER BY created_at_ms ASC, id ASC",
            )?,
            (None, None) => self.conn.prepare(
                "SELECT id, run_id, plan_id, slug, title, target_repos_json, depends_on_json, acceptance_criteria_json, workspace_json, branch_strategy, status, current_stage, review_cycle_count, created_at_ms, updated_at_ms, merged_at_ms
                 FROM changes ORDER BY created_at_ms ASC, id ASC",
            )?,
        };
        #[allow(clippy::type_complexity)]
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<(
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            Option<String>,
            u32,
            i64,
            i64,
            Option<i64>,
        )> {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
                row.get(8)?,
                row.get(9)?,
                row.get(10)?,
                row.get(11)?,
                row.get(12)?,
                row.get(13)?,
                row.get(14)?,
                row.get(15)?,
            ))
        };
        let raw = match (run_id, plan_id) {
            (Some(r), Some(p)) => collect_rows(stmt.query_map(params![r, p], map_row)?)?,
            (Some(r), None) => collect_rows(stmt.query_map(params![r], map_row)?)?,
            (None, Some(p)) => collect_rows(stmt.query_map(params![p], map_row)?)?,
            (None, None) => collect_rows(stmt.query_map([], map_row)?)?,
        };
        for (
            id,
            run_id,
            plan_id,
            slug,
            title,
            target_repos_json,
            depends_on_json,
            acceptance_json,
            workspace_json,
            branch_strategy_s,
            status_s,
            current_stage,
            review_cycle_count,
            created_at_ms,
            updated_at_ms,
            merged_at_ms,
        ) in raw
        {
            out.push(Change {
                id,
                run_id,
                plan_id,
                slug,
                title,
                target_repos: serde_json::from_str(&target_repos_json)?,
                depends_on: serde_json::from_str(&depends_on_json)?,
                acceptance_criteria: serde_json::from_str(&acceptance_json)?,
                workspace: serde_json::from_str(&workspace_json)?,
                branch_strategy: decode_enum("changes.branch_strategy", &branch_strategy_s)?,
                status: decode_enum("changes.status", &status_s)?,
                current_stage,
                review_cycle_count,
                created_at_ms,
                updated_at_ms,
                merged_at_ms,
            });
        }
        Ok(out)
    }

    // ---- Per-Repository PR State (`change_repo_prs`) ----

    pub fn upsert_change_repo_pr(&self, pr: &ChangeRepoPr) -> StoreResult<()> {
        let delivery_mode_s = encode_enum(&pr.delivery_mode)?;
        let restack_s = encode_enum(&pr.restack_state)?;
        let state_s = encode_enum(&pr.state)?;
        let checks_summary_json = pr
            .checks_summary
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        self.with_write_tx(|tx| {
            let existing: Option<(String, String, String, String)> = tx
                .query_row(
                    "SELECT run_id, plan_id, change_id, repo_id FROM change_repo_prs WHERE id = ?1",
                    params![pr.id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            if let Some((r, p, c, repo)) = existing
                && (r != pr.run_id || p != pr.plan_id || c != pr.change_id || repo != pr.repo_id)
            {
                return Err(StoreError::TransitionConflict(format!(
                    "change_repo_pr `{}` ownership mismatch",
                    pr.id
                )));
            }
            tx.execute(
                "INSERT INTO change_repo_prs (
                    id, run_id, plan_id, change_id, repo_id, repo_slug, delivery_mode, branch, base_branch,
                    merge_order, pr_number, pr_url, pr_title, checks_summary_json,
                    last_polled_at_ms, last_poll_error, expected_head_sha, remote_head_sha,
                    pre_push_remote_sha, pending_push_head_sha, parent_change_id, branch_point_sha,
                    restack_state, merge_commit_sha, state, cursor_json, hidden_at_ms, updated_at_ms, mergeable_state
                 )
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29)
                 ON CONFLICT(id) DO UPDATE SET
                    delivery_mode = excluded.delivery_mode,
                    base_branch = excluded.base_branch,
                    merge_order = excluded.merge_order,
                    pr_number = COALESCE(excluded.pr_number, change_repo_prs.pr_number),
                    pr_url = COALESCE(excluded.pr_url, change_repo_prs.pr_url),
                    pr_title = COALESCE(excluded.pr_title, change_repo_prs.pr_title),
                    mergeable_state = CASE
                        WHEN excluded.last_polled_at_ms IS NOT NULL
                          OR excluded.expected_head_sha IS NOT change_repo_prs.expected_head_sha
                        THEN excluded.mergeable_state
                        ELSE COALESCE(excluded.mergeable_state, change_repo_prs.mergeable_state)
                    END,
                    checks_summary_json = CASE
                        WHEN excluded.last_polled_at_ms IS NOT NULL THEN excluded.checks_summary_json
                        ELSE COALESCE(excluded.checks_summary_json, change_repo_prs.checks_summary_json)
                    END,
                    last_polled_at_ms = COALESCE(excluded.last_polled_at_ms, change_repo_prs.last_polled_at_ms),
                    last_poll_error = excluded.last_poll_error,
                    expected_head_sha = excluded.expected_head_sha,
                    remote_head_sha = excluded.remote_head_sha,
                    pre_push_remote_sha = excluded.pre_push_remote_sha,
                    pending_push_head_sha = excluded.pending_push_head_sha,
                    parent_change_id = excluded.parent_change_id,
                    branch_point_sha = excluded.branch_point_sha,
                    restack_state = excluded.restack_state,
                    merge_commit_sha = COALESCE(excluded.merge_commit_sha, change_repo_prs.merge_commit_sha),
                    state = excluded.state,
                    cursor_json = excluded.cursor_json,
                    updated_at_ms = excluded.updated_at_ms",
                params![
                    pr.id,
                    pr.run_id,
                    pr.plan_id,
                    pr.change_id,
                    pr.repo_id,
                    pr.repo_slug,
                    delivery_mode_s,
                    pr.branch,
                    pr.base_branch,
                    pr.merge_order,
                    pr.pr_number,
                    pr.pr_url,
                    pr.pr_title,
                    checks_summary_json,
                    pr.last_polled_at_ms,
                    pr.last_poll_error,
                    pr.expected_head_sha,
                    pr.remote_head_sha,
                    pr.pre_push_remote_sha,
                    pr.pending_push_head_sha,
                    pr.parent_change_id,
                    pr.branch_point_sha,
                    restack_s,
                    pr.merge_commit_sha,
                    state_s,
                    pr.cursor_json,
                    pr.hidden_at_ms,
                    pr.updated_at_ms,
                    pr.mergeable_state.as_ref().map(encode_enum).transpose()?,
                ],
            )?;
            Ok(())
        })
    }

    /// Manually hide or unhide a PR in the `/prs` registry (`POST /api/prs/{id}/hide`, Phase D2 #10).
    pub fn set_change_repo_pr_hidden(
        &self,
        pr_id: &str,
        hidden_at_ms: Option<i64>,
        now_ms: i64,
    ) -> StoreResult<ChangeRepoPr> {
        self.with_write_tx(|tx| {
            let affected = tx.execute(
                "UPDATE change_repo_prs SET hidden_at_ms = ?1, updated_at_ms = ?2 WHERE id = ?3",
                params![hidden_at_ms, now_ms, pr_id],
            )?;
            if affected == 0 {
                return Err(StoreError::NotFound {
                    entity: "change_repo_pr",
                    id: pr_id.to_string(),
                });
            }
            self.get_change_repo_pr(pr_id)?
                .ok_or_else(|| StoreError::NotFound {
                    entity: "change_repo_pr",
                    id: pr_id.to_string(),
                })
        })
    }

    /// Return recent external PR/sensor ledger entries (newest first) for `FactorySnapshot` (Phase D2 #9).
    pub fn list_external_event_ledger(
        &self,
        limit: usize,
    ) -> StoreResult<Vec<ExternalEventLedgerEntry>> {
        let cap = i64::try_from(limit.min(2_000)).unwrap_or(500);
        let mut stmt = self.conn.prepare(
            "SELECT id, provider, repo_id, pr_number, external_event_id, event_type,
                    head_sha, payload_json, observed_at_ms, consumed_by_wait_id
             FROM external_event_ledger
             ORDER BY observed_at_ms DESC, id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![cap], |r| {
            Ok(ExternalEventLedgerEntry {
                id: r.get(0)?,
                provider: r.get(1)?,
                repo_id: r.get(2)?,
                pr_number: r.get(3)?,
                external_event_id: r.get(4)?,
                event_type: r.get(5)?,
                head_sha: r.get(6)?,
                payload_json: r.get(7)?,
                observed_at_ms: r.get(8)?,
                consumed_by_wait_id: r.get(9)?,
            })
        })?;
        collect_rows(rows)
    }

    /// Return recent external PR/sensor ledger entries scoped strictly to PRs owned by `run_id`
    /// so high activity on unrelated runs can never displace feedback for this run (Phase D4 P2).
    pub fn list_external_event_ledger_for_run(
        &self,
        run_id: &str,
        limit: usize,
    ) -> StoreResult<Vec<ExternalEventLedgerEntry>> {
        self.filtered_external_events(Some(run_id), None, None, limit)
    }

    /// Scope by Run and PR before applying the response bound, even on busy coordinators.
    pub fn filtered_external_events(
        &self,
        run_id: Option<&str>,
        repo_id: Option<&str>,
        pr_number: Option<u32>,
        limit: usize,
    ) -> StoreResult<Vec<ExternalEventLedgerEntry>> {
        let cap = i64::try_from(limit.min(2_000)).unwrap_or(200);
        let mut stmt = self.conn.prepare(
            "SELECT e.id, e.provider, e.repo_id, e.pr_number, e.external_event_id, e.event_type,
                    e.head_sha, e.payload_json, e.observed_at_ms, e.consumed_by_wait_id
             FROM external_event_ledger e
             WHERE (?1 IS NULL OR EXISTS (
                 SELECT 1 FROM change_repo_prs p
                 WHERE p.run_id = ?1
                   AND p.repo_id = e.repo_id
                   AND p.pr_number = e.pr_number
             )) AND (?3 IS NULL OR e.repo_id = ?3) AND (?4 IS NULL OR e.pr_number = ?4)
             ORDER BY e.observed_at_ms DESC, e.id DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![run_id, cap, repo_id, pr_number], |r| {
            Ok(ExternalEventLedgerEntry {
                id: r.get(0)?,
                provider: r.get(1)?,
                repo_id: r.get(2)?,
                pr_number: r.get(3)?,
                external_event_id: r.get(4)?,
                event_type: r.get(5)?,
                head_sha: r.get(6)?,
                payload_json: r.get(7)?,
                observed_at_ms: r.get(8)?,
                consumed_by_wait_id: r.get(9)?,
            })
        })?;
        collect_rows(rows)
    }

    pub fn get_change_repo_pr(&self, pr_id: &str) -> StoreResult<Option<ChangeRepoPr>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, run_id, plan_id, change_id, repo_id, repo_slug, delivery_mode, branch, base_branch,
                    merge_order, pr_number, pr_url, pr_title, checks_summary_json,
                    last_polled_at_ms, last_poll_error, expected_head_sha, remote_head_sha,
                    pre_push_remote_sha, pending_push_head_sha, parent_change_id, branch_point_sha,
                    restack_state, merge_commit_sha, state, cursor_json, hidden_at_ms, updated_at_ms, mergeable_state
             FROM change_repo_prs WHERE id = ?1",
        )?;
        let raw = stmt
            .query_row(params![pr_id], map_change_repo_pr_row)
            .optional()?;
        raw.map(decode_change_repo_pr_row).transpose()
    }

    pub fn list_change_repo_prs(&self, change_id: Option<&str>) -> StoreResult<Vec<ChangeRepoPr>> {
        let sql = if change_id.is_some() {
            "SELECT id, run_id, plan_id, change_id, repo_id, repo_slug, delivery_mode, branch, base_branch,
                    merge_order, pr_number, pr_url, pr_title, checks_summary_json,
                    last_polled_at_ms, last_poll_error, expected_head_sha, remote_head_sha,
                    pre_push_remote_sha, pending_push_head_sha, parent_change_id, branch_point_sha,
                    restack_state, merge_commit_sha, state, cursor_json, hidden_at_ms, updated_at_ms, mergeable_state
             FROM change_repo_prs WHERE change_id = ?1 ORDER BY merge_order ASC, repo_slug ASC"
        } else {
            "SELECT id, run_id, plan_id, change_id, repo_id, repo_slug, delivery_mode, branch, base_branch,
                    merge_order, pr_number, pr_url, pr_title, checks_summary_json,
                    last_polled_at_ms, last_poll_error, expected_head_sha, remote_head_sha,
                    pre_push_remote_sha, pending_push_head_sha, parent_change_id, branch_point_sha,
                    restack_state, merge_commit_sha, state, cursor_json, hidden_at_ms, updated_at_ms, mergeable_state
             FROM change_repo_prs ORDER BY merge_order ASC, repo_slug ASC, id ASC"
        };
        let mut stmt = self.conn.prepare(sql)?;
        let raw = if let Some(cid) = change_id {
            collect_rows(stmt.query_map(params![cid], map_change_repo_pr_row)?)?
        } else {
            collect_rows(stmt.query_map([], map_change_repo_pr_row)?)?
        };
        let mut out = Vec::with_capacity(raw.len());
        for r in raw {
            out.push(decode_change_repo_pr_row(r)?);
        }
        Ok(out)
    }

    // ---- External Waits & Cross-Generation Deduplication Ledger ----

    pub fn upsert_external_wait(&self, wait: &ExternalWait) -> StoreResult<()> {
        let status_s = encode_enum(&wait.status)?;
        self.with_write_tx(|tx| {
            let existing: Option<(String, String)> = tx
                .query_row(
                    "SELECT run_id, attempt_id FROM external_waits WHERE id = ?1",
                    params![wait.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((r, a)) = existing
                && (r != wait.run_id || a != wait.attempt_id)
            {
                return Err(StoreError::TransitionConflict(format!(
                    "external_wait `{}` already owned by ({r}, {a})",
                    wait.id
                )));
            }
            tx.execute(
                "INSERT INTO external_waits (id, run_id, attempt_id, plugin_id, status, sensor_config_json, created_at_ms, resolved_at_ms, consumed_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET
                   status = excluded.status,
                   resolved_at_ms = COALESCE(excluded.resolved_at_ms, external_waits.resolved_at_ms),
                   consumed_at_ms = COALESCE(excluded.consumed_at_ms, external_waits.consumed_at_ms)",
                params![
                    wait.id,
                    wait.run_id,
                    wait.attempt_id,
                    wait.plugin_id,
                    status_s,
                    wait.sensor_config_json,
                    wait.created_at_ms,
                    wait.resolved_at_ms,
                    wait.consumed_at_ms,
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_external_waits(
        &self,
        run_id: Option<&str>,
        only_pending: bool,
    ) -> StoreResult<Vec<ExternalWait>> {
        let sql = match (run_id.is_some(), only_pending) {
            (true, true) => {
                "SELECT id, run_id, attempt_id, plugin_id, status, sensor_config_json, created_at_ms, resolved_at_ms, consumed_at_ms
                 FROM external_waits WHERE run_id = ?1 AND status = 'pending' ORDER BY created_at_ms ASC"
            }
            (true, false) => {
                "SELECT id, run_id, attempt_id, plugin_id, status, sensor_config_json, created_at_ms, resolved_at_ms, consumed_at_ms
                 FROM external_waits WHERE run_id = ?1 ORDER BY created_at_ms ASC"
            }
            (false, true) => {
                "SELECT id, run_id, attempt_id, plugin_id, status, sensor_config_json, created_at_ms, resolved_at_ms, consumed_at_ms
                 FROM external_waits WHERE status = 'pending' ORDER BY created_at_ms ASC"
            }
            (false, false) => {
                "SELECT id, run_id, attempt_id, plugin_id, status, sensor_config_json, created_at_ms, resolved_at_ms, consumed_at_ms
                 FROM external_waits ORDER BY created_at_ms ASC"
            }
        };
        let mut stmt = self.conn.prepare(sql)?;
        #[allow(clippy::type_complexity)]
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<(
            String,
            String,
            String,
            String,
            String,
            String,
            i64,
            Option<i64>,
            Option<i64>,
        )> {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
                row.get(8)?,
            ))
        };
        let raw = if let Some(rid) = run_id {
            collect_rows(stmt.query_map(params![rid], map_row)?)?
        } else {
            collect_rows(stmt.query_map([], map_row)?)?
        };
        let mut out = Vec::with_capacity(raw.len());
        for (
            id,
            run_id,
            attempt_id,
            plugin_id,
            status_s,
            sensor_config_json,
            created_at_ms,
            resolved_at_ms,
            consumed_at_ms,
        ) in raw
        {
            out.push(ExternalWait {
                id,
                run_id,
                attempt_id,
                plugin_id,
                status: decode_enum("external_waits.status", &status_s)?,
                sensor_config_json,
                created_at_ms,
                resolved_at_ms,
                consumed_at_ms,
            });
        }
        Ok(out)
    }

    /// Record an external sensor event in the cross-generation deduplication ledger.
    /// Returns `Ok(true)` if newly inserted, or `Ok(false)` if `(provider, repo_id, pr_number, external_event_id)`
    /// was already observed in this or any prior wait attempt (RFC-004 §6.3).
    pub fn record_external_event_if_new(
        &self,
        entry: &ExternalEventLedgerEntry,
    ) -> StoreResult<bool> {
        let res = self.conn.execute(
            "INSERT INTO external_event_ledger (
                id, provider, repo_id, pr_number, external_event_id, event_type,
                head_sha, payload_json, observed_at_ms, consumed_by_wait_id
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                entry.id,
                entry.provider,
                entry.repo_id,
                entry.pr_number,
                entry.external_event_id,
                entry.event_type,
                entry.head_sha,
                entry.payload_json,
                entry.observed_at_ms,
                entry.consumed_by_wait_id,
            ],
        );
        match res {
            Ok(_) => Ok(true),
            Err(rusqlite::Error::SqliteFailure(err, _))
                if err.code == ErrorCode::ConstraintViolation =>
            {
                let exists: Option<String> = self
                    .conn
                    .query_row(
                        "SELECT id FROM external_event_ledger
                         WHERE provider = ?1 AND repo_id = ?2 AND pr_number = ?3 AND external_event_id = ?4",
                        params![
                            entry.provider,
                            entry.repo_id,
                            entry.pr_number,
                            entry.external_event_id,
                        ],
                        |r| r.get(0),
                    )
                    .optional()?;
                if exists.is_some() {
                    Ok(false)
                } else {
                    Err(StoreError::Sqlite(rusqlite::Error::SqliteFailure(
                        err, None,
                    )))
                }
            }
            Err(err) => Err(StoreError::Sqlite(err)),
        }
    }

    // ---- Workflow-Configured Task Memory ----

    pub fn upsert_task_memory_entry(&self, entry: &TaskMemoryEntry) -> StoreResult<u32> {
        let scope_s = encode_enum(&entry.scope_kind)?;
        self.with_write_tx(|tx| {
            let existing: Option<(String, u32)> = match &entry.change_id {
                None => tx
                    .query_row(
                        "SELECT id, revision FROM task_memory_entries
                         WHERE run_id = ?1 AND change_id IS NULL AND mem_key = ?2",
                        params![entry.run_id, entry.mem_key],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?,
                Some(cid) => tx
                    .query_row(
                        "SELECT id, revision FROM task_memory_entries
                         WHERE run_id = ?1 AND change_id = ?2 AND mem_key = ?3",
                        params![entry.run_id, cid, entry.mem_key],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?,
            };
            if let Some((existing_id, prev_rev)) = existing {
                let next_rev = prev_rev.saturating_add(1);
                tx.execute(
                    "UPDATE task_memory_entries
                     SET revision = ?1, content = ?2, content_sha256 = ?3, updated_at_ms = ?4
                     WHERE id = ?5",
                    params![
                        next_rev,
                        entry.content,
                        entry.content_sha256,
                        entry.updated_at_ms,
                        existing_id,
                    ],
                )?;
                Ok(next_rev)
            } else {
                let rev = entry.revision.max(1);
                tx.execute(
                    "INSERT INTO task_memory_entries (id, run_id, change_id, scope_kind, mem_key, revision, content, content_sha256, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        entry.id,
                        entry.run_id,
                        entry.change_id,
                        scope_s,
                        entry.mem_key,
                        rev,
                        entry.content,
                        entry.content_sha256,
                        entry.updated_at_ms,
                    ],
                )?;
                Ok(rev)
            }
        })
    }

    pub fn list_task_memory_entries(
        &self,
        run_id: &str,
        change_id: Option<&str>,
    ) -> StoreResult<Vec<TaskMemoryEntry>> {
        let sql = if change_id.is_some() {
            "SELECT id, run_id, change_id, scope_kind, mem_key, revision, content, content_sha256, updated_at_ms
             FROM task_memory_entries WHERE run_id = ?1 AND (change_id IS NULL OR change_id = ?2)
             ORDER BY scope_kind ASC, mem_key ASC"
        } else {
            "SELECT id, run_id, change_id, scope_kind, mem_key, revision, content, content_sha256, updated_at_ms
             FROM task_memory_entries WHERE run_id = ?1 ORDER BY scope_kind ASC, mem_key ASC"
        };
        let mut stmt = self.conn.prepare(sql)?;
        #[allow(clippy::type_complexity)]
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<(
            String,
            String,
            Option<String>,
            String,
            String,
            u32,
            String,
            String,
            i64,
        )> {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
                row.get(8)?,
            ))
        };
        let raw = if let Some(cid) = change_id {
            collect_rows(stmt.query_map(params![run_id, cid], map_row)?)?
        } else {
            collect_rows(stmt.query_map(params![run_id], map_row)?)?
        };
        let mut out = Vec::with_capacity(raw.len());
        for (
            id,
            run_id,
            change_id,
            scope_s,
            mem_key,
            revision,
            content,
            content_sha256,
            updated_at_ms,
        ) in raw
        {
            out.push(TaskMemoryEntry {
                id,
                run_id,
                change_id,
                scope_kind: decode_enum("task_memory_entries.scope_kind", &scope_s)?,
                mem_key,
                revision,
                content,
                content_sha256,
                updated_at_ms,
            });
        }
        Ok(out)
    }

    // ---- Crash-Safe Memory Awareness Journal ----

    pub fn upsert_memory_awareness_event(&self, ev: &MemoryAwarenessEvent) -> StoreResult<()> {
        let layer_s = encode_enum(&ev.target_layer)?;
        let status_s = encode_enum(&ev.status)?;
        self.with_write_tx(|tx| {
            let existing: Option<(String, String, String)> = tx
                .query_row(
                    "SELECT operation_id, proposal_id, run_id FROM memory_awareness_events WHERE id = ?1",
                    params![ev.id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            if let Some((op, prop, run)) = existing
                && (op != ev.operation_id || prop != ev.proposal_id || run != ev.run_id)
            {
                return Err(StoreError::TransitionConflict(format!(
                    "memory_awareness_event `{}` ownership mismatch",
                    ev.id
                )));
            }
            tx.execute(
                "INSERT INTO memory_awareness_events (
                    id, operation_id, revert_operation_id, proposal_id, run_id, change_id, persona_id,
                    target_layer, scope_id, rel_path, before_file_sha256, after_file_sha256,
                    revert_expected_file_sha256, promoted_block_sha256, edited_block_sha256,
                    commit_sha, revert_commit_sha, diff_markdown, status,
                    created_at_ms, acknowledged_at_ms, reverted_at_ms
                 )
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)
                 ON CONFLICT(id) DO UPDATE SET
                    revert_operation_id = COALESCE(excluded.revert_operation_id, memory_awareness_events.revert_operation_id),
                    after_file_sha256 = COALESCE(excluded.after_file_sha256, memory_awareness_events.after_file_sha256),
                    revert_expected_file_sha256 = COALESCE(excluded.revert_expected_file_sha256, memory_awareness_events.revert_expected_file_sha256),
                    edited_block_sha256 = COALESCE(excluded.edited_block_sha256, memory_awareness_events.edited_block_sha256),
                    commit_sha = COALESCE(excluded.commit_sha, memory_awareness_events.commit_sha),
                    revert_commit_sha = COALESCE(excluded.revert_commit_sha, memory_awareness_events.revert_commit_sha),
                    status = excluded.status,
                    acknowledged_at_ms = COALESCE(excluded.acknowledged_at_ms, memory_awareness_events.acknowledged_at_ms),
                    reverted_at_ms = COALESCE(excluded.reverted_at_ms, memory_awareness_events.reverted_at_ms)",
                params![
                    ev.id,
                    ev.operation_id,
                    ev.revert_operation_id,
                    ev.proposal_id,
                    ev.run_id,
                    ev.change_id,
                    ev.persona_id,
                    layer_s,
                    ev.scope_id,
                    ev.rel_path,
                    ev.before_file_sha256,
                    ev.after_file_sha256,
                    ev.revert_expected_file_sha256,
                    ev.promoted_block_sha256,
                    ev.edited_block_sha256,
                    ev.commit_sha,
                    ev.revert_commit_sha,
                    ev.diff_markdown,
                    status_s,
                    ev.created_at_ms,
                    ev.acknowledged_at_ms,
                    ev.reverted_at_ms,
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_memory_awareness_events(&self) -> StoreResult<Vec<MemoryAwarenessEvent>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, operation_id, revert_operation_id, proposal_id, run_id, change_id, persona_id,
                    target_layer, scope_id, rel_path, before_file_sha256, after_file_sha256,
                    revert_expected_file_sha256, promoted_block_sha256, edited_block_sha256,
                    commit_sha, revert_commit_sha, diff_markdown, status,
                    created_at_ms, acknowledged_at_ms, reverted_at_ms
             FROM memory_awareness_events ORDER BY created_at_ms DESC, id ASC",
        )?;
        let raw = collect_rows(stmt.query_map([], |row| {
            Ok(AwarenessRow {
                id: row.get(0)?,
                operation_id: row.get(1)?,
                revert_operation_id: row.get(2)?,
                proposal_id: row.get(3)?,
                run_id: row.get(4)?,
                change_id: row.get(5)?,
                persona_id: row.get(6)?,
                target_layer: row.get(7)?,
                scope_id: row.get(8)?,
                rel_path: row.get(9)?,
                before_file_sha256: row.get(10)?,
                after_file_sha256: row.get(11)?,
                revert_expected_file_sha256: row.get(12)?,
                promoted_block_sha256: row.get(13)?,
                edited_block_sha256: row.get(14)?,
                commit_sha: row.get(15)?,
                revert_commit_sha: row.get(16)?,
                diff_markdown: row.get(17)?,
                status: row.get(18)?,
                created_at_ms: row.get(19)?,
                acknowledged_at_ms: row.get(20)?,
                reverted_at_ms: row.get(21)?,
            })
        })?)?;
        let mut out = Vec::with_capacity(raw.len());
        for r in raw {
            out.push(MemoryAwarenessEvent {
                id: r.id,
                operation_id: r.operation_id,
                revert_operation_id: r.revert_operation_id,
                proposal_id: r.proposal_id,
                run_id: r.run_id,
                change_id: r.change_id,
                persona_id: r.persona_id,
                target_layer: decode_enum("memory_awareness_events.target_layer", &r.target_layer)?,
                scope_id: r.scope_id,
                rel_path: r.rel_path,
                before_file_sha256: r.before_file_sha256,
                after_file_sha256: r.after_file_sha256,
                revert_expected_file_sha256: r.revert_expected_file_sha256,
                promoted_block_sha256: r.promoted_block_sha256,
                edited_block_sha256: r.edited_block_sha256,
                commit_sha: r.commit_sha,
                revert_commit_sha: r.revert_commit_sha,
                diff_markdown: r.diff_markdown,
                status: decode_enum("memory_awareness_events.status", &r.status)?,
                created_at_ms: r.created_at_ms,
                acknowledged_at_ms: r.acknowledged_at_ms,
                reverted_at_ms: r.reverted_at_ms,
            });
        }
        Ok(out)
    }

    pub fn acknowledge_memory_awareness_event(
        &self,
        event_id: &str,
        acknowledged_at_ms: i64,
    ) -> StoreResult<()> {
        let updated = self.conn.execute(
            "UPDATE memory_awareness_events
             SET acknowledged_at_ms = COALESCE(acknowledged_at_ms, ?1)
             WHERE id = ?2",
            params![acknowledged_at_ms, event_id],
        )?;
        if updated != 1 {
            return Err(StoreError::NotFound {
                entity: "memory_awareness_event",
                id: event_id.to_string(),
            });
        }
        Ok(())
    }

    /// List all awareness journal rows in `pending_write` or `reverting` needing crash recovery (P1 #4).
    pub fn list_pending_awareness_recovery_events(&self) -> StoreResult<Vec<MemoryAwarenessEvent>> {
        Ok(self
            .list_memory_awareness_events()?
            .into_iter()
            .filter(|e| {
                matches!(
                    e.status,
                    MemoryAwarenessStatus::PendingWrite | MemoryAwarenessStatus::Reverting
                )
            })
            .collect())
    }

    /// Atomically finalize an applied awareness promotion (`indexed`, `commit_sha`, `after_file_sha256`),
    /// mark its source proposal `accepted`, AND upsert the updated `MemoryDoc` in FTS5 (P1 #4).
    pub fn finalize_awareness_promotion_and_upsert_doc(
        &self,
        event_id: &str,
        commit_sha: &str,
        after_file_sha256: &str,
        doc: &MemoryDoc,
    ) -> StoreResult<()> {
        let indexed_s = encode_enum(&MemoryAwarenessStatus::Indexed)?;
        let accepted_s = encode_enum(&MemoryProposalStatus::Accepted)?;
        self.with_write_tx(|tx| {
            let proposal_id: Option<String> = tx
                .query_row(
                    "SELECT proposal_id FROM memory_awareness_events WHERE id = ?1",
                    params![event_id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(proposal_id) = proposal_id else {
                return Err(StoreError::NotFound {
                    entity: "memory_awareness_event",
                    id: event_id.to_string(),
                });
            };
            tx.execute(
                "UPDATE memory_awareness_events
                 SET status = ?1, commit_sha = ?2, after_file_sha256 = ?3, rel_path = ?4
                 WHERE id = ?5",
                params![
                    indexed_s,
                    commit_sha,
                    after_file_sha256,
                    doc.rel_path,
                    event_id
                ],
            )?;
            tx.execute(
                "UPDATE memory_proposals SET status = ?1 WHERE id = ?2",
                params![accepted_s, proposal_id],
            )?;
            self.upsert_memory_doc(doc)?;
            Ok(())
        })
    }

    /// Persist `reverting` + `revert_operation_id` + `revert_expected_file_sha256` BEFORE disk mutation (P1 #4 & #6).
    pub fn mark_awareness_reverting(
        &self,
        event_id: &str,
        revert_operation_id: &str,
        revert_expected_file_sha256: &str,
    ) -> StoreResult<()> {
        let reverting_s = encode_enum(&MemoryAwarenessStatus::Reverting)?;
        let updated = self.conn.execute(
            "UPDATE memory_awareness_events
             SET status = ?1,
                 revert_operation_id = COALESCE(revert_operation_id, ?2),
                 revert_expected_file_sha256 = ?3
             WHERE id = ?4 AND status NOT IN ('reverted')",
            params![
                reverting_s,
                revert_operation_id,
                revert_expected_file_sha256,
                event_id
            ],
        )?;
        if updated != 1 {
            return Err(StoreError::TransitionConflict(format!(
                "memory_awareness_event `{event_id}` cannot enter reverting (missing or already reverted)"
            )));
        }
        Ok(())
    }

    /// Atomically finalize a completed awareness revert (`reverted`, `revert_commit_sha`, `reverted_at_ms`)
    /// AND re-index the updated `MemoryDoc` in SQLite FTS5 (P1 #4).
    pub fn finalize_awareness_revert_and_upsert_doc(
        &self,
        event_id: &str,
        revert_commit_sha: &str,
        reverted_at_ms: i64,
        doc: &MemoryDoc,
    ) -> StoreResult<()> {
        let reverted_s = encode_enum(&MemoryAwarenessStatus::Reverted)?;
        self.with_write_tx(|tx| {
            let updated = tx.execute(
                "UPDATE memory_awareness_events
                 SET status = ?1,
                     revert_commit_sha = ?2,
                     reverted_at_ms = COALESCE(reverted_at_ms, ?3)
                 WHERE id = ?4",
                params![reverted_s, revert_commit_sha, reverted_at_ms, event_id],
            )?;
            if updated != 1 {
                return Err(StoreError::NotFound {
                    entity: "memory_awareness_event",
                    id: event_id.to_string(),
                });
            }
            self.upsert_memory_doc(doc)?;
            Ok(())
        })
    }

    /// Guarded transition to `revert_conflict`: NEVER overwrites an already-`reverted` row (P1 #4)!
    pub fn mark_awareness_revert_conflict(&self, event_id: &str) -> StoreResult<bool> {
        let conflict_s = encode_enum(&MemoryAwarenessStatus::RevertConflict)?;
        let updated = self.conn.execute(
            "UPDATE memory_awareness_events
             SET status = ?1
             WHERE id = ?2 AND status NOT IN ('reverted')",
            params![conflict_s, event_id],
        )?;
        Ok(updated == 1)
    }

    /// Mark an unrecoverable `pending_write` / `reverting` awareness row as `failed` (RFC-004 §8.3 & P1 #4).
    pub fn mark_awareness_failed(&self, event_id: &str) -> StoreResult<bool> {
        let failed_s = encode_enum(&MemoryAwarenessStatus::Failed)?;
        let updated = self.conn.execute(
            "UPDATE memory_awareness_events
             SET status = ?1
             WHERE id = ?2 AND status IN ('pending_write', 'reverting')",
            params![failed_s, event_id],
        )?;
        Ok(updated == 1)
    }

    /// Simulated in-memory SQLite revert used strictly in `--demo` mode (no Git memory repo).
    pub fn mark_awareness_demo_reverted(
        &self,
        event_id: &str,
        now_ms: i64,
    ) -> StoreResult<MemoryAwarenessEvent> {
        self.with_write_tx(|tx| {
            let status_s: Option<String> = tx
                .query_row(
                    "SELECT status FROM memory_awareness_events WHERE id = ?1",
                    params![event_id],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(status_s) = status_s else {
                return Err(StoreError::NotFound {
                    entity: "memory_awareness_event",
                    id: event_id.to_string(),
                });
            };
            let current: MemoryAwarenessStatus =
                decode_enum("memory_awareness_events.status", &status_s)?;
            if current != MemoryAwarenessStatus::Indexed {
                return Err(StoreError::TransitionConflict(format!(
                    "memory_awareness_event `{event_id}` cannot be reverted from status `{status_s}`"
                )));
            }
            let reverted_s = encode_enum(&MemoryAwarenessStatus::Reverted)?;
            tx.execute(
                "UPDATE memory_awareness_events
                 SET status = ?1, revert_commit_sha = 'rev0demo1234', reverted_at_ms = ?2
                 WHERE id = ?3",
                params![reverted_s, now_ms, event_id],
            )?;
            self.list_memory_awareness_events()?
                .into_iter()
                .find(|e| e.id == event_id)
                .ok_or_else(|| StoreError::NotFound {
                    entity: "memory_awareness_event",
                    id: event_id.to_string(),
                })
        })
    }

    /// Atomically transition an existing `Queued` Requirement -> `Active` via optimistic CAS:
    /// verifies `status == 'queued'` AND that `target_repos_json` / `preferred_workflow_id` still
    /// match the snapshot observed when `start` began (preventing concurrent create/import upserts
    /// from being silently overwritten!), updates ONLY `target_repos_json`, `workflow_family`, and
    /// `status = 'active'`, and persists the new `Run`, optional singleton `Plan` + `Change`,
    /// initial `StageAttempt`, and optional initial `GateRecord` or `ExternalWait` in ONE
    /// `BEGIN IMMEDIATE` transaction.
    #[allow(clippy::too_many_arguments)]
    pub fn persist_queued_requirement_start_v2_atomic(
        &self,
        requirement_id: &str,
        expected_target_repo_ids: &[String],
        expected_preferred_workflow_id: Option<&str>,
        target_repo_ids: &[String],
        workflow_family: &str,
        run: &Run,
        singleton_plan_and_change: Option<(&Plan, &Change)>,
        attempt: &StageAttempt,
        maybe_gate: Option<&GateRecord>,
        maybe_wait: Option<&ExternalWait>,
        now_ms: i64,
    ) -> StoreResult<Requirement> {
        self.persist_queued_requirement_start_v2_atomic_checked(
            requirement_id,
            expected_target_repo_ids,
            expected_preferred_workflow_id,
            target_repo_ids,
            workflow_family,
            run,
            singleton_plan_and_change,
            attempt,
            maybe_gate,
            maybe_wait,
            now_ms,
            &[],
        )
    }

    /// Same as [`Self::persist_queued_requirement_start_v2_atomic`], plus transactional revalidation
    /// of each repository's observed `default_branch` before persisting the Run (Phase D P1 #6).
    #[allow(clippy::too_many_arguments)]
    pub fn persist_queued_requirement_start_v2_atomic_checked(
        &self,
        requirement_id: &str,
        expected_target_repo_ids: &[String],
        expected_preferred_workflow_id: Option<&str>,
        target_repo_ids: &[String],
        workflow_family: &str,
        run: &Run,
        singleton_plan_and_change: Option<(&Plan, &Change)>,
        attempt: &StageAttempt,
        maybe_gate: Option<&GateRecord>,
        maybe_wait: Option<&ExternalWait>,
        now_ms: i64,
        expected_repo_branches: &[(String, String)],
    ) -> StoreResult<Requirement> {
        self.with_write_tx(|tx| {
            Self::verify_repo_default_branches_tx(tx, expected_repo_branches)?;
            let current: Option<(String, String, Option<String>)> = tx
                .query_row(
                    "SELECT status, target_repos_json, preferred_workflow_id FROM requirements WHERE id = ?1",
                    params![requirement_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let Some((status_s, live_repos_json, live_pref_wf)) = current else {
                return Err(StoreError::NotFound {
                    entity: "requirement",
                    id: requirement_id.to_string(),
                });
            };
            if status_s != "queued" {
                return Err(StoreError::TransitionConflict(format!(
                    "requirement `{requirement_id}` is `{status_s}` and cannot be started (must be `queued`)"
                )));
            }
            let live_repos: Vec<String> = serde_json::from_str(&live_repos_json)?;
            if live_repos != expected_target_repo_ids
                || live_pref_wf.as_deref() != expected_preferred_workflow_id
            {
                return Err(StoreError::TransitionConflict(format!(
                    "requirement `{requirement_id}` was concurrently modified before start completed; retry start"
                )));
            }
            let repos_json = serde_json::to_string(target_repo_ids)?;
            let updated = tx.execute(
                "UPDATE requirements
                 SET target_repos_json = ?1, workflow_family = ?2, status = 'active'
                 WHERE id = ?3 AND status = 'queued'",
                params![repos_json, workflow_family, requirement_id],
            )?;
            if updated == 0 {
                return Err(StoreError::TransitionConflict(format!(
                    "requirement `{requirement_id}` transitioned out of `queued` concurrently"
                )));
            }
            self.verify_run_workflow_harnesses_exist(run, attempt)?;
            self.upsert_run(run)?;
            if let Some((plan, change)) = singleton_plan_and_change {
                self.upsert_plan(plan)?;
                self.upsert_change(change)?;
            }
            if let Some(gate) = maybe_gate {
                self.open_human_stage_and_gate_atomic(attempt, gate, now_ms)?;
            } else if let Some(wait) = maybe_wait {
                self.open_wait_stage_and_external_wait_atomic(attempt, wait, now_ms)?;
            } else {
                self.upsert_stage_attempt(attempt)?;
            }
            self.get_requirement(requirement_id)?.ok_or_else(|| StoreError::NotFound {
                entity: "requirement",
                id: requirement_id.to_string(),
            })
        })
    }

    /// Atomically apply an `enqueue` workspace & delivery transition across Requirement, Run,
    /// and any implicit singleton Plan + Change inside ONE `BEGIN IMMEDIATE` transaction (P1 #3).
    #[allow(clippy::too_many_arguments)]
    pub fn apply_enqueue_workspace_transition_atomic(
        &self,
        run_id: &str,
        requirement_id: &str,
        requirement_title: &str,
        new_repo_ids: &[String],
        new_workspace: &RequirementWorkspace,
        now_materialized: bool,
        updated_workflow_yaml: Option<&str>,
        updated_workflow_params: Option<&std::collections::BTreeMap<String, WorkflowParamValue>>,
        updated_pinned_delivery_modes: Option<&std::collections::BTreeMap<String, DeliveryMode>>,
        updated_auto_merge_when_green: Option<bool>,
        branch_strategy: BranchStrategy,
        now_ms: i64,
    ) -> StoreResult<()> {
        new_workspace.validate()?;
        self.with_write_tx(|tx| {
            let repos_json = serde_json::to_string(new_repo_ids)?;
            tx.execute(
                "UPDATE requirements SET target_repos_json = ?1 WHERE id = ?2",
                params![repos_json, requirement_id],
            )?;
            self.update_run_workspace_state(
                run_id,
                new_workspace,
                now_materialized,
                updated_workflow_yaml,
                now_ms,
            )?;
            if let Some(params_map) = updated_workflow_params {
                let params_json = serde_json::to_string(params_map)?;
                tx.execute(
                    "UPDATE runs SET workflow_params_json = ?1 WHERE id = ?2",
                    params![params_json, run_id],
                )?;
            }
            if let Some(pinned_map) = updated_pinned_delivery_modes {
                let pinned_json = serde_json::to_string(pinned_map)?;
                tx.execute(
                    "UPDATE runs SET pinned_delivery_modes_json = ?1 WHERE id = ?2",
                    params![pinned_json, run_id],
                )?;
            }
            if let Some(auto_merge) = updated_auto_merge_when_green {
                tx.execute(
                    "UPDATE runs SET auto_merge_when_green = ?1 WHERE id = ?2",
                    params![i64::from(auto_merge), run_id],
                )?;
            }
            if let Some(mut active_plan) = self.get_active_plan(run_id)?
                && active_plan.implicit
            {
                active_plan.plan_yaml = format!(
                    "plan_version: 1\nsummary: {:?}\nchanges:\n  - id: default\n    title: {:?}\n    target_repos: {:?}\n",
                    requirement_title, requirement_title, new_repo_ids
                );
                self.upsert_plan(&active_plan)?;
                for mut ch in self.list_changes(Some(run_id), Some(&active_plan.id))? {
                    ch.target_repos = new_repo_ids.to_vec();
                    ch.workspace = new_workspace.clone();
                    ch.branch_strategy = branch_strategy;
                    ch.updated_at_ms = now_ms;
                    self.upsert_change(&ch)?;
                }
            }
            Ok(())
        })
    }

    /// Atomically persist a Workflow v2 requirement start (`Requirement`, `Run`, optional implicit
    /// singleton `Plan` + `Change`, initial `StageAttempt`, and optional initial `GateRecord` or
    /// `ExternalWait`) in ONE `BEGIN IMMEDIATE` transaction so a concurrently deleted persona rolls
    /// back all rows cleanly (P1-2).
    #[allow(clippy::too_many_arguments)]
    pub fn persist_requirement_start_v2_atomic(
        &self,
        requirement: &Requirement,
        run: &Run,
        singleton_plan_and_change: Option<(&Plan, &Change)>,
        attempt: &StageAttempt,
        maybe_gate: Option<&GateRecord>,
        maybe_wait: Option<&ExternalWait>,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.persist_requirement_start_v2_atomic_checked(
            requirement,
            run,
            singleton_plan_and_change,
            attempt,
            maybe_gate,
            maybe_wait,
            now_ms,
            &[],
        )
    }

    /// Same as [`Self::persist_requirement_start_v2_atomic`], plus transactional revalidation
    /// of each repository's observed `default_branch` before persisting the Run (Phase D P1 #6).
    #[allow(clippy::too_many_arguments)]
    pub fn persist_requirement_start_v2_atomic_checked(
        &self,
        requirement: &Requirement,
        run: &Run,
        singleton_plan_and_change: Option<(&Plan, &Change)>,
        attempt: &StageAttempt,
        maybe_gate: Option<&GateRecord>,
        maybe_wait: Option<&ExternalWait>,
        now_ms: i64,
        expected_repo_branches: &[(String, String)],
    ) -> StoreResult<()> {
        self.with_write_tx(|tx| {
            Self::verify_repo_default_branches_tx(tx, expected_repo_branches)?;
            self.verify_run_workflow_harnesses_exist(run, attempt)?;
            self.upsert_requirement(requirement)?;
            self.upsert_run(run)?;
            if let Some((plan, change)) = singleton_plan_and_change {
                self.upsert_plan(plan)?;
                self.upsert_change(change)?;
            }
            if let Some(gate) = maybe_gate {
                self.open_human_stage_and_gate_atomic(attempt, gate, now_ms)?;
            } else if let Some(wait) = maybe_wait {
                self.open_wait_stage_and_external_wait_atomic(attempt, wait, now_ms)?;
            } else {
                self.upsert_stage_attempt(attempt)?;
            }
            Ok(())
        })
    }

    /// Atomically persist a zero-harness `kind: human` StageAttempt AND register its coordinator-only
    /// `HumanStageDecision` gate + set Run/Change status to `WaitingForHuman` in ONE tx (P0 #3).
    pub fn open_human_stage_and_gate_atomic(
        &self,
        attempt: &StageAttempt,
        gate: &GateRecord,
        now_ms: i64,
    ) -> StoreResult<()> {
        if attempt.stage_kind != StageKind::Human || gate.gate_type != GateType::HumanStageDecision
        {
            return Err(StoreError::TransitionConflict(
                "open_human_stage_and_gate_atomic requires StageKind::Human + GateType::HumanStageDecision".into(),
            ));
        }
        self.with_write_tx(|tx| {
            self.upsert_stage_attempt(attempt)?;
            let _ = self.register_gate_request(gate)?;
            let wait_run = encode_enum(&RunStatus::WaitingForHuman)?;
            if let Some(ref cid) = attempt.change_id {
                let wait_ch = encode_enum(&ChangeStatus::WaitingForHuman)?;
                tx.execute(
                    "UPDATE changes SET status = ?1, current_stage = ?2, updated_at_ms = ?3
                     WHERE id = ?4 AND run_id = ?5",
                    params![wait_ch, attempt.stage_id, now_ms, cid, attempt.run_id],
                )?;
                let changes = self.list_changes(Some(&attempt.run_id), None)?;
                let agg = encode_enum(&aggregate_run_status_from_changes(&changes))?;
                tx.execute(
                    "UPDATE runs SET status = ?1, updated_at_ms = ?2 WHERE id = ?3",
                    params![agg, now_ms, attempt.run_id],
                )?;
            } else {
                tx.execute(
                    "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                    params![wait_run, attempt.stage_id, now_ms, attempt.run_id],
                )?;
            }
            Ok(())
        })
    }

    /// Atomically park an admitted/queued `kind: harness` StageAttempt in `WaitingForHuman`,
    /// releasing its `admitted_at_ms` capacity slot and registering a coordinator-only
    /// `GateType::HarnessSelection` gate (Phase B). Zero tokens spent, zero Rex panes spawned.
    #[allow(clippy::too_many_arguments)]
    pub fn park_attempt_for_harness_selection_gate(
        &self,
        run_id: &str,
        attempt_id: &str,
        change_id: Option<&str>,
        stage_id: &str,
        record_schedule_loop_intent: bool,
        gate: &GateRecord,
        now_ms: i64,
    ) -> StoreResult<()> {
        if gate.gate_type != GateType::HarnessSelection {
            return Err(StoreError::TransitionConflict(
                "park_attempt_for_harness_selection_gate requires GateType::HarnessSelection"
                    .into(),
            ));
        }
        gate.validate()
            .map_err(|e| StoreError::CorruptRecord(e.to_string()))?;

        self.with_write_tx(|tx| {
            let run_status_s: String = tx
                .query_row("SELECT status FROM runs WHERE id = ?1", params![run_id], |r| {
                    r.get(0)
                })
                .optional()?
                .ok_or_else(|| StoreError::NotFound {
                    entity: "run",
                    id: run_id.to_string(),
                })?;
            let run_status: RunStatus = decode_enum("runs.status", &run_status_s)?;
            if matches!(
                run_status,
                RunStatus::Cancelled | RunStatus::Failed | RunStatus::Completed
            ) {
                return Err(StoreError::TransitionConflict(format!(
                    "run `{run_id}` is already terminal (`{run_status:?}`); cannot inject HarnessSelection gate"
                )));
            }

            let att_status_s: String = tx
                .query_row(
                    "SELECT status FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
                    params![attempt_id, run_id],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or_else(|| StoreError::NotFound {
                    entity: "stage_attempt",
                    id: attempt_id.to_string(),
                })?;
            let att_status: StageAttemptStatus =
                decode_enum("stage_attempts.status", &att_status_s)?;
            if matches!(
                att_status,
                StageAttemptStatus::PausedForTakeover
                    | StageAttemptStatus::Succeeded
                    | StageAttemptStatus::Failed
                    | StageAttemptStatus::Aborted
            ) {
                return Err(StoreError::TransitionConflict(format!(
                    "attempt `{attempt_id}` is `{att_status:?}` and cannot be parked for HarnessSelection"
                )));
            }

            let wait_att = encode_enum(&StageAttemptStatus::WaitingForHuman)?;
            tx.execute(
                "UPDATE stage_attempts
                 SET status = ?1, admitted_at_ms = NULL, spawn_started_at_ms = NULL
                 WHERE id = ?2 AND run_id = ?3",
                params![wait_att, attempt_id, run_id],
            )?;
            let _ = self.register_gate_request(gate)?;

            let wait_run = encode_enum(&RunStatus::WaitingForHuman)?;
            if let Some(cid) = change_id {
                let wait_ch = encode_enum(&ChangeStatus::WaitingForHuman)?;
                tx.execute(
                    "UPDATE changes SET status = ?1, current_stage = ?2, updated_at_ms = ?3
                     WHERE id = ?4 AND run_id = ?5",
                    params![wait_ch, stage_id, now_ms, cid, run_id],
                )?;
                let changes = self.list_changes(Some(run_id), None)?;
                let agg = encode_enum(&aggregate_run_status_from_changes(&changes))?;
                tx.execute(
                    "UPDATE runs SET status = ?1, updated_at_ms = ?2 WHERE id = ?3",
                    params![agg, now_ms, run_id],
                )?;
                if record_schedule_loop_intent {
                    // Freed a concurrency slot in a ChangeLoop: enqueue replenishment so an
                    // independent ready Change can immediately claim the freed slot!
                    let payload = serde_json::json!({ "kind": "schedule_loop" }).to_string();
                    self.upsert_task_memory_entry(&TaskMemoryEntry {
                        id: format!("tm-sched-{run_id}"),
                        run_id: run_id.to_string(),
                        change_id: None,
                        scope_kind: TaskMemoryScopeKind::Initiative,
                        mem_key: "control/pending_action/schedule_loop".into(),
                        revision: 1,
                        content_sha256: format!("{:064x}", now_ms as u64),
                        content: payload,
                        updated_at_ms: now_ms,
                    })?;
                }
            } else {
                tx.execute(
                    "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                    params![wait_run, stage_id, now_ms, run_id],
                )?;
            }
            Ok(())
        })
    }

    /// Atomically validate and resolve a pending coordinator-only `GateType::HarnessSelection` gate,
    /// stamp `chosen_harness_id` onto the parked `StageAttempt` (and optionally `Run.harness_id`
    /// when `apply_to_run` is true), and re-queue the attempt for immediate dispatch (Phase B).
    pub fn resolve_harness_selection_gate_atomic(
        &self,
        gate_id: &str,
        chosen_harness_id: &str,
        apply_to_run: bool,
        response: &serde_json::Value,
        now_ms: i64,
    ) -> StoreResult<(String, String)> {
        let clean = chosen_harness_id.trim();
        validate_safe_domain_id(clean, "harness_id").map_err(StoreError::CorruptRecord)?;

        self.with_write_tx(|tx| {
            let gate = self
                .list_gates(false)?
                .into_iter()
                .find(|g| g.id == gate_id)
                .ok_or_else(|| StoreError::NotFound {
                    entity: "gate",
                    id: gate_id.to_string(),
                })?;
            if gate.gate_type != GateType::HarnessSelection {
                return Err(StoreError::TransitionConflict(format!(
                    "gate `{gate_id}` is `{:?}`, not `HarnessSelection`",
                    gate.gate_type
                )));
            }
            if gate.status == GateStatus::Resolved {
                if gate.response.as_ref() == Some(response) {
                    // Replay-safe idempotency: identical response returns success without
                    // repeating binding mutations or spawning a second Rex pane.
                    return Ok((gate.run_id, gate.attempt_id));
                }
                return Err(StoreError::GateConflict {
                    gate_id: gate_id.to_string(),
                    reason: "gate is already resolved with a different response".into(),
                });
            }
            if gate.status != GateStatus::Pending {
                return Err(StoreError::GateConflict {
                    gate_id: gate_id.to_string(),
                    reason: format!("gate is already `{:?}`", gate.status),
                });
            }
            let GatePayload::HarnessSelection {
                ref persona_id,
                allow_apply_to_run,
                ..
            } = gate.request
            else {
                return Err(StoreError::CorruptRecord(format!(
                    "gate `{gate_id}` payload mismatch"
                )));
            };
            if apply_to_run && !allow_apply_to_run {
                return Err(StoreError::TransitionConflict(format!(
                    "gate `{gate_id}` does not allow applying harness selection to the rest of the run"
                )));
            }

            let run = self
                .list_runs()?
                .into_iter()
                .find(|r| r.id == gate.run_id)
                .ok_or_else(|| StoreError::NotFound {
                    entity: "run",
                    id: gate.run_id.clone(),
                })?;
            if matches!(
                run.status,
                RunStatus::Cancelled
                    | RunStatus::Failed
                    | RunStatus::Completed
                    | RunStatus::PausedForTakeover
                    | RunStatus::NeedsIntervention
            ) {
                return Err(StoreError::TransitionConflict(format!(
                    "run `{}` is in status `{:?}` and cannot resolve HarnessSelection gate",
                    run.id, run.status
                )));
            }

            // Verify target attempt is still a current, unconsumed, pre-spawn WaitingForHuman harness attempt!
            let (att_consumed, att_row) = {
                let consumed: Option<i64> = tx
                    .query_row(
                        "SELECT consumed_at_ms FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
                        params![gate.attempt_id, gate.run_id],
                        |r| r.get(0),
                    )
                    .optional()?
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "stage_attempt",
                        id: gate.attempt_id.clone(),
                    })?;
                let row = self
                    .list_stage_attempts(Some(&gate.run_id))?
                    .into_iter()
                    .find(|a| a.id == gate.attempt_id)
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "stage_attempt",
                        id: gate.attempt_id.clone(),
                    })?;
                (consumed, row)
            };
            if att_consumed.is_some()
                || att_row.stage_kind != StageKind::Harness
                || att_row.status != StageAttemptStatus::WaitingForHuman
                || att_row.mux_handle.is_some()
            {
                return Err(StoreError::TransitionConflict(format!(
                    "attempt `{}` is no longer an eligible pre-spawn WaitingForHuman harness attempt (status={:?}, has_mux={}, consumed={})",
                    att_row.id,
                    att_row.status,
                    att_row.mux_handle.is_some(),
                    att_consumed.is_some()
                )));
            }
            if let Some(ref cid) = att_row.change_id {
                let active_plan_id = self.get_active_plan(&gate.run_id)?.map(|p| p.id);
                let ch = self
                    .list_changes(Some(&gate.run_id), None)?
                    .into_iter()
                    .find(|c| c.id == *cid)
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "change",
                        id: cid.clone(),
                    })?;
                if active_plan_id.as_deref() != Some(ch.plan_id.as_str()) {
                    return Err(StoreError::TransitionConflict(format!(
                        "change `{cid}` does not belong to the active Plan for run `{}`",
                        gate.run_id
                    )));
                }
                if matches!(
                    ch.status,
                    ChangeStatus::PausedForTakeover
                        | ChangeStatus::NeedsIntervention
                        | ChangeStatus::Merged
                        | ChangeStatus::Superseded
                        | ChangeStatus::Cancelled
                ) {
                    return Err(StoreError::TransitionConflict(format!(
                        "change `{cid}` is `{:?}` and cannot resolve HarnessSelection gate",
                        ch.status
                    )));
                }
            }

            // Revalidate chosen harness inside the write transaction: exists, Pi kind, allowed by
            // `run.node_id`, supports `persona_id`, and has non-empty effective models for `persona_id`!
            self.verify_workflow_harness_exists(clean)?;
            let profile = match self.get_harness_profile(clean)? {
                Some(p) => p,
                None if clean == DEFAULT_HARNESS_ID => builtin_pi_plain_profile(),
                None => {
                    return Err(StoreError::NotFound {
                        entity: "harness_profile",
                        id: clean.to_string(),
                    });
                }
            };
            let node = self
                .list_nodes()?
                .into_iter()
                .find(|n| n.id == run.node_id);
            let node_group = match run.node_group_id.as_deref() {
                Some(gid) => Some(self.get_node_group(gid)?.ok_or_else(|| {
                    StoreError::TransitionConflict(format!(
                        "persisted node group `{gid}` for run `{}` is missing (failing closed)",
                        run.id
                    ))
                })?),
                None => None,
            };
            let effective_allowlist =
                EffectiveHarnessAllowlist::compute(node.as_ref(), node_group.as_ref());
            if !effective_allowlist.allows(&profile.id) {
                return Err(StoreError::TransitionConflict(format!(
                    "pinned node `{}` (group={:?}) does not allow harness `{}`",
                    run.node_id.as_str(),
                    run.node_group_id,
                    profile.id
                )));
            }
            if !profile.supports_persona(persona_id) {
                return Err(StoreError::TransitionConflict(format!(
                    "harness `{}` declines persona `{persona_id}`",
                    profile.id
                )));
            }
            let persona = self.get_persona(persona_id)?.ok_or_else(|| StoreError::NotFound {
                entity: "persona",
                id: persona_id.clone(),
            })?;
            if profile.effective_models_for_persona(&persona).is_empty() {
                return Err(StoreError::TransitionConflict(format!(
                    "harness `{}` has no models configured for persona `{persona_id}`",
                    profile.id
                )));
            }

            let resp_json = serde_json::to_string(response)?;
            let resolved_s = encode_enum(&GateStatus::Resolved)?;
            let updated_gate = tx.execute(
                "UPDATE gates
                 SET status = ?1, response_json = ?2, resolved_at_ms = ?3, consumed_at_ms = ?3
                 WHERE id = ?4 AND status = 'pending'",
                params![resolved_s, resp_json, now_ms, gate_id],
            )?;
            if updated_gate == 0 {
                return Err(StoreError::GateConflict {
                    gate_id: gate_id.to_string(),
                    reason: "gate was already resolved concurrently".into(),
                });
            }

            let queued_att = encode_enum(&StageAttemptStatus::Queued)?;
            tx.execute(
                "UPDATE stage_attempts
                 SET harness_id = ?1, status = ?2, admitted_at_ms = NULL, spawn_started_at_ms = NULL
                 WHERE id = ?3 AND run_id = ?4",
                params![profile.id, queued_att, gate.attempt_id, gate.run_id],
            )?;

            if apply_to_run {
                tx.execute(
                    "UPDATE runs SET harness_id = ?1, updated_at_ms = ?2 WHERE id = ?3",
                    params![profile.id, now_ms, gate.run_id],
                )?;
            }

            let att = self
                .list_stage_attempts(Some(&gate.run_id))?
                .into_iter()
                .find(|a| a.id == gate.attempt_id);
            if let Some(cid) = att.as_ref().and_then(|a| a.change_id.as_deref()) {
                let queued_ch = encode_enum(&ChangeStatus::Running)?;
                tx.execute(
                    "UPDATE changes SET status = ?1, updated_at_ms = ?2
                     WHERE id = ?3 AND run_id = ?4",
                    params![queued_ch, now_ms, cid, gate.run_id],
                )?;
                let changes = self.list_changes(Some(&gate.run_id), None)?;
                let agg = encode_enum(&aggregate_run_status_from_changes(&changes))?;
                tx.execute(
                    "UPDATE runs SET status = ?1, updated_at_ms = ?2 WHERE id = ?3",
                    params![agg, now_ms, gate.run_id],
                )?;
            } else {
                let queued_run = encode_enum(&RunStatus::Queued)?;
                tx.execute(
                    "UPDATE runs SET status = ?1, updated_at_ms = ?2 WHERE id = ?3",
                    params![queued_run, now_ms, gate.run_id],
                )?;
            }

            Ok((gate.run_id, gate.attempt_id))
        })
    }

    /// Atomically persist a zero-harness `kind: wait` StageAttempt AND register its `ExternalWait`
    /// + set Run/Change status to `WaitingForExternal` in ONE tx (P0 #1).
    pub fn open_wait_stage_and_external_wait_atomic(
        &self,
        attempt: &StageAttempt,
        wait: &ExternalWait,
        now_ms: i64,
    ) -> StoreResult<()> {
        if attempt.stage_kind != StageKind::Wait {
            return Err(StoreError::TransitionConflict(
                "open_wait_stage_and_external_wait_atomic requires StageKind::Wait".into(),
            ));
        }
        self.with_write_tx(|tx| {
            self.upsert_stage_attempt(attempt)?;
            self.upsert_external_wait(wait)?;
            if let Some(ref cid) = attempt.change_id {
                let wait_ch = encode_enum(&ChangeStatus::WaitingForExternal)?;
                tx.execute(
                    "UPDATE changes SET status = ?1, current_stage = ?2, updated_at_ms = ?3
                     WHERE id = ?4 AND run_id = ?5",
                    params![wait_ch, attempt.stage_id, now_ms, cid, attempt.run_id],
                )?;
                let changes = self.list_changes(Some(&attempt.run_id), None)?;
                let agg = encode_enum(&aggregate_run_status_from_changes(&changes))?;
                tx.execute(
                    "UPDATE runs SET status = ?1, updated_at_ms = ?2 WHERE id = ?3",
                    params![agg, now_ms, attempt.run_id],
                )?;
            } else {
                let wait_run = encode_enum(&RunStatus::WaitingForExternal)?;
                tx.execute(
                    "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                    params![wait_run, attempt.stage_id, now_ms, attempt.run_id],
                )?;
            }
            Ok(())
        })
    }

    /// Atomically consume a completed parent attempt AND open a `StageKind::Human` attempt +
    /// `HumanStageDecision` gate (plus optional durable `control/pending_action/schedule_loop`
    /// intent when entering a ChangeLoop-scoped Human stage frees a Change harness slot — P0 #4 & P1 #3).
    /// Atomically promote an active `Plan` from `rebase_on_main` to `stacked` mid-run
    /// (`POST /api/runs/{id}/stack-next` — Track 2C / Locked Decision #8):
    /// 1. Validates Run is advanceable & NOT `PausedForTakeover | NeedsIntervention | Paused`.
    /// 2. Validates Active `Plan` exists with zero pending human gates, zero `PausedForTakeover`
    ///    Changes/Attempts, zero `RestackState::Conflict` PRs, >= 1 Change parked in
    ///    `WaitingForExternal` with verified `expected_head_sha`, and >= 1 `Queued` successor Change.
    /// 3. Persists `branch_strategy: stacked` into `active_plan.delivery_override_json` (preserving
    ///    any existing `execution` / `max_concurrent_changes`), promotes all `Queued` Changes to
    ///    `BranchStrategy::Stacked`, records an audit `RunComment`, and writes durable
    ///    `control/pending_action/schedule_loop` in ONE `BEGIN IMMEDIATE` transaction!
    pub fn promote_active_plan_to_stacked_atomic(
        &self,
        run_id: &str,
        now_ms: i64,
    ) -> StoreResult<(String, Vec<String>)> {
        self.with_write_tx(|tx| {
            let (run_status_s, req_id): (String, String) = tx
                .query_row(
                    "SELECT status, requirement_id FROM runs WHERE id = ?1",
                    params![run_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .ok_or_else(|| StoreError::NotFound {
                    entity: "run",
                    id: run_id.to_string(),
                })?;
            let run_status: RunStatus = decode_enum("runs.status", &run_status_s)?;
            if matches!(
                run_status,
                RunStatus::PausedForTakeover
                    | RunStatus::NeedsIntervention
                    | RunStatus::Paused
                    | RunStatus::Completed
                    | RunStatus::Failed
                    | RunStatus::Cancelled
            ) {
                return Err(StoreError::TransitionConflict(format!(
                    "cannot promote run `{run_id}` to stacked while status is `{run_status:?}`"
                )));
            }
            let has_pending_gate = self
                .list_gates(true)?
                .iter()
                .any(|g| g.run_id == run_id && g.status == GateStatus::Pending);
            if has_pending_gate {
                return Err(StoreError::TransitionConflict(
                    "cannot promote run to stacked while a human gate is pending".into(),
                ));
            }
            let any_paused_att = self
                .list_stage_attempts(Some(run_id))?
                .iter()
                .any(|a| a.status == StageAttemptStatus::PausedForTakeover);
            if any_paused_att {
                return Err(StoreError::TransitionConflict(
                    "cannot promote run to stacked while Human Takeover is active".into(),
                ));
            }

            let mut active_plan = self.get_active_plan(run_id)?.ok_or_else(|| {
                StoreError::TransitionConflict(format!("run `{run_id}` has no active Plan"))
            })?;
            let changes = self.list_changes(Some(run_id), Some(&active_plan.id))?;
            if changes
                .iter()
                .any(|c| c.status == ChangeStatus::PausedForTakeover)
            {
                return Err(StoreError::TransitionConflict(
                    "cannot promote run to stacked while a Change is PausedForTakeover".into(),
                ));
            }
            let all_prs = self.list_change_repo_prs(None)?;
            let plan_prs: Vec<&ChangeRepoPr> = all_prs
                .iter()
                .filter(|p| p.run_id == run_id && p.plan_id == active_plan.id)
                .collect();
            if plan_prs
                .iter()
                .any(|p| p.restack_state == RestackState::Conflict)
            {
                return Err(StoreError::TransitionConflict(
                    "cannot promote run to stacked while an active PR has a restack conflict".into(),
                ));
            }

            let has_waiting_predecessor = changes.iter().any(|c| {
                c.status == ChangeStatus::WaitingForExternal
                    && !c.target_repos.is_empty()
                    && c.target_repos.iter().all(|rid| {
                        plan_prs.iter().any(|p| {
                            p.change_id == c.id
                                && p.repo_id == *rid
                                && p.expected_head_sha
                                    .as_deref()
                                    .is_some_and(|s| !s.trim().is_empty())
                        })
                    })
            });
            if !has_waiting_predecessor {
                return Err(StoreError::TransitionConflict(
                    "Stack Next Change Now requires a predecessor Change parked in PR review wait with a verified head SHA".into(),
                ));
            }

            let queued_changes: Vec<Change> = changes
                .into_iter()
                .filter(|c| c.status == ChangeStatus::Queued)
                .collect();
            if queued_changes.is_empty() {
                return Err(StoreError::TransitionConflict(
                    "no Queued successor Changes remain in the active Plan to stack".into(),
                ));
            }

            // Merge `branch_strategy: "stacked"` into `delivery_override_json` while preserving any
            // existing `execution` / `max_concurrent_changes` fields!
            let mut ov_obj = active_plan
                .delivery_override_json
                .as_deref()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            ov_obj.insert(
                "branch_strategy".into(),
                serde_json::Value::String("stacked".into()),
            );
            active_plan.delivery_override_json =
                Some(serde_json::Value::Object(ov_obj).to_string());
            self.upsert_plan(&active_plan)?;

            let mut promoted_ids = Vec::with_capacity(queued_changes.len());
            for mut ch in queued_changes {
                ch.branch_strategy = BranchStrategy::Stacked;
                ch.updated_at_ms = now_ms;
                promoted_ids.push(ch.id.clone());
                self.upsert_change(&ch)?;
            }

            // Durable audit trail in `run_comments`!
            self.insert_run_comment(&RunComment {
                id: format!("rc-{}", uuid::Uuid::new_v4().simple()),
                run_id: run_id.to_string(),
                requirement_id: req_id,
                stage_id: Some("pr_review_wait".into()),
                attempt_id: None,
                body: format!(
                    "Operator promoted active Plan v{} to stacked delivery mid-run (Stack Next Change Now; {} queued Change(s) promoted).",
                    active_plan.version,
                    promoted_ids.len()
                ),
                created_at_ms: now_ms,
            })?;

            // Durable crash-safe `schedule_loop` intent!
            let intent_content = serde_json::json!({ "kind": "schedule_loop" }).to_string();
            self.upsert_task_memory_entry(&TaskMemoryEntry {
                id: format!("tm-stack-{}", uuid::Uuid::new_v4().simple()),
                run_id: run_id.to_string(),
                change_id: None,
                scope_kind: TaskMemoryScopeKind::Initiative,
                mem_key: "control/pending_action/schedule_loop".into(),
                content: intent_content,
                content_sha256: format!("stack-promote-{run_id}-{now_ms}"),
                revision: 1,
                updated_at_ms: now_ms,
            })?;

            Ok((active_plan.id, promoted_ids))
        })
    }

    /// Atomically retire a Change's stale `WaitingForExternal` wait after a Git-clean restack
    /// and enqueue a local `test_review` verification attempt (`verify_after_restack` — Track 2C).
    /// Returns `Ok(true)` if enqueued, or `Ok(false)` if the Run/Change is paused, non-waiting,
    /// or no longer on the active Plan.
    pub fn enqueue_post_restack_verify_attempt_atomic(
        &self,
        run_id: &str,
        change_id: &str,
        next_attempt: &StageAttempt,
        now_ms: i64,
    ) -> StoreResult<bool> {
        self.with_write_tx(|tx| {
            let run_status_s: Option<String> = tx
                .query_row(
                    "SELECT status FROM runs WHERE id = ?1",
                    params![run_id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(rs) = run_status_s else {
                return Ok(false);
            };
            let run_status: RunStatus = decode_enum("runs.status", &rs)?;
            if matches!(
                run_status,
                RunStatus::PausedForTakeover
                    | RunStatus::NeedsIntervention
                    | RunStatus::Paused
                    | RunStatus::Completed
                    | RunStatus::Failed
                    | RunStatus::Cancelled
            ) {
                return Ok(false);
            }
            let active_plan_id = self.get_active_plan(run_id)?.map(|p| p.id);
            let Some(mut ch) = self
                .list_changes(Some(run_id), None)?
                .into_iter()
                .find(|c| c.id == change_id)
            else {
                return Ok(false);
            };
            if active_plan_id.as_deref() != Some(ch.plan_id.as_str())
                || ch.status != ChangeStatus::WaitingForExternal
            {
                return Ok(false);
            }
            let attempts = self.list_stage_attempts(Some(run_id))?;
            if attempts.iter().any(|a| {
                a.status == StageAttemptStatus::PausedForTakeover
                    && (a.change_id.is_none() || a.change_id.as_deref() == Some(change_id))
            }) {
                return Ok(false);
            }
            // P0 #3: Never enqueue while ANY non-wait attempt is active on this Change OR any
            // pending human gate exists on this Run!
            if attempts.iter().any(|a| {
                a.change_id.as_deref() == Some(change_id)
                    && a.stage_kind != StageKind::Wait
                    && matches!(
                        a.status,
                        StageAttemptStatus::Queued
                            | StageAttemptStatus::Running
                            | StageAttemptStatus::WaitingForHuman
                            | StageAttemptStatus::PausedForTakeover
                    )
            }) {
                return Ok(false);
            }
            if self
                .list_gates(true)?
                .iter()
                .any(|g| g.run_id == run_id && g.status == GateStatus::Pending)
            {
                return Ok(false);
            }

            // P0 #2: Require durable `control/post_restack_verify` obligation AND ALL active-plan
            // PRs for `change_id` to be `RestackState::Idle` before launching `test_review`,
            // binding the launched attempt_id to the complete current set of repo SHAs!
            let ch_prs: Vec<ChangeRepoPr> = self
                .list_change_repo_prs(Some(change_id))?
                .into_iter()
                .filter(|p| p.run_id == run_id && p.plan_id == ch.plan_id)
                .collect();
            if ch_prs.is_empty() || ch_prs.iter().any(|p| p.restack_state != RestackState::Idle) {
                return Ok(false);
            }
            let obligation = self
                .list_task_memory_entries(run_id, Some(change_id))?
                .into_iter()
                .find(|e| e.mem_key == "control/post_restack_verify");
            if obligation.is_none() {
                return Ok(false);
            }

            let mut bound_heads: std::collections::BTreeMap<String, String> =
                std::collections::BTreeMap::new();
            for p in &ch_prs {
                let sha = p
                    .expected_head_sha
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default();
                if sha.is_empty() {
                    return Ok(false);
                }
                bound_heads.insert(p.repo_id.clone(), sha.to_string());
            }

            // Update `control/post_restack_verify` atomically with `attempt_id` + complete `expected_heads`!
            let payload = serde_json::json!({
                "attempt_id": next_attempt.id,
                "expected_heads": bound_heads,
            })
            .to_string();
            self.upsert_task_memory_entry(&TaskMemoryEntry {
                id: obligation
                    .map(|o| o.id)
                    .unwrap_or_else(|| format!("tm-prv-{}", uuid::Uuid::new_v4().simple())),
                run_id: run_id.to_string(),
                change_id: Some(change_id.to_string()),
                scope_kind: TaskMemoryScopeKind::Change,
                mem_key: "control/post_restack_verify".into(),
                content: payload,
                content_sha256: format!("prv-{}-{}", next_attempt.id, now_ms),
                revision: 1,
                updated_at_ms: now_ms,
            })?;

            // Retire any active pending `ExternalWait` belonging to `change_id` cleanly!
            let pending_waits = self.list_external_waits(Some(run_id), true)?;
            for w in pending_waits {
                let owned_by_change = attempts.iter().any(|a| {
                    a.id == w.attempt_id
                        && a.stage_kind == StageKind::Wait
                        && a.change_id.as_deref() == Some(change_id)
                });
                if owned_by_change {
                    tx.execute(
                        "UPDATE external_waits
                         SET status = 'resolved', resolved_at_ms = COALESCE(resolved_at_ms, ?1),
                             consumed_at_ms = COALESCE(consumed_at_ms, ?1)
                         WHERE id = ?2 AND run_id = ?3",
                        params![now_ms, w.id, run_id],
                    )?;
                    tx.execute(
                        "UPDATE stage_attempts
                         SET status = 'succeeded', consumed_at_ms = COALESCE(consumed_at_ms, ?1),
                             ended_at_ms = COALESCE(ended_at_ms, ?1)
                         WHERE id = ?2 AND run_id = ?3",
                        params![now_ms, w.attempt_id, run_id],
                    )?;
                }
            }

            self.upsert_stage_attempt(next_attempt)?;
            ch.status = ChangeStatus::Running;
            ch.current_stage = Some(next_attempt.stage_id.clone());
            ch.updated_at_ms = now_ms;
            self.upsert_change(&ch)?;
            let all_changes = self.list_changes(Some(run_id), Some(&ch.plan_id))?;
            let agg_s = encode_enum(&aggregate_run_status_from_changes(&all_changes))?;
            tx.execute(
                "UPDATE runs SET status = ?1, updated_at_ms = ?2 WHERE id = ?3",
                params![agg_s, now_ms, run_id],
            )?;
            Ok(true)
        })
    }

    /// Atomically persist all locally-delivered `ChangeRepoPr` rows, verify Run/Plan/Change/Takeover
    /// & gate/attempt invariants, consume the triggering attempt or resolved human gate, mark
    /// `Change::Merged`, and either finalize a flat singleton (`runs` + `requirements` -> `completed`)
    /// OR commit a crash-safe durable `control/pending_action` (`post_merge`) intent in ONE `BEGIN IMMEDIATE`
    /// transaction (Track 2B P0 #4 & P1 #8).
    #[allow(clippy::too_many_arguments)]
    pub fn complete_change_local_delivery_atomic(
        &self,
        run_id: &str,
        change_id: &str,
        parent_attempt_id: Option<&str>,
        consuming_gate_id: Option<&str>,
        pr_records: &[ChangeRepoPr],
        complete_flat_singleton: bool,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.complete_change_local_delivery_atomic_with_outputs(
            run_id,
            change_id,
            parent_attempt_id,
            consuming_gate_id,
            pr_records,
            complete_flat_singleton,
            &[],
            &[],
            None,
            now_ms,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn complete_change_local_delivery_atomic_with_outputs(
        &self,
        run_id: &str,
        change_id: &str,
        parent_attempt_id: Option<&str>,
        consuming_gate_id: Option<&str>,
        pr_records: &[ChangeRepoPr],
        complete_flat_singleton: bool,
        artifacts: &[ArtifactRecord],
        proposals: &[MemoryProposal],
        operator_steering: Option<(&str, &str, &str)>,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.with_write_tx(|tx| {
            // 1. Verify Run is advanceable & NOT PausedForTakeover!
            let (run_status_s, req_id): (String, String) = tx
                .query_row(
                    "SELECT status, requirement_id FROM runs WHERE id = ?1",
                    params![run_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .ok_or_else(|| StoreError::NotFound {
                    entity: "run",
                    id: run_id.to_string(),
                })?;
            let run_status: RunStatus = decode_enum("runs.status", &run_status_s)?;
            if matches!(
                run_status,
                RunStatus::PausedForTakeover
                    | RunStatus::Completed
                    | RunStatus::Failed
                    | RunStatus::Cancelled
            ) {
                return Err(StoreError::TransitionConflict(format!(
                    "cannot complete local delivery on run `{run_id}` in status `{run_status:?}`"
                )));
            }

            // 2. Verify Change belongs to Active Plan and neither Change nor any of its attempts is in takeover!
            let active_plan_id = self.get_active_plan(run_id)?.map(|p| p.id);
            let change = self
                .list_changes(Some(run_id), None)?
                .into_iter()
                .find(|c| c.id == change_id)
                .ok_or_else(|| StoreError::NotFound {
                    entity: "change",
                    id: change_id.to_string(),
                })?;
            if active_plan_id.as_deref() != Some(change.plan_id.as_str()) {
                return Err(StoreError::TransitionConflict(format!(
                    "change `{change_id}` belongs to non-active plan `{}`",
                    change.plan_id
                )));
            }
            if matches!(
                change.status,
                ChangeStatus::PausedForTakeover
                    | ChangeStatus::Superseded
                    | ChangeStatus::Cancelled
            ) {
                return Err(StoreError::TransitionConflict(format!(
                    "cannot complete local delivery for change `{change_id}` in status `{:?}`",
                    change.status
                )));
            }
            let any_paused_att = self.list_stage_attempts(Some(run_id))?.into_iter().any(|a| {
                a.status == StageAttemptStatus::PausedForTakeover
                    && (a.change_id.is_none() || a.change_id.as_deref() == Some(change_id))
            });
            if any_paused_att {
                return Err(StoreError::TransitionConflict(
                    "local delivery blocked while an attempt is PausedForTakeover".into(),
                ));
            }

            // 3. Strictly validate and consume the originating gate OR parent attempt!
            if let Some(gid) = consuming_gate_id {
                let (att_id, gate_status_s, gate_consumed): (String, String, Option<i64>) = tx
                    .query_row(
                        "SELECT attempt_id, status, consumed_at_ms FROM gates WHERE id = ?1 AND run_id = ?2",
                        params![gid, run_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()?
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "gate",
                        id: gid.to_string(),
                    })?;
                let gate_status: GateStatus = decode_enum("gates.status", &gate_status_s)?;
                if gate_status != GateStatus::Resolved || gate_consumed.is_some() {
                    return Err(StoreError::TransitionConflict(format!(
                        "gate `{gid}` is not resolved and unconsumed (status={gate_status:?}, consumed={gate_consumed:?})"
                    )));
                }
                let att = self
                    .list_stage_attempts(Some(run_id))?
                    .into_iter()
                    .find(|a| a.id == att_id)
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "stage_attempt",
                        id: att_id.clone(),
                    })?;
                if att.stage_kind != StageKind::Human
                    || att.status != StageAttemptStatus::WaitingForHuman
                    || att.change_id.as_deref() != Some(change_id)
                    || !self.is_attempt_current_and_unconsumed(run_id, &att_id)?
                {
                    return Err(StoreError::TransitionConflict(format!(
                        "gate `{gid}` attempt `{att_id}` is stale, consumed, or not bound to change `{change_id}`"
                    )));
                }
                tx.execute(
                    "UPDATE gates SET consumed_at_ms = ?1 WHERE id = ?2 AND run_id = ?3 AND consumed_at_ms IS NULL",
                    params![now_ms, gid, run_id],
                )?;
                tx.execute(
                    "UPDATE stage_attempts
                     SET consumed_at_ms = ?1, status = 'succeeded', ended_at_ms = COALESCE(ended_at_ms, ?1)
                     WHERE id = ?2 AND run_id = ?3 AND consumed_at_ms IS NULL",
                    params![now_ms, att_id, run_id],
                )?;
            } else if let Some(pid) = parent_attempt_id {
                crate::verify_consumable_parent_attempt(tx, run_id, pid)?;
                tx.execute(
                    "UPDATE stage_attempts SET consumed_at_ms = ?1 WHERE id = ?2 AND run_id = ?3",
                    params![now_ms, pid, run_id],
                )?;
            }

            // 4. Persist evaluated stage artifacts & memory proposals atomically alongside delivery!
            for art in artifacts {
                self.upsert_artifact(art)?;
            }
            for prop in proposals {
                self.register_memory_proposal_idempotent(prop)?;
            }

            // 5. Upsert all locally delivered repo records & mark Change::Merged!
            for pr in pr_records {
                self.upsert_change_repo_pr(pr)?;
            }

            let merged_s = encode_enum(&ChangeStatus::Merged)?;
            tx.execute(
                "UPDATE changes
                 SET status = ?1, merged_at_ms = COALESCE(merged_at_ms, ?2), updated_at_ms = ?2
                 WHERE id = ?3 AND run_id = ?4",
                params![merged_s, now_ms, change_id, run_id],
            )?;

            // 5. Flat singleton -> atomically mark BOTH Run AND Requirement Completed (P1 #8);
            //    ChangeLoop -> commit durable `post_merge` control intent for crash-safe advancement!
            if complete_flat_singleton {
                let completed_run_s = encode_enum(&RunStatus::Completed)?;
                let completed_req_s = encode_enum(&RequirementStatus::Completed)?;
                tx.execute(
                    "UPDATE runs SET status = ?1, intervention_reason = NULL, updated_at_ms = ?2 WHERE id = ?3",
                    params![completed_run_s, now_ms, run_id],
                )?;
                tx.execute(
                    "UPDATE requirements SET status = ?1 WHERE id = ?2",
                    params![completed_req_s, req_id],
                )?;
            } else {
                let mut intent_obj = serde_json::json!({
                    "kind": "post_merge",
                    "change_id": change_id
                });
                if let Some((gate_stage, decision, note)) = operator_steering {
                    intent_obj["steering"] = serde_json::json!({
                        "gate_stage": gate_stage,
                        "decision": decision,
                        "note": note,
                    });
                }
                let intent_content = intent_obj.to_string();
                let intent_sha = format!("local-post-merge-{change_id}-{now_ms}");
                self.upsert_task_memory_entry(&TaskMemoryEntry {
                    id: format!("tm-pm-{}", uuid::Uuid::new_v4().simple()),
                    run_id: run_id.to_string(),
                    change_id: None,
                    scope_kind: TaskMemoryScopeKind::Initiative,
                    mem_key: format!("control/pending_action/post_merge_{change_id}"),
                    content: intent_content,
                    content_sha256: intent_sha,
                    revision: 1,
                    updated_at_ms: now_ms,
                })?;
            }
            Ok(())
        })
    }

    pub fn transition_completed_attempt_to_human_gate_atomic(
        &self,
        run_id: &str,
        parent_attempt_id: &str,
        next_attempt: &StageAttempt,
        gate: &GateRecord,
        record_schedule_loop_intent: bool,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.transition_completed_attempt_to_human_gate_atomic_with_outputs(
            run_id,
            parent_attempt_id,
            next_attempt,
            gate,
            record_schedule_loop_intent,
            &[],
            &[],
            now_ms,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn transition_completed_attempt_to_human_gate_atomic_with_outputs(
        &self,
        run_id: &str,
        parent_attempt_id: &str,
        next_attempt: &StageAttempt,
        gate: &GateRecord,
        record_schedule_loop_intent: bool,
        artifacts: &[ArtifactRecord],
        proposals: &[MemoryProposal],
        now_ms: i64,
    ) -> StoreResult<()> {
        self.with_write_tx(|tx| {
            crate::verify_consumable_parent_attempt(tx, run_id, parent_attempt_id)?;
            for art in artifacts {
                self.upsert_artifact(art)?;
            }
            for prop in proposals {
                self.register_memory_proposal_idempotent(prop)?;
            }
            tx.execute(
                "UPDATE stage_attempts SET consumed_at_ms = ?1 WHERE id = ?2 AND run_id = ?3",
                params![now_ms, parent_attempt_id, run_id],
            )?;
            self.upsert_stage_attempt(next_attempt)?;
            let _ = self.register_gate_request(gate)?;
            if let Some(ref cid) = next_attempt.change_id {
                let ch_s = encode_enum(&ChangeStatus::WaitingForHuman)?;
                tx.execute(
                    "UPDATE changes SET status = ?1, current_stage = ?2, updated_at_ms = ?3
                     WHERE id = ?4 AND run_id = ?5",
                    params![ch_s, next_attempt.stage_id, now_ms, cid, run_id],
                )?;
                let changes = self.list_changes(Some(run_id), None)?;
                let agg_s = encode_enum(&aggregate_run_status_from_changes(&changes))?;
                tx.execute(
                    "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                    params![agg_s, next_attempt.stage_id, now_ms, run_id],
                )?;
                if record_schedule_loop_intent {
                    let payload = serde_json::json!({ "kind": "schedule_loop" }).to_string();
                    self.upsert_task_memory_entry(&TaskMemoryEntry {
                        id: format!("tm-sched-{}", run_id),
                        run_id: run_id.to_string(),
                        change_id: None,
                        scope_kind: TaskMemoryScopeKind::Initiative,
                        mem_key: "control/pending_action/schedule_loop".into(),
                        revision: 1,
                        content_sha256: format!("{:064x}", now_ms as u64),
                        content: payload,
                        updated_at_ms: now_ms,
                    })?;
                }
            } else {
                let run_s = encode_enum(&RunStatus::WaitingForHuman)?;
                tx.execute(
                    "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                    params![run_s, next_attempt.stage_id, now_ms, run_id],
                )?;
            }
            Ok(())
        })
    }

    /// Atomically consume a completed parent attempt AND open a `StageKind::Wait` attempt +
    /// `ExternalWait` row (plus optional durable `control/pending_action/schedule_loop` intent
    /// when entering Wait frees a Change concurrency slot — P0 #4 & P1 #4).
    pub fn transition_completed_attempt_to_external_wait_atomic(
        &self,
        run_id: &str,
        parent_attempt_id: &str,
        next_attempt: &StageAttempt,
        wait: &ExternalWait,
        record_schedule_loop_intent: bool,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.transition_completed_attempt_to_external_wait_atomic_with_outputs(
            run_id,
            parent_attempt_id,
            next_attempt,
            wait,
            record_schedule_loop_intent,
            &[],
            &[],
            now_ms,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn transition_completed_attempt_to_external_wait_atomic_with_outputs(
        &self,
        run_id: &str,
        parent_attempt_id: &str,
        next_attempt: &StageAttempt,
        wait: &ExternalWait,
        record_schedule_loop_intent: bool,
        artifacts: &[ArtifactRecord],
        proposals: &[MemoryProposal],
        now_ms: i64,
    ) -> StoreResult<()> {
        self.with_write_tx(|tx| {
            crate::verify_consumable_parent_attempt(tx, run_id, parent_attempt_id)?;
            for art in artifacts {
                self.upsert_artifact(art)?;
            }
            for prop in proposals {
                self.register_memory_proposal_idempotent(prop)?;
            }
            tx.execute(
                "UPDATE stage_attempts SET consumed_at_ms = ?1 WHERE id = ?2 AND run_id = ?3",
                params![now_ms, parent_attempt_id, run_id],
            )?;
            self.upsert_stage_attempt(next_attempt)?;
            self.upsert_external_wait(wait)?;
            if let Some(ref cid) = next_attempt.change_id {
                let ch_s = encode_enum(&ChangeStatus::WaitingForExternal)?;
                tx.execute(
                    "UPDATE changes SET status = ?1, current_stage = ?2, updated_at_ms = ?3
                     WHERE id = ?4 AND run_id = ?5",
                    params![ch_s, next_attempt.stage_id, now_ms, cid, run_id],
                )?;
                let changes = self.list_changes(Some(run_id), None)?;
                let agg_s = encode_enum(&aggregate_run_status_from_changes(&changes))?;
                tx.execute(
                    "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                    params![agg_s, next_attempt.stage_id, now_ms, run_id],
                )?;
                if record_schedule_loop_intent {
                    let payload = serde_json::json!({ "kind": "schedule_loop" }).to_string();
                    self.upsert_task_memory_entry(&TaskMemoryEntry {
                        id: format!("tm-sched-{}", run_id),
                        run_id: run_id.to_string(),
                        change_id: None,
                        scope_kind: TaskMemoryScopeKind::Initiative,
                        mem_key: "control/pending_action/schedule_loop".into(),
                        revision: 1,
                        content_sha256: format!("{:064x}", now_ms as u64),
                        content: payload,
                        updated_at_ms: now_ms,
                    })?;
                }
            } else {
                let run_s = encode_enum(&RunStatus::WaitingForExternal)?;
                tx.execute(
                    "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                    params![run_s, next_attempt.stage_id, now_ms, run_id],
                )?;
            }
            Ok(())
        })
    }

    /// Atomically consume a completed parent attempt AND enter `change_loop` (activating Plan +
    /// upserting Changes + inserting 1..N initial `Queued` attempts) in ONE transaction (P0 #2/#4).
    #[allow(clippy::too_many_arguments)]
    pub fn transition_completed_attempt_to_change_loop_atomic(
        &self,
        run_id: &str,
        parent_attempt_id: &str,
        plan_to_activate: Option<&Plan>,
        changes_to_upsert: &[Change],
        initial_attempts: &[StageAttempt],
        now_ms: i64,
    ) -> StoreResult<()> {
        self.transition_completed_attempt_to_change_loop_atomic_with_outputs(
            run_id,
            parent_attempt_id,
            plan_to_activate,
            changes_to_upsert,
            initial_attempts,
            &[],
            &[],
            now_ms,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn transition_completed_attempt_to_change_loop_atomic_with_outputs(
        &self,
        run_id: &str,
        parent_attempt_id: &str,
        plan_to_activate: Option<&Plan>,
        changes_to_upsert: &[Change],
        initial_attempts: &[StageAttempt],
        artifacts: &[ArtifactRecord],
        proposals: &[MemoryProposal],
        now_ms: i64,
    ) -> StoreResult<()> {
        self.with_write_tx(|tx| {
            crate::verify_consumable_parent_attempt(tx, run_id, parent_attempt_id)?;
            for art in artifacts {
                self.upsert_artifact(art)?;
            }
            for prop in proposals {
                self.register_memory_proposal_idempotent(prop)?;
            }
            tx.execute(
                "UPDATE stage_attempts SET consumed_at_ms = ?1 WHERE id = ?2 AND run_id = ?3",
                params![now_ms, parent_attempt_id, run_id],
            )?;
            if let Some(plan) = plan_to_activate {
                tx.execute(
                    "UPDATE plans SET status = 'superseded' WHERE run_id = ?1 AND status = 'active' AND id != ?2",
                    params![run_id, plan.id],
                )?;
                self.upsert_plan(plan)?;
            }
            for ch in changes_to_upsert {
                self.upsert_change(ch)?;
            }
            for att in initial_attempts {
                self.upsert_stage_attempt(att)?;
            }
            // P0 #3: When consuming a non-final Change with no inline fan-out attempts yet, persist
            // a durable `control/pending_action/schedule_loop` intent in the EXACT SAME transaction!
            if initial_attempts.is_empty() {
                let payload = serde_json::json!({ "kind": "schedule_loop" }).to_string();
                self.upsert_task_memory_entry(&TaskMemoryEntry {
                    id: format!("tm-sched-{}", run_id),
                    run_id: run_id.to_string(),
                    change_id: None,
                    scope_kind: TaskMemoryScopeKind::Initiative,
                    mem_key: "control/pending_action/schedule_loop".into(),
                    revision: 1,
                    content_sha256: format!("{:064x}", now_ms as u64),
                    content: payload,
                    updated_at_ms: now_ms,
                })?;
            }
            let changes = self.list_changes(Some(run_id), None)?;
            let mut agg = aggregate_run_status_from_changes(&changes);
            if agg == RunStatus::Completed {
                agg = RunStatus::Running;
            }
            let agg_s = encode_enum(&agg)?;
            let stage_name = initial_attempts
                .first()
                .map(|a| a.stage_id.as_str())
                .unwrap_or("change_loop");
            tx.execute(
                "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                params![agg_s, stage_name, now_ms, run_id],
            )?;
            Ok(())
        })
    }

    /// List all `Queued` `StageKind::Harness` attempts whose Run is non-terminal/non-paused and
    /// whose Change (if any) belongs to the Run's active Plan (for crash-safe startup dispatch — P0 #3).
    pub fn list_queued_harness_attempts(&self) -> StoreResult<Vec<StageAttempt>> {
        let mut out = Vec::new();
        for run in self.list_runs()? {
            if matches!(
                run.status,
                RunStatus::Completed
                    | RunStatus::Failed
                    | RunStatus::Cancelled
                    | RunStatus::PausedForTakeover
                    | RunStatus::NeedsIntervention
            ) {
                continue;
            }
            let active_plan_id = self.get_active_plan(&run.id)?.map(|p| p.id);
            let changes = self.list_changes(Some(&run.id), None)?;
            for att in self.list_stage_attempts(Some(&run.id))? {
                if att.stage_kind != StageKind::Harness
                    || att.status != StageAttemptStatus::Queued
                    || att.mux_handle.is_some()
                {
                    continue;
                }
                if let Some(ref cid) = att.change_id {
                    let Some(ch) = changes.iter().find(|c| c.id == *cid) else {
                        continue;
                    };
                    if active_plan_id.as_deref() != Some(ch.plan_id.as_str())
                        || matches!(
                            ch.status,
                            ChangeStatus::Superseded
                                | ChangeStatus::Cancelled
                                | ChangeStatus::Merged
                                | ChangeStatus::PausedForTakeover
                                | ChangeStatus::NeedsIntervention
                        )
                    {
                        continue;
                    }
                }
                out.push(att);
            }
        }
        Ok(out)
    }

    // ---- Coordinator-Only `HumanStageDecision` Transactional Consumption (RFC-004 §3.4) ----

    /// Atomically validate & consume a resolved coordinator-only `HumanStageDecision` gate and commit
    /// its durable workflow transition (optional successor attempt/gate/wait, optional Plan activation
    /// + multi-Change fan-out, optional Plan YAML edit, or terminal Run status) in ONE transaction (P0 #2/#3/#4).
    #[allow(clippy::too_many_arguments)]
    pub fn consume_human_stage_decision_and_transition_atomic(
        &self,
        run_id: &str,
        gate_id: &str,
        next_attempt: Option<&StageAttempt>,
        next_human_gate: Option<&GateRecord>,
        next_wait: Option<&ExternalWait>,
        terminal_run_status: Option<RunStatus>,
        updated_plan_yaml: Option<&str>,
        plan_to_activate: Option<&Plan>,
        max_plan_revisions: Option<u32>,
        fanout_changes: &[Change],
        fanout_attempts: &[StageAttempt],
        now_ms: i64,
    ) -> StoreResult<(String, String)> {
        self.consume_human_stage_decision_and_transition_atomic_inner(
            run_id,
            gate_id,
            next_attempt,
            next_human_gate,
            next_wait,
            terminal_run_status,
            updated_plan_yaml,
            plan_to_activate,
            max_plan_revisions,
            fanout_changes,
            fanout_attempts,
            &[],
            false,
            now_ms,
        )
    }

    /// Atomically consume a resolved `HumanStageDecision` gate, create successor/fanout attempts,
    /// AND persist per-attempt steering prompts in `recovery_context_json` in the SAME SQLite
    /// transaction (Phase D1 #6).
    #[allow(clippy::too_many_arguments)]
    pub fn consume_human_stage_decision_and_transition_with_prompts_atomic(
        &self,
        run_id: &str,
        gate_id: &str,
        next_attempt: Option<&StageAttempt>,
        next_human_gate: Option<&GateRecord>,
        next_wait: Option<&ExternalWait>,
        terminal_run_status: Option<RunStatus>,
        updated_plan_yaml: Option<&str>,
        plan_to_activate: Option<&Plan>,
        max_plan_revisions: Option<u32>,
        fanout_changes: &[Change],
        fanout_attempts: &[StageAttempt],
        recovery_prompts: &[(String, String)],
        now_ms: i64,
    ) -> StoreResult<(String, String)> {
        self.consume_human_stage_decision_and_transition_atomic_inner(
            run_id,
            gate_id,
            next_attempt,
            next_human_gate,
            next_wait,
            terminal_run_status,
            updated_plan_yaml,
            plan_to_activate,
            max_plan_revisions,
            fanout_changes,
            fanout_attempts,
            recovery_prompts,
            false,
            now_ms,
        )
    }

    /// Variant for `Human -> Wait` transitions that explicitly controls whether entering Wait
    /// frees a ChangeLoop slot and should record `control/pending_action/schedule_loop` (P1 #4).
    #[allow(clippy::too_many_arguments)]
    pub fn consume_human_stage_decision_to_wait_atomic(
        &self,
        run_id: &str,
        gate_id: &str,
        next_attempt: &StageAttempt,
        next_wait: &ExternalWait,
        updated_plan_yaml: Option<&str>,
        record_schedule_loop_intent: bool,
        now_ms: i64,
    ) -> StoreResult<(String, String)> {
        self.consume_human_stage_decision_and_transition_atomic_inner(
            run_id,
            gate_id,
            Some(next_attempt),
            None,
            Some(next_wait),
            None,
            updated_plan_yaml,
            None,
            None,
            &[],
            &[],
            &[],
            record_schedule_loop_intent,
            now_ms,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn consume_human_stage_decision_and_transition_atomic_inner(
        &self,
        run_id: &str,
        gate_id: &str,
        next_attempt: Option<&StageAttempt>,
        next_human_gate: Option<&GateRecord>,
        next_wait: Option<&ExternalWait>,
        terminal_run_status: Option<RunStatus>,
        updated_plan_yaml: Option<&str>,
        plan_to_activate: Option<&Plan>,
        max_plan_revisions: Option<u32>,
        fanout_changes: &[Change],
        fanout_attempts: &[StageAttempt],
        recovery_prompts: &[(String, String)],
        record_schedule_loop_intent: bool,
        now_ms: i64,
    ) -> StoreResult<(String, String)> {
        self.with_write_tx(|tx| {
            struct HumanGateRow {
                run_id: String,
                attempt_id: String,
                gate_type: String,
                status: String,
                request_json: Option<String>,
                consumed_at_ms: Option<i64>,
            }
            let row: Option<HumanGateRow> = tx
                .query_row(
                    "SELECT run_id, attempt_id, gate_type, status, request_json, consumed_at_ms
                     FROM gates WHERE id = ?1",
                    params![gate_id],
                    |r| {
                        Ok(HumanGateRow {
                            run_id: r.get(0)?,
                            attempt_id: r.get(1)?,
                            gate_type: r.get(2)?,
                            status: r.get(3)?,
                            request_json: r.get(4)?,
                            consumed_at_ms: r.get(5)?,
                        })
                    },
                )
                .optional()?;
            let Some(HumanGateRow {
                run_id: g_run_id,
                attempt_id,
                gate_type: g_type_s,
                status: g_status_s,
                request_json: req_s,
                consumed_at_ms: g_consumed,
            }) = row
            else {
                return Err(StoreError::NotFound {
                    entity: "gate",
                    id: gate_id.to_string(),
                });
            };
            if g_run_id != run_id {
                return Err(StoreError::TransitionConflict(format!(
                    "gate `{gate_id}` does not belong to run `{run_id}`"
                )));
            }
            let g_type: GateType = decode_enum("gates.gate_type", &g_type_s)?;
            if g_type != GateType::HumanStageDecision {
                return Err(StoreError::TransitionConflict(format!(
                    "gate `{gate_id}` is `{g_type:?}`, expected HumanStageDecision"
                )));
            }
            let g_status: GateStatus = decode_enum("gates.status", &g_status_s)?;
            if g_status != GateStatus::Resolved || g_consumed.is_some() {
                return Err(StoreError::TransitionConflict(format!(
                    "human stage decision gate `{gate_id}` is not resolved or already consumed"
                )));
            }

            let res_s: Option<String> = tx.query_row(
                "SELECT response_json FROM gates WHERE id = ?1",
                params![gate_id],
                |r| r.get(0),
            )?;
            let response: serde_json::Value = res_s
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?
                .ok_or_else(|| {
                    StoreError::TransitionConflict(format!(
                        "gate `{gate_id}` missing response payload"
                    ))
                })?;
            let chosen_transition = response
                .get("transition")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    StoreError::TransitionConflict(
                        "HumanStageDecision response requires non-empty `transition` string".into(),
                    )
                })?
                .to_string();

            let req_payload: GatePayload = serde_json::from_str(req_s.as_deref().unwrap_or("{}"))?;
            if let GatePayload::HumanStageDecision { transitions, .. } = req_payload
                && !transitions.iter().any(|t| t == &chosen_transition)
            {
                return Err(StoreError::TransitionConflict(format!(
                    "transition `{chosen_transition}` is not declared on gate `{gate_id}`"
                )));
            }

            let run_status_s: String = tx.query_row(
                "SELECT status FROM runs WHERE id = ?1",
                params![run_id],
                |r| r.get(0),
            )?;
            let run_status: RunStatus = decode_enum("runs.status", &run_status_s)?;
            if run_status == RunStatus::PausedForTakeover {
                return Err(StoreError::TransitionConflict(
                    "run is PausedForTakeover; human stage consumption deferred".into(),
                ));
            }

            let (change_id, stage_kind_s, att_status_s, att_consumed): (
                Option<String>,
                String,
                String,
                Option<i64>,
            ) = tx.query_row(
                "SELECT change_id, stage_kind, status, consumed_at_ms
                 FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
                params![attempt_id, run_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            let stage_kind: StageKind = decode_enum("stage_attempts.stage_kind", &stage_kind_s)?;
            let att_status: StageAttemptStatus =
                decode_enum("stage_attempts.status", &att_status_s)?;
            if stage_kind != StageKind::Human
                || att_status != StageAttemptStatus::WaitingForHuman
                || att_consumed.is_some()
            {
                return Err(StoreError::TransitionConflict(format!(
                    "attempt `{attempt_id}` is not an unconsumed WaitingForHuman human stage"
                )));
            }

            // If Change-scoped, verify Change belongs to the active Plan and is not superseded/paused!
            if let Some(ref cid) = change_id {
                let (c_plan_id, c_status_s): (String, String) = tx.query_row(
                    "SELECT plan_id, status FROM changes WHERE id = ?1 AND run_id = ?2",
                    params![cid, run_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                let c_status: ChangeStatus = decode_enum("changes.status", &c_status_s)?;
                if matches!(
                    c_status,
                    ChangeStatus::Superseded
                        | ChangeStatus::Cancelled
                        | ChangeStatus::PausedForTakeover
                ) {
                    return Err(StoreError::TransitionConflict(format!(
                        "change `{cid}` is `{c_status:?}` and cannot consume human stage decision"
                    )));
                }
                let active_plan_id: Option<String> = tx
                    .query_row(
                        "SELECT id FROM plans WHERE run_id = ?1 AND status = 'active'",
                        params![run_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                if active_plan_id.as_deref() != Some(c_plan_id.as_str()) {
                    return Err(StoreError::TransitionConflict(format!(
                        "change `{cid}` belongs to non-active plan `{c_plan_id}`"
                    )));
                }
            }

            let succeeded_s = encode_enum(&StageAttemptStatus::Succeeded)?;
            let pass_s = encode_enum(&StageVerdict::Pass)?;
            tx.execute(
                "UPDATE gates SET consumed_at_ms = ?1 WHERE id = ?2 AND consumed_at_ms IS NULL",
                params![now_ms, gate_id],
            )?;
            // P0 #3: Verify attempt IS the current latest attempt in its `(run_id, change_id)` scope!
            let latest_in_scope: Option<String> = match change_id.as_deref() {
                None => tx
                    .query_row(
                        "SELECT id FROM stage_attempts WHERE run_id = ?1 AND change_id IS NULL
                         ORDER BY started_at_ms DESC, rowid DESC LIMIT 1",
                        params![run_id],
                        |r| r.get(0),
                    )
                    .optional()?,
                Some(cid) => tx
                    .query_row(
                        "SELECT id FROM stage_attempts WHERE run_id = ?1 AND change_id = ?2
                         ORDER BY started_at_ms DESC, rowid DESC LIMIT 1",
                        params![run_id, cid],
                        |r| r.get(0),
                    )
                    .optional()?,
            };
            if latest_in_scope.as_deref() != Some(attempt_id.as_str()) {
                return Err(StoreError::TransitionConflict(format!(
                    "human stage attempt `{attempt_id}` is stale (latest={latest_in_scope:?})"
                )));
            }

            tx.execute(
                "UPDATE stage_attempts
                 SET status = ?1, verdict = ?2, outcome_transition = ?3,
                     ended_at_ms = COALESCE(ended_at_ms, ?4), consumed_at_ms = ?4
                 WHERE id = ?5 AND run_id = ?6 AND consumed_at_ms IS NULL",
                params![
                    succeeded_s,
                    pass_s,
                    chosen_transition,
                    now_ms,
                    attempt_id,
                    run_id
                ],
            )?;

            if let Some(plan) = plan_to_activate {
                // P0 #6 / P1 #1 / P1 #2: Enforce `max_plan_revisions` inside the shared activation
                // transaction AND atomically supersede the older Active Plan if different!
                if let Some(cap) = max_plan_revisions
                    && plan.version > cap
                {
                    return Err(StoreError::TransitionConflict(format!(
                        "plan revision cap ({cap}) exceeded (plan version={})",
                        plan.version
                    )));
                }
                let prev_active = self.get_active_plan(run_id)?;
                if let Some(old_plan) = prev_active
                    && old_plan.id != plan.id
                {
                    if let Some(cap) = max_plan_revisions
                        && old_plan.version >= cap
                    {
                        return Err(StoreError::TransitionConflict(format!(
                            "plan revision cap ({cap}) already reached for run `{run_id}`"
                        )));
                    }
                    let existing_changes = self.list_changes(Some(run_id), Some(&old_plan.id))?;
                    if existing_changes
                        .iter()
                        .any(|c| c.status == ChangeStatus::PausedForTakeover)
                    {
                        return Err(StoreError::TransitionConflict(
                            "cannot supersede active plan while a Change holds PausedForTakeover"
                                .into(),
                        ));
                    }
                    let mut old_sup = old_plan;
                    old_sup.status = PlanStatus::Superseded;
                    self.upsert_plan(&old_sup)?;

                    let attempts = self.list_stage_attempts(Some(run_id))?;
                    let pending_waits = self.list_external_waits(Some(run_id), true)?;
                    let pending_gates = self.list_gates(true)?;
                    let aborted_s = encode_enum(&StageAttemptStatus::Aborted)?;

                    for ch in &existing_changes {
                        if ch.status == ChangeStatus::Merged {
                            continue;
                        }
                        let mut sup = ch.clone();
                        sup.status = ChangeStatus::Superseded;
                        sup.updated_at_ms = now_ms;
                        self.upsert_change(&sup)?;

                        for mut pr in self.list_change_repo_prs(Some(&ch.id))? {
                            if pr.state != ChangePrState::Merged {
                                pr.state = ChangePrState::ClosedWithoutMerge;
                                pr.updated_at_ms = now_ms;
                                self.upsert_change_repo_pr(&pr)?;
                            }
                        }
                        let ch_att_ids: std::collections::BTreeSet<&str> = attempts
                            .iter()
                            .filter(|a| a.change_id.as_deref() == Some(ch.id.as_str()))
                            .map(|a| a.id.as_str())
                            .collect();
                        for w in &pending_waits {
                            if ch_att_ids.contains(w.attempt_id.as_str()) {
                                let mut sw = w.clone();
                                sw.status = ExternalWaitStatus::Superseded;
                                sw.resolved_at_ms = Some(now_ms);
                                self.upsert_external_wait(&sw)?;
                            }
                        }
                        for g in &pending_gates {
                            if g.id != gate_id
                                && g.run_id == run_id
                                && ch_att_ids.contains(g.attempt_id.as_str())
                            {
                                self.cancel_gate(&g.id, now_ms)?;
                            }
                        }
                        tx.execute(
                            "UPDATE stage_attempts
                             SET status = ?1, ended_at_ms = COALESCE(ended_at_ms, ?2), consumed_at_ms = COALESCE(consumed_at_ms, ?2)
                             WHERE run_id = ?3 AND change_id = ?4 AND consumed_at_ms IS NULL",
                            params![aborted_s, now_ms, run_id, ch.id],
                        )?;
                    }
                }
                self.upsert_plan(plan)?;
            } else if let Some(new_plan_yaml) = updated_plan_yaml {
                let updated = tx.execute(
                    "UPDATE plans SET plan_yaml = ?1, approved_at_ms = COALESCE(approved_at_ms, ?2)
                     WHERE run_id = ?3 AND status = 'active'",
                    params![new_plan_yaml, now_ms, run_id],
                )?;
                if updated != 1 {
                    return Err(StoreError::TransitionConflict(format!(
                        "cannot apply edited plan_yaml: no active Plan exists for run `{run_id}`"
                    )));
                }
            }

            if !fanout_changes.is_empty() || !fanout_attempts.is_empty() {
                for ch in fanout_changes {
                    self.upsert_change(ch)?;
                }
                for att in fanout_attempts {
                    self.upsert_stage_attempt(att)?;
                }
                for (att_id, prompt_text) in recovery_prompts {
                    let payload = serde_json::json!({ "prompt": prompt_text }).to_string();
                    tx.execute(
                        "UPDATE stage_attempts SET recovery_context_json = ?1 WHERE id = ?2 AND run_id = ?3",
                        params![payload, att_id, run_id],
                    )?;
                }
                let changes = self.list_changes(Some(run_id), None)?;
                let agg = encode_enum(&aggregate_run_status_from_changes(&changes))?;
                let first_stage = fanout_attempts
                    .first()
                    .map(|a| a.stage_id.as_str())
                    .unwrap_or("change_loop");
                tx.execute(
                    "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                    params![agg, first_stage, now_ms, run_id],
                )?;
            } else if let Some(next_att) = next_attempt {
                self.upsert_stage_attempt(next_att)?;
                for (att_id, prompt_text) in recovery_prompts {
                    let payload = serde_json::json!({ "prompt": prompt_text }).to_string();
                    tx.execute(
                        "UPDATE stage_attempts SET recovery_context_json = ?1 WHERE id = ?2 AND run_id = ?3",
                        params![payload, att_id, run_id],
                    )?;
                }
                if let Some(ng) = next_human_gate {
                    let _ = self.register_gate_request(ng)?;
                }
                if let Some(nw) = next_wait {
                    self.upsert_external_wait(nw)?;
                    // P1 #4: Record durable `schedule_loop` intent STRICTLY when caller verified
                    // the workflow has a `StageKind::ChangeLoop` AND entering Wait frees a slot
                    // (never for flat workflows like `bugfix-fast-v2` / `doc-sync-v2`!).
                    if record_schedule_loop_intent && next_att.change_id.is_some() {
                        let payload = serde_json::json!({ "kind": "schedule_loop" }).to_string();
                        self.upsert_task_memory_entry(&TaskMemoryEntry {
                            id: format!("tm-sched-{}", run_id),
                            run_id: run_id.to_string(),
                            change_id: None,
                            scope_kind: TaskMemoryScopeKind::Initiative,
                            mem_key: "control/pending_action/schedule_loop".into(),
                            revision: 1,
                            content_sha256: format!("{:064x}", now_ms as u64),
                            content: payload,
                            updated_at_ms: now_ms,
                        })?;
                    }
                }
                let next_rs = match next_att.stage_kind {
                    StageKind::Human => RunStatus::WaitingForHuman,
                    StageKind::Wait => RunStatus::WaitingForExternal,
                    _ => RunStatus::Queued,
                };
                let next_rs_s = encode_enum(&next_rs)?;
                if let Some(ref cid) = next_att.change_id {
                    let ch_s = match next_att.stage_kind {
                        StageKind::Human => ChangeStatus::WaitingForHuman,
                        StageKind::Wait => ChangeStatus::WaitingForExternal,
                        _ => ChangeStatus::Queued,
                    };
                    let ch_s_str = encode_enum(&ch_s)?;
                    let rev_inc = i64::from(is_remediation_implement_attempt(next_att));
                    tx.execute(
                        "UPDATE changes
                         SET status = ?1,
                             current_stage = ?2,
                             review_cycle_count = review_cycle_count + ?6,
                             updated_at_ms = ?3
                         WHERE id = ?4 AND run_id = ?5",
                        params![ch_s_str, next_att.stage_id, now_ms, cid, run_id, rev_inc],
                    )?;
                    let changes = self.list_changes(Some(run_id), None)?;
                    let agg = encode_enum(&aggregate_run_status_from_changes(&changes))?;
                    tx.execute(
                        "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                        params![agg, next_att.stage_id, now_ms, run_id],
                    )?;
                } else {
                    tx.execute(
                        "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                        params![next_rs_s, next_att.stage_id, now_ms, run_id],
                    )?;
                }
            } else if let Some(term_status) = terminal_run_status {
                let term_s = encode_enum(&term_status)?;
                // P1 #4: When a Change-scoped human gate escalates or cancels, update the Change's
                // status inside the SAME transaction so it never stays stranded as `WaitingForHuman`!
                if let Some(ref cid) = change_id {
                    let ch_term = match term_status {
                        RunStatus::NeedsIntervention => Some(ChangeStatus::NeedsIntervention),
                        RunStatus::Cancelled => Some(ChangeStatus::Cancelled),
                        _ => None,
                    };
                    if let Some(cs) = ch_term {
                        let cs_s = encode_enum(&cs)?;
                        tx.execute(
                            "UPDATE changes SET status = ?1, updated_at_ms = ?2
                             WHERE id = ?3 AND run_id = ?4",
                            params![cs_s, now_ms, cid, run_id],
                        )?;
                    }
                }
                tx.execute(
                    "UPDATE runs SET status = ?1, updated_at_ms = ?2 WHERE id = ?3",
                    params![term_s, now_ms, run_id],
                )?;
                if term_status == RunStatus::Completed {
                    let req_done = encode_enum(&RequirementStatus::Completed)?;
                    tx.execute(
                        "UPDATE requirements SET status = ?1 WHERE id = (SELECT requirement_id FROM runs WHERE id = ?2)",
                        params![req_done, run_id],
                    )?;
                }
            } else {
                let next_run_s = encode_enum(&RunStatus::Running)?;
                tx.execute(
                    "UPDATE runs SET status = ?1, updated_at_ms = ?2 WHERE id = ?3",
                    params![next_run_s, now_ms, run_id],
                )?;
            }
            Ok((attempt_id, chosen_transition))
        })
    }

    pub fn consume_human_stage_decision_atomic(
        &self,
        run_id: &str,
        gate_id: &str,
        now_ms: i64,
    ) -> StoreResult<(String, String)> {
        self.consume_human_stage_decision_and_transition_atomic(
            run_id,
            gate_id,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            &[],
            &[],
            now_ms,
        )
    }

    /// List unconsumed `external_event_ledger` entries (`consumed_by_wait_id IS NULL`) for a PR so
    /// events observed during `PausedForTakeover` replay cleanly after handback (P0 #2)!
    pub fn has_external_event(
        &self,
        provider: &str,
        repo_id: &str,
        pr_number: u32,
        external_event_id: &str,
    ) -> StoreResult<bool> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(1) FROM external_event_ledger
             WHERE provider = ?1 AND repo_id = ?2 AND pr_number = ?3 AND external_event_id = ?4",
            params![provider, repo_id, pr_number, external_event_id],
            |r| r.get(0),
        )?;
        Ok(count > 0)
    }

    pub fn list_unconsumed_external_events_for_pr(
        &self,
        provider: &str,
        repo_id: &str,
        pr_number: u32,
    ) -> StoreResult<Vec<ExternalEventLedgerEntry>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, provider, repo_id, pr_number, external_event_id, event_type,
                    head_sha, payload_json, observed_at_ms, consumed_by_wait_id
             FROM external_event_ledger
             WHERE provider = ?1 AND repo_id = ?2 AND pr_number = ?3 AND consumed_by_wait_id IS NULL
             ORDER BY observed_at_ms ASC, id ASC",
        )?;
        let raw = collect_rows(stmt.query_map(params![provider, repo_id, pr_number], |r| {
            Ok(ExternalEventLedgerEntry {
                id: r.get(0)?,
                provider: r.get(1)?,
                repo_id: r.get(2)?,
                pr_number: r.get(3)?,
                external_event_id: r.get(4)?,
                event_type: r.get(5)?,
                head_sha: r.get(6)?,
                payload_json: r.get(7)?,
                observed_at_ms: r.get(8)?,
                consumed_by_wait_id: r.get(9)?,
            })
        })?)?;
        Ok(raw)
    }

    /// Atomically commit external sensor observations + compare-and-consume wait/attempt/ledger/memory
    /// AND persist the durable successor attempt/gate/wait OR durable control-action intent in ONE
    /// `BEGIN IMMEDIATE` transaction (P0 #2/#3).
    #[allow(clippy::too_many_arguments)]
    pub fn commit_external_wait_evaluation_atomic(
        &self,
        run_id: &str,
        wait_id: &str,
        attempt_id: &str,
        change_id: &str,
        updated_prs: &[ChangeRepoPr],
        new_ledger_entries: &[ExternalEventLedgerEntry],
        consumed_ledger_ids: &[String],
        review_comments_task_entry: Option<&TaskMemoryEntry>,
        pending_control_entry: Option<&TaskMemoryEntry>,
        triggered_transition: Option<&str>,
        successor_attempt: Option<&StageAttempt>,
        successor_gate: Option<&GateRecord>,
        successor_wait: Option<&ExternalWait>,
        escalate_change_ids: &[String],
        escalation_reason: Option<&str>,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.commit_external_wait_evaluation_with_extras_atomic(
            run_id,
            wait_id,
            attempt_id,
            change_id,
            updated_prs,
            new_ledger_entries,
            consumed_ledger_ids,
            review_comments_task_entry,
            pending_control_entry,
            &[],
            triggered_transition,
            successor_attempt,
            successor_gate,
            successor_wait,
            escalate_change_ids,
            escalation_reason,
            now_ms,
        )
    }

    /// Variant of `commit_external_wait_evaluation_atomic` that also persists extra task-memory
    /// obligations (e.g. `control/pending_pr_feedback_reply/{repo_id}`) inside the EXACT SAME
    /// `BEGIN IMMEDIATE` wait-consumption transaction (Phase D2 #11).
    #[allow(clippy::too_many_arguments)]
    pub fn commit_external_wait_evaluation_with_extras_atomic(
        &self,
        run_id: &str,
        wait_id: &str,
        attempt_id: &str,
        change_id: &str,
        updated_prs: &[ChangeRepoPr],
        new_ledger_entries: &[ExternalEventLedgerEntry],
        consumed_ledger_ids: &[String],
        review_comments_task_entry: Option<&TaskMemoryEntry>,
        pending_control_entry: Option<&TaskMemoryEntry>,
        extra_task_memory_entries: &[TaskMemoryEntry],
        triggered_transition: Option<&str>,
        successor_attempt: Option<&StageAttempt>,
        successor_gate: Option<&GateRecord>,
        successor_wait: Option<&ExternalWait>,
        escalate_change_ids: &[String],
        escalation_reason: Option<&str>,
        now_ms: i64,
    ) -> StoreResult<()> {
        let clean_esc_reason = escalation_reason.map(str::trim).filter(|s| !s.is_empty());
        self.with_write_tx(|tx| {
            for pr in updated_prs {
                self.upsert_change_repo_pr(pr)?;
            }
            for entry in new_ledger_entries {
                let _ = self.record_external_event_if_new(entry)?;
            }

            // Observation-only escalation (e.g. non-final stacked merge violation): consume the
            // wait & attempt so the broken PR is never re-polled, and escalate Change(s) + Run
            // with the durable plain-English `intervention_reason` persisted!
            if !escalate_change_ids.is_empty() && triggered_transition.is_none() {
                tx.execute(
                    "UPDATE external_waits
                     SET status = 'resolved', resolved_at_ms = ?1, consumed_at_ms = ?1
                     WHERE id = ?2 AND run_id = ?3 AND attempt_id = ?4
                       AND status = 'pending' AND consumed_at_ms IS NULL",
                    params![now_ms, wait_id, run_id, attempt_id],
                )?;
                let ni_att = encode_enum(&StageAttemptStatus::NeedsIntervention)?;
                tx.execute(
                    "UPDATE stage_attempts
                     SET status = ?1,
                         intervention_reason = COALESCE(?2, intervention_reason),
                         ended_at_ms = COALESCE(ended_at_ms, ?3),
                         consumed_at_ms = ?3
                     WHERE id = ?4 AND run_id = ?5 AND consumed_at_ms IS NULL",
                    params![ni_att, clean_esc_reason, now_ms, attempt_id, run_id],
                )?;
                let ni_ch = encode_enum(&ChangeStatus::NeedsIntervention)?;
                let ni_run = encode_enum(&RunStatus::NeedsIntervention)?;
                for cid in escalate_change_ids {
                    tx.execute(
                        "UPDATE changes SET status = ?1, updated_at_ms = ?2
                         WHERE id = ?3 AND run_id = ?4",
                        params![ni_ch, now_ms, cid, run_id],
                    )?;
                }
                tx.execute(
                    "UPDATE runs
                     SET status = ?1,
                         intervention_reason = COALESCE(?2, intervention_reason),
                         updated_at_ms = ?3
                     WHERE id = ?4",
                    params![ni_run, clean_esc_reason, now_ms, run_id],
                )?;
                return Ok(());
            }

            // Even on StillWaiting (e.g. partial multi-repo merge), mark already-applied ledger entries consumed!
            if triggered_transition.is_none() {
                for lid in consumed_ledger_ids {
                    tx.execute(
                        "UPDATE external_event_ledger
                         SET consumed_by_wait_id = ?1
                         WHERE id = ?2 AND consumed_by_wait_id IS NULL",
                        params![wait_id, lid],
                    )?;
                }
                return Ok(());
            }

            if let Some(transition_key) = triggered_transition {
                let wait_updated = tx.execute(
                    "UPDATE external_waits
                     SET status = 'resolved', resolved_at_ms = ?1, consumed_at_ms = ?1
                     WHERE id = ?2 AND run_id = ?3 AND attempt_id = ?4
                       AND status = 'pending' AND consumed_at_ms IS NULL",
                    params![now_ms, wait_id, run_id, attempt_id],
                )?;
                if wait_updated != 1 {
                    return Err(StoreError::TransitionConflict(format!(
                        "external_wait `{wait_id}` already consumed or no longer pending"
                    )));
                }
                let final_att_status = if !escalate_change_ids.is_empty() {
                    encode_enum(&StageAttemptStatus::NeedsIntervention)?
                } else {
                    encode_enum(&StageAttemptStatus::Succeeded)?
                };
                let att_esc_reason = if !escalate_change_ids.is_empty() {
                    clean_esc_reason
                } else {
                    None
                };
                let att_updated = tx.execute(
                    "UPDATE stage_attempts
                     SET status = ?1, verdict = 'pass', outcome_transition = ?2,
                         intervention_reason = COALESCE(?3, intervention_reason),
                         ended_at_ms = COALESCE(ended_at_ms, ?4), consumed_at_ms = ?4
                     WHERE id = ?5 AND run_id = ?6 AND consumed_at_ms IS NULL",
                    params![
                        final_att_status,
                        transition_key,
                        att_esc_reason,
                        now_ms,
                        attempt_id,
                        run_id
                    ],
                )?;
                if att_updated != 1 {
                    return Err(StoreError::TransitionConflict(format!(
                        "wait attempt `{attempt_id}` already consumed"
                    )));
                }

                for lid in consumed_ledger_ids {
                    tx.execute(
                        "UPDATE external_event_ledger
                         SET consumed_by_wait_id = ?1
                         WHERE id = ?2 AND consumed_by_wait_id IS NULL",
                        params![wait_id, lid],
                    )?;
                }

                if let Some(tm) = review_comments_task_entry {
                    self.upsert_task_memory_entry(tm)?;
                }
                if let Some(ctrl) = pending_control_entry {
                    self.upsert_task_memory_entry(ctrl)?;
                }
                for extra_tm in extra_task_memory_entries {
                    self.upsert_task_memory_entry(extra_tm)?;
                }

                // P1: Terminal escalated sensor transition (e.g. `closed_without_merge -> $needs_intervention`
                // or cycle-cap exhaustion): wait, attempt, AND ledger entries are now atomically consumed
                // above; finalize Change(s) + Run in `NeedsIntervention`!
                if !escalate_change_ids.is_empty() {
                    let ni_ch = encode_enum(&ChangeStatus::NeedsIntervention)?;
                    let ni_run = encode_enum(&RunStatus::NeedsIntervention)?;
                    for cid in escalate_change_ids {
                        tx.execute(
                            "UPDATE changes SET status = ?1, updated_at_ms = ?2
                             WHERE id = ?3 AND run_id = ?4",
                            params![ni_ch, now_ms, cid, run_id],
                        )?;
                    }
                    tx.execute(
                        "UPDATE runs
                         SET status = ?1,
                             intervention_reason = COALESCE(?2, intervention_reason),
                             updated_at_ms = ?3
                         WHERE id = ?4",
                        params![ni_run, clean_esc_reason, now_ms, run_id],
                    )?;
                    return Ok(());
                }

                // Mark Change merged when `merged_externally` fired (even when an outer `all_merged`
                // successor like `doc` is ALSO being created in this same transaction!).
                if transition_key == "merged_externally" {
                    let merged_s = encode_enum(&ChangeStatus::Merged)?;
                    tx.execute(
                        "UPDATE changes SET status = ?1, merged_at_ms = COALESCE(merged_at_ms, ?2), updated_at_ms = ?2
                         WHERE id = ?3 AND run_id = ?4",
                        params![merged_s, now_ms, change_id, run_id],
                    )?;
                } else if transition_key == "closed_without_merge" {
                    let ni_s = encode_enum(&ChangeStatus::NeedsIntervention)?;
                    tx.execute(
                        "UPDATE changes SET status = ?1, updated_at_ms = ?2
                         WHERE id = ?3 AND run_id = ?4",
                        params![ni_s, now_ms, change_id, run_id],
                    )?;
                }

                // P0 #3: Atomically persist the durable successor (Change-scoped OR outer `all_merged`
                // like `doc`!) inside the EXACT SAME transaction that consumes the wait!
                if let Some(succ) = successor_attempt {
                    self.upsert_stage_attempt(succ)?;
                    if let Some(sg) = successor_gate {
                        let _ = self.register_gate_request(sg)?;
                    }
                    if let Some(sw) = successor_wait {
                        self.upsert_external_wait(sw)?;
                    }
                    if succ.change_id.as_deref() == Some(change_id) {
                        let next_ch_status = match succ.stage_kind {
                            StageKind::Human => ChangeStatus::WaitingForHuman,
                            StageKind::Wait => ChangeStatus::WaitingForExternal,
                            _ => ChangeStatus::Queued,
                        };
                        let next_ch_s = encode_enum(&next_ch_status)?;
                        let rev_inc = i64::from(is_remediation_implement_attempt(succ));
                        tx.execute(
                            "UPDATE changes
                             SET status = ?1,
                                 current_stage = ?2,
                                 review_cycle_count = review_cycle_count + ?6,
                                 updated_at_ms = ?3
                             WHERE id = ?4 AND run_id = ?5",
                            params![next_ch_s, succ.stage_id, now_ms, change_id, run_id, rev_inc],
                        )?;
                    } else if succ.change_id.is_none() {
                        // Outer successor (e.g. `all_merged -> doc`): update Run stage & keep Running/Waiting!
                        let outer_rs = match succ.stage_kind {
                            StageKind::Human => RunStatus::WaitingForHuman,
                            StageKind::Wait => RunStatus::WaitingForExternal,
                            _ => RunStatus::Running,
                        };
                        let outer_rs_s = encode_enum(&outer_rs)?;
                        tx.execute(
                            "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                            params![outer_rs_s, succ.stage_id, now_ms, run_id],
                        )?;
                        return Ok(());
                    }
                }

                let changes = self.list_changes(Some(run_id), None)?;
                let mut agg = aggregate_run_status_from_changes(&changes);
                // P0 #3: NEVER prematurely mark the Run `Completed` inside wait consumption — the
                // workflow's `all_merged` owner (e.g. `doc` or explicit `$completed`) owns Run completion!
                if agg == RunStatus::Completed {
                    agg = RunStatus::Running;
                }
                let agg_s = encode_enum(&agg)?;
                if let Some(succ) = successor_attempt {
                    tx.execute(
                        "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                        params![agg_s, succ.stage_id, now_ms, run_id],
                    )?;
                } else {
                    tx.execute(
                        "UPDATE runs SET status = ?1, updated_at_ms = ?2 WHERE id = ?3",
                        params![agg_s, now_ms, run_id],
                    )?;
                }
            }

            Ok(())
        })
    }

    /// Delete a durable task-memory entry (used to clear completed `control/pending_action` intents).
    pub fn delete_task_memory_entry_by_key(
        &self,
        run_id: &str,
        change_id: Option<&str>,
        mem_key: &str,
    ) -> StoreResult<()> {
        match change_id {
            Some(cid) => {
                self.conn.execute(
                    "DELETE FROM task_memory_entries WHERE run_id = ?1 AND change_id = ?2 AND mem_key = ?3",
                    params![run_id, cid, mem_key],
                )?;
            }
            None => {
                self.conn.execute(
                    "DELETE FROM task_memory_entries WHERE run_id = ?1 AND change_id IS NULL AND mem_key = ?2",
                    params![run_id, mem_key],
                )?;
            }
        }
        Ok(())
    }

    /// List all runs that have a durable `control/pending_action` task-memory entry awaiting execution.
    pub fn list_runs_with_pending_control_actions(&self) -> StoreResult<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT run_id FROM task_memory_entries WHERE mem_key LIKE 'control/pending_action%'",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        collect_rows(rows)
    }

    /// Atomically supersede an active Plan into `new_plan` in ONE `BEGIN IMMEDIATE` transaction (P0 #4):
    /// revalidates active Plan, `version < max_plan_revisions`, and zero `PausedForTakeover` Changes;
    /// supersedes old Plan + non-merged Changes + open PRs + pending waits + pending gates (propagating
    /// EVERY error!); inserts `new_plan` + carried frozen `Merged` Changes + new `Queued` Changes!
    #[allow(clippy::too_many_arguments)]
    pub fn supersede_plan_atomic(
        &self,
        run_id: &str,
        old_plan_id: &str,
        new_plan: &Plan,
        carried_merged_changes: &[Change],
        new_changes: &[Change],
        max_plan_revisions: u32,
        now_ms: i64,
    ) -> StoreResult<Vec<String>> {
        self.supersede_plan_atomic_with_outputs(
            run_id,
            old_plan_id,
            new_plan,
            carried_merged_changes,
            new_changes,
            max_plan_revisions,
            None,
            &[],
            &[],
            now_ms,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn supersede_plan_atomic_with_outputs(
        &self,
        run_id: &str,
        old_plan_id: &str,
        new_plan: &Plan,
        carried_merged_changes: &[Change],
        new_changes: &[Change],
        max_plan_revisions: u32,
        consume_parent_attempt_id: Option<&str>,
        artifacts: &[ArtifactRecord],
        proposals: &[MemoryProposal],
        now_ms: i64,
    ) -> StoreResult<Vec<String>> {
        self.with_write_tx(|tx| {
            if let Some(pid) = consume_parent_attempt_id {
                crate::verify_consumable_parent_attempt(tx, run_id, pid)?;
            }
            let active = self
                .get_active_plan(run_id)?
                .ok_or_else(|| StoreError::NotFound {
                    entity: "active_plan",
                    id: run_id.to_string(),
                })?;
            if active.id != old_plan_id {
                return Err(StoreError::TransitionConflict(format!(
                    "expected active plan `{old_plan_id}`, found `{}`",
                    active.id
                )));
            }
            if active.version >= max_plan_revisions || new_plan.version > max_plan_revisions {
                return Err(StoreError::TransitionConflict(format!(
                    "plan revision cap ({max_plan_revisions}) exceeded for run `{run_id}` (active={}, new={})",
                    active.version, new_plan.version
                )));
            }
            if let Some(pid) = consume_parent_attempt_id {
                tx.execute(
                    "UPDATE stage_attempts SET consumed_at_ms = ?1 WHERE id = ?2 AND run_id = ?3",
                    params![now_ms, pid, run_id],
                )?;
            }
            for art in artifacts {
                self.upsert_artifact(art)?;
            }
            for prop in proposals {
                self.register_memory_proposal_idempotent(prop)?;
            }

            let existing_changes = self.list_changes(Some(run_id), Some(&active.id))?;
            if existing_changes
                .iter()
                .any(|c| c.status == ChangeStatus::PausedForTakeover)
            {
                return Err(StoreError::TransitionConflict(
                    "cannot supersede plan while a Change holds PausedForTakeover".into(),
                ));
            }

            let mut old_sup = active;
            old_sup.status = PlanStatus::Superseded;
            self.upsert_plan(&old_sup)?;

            let attempts = self.list_stage_attempts(Some(run_id))?;
            let pending_waits = self.list_external_waits(Some(run_id), true)?;
            let pending_gates = self.list_gates(true)?;
            let mut superseded_ids = Vec::new();

            for ch in &existing_changes {
                if ch.status == ChangeStatus::Merged {
                    continue;
                }
                let mut sup = ch.clone();
                sup.status = ChangeStatus::Superseded;
                sup.updated_at_ms = now_ms;
                self.upsert_change(&sup)?;
                superseded_ids.push(ch.id.clone());

                for mut pr in self.list_change_repo_prs(Some(&ch.id))? {
                    if pr.state != ChangePrState::Merged {
                        pr.state = ChangePrState::ClosedWithoutMerge;
                        pr.updated_at_ms = now_ms;
                        self.upsert_change_repo_pr(&pr)?;
                    }
                }

                let ch_att_ids: std::collections::BTreeSet<&str> = attempts
                    .iter()
                    .filter(|a| a.change_id.as_deref() == Some(ch.id.as_str()))
                    .map(|a| a.id.as_str())
                    .collect();
                for w in &pending_waits {
                    if ch_att_ids.contains(w.attempt_id.as_str()) {
                        let mut sw = w.clone();
                        sw.status = ExternalWaitStatus::Superseded;
                        sw.resolved_at_ms = Some(now_ms);
                        self.upsert_external_wait(&sw)?;
                    }
                }
                for g in &pending_gates {
                    if g.run_id == run_id && ch_att_ids.contains(g.attempt_id.as_str()) {
                        self.cancel_gate(&g.id, now_ms)?;
                    }
                }
                // P1 #1: Mark active/unconsumed attempts of superseded Changes as Cancelled & consumed
                // so superseded work can never advance after replan!
                let cancelled_s = encode_enum(&StageAttemptStatus::Aborted)?;
                tx.execute(
                    "UPDATE stage_attempts
                     SET status = ?1, ended_at_ms = COALESCE(ended_at_ms, ?2), consumed_at_ms = COALESCE(consumed_at_ms, ?2)
                     WHERE run_id = ?3 AND change_id = ?4 AND consumed_at_ms IS NULL",
                    params![cancelled_s, now_ms, run_id, ch.id],
                )?;
            }

            self.upsert_plan(new_plan)?;
            for frozen in carried_merged_changes {
                self.upsert_change(frozen)?;
            }
            for ch in new_changes {
                self.upsert_change(ch)?;
            }
            // P0 #3: Atomically persist a durable `schedule_loop` control intent inside the SAME
            // supersession transaction so a crash immediately after supersession STILL schedules
            // replacement Changes on restart!
            if !new_changes.is_empty() {
                let payload = serde_json::json!({ "kind": "schedule_loop" }).to_string();
                self.upsert_task_memory_entry(&TaskMemoryEntry {
                    id: format!("tm-sched-{}", run_id),
                    run_id: run_id.to_string(),
                    change_id: None,
                    scope_kind: TaskMemoryScopeKind::Initiative,
                    mem_key: "control/pending_action/schedule_loop".into(),
                    revision: 1,
                    content_sha256: format!("{:064x}", now_ms as u64),
                    content: payload,
                    updated_at_ms: now_ms,
                })?;
            }
            tx.execute(
                "UPDATE runs SET updated_at_ms = ?1 WHERE id = ?2",
                params![now_ms, run_id],
            )?;
            Ok(superseded_ids)
        })
    }

    /// Atomically commit Change-loop fan-out (Plan + Changes + Queued initial attempts + optional
    /// deletion of `control/pending_action/schedule_loop`) in ONE `BEGIN IMMEDIATE` transaction
    /// (P0 #1: authoritatively refuses to overwrite a `NeedsIntervention`, `PausedForTakeover`,
    /// or terminal Run!).
    pub fn commit_change_loop_fanout_atomic(
        &self,
        run_id: &str,
        plan: &Plan,
        changes: &[Change],
        attempts: &[StageAttempt],
        clear_schedule_intent: bool,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.commit_change_loop_fanout_atomic_with_prompts(
            run_id,
            plan,
            changes,
            attempts,
            &[],
            clear_schedule_intent,
            now_ms,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn commit_change_loop_fanout_atomic_with_prompts(
        &self,
        run_id: &str,
        plan: &Plan,
        changes: &[Change],
        attempts: &[StageAttempt],
        recovery_prompts: &[(String, String)],
        clear_schedule_intent: bool,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.with_write_tx(|tx| {
            let run_status: Option<String> = tx
                .query_row(
                    "SELECT status FROM runs WHERE id = ?1",
                    params![run_id],
                    |r| r.get(0),
                )
                .optional()?;
            if matches!(
                run_status.as_deref(),
                None | Some(
                    "needs_intervention"
                        | "paused_for_takeover"
                        | "completed"
                        | "failed"
                        | "cancelled"
                )
            ) {
                return Err(StoreError::TransitionConflict(format!(
                    "cannot commit change_loop fanout for run `{run_id}` in status {:?}",
                    run_status
                )));
            }
            self.upsert_plan(plan)?;
            for ch in changes {
                self.upsert_change(ch)?;
            }
            for att in attempts {
                self.upsert_stage_attempt(att)?;
            }
            for (att_id, prompt_text) in recovery_prompts {
                let payload = serde_json::json!({ "prompt": prompt_text }).to_string();
                tx.execute(
                    "UPDATE stage_attempts SET recovery_context_json = ?1 WHERE id = ?2 AND run_id = ?3",
                    params![payload, att_id, run_id],
                )?;
            }
            if clear_schedule_intent {
                tx.execute(
                    "DELETE FROM task_memory_entries
                     WHERE run_id = ?1 AND change_id IS NULL AND mem_key = 'control/pending_action/schedule_loop'",
                    params![run_id],
                )?;
            }
            let all_chs = self.list_changes(Some(run_id), None)?;
            let mut agg = aggregate_run_status_from_changes(&all_chs);
            if agg == RunStatus::Completed {
                agg = RunStatus::Running;
            }
            let agg_s = encode_enum(&agg)?;
            if let Some(first) = attempts.first() {
                tx.execute(
                    "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                    params![agg_s, first.stage_id, now_ms, run_id],
                )?;
            } else {
                tx.execute(
                    "UPDATE runs SET status = ?1, updated_at_ms = ?2 WHERE id = ?3",
                    params![agg_s, now_ms, run_id],
                )?;
            }
            Ok(())
        })
    }

    /// Atomically insert an outer `all_merged` Harness attempt, persist its optional steering
    /// prompt in `recovery_context_json`, and update `runs` in ONE `BEGIN IMMEDIATE` transaction
    /// (Phase D1 #6).
    pub fn queue_outer_harness_attempt_atomic(
        &self,
        run_id: &str,
        attempt: &StageAttempt,
        recovery_prompt: Option<&str>,
        now_ms: i64,
    ) -> StoreResult<()> {
        let rec_json = recovery_prompt.map(|p| serde_json::json!({ "prompt": p }).to_string());
        self.with_write_tx(|tx| {
            self.upsert_stage_attempt(attempt)?;
            if let Some(ref payload) = rec_json {
                tx.execute(
                    "UPDATE stage_attempts SET recovery_context_json = ?1 WHERE id = ?2 AND run_id = ?3",
                    params![payload, attempt.id, run_id],
                )?;
            }
            self.update_run_status(run_id, RunStatus::Running, Some(&attempt.stage_id), now_ms)?;
            Ok(())
        })
    }

    /// Atomically persist a restack checkpoint (`RebasedPendingPush`) AND its pinned target base
    /// `(base_branch, base_sha)` inside ONE `BEGIN IMMEDIATE` transaction (Track 2C Pass 2 P0 #3:
    /// zero crash gap between PR row and target-base metadata!).
    pub fn persist_restack_checkpoint_atomic(
        &self,
        pr: &ChangeRepoPr,
        target_base_branch: &str,
        target_base_sha: &str,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.with_write_tx(|_tx| {
            self.upsert_change_repo_pr(pr)?;
            let payload = serde_json::json!({
                "base_branch": target_base_branch,
                "base_sha": target_base_sha,
            })
            .to_string();
            self.upsert_task_memory_entry(&TaskMemoryEntry {
                id: format!("tm-rtb-{}", uuid::Uuid::new_v4().simple()),
                run_id: pr.run_id.clone(),
                change_id: Some(pr.change_id.clone()),
                scope_kind: TaskMemoryScopeKind::Change,
                mem_key: format!("control/restack_target_base/{}", pr.repo_id),
                content: payload,
                content_sha256: format!("rtb-{}-{now_ms}", pr.id),
                revision: 1,
                updated_at_ms: now_ms,
            })?;
            Ok(())
        })
    }

    /// Atomically finalize a completed child restack (`RestackState::Idle`), mark every immediate
    /// active-Plan descendant on the same `(plan_id, repo_id)` as `RestackState::Pending`, and
    /// (Track 2C P0 #2, Pass 2 P0 #3 & P1 #7):
    /// 1. If `pinned_target` (`(base_branch, base_sha)`) no longer matches the parent's current
    ///    branch/head (parent repush OR open -> `Merged` transition), keep
    ///    `restack_state = RestackState::Pending` so the next tick runs a fresh squash-safe rebase!
    /// 2. Otherwise, when `require_verify == true`, atomically persist a durable head-bound
    ///    `control/post_restack_verify` obligation in the SAME transaction so a crash can NEVER
    ///    bypass verification or expose an unverified head for merging!
    ///
    /// Returns `(marked_children_count, requeued_for_newer_parent)`.
    pub fn complete_restack_and_mark_children_pending_atomic(
        &self,
        completed_pr: &ChangeRepoPr,
        pinned_target: Option<(&str, &str)>,
        require_verify: bool,
        now_ms: i64,
    ) -> StoreResult<(usize, bool)> {
        self.with_write_tx(|_tx| {
            let all_prs = self.list_change_repo_prs(None)?;
            let default_branch = self
                .list_repositories()?
                .into_iter()
                .find(|r| r.id == completed_pr.repo_id)
                .map(|r| r.default_branch)
                .unwrap_or_else(|| "main".into());

            // P0 #3 & P1 #7: Detect if parent moved OR transitioned open -> Merged while child
            // was pushing/retargeting a checkpoint!
            let mut pr_to_save = completed_pr.clone();
            let mut requeued_for_newer_parent = false;
            if let Some((pinned_branch, pinned_sha)) = pinned_target {
                let branch_changed = pinned_branch != pr_to_save.base_branch;
                let parent_pr_opt = pr_to_save
                    .parent_change_id
                    .as_deref()
                    .and_then(|parent_cid| {
                        all_prs.iter().find(|p| {
                            p.run_id == pr_to_save.run_id
                                && p.plan_id == pr_to_save.plan_id
                                && p.repo_id == pr_to_save.repo_id
                                && p.change_id == parent_cid
                        })
                    });
                let parent_merged_since_rebase = parent_pr_opt.is_some_and(|pp| {
                    pp.state == ChangePrState::Merged && pinned_branch != default_branch
                });
                let open_parent_moved = parent_pr_opt.is_some_and(|pp| {
                    pp.state != ChangePrState::Merged
                        && pp
                            .expected_head_sha
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .is_some_and(|cur| cur != pinned_sha)
                });

                if branch_changed || parent_merged_since_rebase || open_parent_moved {
                    pr_to_save.base_branch = pinned_branch.to_string();
                    pr_to_save.branch_point_sha = Some(pinned_sha.to_string());
                    pr_to_save.pre_push_remote_sha = None;
                    pr_to_save.pending_push_head_sha = None;
                    pr_to_save.restack_state = RestackState::Pending;
                    pr_to_save.updated_at_ms = now_ms;
                    requeued_for_newer_parent = true;
                }
            }

            let mut marked = 0usize;
            for mut child in all_prs.iter().cloned() {
                if child.run_id == pr_to_save.run_id
                    && child.plan_id == pr_to_save.plan_id
                    && child.repo_id == pr_to_save.repo_id
                    && child.parent_change_id.as_deref() == Some(pr_to_save.change_id.as_str())
                    && child.state != ChangePrState::Merged
                    && child.restack_state == RestackState::Idle
                {
                    child.restack_state = RestackState::Pending;
                    child.updated_at_ms = now_ms;
                    self.upsert_change_repo_pr(&child)?;
                    marked += 1;
                }
            }
            self.upsert_change_repo_pr(&pr_to_save)?;

            // Clean up any per-repo checkpoint target-base key once this checkpoint finalized!
            let target_key = format!("control/restack_target_base/{}", pr_to_save.repo_id);
            let _ = self.delete_task_memory_entry_by_key(
                &pr_to_save.run_id,
                Some(&pr_to_save.change_id),
                &target_key,
            );

            // P0 #2: Persist durable head-bound `control/post_restack_verify` in the SAME tx!
            if require_verify && !requeued_for_newer_parent {
                let mut heads: std::collections::BTreeMap<String, String> =
                    std::collections::BTreeMap::new();
                for p in self.list_change_repo_prs(Some(&pr_to_save.change_id))? {
                    if p.run_id == pr_to_save.run_id
                        && p.plan_id == pr_to_save.plan_id
                        && let Some(sha) = p
                            .expected_head_sha
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    {
                        heads.insert(p.repo_id, sha.to_string());
                    }
                }
                let content = serde_json::json!({
                    "attempt_id": serde_json::Value::Null,
                    "expected_heads": heads,
                })
                .to_string();
                self.upsert_task_memory_entry(&TaskMemoryEntry {
                    id: format!("tm-prv-{}", uuid::Uuid::new_v4().simple()),
                    run_id: pr_to_save.run_id.clone(),
                    change_id: Some(pr_to_save.change_id.clone()),
                    scope_kind: TaskMemoryScopeKind::Change,
                    mem_key: "control/post_restack_verify".into(),
                    content,
                    content_sha256: format!("prv-{}-{}", pr_to_save.id, now_ms),
                    revision: 1,
                    updated_at_ms: now_ms,
                })?;
            }

            Ok((marked, requeued_for_newer_parent))
        })
    }

    /// Return all distinct `run_id`s that have a durable `control/post_restack_verify` obligation
    /// so daemon crash recovery (`watcher.rs`) ALWAYS retries pending post-restack verifications (P0 #2).
    pub fn list_runs_with_post_restack_verify(&self) -> StoreResult<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT run_id FROM task_memory_entries WHERE mem_key = 'control/post_restack_verify'",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Check whether `change_id` currently has an outstanding `control/post_restack_verify` obligation (P0 #2).
    pub fn has_pending_post_restack_verify(
        &self,
        run_id: &str,
        change_id: &str,
    ) -> StoreResult<bool> {
        Ok(self
            .list_task_memory_entries(run_id, Some(change_id))?
            .into_iter()
            .any(|e| e.mem_key == "control/post_restack_verify"))
    }

    /// Atomically validate and clear `control/post_restack_verify` when `attempt_id` passes `test_review`:
    /// returns `Ok(true)` ONLY if `control/post_restack_verify` is bound to `attempt_id`, EVERY
    /// active-plan repo PR for `change_id` is `RestackState::Idle`, AND EVERY repo's current
    /// `expected_head_sha` still matches the exact `expected_heads` snapshot tested by `attempt_id`!
    /// Otherwise preserves `control/post_restack_verify` (updating its `attempt_id` to `null` for
    /// fresh re-verification!) and returns `Ok(false)` (P0 #2 & P0 #3).
    pub fn clear_post_restack_verify_if_attempt_matches_atomic(
        &self,
        run_id: &str,
        change_id: &str,
        attempt_id: &str,
        now_ms: i64,
    ) -> StoreResult<bool> {
        self.with_write_tx(|_tx| {
            let Some(active_plan) = self.get_active_plan(run_id)? else {
                return Ok(false);
            };
            let Some(entry) = self
                .list_task_memory_entries(run_id, Some(change_id))?
                .into_iter()
                .find(|e| e.mem_key == "control/post_restack_verify")
            else {
                return Ok(true);
            };
            let parsed: serde_json::Value =
                serde_json::from_str(&entry.content).unwrap_or(serde_json::Value::Null);
            let bound_attempt = parsed.get("attempt_id").and_then(|v| v.as_str());
            let expected_map = parsed
                .get("expected_heads")
                .and_then(|v| v.as_object())
                .cloned()
                .unwrap_or_default();

            let ch_prs: Vec<ChangeRepoPr> = self
                .list_change_repo_prs(Some(change_id))?
                .into_iter()
                .filter(|p| p.run_id == run_id && p.plan_id == active_plan.id)
                .collect();

            let all_idle =
                !ch_prs.is_empty() && ch_prs.iter().all(|p| p.restack_state == RestackState::Idle);
            let all_heads_match = bound_attempt == Some(attempt_id)
                && all_idle
                && expected_map.len() == ch_prs.len()
                && ch_prs.iter().all(|p| {
                    expected_map
                        .get(&p.repo_id)
                        .and_then(|v| v.as_str())
                        .is_some_and(|sha| {
                            !sha.is_empty() && p.expected_head_sha.as_deref() == Some(sha)
                        })
                });

            if all_heads_match {
                self.delete_task_memory_entry_by_key(
                    run_id,
                    Some(change_id),
                    "control/post_restack_verify",
                )?;
                Ok(true)
            } else {
                // Stale verification pass (e.g. a repo head changed during test_review!):
                // clear `attempt_id` so the reconciler immediately schedules a fresh verification!
                let mut current_heads: std::collections::BTreeMap<String, String> =
                    std::collections::BTreeMap::new();
                for p in &ch_prs {
                    if let Some(sha) = p
                        .expected_head_sha
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        current_heads.insert(p.repo_id.clone(), sha.to_string());
                    }
                }
                let refreshed = serde_json::json!({
                    "attempt_id": serde_json::Value::Null,
                    "expected_heads": current_heads,
                })
                .to_string();
                self.upsert_task_memory_entry(&TaskMemoryEntry {
                    id: entry.id,
                    run_id: run_id.to_string(),
                    change_id: Some(change_id.to_string()),
                    scope_kind: TaskMemoryScopeKind::Change,
                    mem_key: "control/post_restack_verify".into(),
                    content: refreshed,
                    content_sha256: format!("prv-stale-{attempt_id}-{now_ms}"),
                    revision: entry.revision.saturating_add(1),
                    updated_at_ms: now_ms,
                })?;
                Ok(false)
            }
        })
    }

    /// Atomically commit restack conflict entry (`ChangeRepoPr::Conflict`, supersede pending waits,
    /// per-repo `ConflictRepoContext`, and `conflict_resolve` or `HumanStageDecision` gate) in ONE
    /// `BEGIN IMMEDIATE` transaction (P0 #3 & P1 #2).
    #[allow(clippy::too_many_arguments)]
    pub fn commit_restack_conflict_atomic(
        &self,
        pr: &ChangeRepoPr,
        conflict_ctx_entry: &TaskMemoryEntry,
        conflict_summary: &TaskMemoryEntry,
        next_attempt: Option<&StageAttempt>,
        next_human_gate: Option<&GateRecord>,
        deferred_behind_active_conflict: bool,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.with_write_tx(|tx| {
            Self::assert_no_run_takeover_tx(tx, &pr.run_id)?;
            self.upsert_change_repo_pr(pr)?;
            // Invalidate any pending external waits for this Change in the same transaction
            let ch_att_ids: std::collections::BTreeSet<String> = self
                .list_stage_attempts(Some(&pr.run_id))?
                .into_iter()
                .filter(|a| a.change_id.as_deref() == Some(pr.change_id.as_str()))
                .map(|a| a.id)
                .collect();
            for mut w in self.list_external_waits(Some(&pr.run_id), true)? {
                if ch_att_ids.contains(&w.attempt_id) {
                    w.status = ExternalWaitStatus::Superseded;
                    w.resolved_at_ms = Some(now_ms);
                    self.upsert_external_wait(&w)?;
                }
            }
            self.upsert_task_memory_entry(conflict_ctx_entry)?;
            self.upsert_task_memory_entry(conflict_summary)?;
            if deferred_behind_active_conflict {
                // P0 #2: Another repository's conflict chain is already active on this Change;
                // keep this repo's ConflictRepoContext durably queued without perturbing the active attempt!
                return Ok(());
            }
            if let Some(att) = next_attempt {
                self.upsert_stage_attempt(att)?;
                if let Some(gate) = next_human_gate {
                    let _ = self.register_gate_request(gate)?;
                }
                // P0 #1: NEVER reset an already-executing Change back to `ChangeStatus::Queued`
                // (which is reserved strictly for Changes that have never started!). Keep it
                // `Running` while the individual `conflict_resolve` attempt is `Queued`.
                let ch_st = match att.stage_kind {
                    StageKind::Human => ChangeStatus::WaitingForHuman,
                    _ => ChangeStatus::Running,
                };
                let ch_s = encode_enum(&ch_st)?;
                tx.execute(
                    "UPDATE changes SET status = ?1, current_stage = ?2, updated_at_ms = ?3
                     WHERE id = ?4 AND run_id = ?5",
                    params![ch_s, att.stage_id, now_ms, pr.change_id, pr.run_id],
                )?;
                let run_st = match att.stage_kind {
                    StageKind::Human => RunStatus::WaitingForHuman,
                    _ => RunStatus::Running,
                };
                let run_s = encode_enum(&run_st)?;
                tx.execute(
                    "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                    params![run_s, att.stage_id, now_ms, pr.run_id],
                )?;
            } else {
                let ni_c = encode_enum(&ChangeStatus::NeedsIntervention)?;
                let ni_r = encode_enum(&RunStatus::NeedsIntervention)?;
                tx.execute(
                    "UPDATE changes SET status = ?1, updated_at_ms = ?2 WHERE id = ?3 AND run_id = ?4",
                    params![ni_c, now_ms, pr.change_id, pr.run_id],
                )?;
                tx.execute(
                    "UPDATE runs SET status = ?1, updated_at_ms = ?2 WHERE id = ?3",
                    params![ni_r, now_ms, pr.run_id],
                )?;
            }
            Ok(())
        })
    }

    /// Atomically commit `pr-result.json` ingestion (updated PR rows + verified conflict-context
    /// cleanup + retired lineage seeds + descendant `RestackState::Pending` obligations + any
    /// immediate restack control intents + optional next serialized conflict attempt/gate) in ONE
    /// `BEGIN IMMEDIATE` transaction (P0 #2, P0 #3 & P1 #5).
    #[allow(clippy::too_many_arguments)]
    pub fn commit_pr_result_ingestion_atomic(
        &self,
        run_id: &str,
        change_id: &str,
        prs_to_upsert: &[ChangeRepoPr],
        entries_to_upsert: &[TaskMemoryEntry],
        keys_to_delete: &[(Option<String>, String)],
        mark_children_pending_for_repos: &[String],
        consume_attempt_for_next_conflict: Option<&str>,
        next_conflict_attempt: Option<&StageAttempt>,
        next_conflict_gate: Option<&GateRecord>,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.commit_pr_result_ingestion_atomic_with_outputs(
            run_id,
            change_id,
            prs_to_upsert,
            entries_to_upsert,
            keys_to_delete,
            mark_children_pending_for_repos,
            consume_attempt_for_next_conflict,
            next_conflict_attempt,
            next_conflict_gate,
            &[],
            &[],
            now_ms,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn commit_pr_result_ingestion_atomic_with_outputs(
        &self,
        run_id: &str,
        change_id: &str,
        prs_to_upsert: &[ChangeRepoPr],
        entries_to_upsert: &[TaskMemoryEntry],
        keys_to_delete: &[(Option<String>, String)],
        mark_children_pending_for_repos: &[String],
        consume_attempt_for_next_conflict: Option<&str>,
        next_conflict_attempt: Option<&StageAttempt>,
        next_conflict_gate: Option<&GateRecord>,
        artifacts: &[ArtifactRecord],
        proposals: &[MemoryProposal],
        now_ms: i64,
    ) -> StoreResult<()> {
        self.with_write_tx(|tx| {
            for pr in prs_to_upsert {
                self.upsert_change_repo_pr(pr)?;
            }
            if !mark_children_pending_for_repos.is_empty()
                && let Some(active_plan) = self.get_active_plan(run_id)?
            {
                let repo_set: std::collections::BTreeSet<&str> = mark_children_pending_for_repos
                    .iter()
                    .map(String::as_str)
                    .collect();
                for mut child in self.list_change_repo_prs(None)? {
                    if child.run_id == run_id
                        && child.plan_id == active_plan.id
                        && child.parent_change_id.as_deref() == Some(change_id)
                        && repo_set.contains(child.repo_id.as_str())
                        && child.state != ChangePrState::Merged
                        && child.restack_state == RestackState::Idle
                    {
                        child.restack_state = RestackState::Pending;
                        child.updated_at_ms = now_ms;
                        self.upsert_change_repo_pr(&child)?;
                    }
                }
            }
            for entry in entries_to_upsert {
                self.upsert_task_memory_entry(entry)?;
            }
            for (cid_opt, key) in keys_to_delete {
                match cid_opt.as_deref() {
                    Some(cid) => {
                        tx.execute(
                            "DELETE FROM task_memory_entries WHERE run_id = ?1 AND change_id = ?2 AND mem_key = ?3",
                            params![run_id, cid, key],
                        )?;
                    }
                    None => {
                        tx.execute(
                            "DELETE FROM task_memory_entries WHERE run_id = ?1 AND change_id IS NULL AND mem_key = ?2",
                            params![run_id, key],
                        )?;
                    }
                }
            }
            if let Some(att) = next_conflict_attempt {
                if let Some(parent_id) = consume_attempt_for_next_conflict {
                    crate::verify_consumable_parent_attempt(tx, run_id, parent_id)?;
                    for art in artifacts {
                        self.upsert_artifact(art)?;
                    }
                    for prop in proposals {
                        self.register_memory_proposal_idempotent(prop)?;
                    }
                    tx.execute(
                        "UPDATE stage_attempts SET consumed_at_ms = ?1 WHERE id = ?2 AND run_id = ?3",
                        params![now_ms, parent_id, run_id],
                    )?;
                }
                self.upsert_stage_attempt(att)?;
                if let Some(g) = next_conflict_gate {
                    let _ = self.register_gate_request(g)?;
                }
                let ch_st = match att.stage_kind {
                    StageKind::Human => ChangeStatus::WaitingForHuman,
                    _ => ChangeStatus::Running,
                };
                let ch_s = encode_enum(&ch_st)?;
                tx.execute(
                    "UPDATE changes SET status = ?1, current_stage = ?2, updated_at_ms = ?3
                     WHERE id = ?4 AND run_id = ?5",
                    params![ch_s, att.stage_id, now_ms, change_id, run_id],
                )?;
            }
            Ok(())
        })
    }

    /// Atomically consume a pending control-action intent AND insert a queued successor `StageAttempt`
    /// (verifying Run is NOT `PausedForTakeover`) in ONE `BEGIN IMMEDIATE` transaction (P1 #4 & P1 #7).
    pub fn consume_control_action_and_queue_attempt_atomic(
        &self,
        run_id: &str,
        mem_key: &str,
        attempt: &StageAttempt,
        now_ms: i64,
    ) -> StoreResult<bool> {
        self.with_write_tx(|tx| {
            let run_status_s: String = tx.query_row(
                "SELECT status FROM runs WHERE id = ?1",
                params![run_id],
                |r| r.get(0),
            )?;
            let run_status: RunStatus = decode_enum("runs.status", &run_status_s)?;
            // P0 #2: Authoritatively reject consuming pending control actions (e.g. `replan`)
            // while a Run holds `PausedForTakeover`, `NeedsIntervention`, or any terminal status!
            if matches!(
                run_status,
                RunStatus::PausedForTakeover
                    | RunStatus::NeedsIntervention
                    | RunStatus::Completed
                    | RunStatus::Failed
                    | RunStatus::Cancelled
            ) {
                return Ok(false);
            }
            let deleted = tx.execute(
                "DELETE FROM task_memory_entries
                 WHERE run_id = ?1 AND change_id IS NULL AND mem_key = ?2",
                params![run_id, mem_key],
            )?;
            if deleted != 1 {
                return Ok(false);
            }
            self.upsert_stage_attempt(attempt)?;
            let running_s = encode_enum(&RunStatus::Running)?;
            tx.execute(
                "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                params![running_s, attempt.stage_id, now_ms, run_id],
            )?;
            Ok(true)
        })
    }

    pub fn is_human_stage_decision_consumed_with_response(
        &self,
        gate_id: &str,
        response: &serde_json::Value,
    ) -> StoreResult<bool> {
        let row: Option<(String, Option<String>, Option<i64>)> = self
            .conn
            .query_row(
                "SELECT gate_type, response_json, consumed_at_ms FROM gates WHERE id = ?1",
                params![gate_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((gt_s, res_s, Some(_))) = row else {
            return Ok(false);
        };
        let gt: GateType = decode_enum("gates.gate_type", &gt_s)?;
        if gt != GateType::HumanStageDecision {
            return Ok(false);
        }
        let stored: Option<serde_json::Value> =
            res_s.as_deref().map(serde_json::from_str).transpose()?;
        Ok(stored.as_ref() == Some(response))
    }

    pub fn list_unconsumed_resolved_human_stage_decisions(
        &self,
    ) -> StoreResult<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT run_id, id FROM gates
             WHERE gate_type = 'human_stage_decision'
               AND status = 'resolved'
               AND consumed_at_ms IS NULL
               AND EXISTS (SELECT 1 FROM runs r
                           WHERE r.id = gates.run_id
                             AND r.status NOT IN ('cancelled', 'failed'))
             ORDER BY resolved_at_ms ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        collect_rows(rows)
    }
}

struct PlanRow {
    id: String,
    run_id: String,
    version: u32,
    implicit: i64,
    status: String,
    summary: String,
    plan_yaml: String,
    delivery_override_json: Option<String>,
    created_at_ms: i64,
    approved_at_ms: Option<i64>,
}

fn map_change_repo_pr_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChangeRepoPrRow> {
    Ok(ChangeRepoPrRow {
        id: row.get(0)?,
        run_id: row.get(1)?,
        plan_id: row.get(2)?,
        change_id: row.get(3)?,
        repo_id: row.get(4)?,
        repo_slug: row.get(5)?,
        delivery_mode: row.get(6)?,
        branch: row.get(7)?,
        base_branch: row.get(8)?,
        merge_order: row.get(9)?,
        pr_number: row.get(10)?,
        pr_url: row.get(11)?,
        pr_title: row.get(12)?,
        checks_summary_json: row.get(13)?,
        last_polled_at_ms: row.get(14)?,
        last_poll_error: row.get(15)?,
        expected_head_sha: row.get(16)?,
        remote_head_sha: row.get(17)?,
        pre_push_remote_sha: row.get(18)?,
        pending_push_head_sha: row.get(19)?,
        parent_change_id: row.get(20)?,
        branch_point_sha: row.get(21)?,
        restack_state: row.get(22)?,
        merge_commit_sha: row.get(23)?,
        state: row.get(24)?,
        cursor_json: row.get(25)?,
        hidden_at_ms: row.get(26)?,
        updated_at_ms: row.get(27)?,
        mergeable_state: row.get(28)?,
    })
}

fn decode_change_repo_pr_row(r: ChangeRepoPrRow) -> StoreResult<ChangeRepoPr> {
    let checks_summary = r
        .checks_summary_json
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?;
    Ok(ChangeRepoPr {
        id: r.id,
        run_id: r.run_id,
        plan_id: r.plan_id,
        change_id: r.change_id,
        repo_id: r.repo_id,
        repo_slug: r.repo_slug,
        delivery_mode: decode_enum("change_repo_prs.delivery_mode", &r.delivery_mode)?,
        branch: r.branch,
        base_branch: r.base_branch,
        merge_order: r.merge_order,
        pr_number: r.pr_number,
        pr_url: r.pr_url,
        pr_title: r.pr_title,
        checks_summary,
        last_polled_at_ms: r.last_polled_at_ms,
        last_poll_error: r.last_poll_error,
        expected_head_sha: r.expected_head_sha,
        remote_head_sha: r.remote_head_sha,
        pre_push_remote_sha: r.pre_push_remote_sha,
        pending_push_head_sha: r.pending_push_head_sha,
        parent_change_id: r.parent_change_id,
        branch_point_sha: r.branch_point_sha,
        restack_state: decode_enum("change_repo_prs.restack_state", &r.restack_state)?,
        merge_commit_sha: r.merge_commit_sha,
        state: decode_enum("change_repo_prs.state", &r.state)?,
        cursor_json: r.cursor_json,
        hidden_at_ms: r.hidden_at_ms,
        mergeable_state: r
            .mergeable_state
            .as_deref()
            .map(|state| decode_enum("change_repo_prs.mergeable_state", state))
            .transpose()?,
        updated_at_ms: r.updated_at_ms,
    })
}

struct ChangeRepoPrRow {
    id: String,
    run_id: String,
    plan_id: String,
    change_id: String,
    repo_id: String,
    repo_slug: String,
    delivery_mode: String,
    branch: String,
    base_branch: String,
    merge_order: u32,
    pr_number: Option<u32>,
    pr_url: Option<String>,
    pr_title: Option<String>,
    checks_summary_json: Option<String>,
    last_polled_at_ms: Option<i64>,
    last_poll_error: Option<String>,
    expected_head_sha: Option<String>,
    remote_head_sha: Option<String>,
    pre_push_remote_sha: Option<String>,
    pending_push_head_sha: Option<String>,
    parent_change_id: Option<String>,
    branch_point_sha: Option<String>,
    restack_state: String,
    merge_commit_sha: Option<String>,
    state: String,
    cursor_json: String,
    hidden_at_ms: Option<i64>,
    mergeable_state: Option<String>,
    updated_at_ms: i64,
}

struct AwarenessRow {
    id: String,
    operation_id: String,
    revert_operation_id: Option<String>,
    proposal_id: String,
    run_id: String,
    change_id: Option<String>,
    persona_id: Option<String>,
    target_layer: String,
    scope_id: String,
    rel_path: String,
    before_file_sha256: Option<String>,
    after_file_sha256: Option<String>,
    revert_expected_file_sha256: Option<String>,
    promoted_block_sha256: String,
    edited_block_sha256: Option<String>,
    commit_sha: Option<String>,
    revert_commit_sha: Option<String>,
    diff_markdown: String,
    status: String,
    created_at_ms: i64,
    acknowledged_at_ms: Option<i64>,
    reverted_at_ms: Option<i64>,
}
