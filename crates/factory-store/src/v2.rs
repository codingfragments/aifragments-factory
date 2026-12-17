//! RFC-004 Workflow v2 persistence methods on `FactoryStore`:
//! Plans, Changes, per-repository PR state (`change_repo_prs`), External Waits & Event Ledger,
//! workflow-configured Task Memory, and Crash-Safe Memory Awareness Journal.

use factory_domain::*;
use rusqlite::{ErrorCode, OptionalExtension, params};

use crate::{FactoryStore, StoreError, StoreResult, collect_rows, decode_enum, encode_enum};

impl FactoryStore {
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
        let restack_s = encode_enum(&pr.restack_state)?;
        let state_s = encode_enum(&pr.state)?;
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
                    id, run_id, plan_id, change_id, repo_id, repo_slug, branch, base_branch,
                    merge_order, pr_number, pr_url, expected_head_sha, remote_head_sha,
                    pre_push_remote_sha, pending_push_head_sha, parent_change_id, branch_point_sha,
                    restack_state, merge_commit_sha, state, cursor_json, updated_at_ms
                 )
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)
                 ON CONFLICT(id) DO UPDATE SET
                    base_branch = excluded.base_branch,
                    merge_order = excluded.merge_order,
                    pr_number = COALESCE(excluded.pr_number, change_repo_prs.pr_number),
                    pr_url = COALESCE(excluded.pr_url, change_repo_prs.pr_url),
                    expected_head_sha = excluded.expected_head_sha,
                    remote_head_sha = excluded.remote_head_sha,
                    pre_push_remote_sha = excluded.pre_push_remote_sha,
                    pending_push_head_sha = excluded.pending_push_head_sha,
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
                    pr.branch,
                    pr.base_branch,
                    pr.merge_order,
                    pr.pr_number,
                    pr.pr_url,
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
                    pr.updated_at_ms,
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_change_repo_prs(&self, change_id: Option<&str>) -> StoreResult<Vec<ChangeRepoPr>> {
        let sql = if change_id.is_some() {
            "SELECT id, run_id, plan_id, change_id, repo_id, repo_slug, branch, base_branch,
                    merge_order, pr_number, pr_url, expected_head_sha, remote_head_sha,
                    pre_push_remote_sha, pending_push_head_sha, parent_change_id, branch_point_sha,
                    restack_state, merge_commit_sha, state, cursor_json, updated_at_ms
             FROM change_repo_prs WHERE change_id = ?1 ORDER BY merge_order ASC, repo_slug ASC"
        } else {
            "SELECT id, run_id, plan_id, change_id, repo_id, repo_slug, branch, base_branch,
                    merge_order, pr_number, pr_url, expected_head_sha, remote_head_sha,
                    pre_push_remote_sha, pending_push_head_sha, parent_change_id, branch_point_sha,
                    restack_state, merge_commit_sha, state, cursor_json, updated_at_ms
             FROM change_repo_prs ORDER BY merge_order ASC, repo_slug ASC, id ASC"
        };
        let mut stmt = self.conn.prepare(sql)?;
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<ChangeRepoPrRow> {
            Ok(ChangeRepoPrRow {
                id: row.get(0)?,
                run_id: row.get(1)?,
                plan_id: row.get(2)?,
                change_id: row.get(3)?,
                repo_id: row.get(4)?,
                repo_slug: row.get(5)?,
                branch: row.get(6)?,
                base_branch: row.get(7)?,
                merge_order: row.get(8)?,
                pr_number: row.get(9)?,
                pr_url: row.get(10)?,
                expected_head_sha: row.get(11)?,
                remote_head_sha: row.get(12)?,
                pre_push_remote_sha: row.get(13)?,
                pending_push_head_sha: row.get(14)?,
                parent_change_id: row.get(15)?,
                branch_point_sha: row.get(16)?,
                restack_state: row.get(17)?,
                merge_commit_sha: row.get(18)?,
                state: row.get(19)?,
                cursor_json: row.get(20)?,
                updated_at_ms: row.get(21)?,
            })
        };
        let raw = if let Some(cid) = change_id {
            collect_rows(stmt.query_map(params![cid], map_row)?)?
        } else {
            collect_rows(stmt.query_map([], map_row)?)?
        };
        let mut out = Vec::with_capacity(raw.len());
        for r in raw {
            out.push(ChangeRepoPr {
                id: r.id,
                run_id: r.run_id,
                plan_id: r.plan_id,
                change_id: r.change_id,
                repo_id: r.repo_id,
                repo_slug: r.repo_slug,
                branch: r.branch,
                base_branch: r.base_branch,
                merge_order: r.merge_order,
                pr_number: r.pr_number,
                pr_url: r.pr_url,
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
                updated_at_ms: r.updated_at_ms,
            });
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
                 SET status = ?1, commit_sha = ?2, after_file_sha256 = ?3
                 WHERE id = ?4",
                params![indexed_s, commit_sha, after_file_sha256, event_id],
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

    // ---- Coordinator-Only `HumanStageDecision` Transactional Consumption (RFC-004 §3.4) ----

    /// Atomically validate & consume a resolved coordinator-only `HumanStageDecision` gate and its
    /// zero-harness `WaitingForHuman` stage attempt in ONE `IMMEDIATE` transaction:
    /// - Verifies `gate_type == HumanStageDecision`, `status == Resolved`, `consumed_at_ms IS NULL`.
    /// - Verifies `response.transition` is a declared transition key in the gate request.
    /// - Verifies the bound attempt is `kind == human`, `WaitingForHuman`, unconsumed, current in its
    ///   `(run_id, change_id)` scope, belongs to the `active` Plan (if Change-scoped), and has no
    ///   active `PausedForTakeover`.
    /// - Atomically sets `gates.consumed_at_ms`, `stage_attempts.consumed_at_ms`,
    ///   `stage_attempts.status = 'succeeded'`, `stage_attempts.outcome_transition = transition`,
    ///   and transitions `runs.status` cleanly (`Cancelled` for cancel, else `Running`).
    pub fn consume_human_stage_decision_atomic(
        &self,
        run_id: &str,
        gate_id: &str,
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
            let next_run_status = if chosen_transition == "cancel" {
                RunStatus::Cancelled
            } else {
                RunStatus::Running
            };
            let next_run_s = encode_enum(&next_run_status)?;
            tx.execute(
                "UPDATE runs SET status = ?1, updated_at_ms = ?2 WHERE id = ?3",
                params![next_run_s, now_ms, run_id],
            )?;
            Ok((attempt_id, chosen_transition))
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

struct ChangeRepoPrRow {
    id: String,
    run_id: String,
    plan_id: String,
    change_id: String,
    repo_id: String,
    repo_slug: String,
    branch: String,
    base_branch: String,
    merge_order: u32,
    pr_number: Option<u32>,
    pr_url: Option<String>,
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
