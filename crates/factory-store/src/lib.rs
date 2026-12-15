pub mod demo;
pub mod error;

use std::path::Path;

use factory_domain::*;
use rusqlite::{Connection, OptionalExtension, params};

pub use error::{StoreError, StoreResult};

const MIGRATIONS: &[(i64, &str)] = &[(1, include_str!("../migrations/0001_initial.sql"))];

pub struct FactoryStore {
    conn: Connection,
}

impl FactoryStore {
    /// Open or create a persistent SQLite database in WAL mode with foreign keys enabled.
    pub fn open(path: impl AsRef<Path>) -> StoreResult<Self> {
        let conn = Connection::open(path)?;
        let store = Self { conn };
        store.configure_pragmas(false)?;
        store.run_migrations()?;
        Ok(store)
    }

    /// Open an isolated in-memory SQLite database (for unit tests and `--demo` mode).
    pub fn open_in_memory() -> StoreResult<Self> {
        let conn = Connection::open_in_memory()?;
        let store = Self { conn };
        store.configure_pragmas(true)?;
        store.run_migrations()?;
        Ok(store)
    }

    fn configure_pragmas(&self, in_memory: bool) -> StoreResult<()> {
        if !in_memory {
            self.conn.pragma_update(None, "journal_mode", "WAL")?;
            self.conn.pragma_update(None, "synchronous", "NORMAL")?;
        }
        self.conn.pragma_update(None, "foreign_keys", "ON")?;
        self.conn.pragma_update(None, "busy_timeout", 5000i64)?;
        Ok(())
    }

    fn run_migrations(&self) -> StoreResult<()> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at_ms INTEGER NOT NULL
            );",
        )?;

        for &(version, sql) in MIGRATIONS {
            let applied: Option<i64> = self
                .conn
                .query_row(
                    "SELECT version FROM schema_migrations WHERE version = ?1",
                    params![version],
                    |row| row.get(0),
                )
                .optional()?;

            if applied.is_none() {
                let tx = self.conn.unchecked_transaction()?;
                tx.execute_batch(sql)?;
                let now_ms = chrono::Utc::now().timestamp_millis();
                tx.execute(
                    "INSERT INTO schema_migrations (version, applied_at_ms) VALUES (?1, ?2)",
                    params![version, now_ms],
                )?;
                tx.commit()?;
            }
        }
        Ok(())
    }

    // ---- Projects & Repositories ----

    pub fn upsert_project(&self, project: &Project) -> StoreResult<()> {
        self.conn.execute(
            "INSERT INTO projects (id, slug, name, workflow_id, memory_root, trust_project_pi, strict_arch_blocking, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
               slug = excluded.slug,
               name = excluded.name,
               workflow_id = excluded.workflow_id,
               memory_root = excluded.memory_root,
               trust_project_pi = excluded.trust_project_pi,
               strict_arch_blocking = excluded.strict_arch_blocking",
            params![
                project.id,
                project.slug,
                project.name,
                project.workflow_id,
                project.memory_root,
                bool_to_i64(project.trust_project_pi),
                bool_to_i64(project.strict_arch_blocking),
                project.created_at_ms,
            ],
        )?;
        Ok(())
    }

    pub fn list_projects(&self) -> StoreResult<Vec<Project>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, slug, name, workflow_id, memory_root, trust_project_pi, strict_arch_blocking, created_at_ms
             FROM projects ORDER BY created_at_ms ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(Project {
                id: row.get(0)?,
                slug: row.get(1)?,
                name: row.get(2)?,
                workflow_id: row.get(3)?,
                memory_root: row.get(4)?,
                trust_project_pi: row.get::<_, i64>(5)? != 0,
                strict_arch_blocking: row.get::<_, i64>(6)? != 0,
                created_at_ms: row.get(7)?,
            })
        })?;
        collect_rows(rows)
    }

    pub fn upsert_repository(&self, repo: &Repository) -> StoreResult<()> {
        self.conn.execute(
            "INSERT INTO repositories (id, project_id, slug, local_path, default_branch, arch_role)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
               project_id = excluded.project_id,
               slug = excluded.slug,
               local_path = excluded.local_path,
               default_branch = excluded.default_branch,
               arch_role = excluded.arch_role",
            params![
                repo.id,
                repo.project_id,
                repo.slug,
                repo.local_path,
                repo.default_branch,
                repo.arch_role,
            ],
        )?;
        Ok(())
    }

    pub fn list_repositories(&self) -> StoreResult<Vec<Repository>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, slug, local_path, default_branch, arch_role
             FROM repositories ORDER BY project_id ASC, slug ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(Repository {
                id: row.get(0)?,
                project_id: row.get(1)?,
                slug: row.get(2)?,
                local_path: row.get(3)?,
                default_branch: row.get(4)?,
                arch_role: row.get(5)?,
            })
        })?;
        collect_rows(rows)
    }

    // ---- Nodes & Personas ----

    pub fn upsert_node(&self, node: &Node) -> StoreResult<()> {
        let transport_kind = encode_enum(&node.transport_kind)?;
        let mux_kind = encode_enum(&node.mux_kind)?;
        let health_json = serde_json::to_string(&node.health)?;
        self.conn.execute(
            "INSERT INTO nodes (id, label, transport_kind, mux_kind, ssh_host, work_root, health_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
               label = excluded.label,
               transport_kind = excluded.transport_kind,
               mux_kind = excluded.mux_kind,
               ssh_host = excluded.ssh_host,
               work_root = excluded.work_root,
               health_json = excluded.health_json",
            params![
                node.id.as_str(),
                node.label,
                transport_kind,
                mux_kind,
                node.ssh_host,
                node.work_root,
                health_json,
            ],
        )?;
        Ok(())
    }

    pub fn list_nodes(&self) -> StoreResult<Vec<Node>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, label, transport_kind, mux_kind, ssh_host, work_root, health_json
             FROM nodes ORDER BY id ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let transport_s: String = row.get(2)?;
            let mux_s: String = row.get(3)?;
            let health_s: String = row.get(6)?;
            out.push(Node {
                id: NodeId(row.get(0)?),
                label: row.get(1)?,
                transport_kind: decode_enum("nodes.transport_kind", &transport_s)?,
                mux_kind: decode_enum("nodes.mux_kind", &mux_s)?,
                ssh_host: row.get(4)?,
                work_root: row.get(5)?,
                health: serde_json::from_str(&health_s)?,
            });
        }
        Ok(out)
    }

    pub fn upsert_persona(&self, persona: &ResolvedPersona) -> StoreResult<()> {
        let persona_json = serde_json::to_string(persona)?;
        self.conn.execute(
            "INSERT INTO personas (id, name, role, persona_json)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               role = excluded.role,
               persona_json = excluded.persona_json",
            params![persona.id, persona.name, persona.role, persona_json],
        )?;
        Ok(())
    }

    pub fn list_personas(&self) -> StoreResult<Vec<ResolvedPersona>> {
        let mut stmt = self
            .conn
            .prepare("SELECT persona_json FROM personas ORDER BY id ASC")?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let raw: String = row.get(0)?;
            out.push(serde_json::from_str(&raw)?);
        }
        Ok(out)
    }

    // ---- Requirements, Runs, Stage Attempts & Artifacts ----

    pub fn upsert_requirement(&self, req: &Requirement) -> StoreResult<()> {
        let repos_json = serde_json::to_string(&req.target_repo_ids)?;
        self.conn.execute(
            "INSERT INTO requirements (id, project_id, slug, title, description, target_repos_json, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
               project_id = excluded.project_id,
               slug = excluded.slug,
               title = excluded.title,
               description = excluded.description,
               target_repos_json = excluded.target_repos_json",
            params![
                req.id,
                req.project_id,
                req.slug,
                req.title,
                req.description,
                repos_json,
                req.created_at_ms,
            ],
        )?;
        Ok(())
    }

    pub fn list_requirements(&self) -> StoreResult<Vec<Requirement>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, slug, title, description, target_repos_json, created_at_ms
             FROM requirements ORDER BY created_at_ms DESC, id ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let repos_s: String = row.get(5)?;
            out.push(Requirement {
                id: row.get(0)?,
                project_id: row.get(1)?,
                slug: row.get(2)?,
                title: row.get(3)?,
                description: row.get(4)?,
                target_repo_ids: serde_json::from_str(&repos_s)?,
                created_at_ms: row.get(6)?,
            });
        }
        Ok(out)
    }

    pub fn upsert_run(&self, run: &Run) -> StoreResult<()> {
        let status = encode_enum(&run.status)?;
        let workspace_json = serde_json::to_string(&run.workspace)?;
        let pr_set_json = serde_json::to_string(&run.pr_set)?;
        self.conn.execute(
            "INSERT INTO runs (id, requirement_id, workflow_id, workflow_yaml, status, current_stage, workspace_json, pr_set_json, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(id) DO UPDATE SET
               workflow_id = excluded.workflow_id,
               workflow_yaml = excluded.workflow_yaml,
               status = excluded.status,
               current_stage = excluded.current_stage,
               workspace_json = excluded.workspace_json,
               pr_set_json = excluded.pr_set_json,
               updated_at_ms = excluded.updated_at_ms",
            params![
                run.id,
                run.requirement_id,
                run.workflow_id,
                run.workflow_yaml,
                status,
                run.current_stage,
                workspace_json,
                pr_set_json,
                run.created_at_ms,
                run.updated_at_ms,
            ],
        )?;
        Ok(())
    }

    pub fn update_run_status(
        &self,
        run_id: &str,
        status: RunStatus,
        current_stage: Option<&str>,
        updated_at_ms: i64,
    ) -> StoreResult<()> {
        let status_s = encode_enum(&status)?;
        let affected = if let Some(stage) = current_stage {
            self.conn.execute(
                "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                params![status_s, stage, updated_at_ms, run_id],
            )?
        } else {
            self.conn.execute(
                "UPDATE runs SET status = ?1, updated_at_ms = ?2 WHERE id = ?3",
                params![status_s, updated_at_ms, run_id],
            )?
        };
        if affected == 0 {
            return Err(StoreError::NotFound {
                entity: "run",
                id: run_id.to_string(),
            });
        }
        Ok(())
    }

    pub fn list_runs(&self) -> StoreResult<Vec<Run>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, requirement_id, workflow_id, workflow_yaml, status, current_stage, workspace_json, pr_set_json, created_at_ms, updated_at_ms
             FROM runs ORDER BY updated_at_ms DESC, id ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let status_s: String = row.get(4)?;
            let workspace_s: String = row.get(6)?;
            let pr_set_s: String = row.get(7)?;
            out.push(Run {
                id: row.get(0)?,
                requirement_id: row.get(1)?,
                workflow_id: row.get(2)?,
                workflow_yaml: row.get(3)?,
                status: decode_enum("runs.status", &status_s)?,
                current_stage: row.get(5)?,
                workspace: serde_json::from_str(&workspace_s)?,
                pr_set: serde_json::from_str(&pr_set_s)?,
                created_at_ms: row.get(8)?,
                updated_at_ms: row.get(9)?,
            });
        }
        Ok(out)
    }

    pub fn upsert_stage_attempt(&self, attempt: &StageAttempt) -> StoreResult<()> {
        let mux_handle_json = attempt
            .mux_handle
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let status = encode_enum(&attempt.status)?;
        let verdict = attempt.verdict.as_ref().map(encode_enum).transpose()?;
        let offset = i64::try_from(attempt.last_event_offset).unwrap_or(i64::MAX);

        self.conn.execute(
            "INSERT INTO stage_attempts (
                id, run_id, stage_id, attempt_no, parent_attempt_id, transition_reason,
                node_id, persona_id, mux_handle_json, last_event_offset, status, verdict,
                started_at_ms, ended_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(id) DO UPDATE SET
               mux_handle_json = excluded.mux_handle_json,
               last_event_offset = MAX(stage_attempts.last_event_offset, excluded.last_event_offset),
               status = excluded.status,
               verdict = excluded.verdict,
               ended_at_ms = excluded.ended_at_ms",
            params![
                attempt.id,
                attempt.run_id,
                attempt.stage_id,
                attempt.attempt_no,
                attempt.parent_attempt_id,
                attempt.transition_reason,
                attempt.node_id.as_str(),
                attempt.persona_id,
                mux_handle_json,
                offset,
                status,
                verdict,
                attempt.started_at_ms,
                attempt.ended_at_ms,
            ],
        )?;
        Ok(())
    }

    /// Monotonically advance `last_event_offset` for crash-safe LF-framed event tailing.
    pub fn advance_event_offset(&self, attempt_id: &str, new_offset: u64) -> StoreResult<u64> {
        let offset_i64 = i64::try_from(new_offset).unwrap_or(i64::MAX);
        let affected = self.conn.execute(
            "UPDATE stage_attempts
             SET last_event_offset = MAX(last_event_offset, ?1)
             WHERE id = ?2",
            params![offset_i64, attempt_id],
        )?;
        if affected == 0 {
            return Err(StoreError::NotFound {
                entity: "stage_attempt",
                id: attempt_id.to_string(),
            });
        }
        let stored: i64 = self.conn.query_row(
            "SELECT last_event_offset FROM stage_attempts WHERE id = ?1",
            params![attempt_id],
            |row| row.get(0),
        )?;
        Ok(stored.max(0) as u64)
    }

    pub fn list_stage_attempts(&self, run_id: Option<&str>) -> StoreResult<Vec<StageAttempt>> {
        let sql = if run_id.is_some() {
            "SELECT id, run_id, stage_id, attempt_no, parent_attempt_id, transition_reason,
                    node_id, persona_id, mux_handle_json, last_event_offset, status, verdict,
                    started_at_ms, ended_at_ms
             FROM stage_attempts WHERE run_id = ?1 ORDER BY started_at_ms ASC, id ASC"
        } else {
            "SELECT id, run_id, stage_id, attempt_no, parent_attempt_id, transition_reason,
                    node_id, persona_id, mux_handle_json, last_event_offset, status, verdict,
                    started_at_ms, ended_at_ms
             FROM stage_attempts ORDER BY started_at_ms ASC, id ASC"
        };
        let mut stmt = self.conn.prepare(sql)?;
        let mut rows = if let Some(rid) = run_id {
            stmt.query(params![rid])?
        } else {
            stmt.query([])?
        };
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let mux_s: Option<String> = row.get(8)?;
            let offset_i64: i64 = row.get(9)?;
            let status_s: String = row.get(10)?;
            let verdict_s: Option<String> = row.get(11)?;
            out.push(StageAttempt {
                id: row.get(0)?,
                run_id: row.get(1)?,
                stage_id: row.get(2)?,
                attempt_no: row.get(3)?,
                parent_attempt_id: row.get(4)?,
                transition_reason: row.get(5)?,
                node_id: NodeId(row.get(6)?),
                persona_id: row.get(7)?,
                mux_handle: mux_s.map(|s| serde_json::from_str(&s)).transpose()?,
                last_event_offset: offset_i64.max(0) as u64,
                status: decode_enum("stage_attempts.status", &status_s)?,
                verdict: verdict_s
                    .map(|s| decode_enum("stage_attempts.verdict", &s))
                    .transpose()?,
                started_at_ms: row.get(12)?,
                ended_at_ms: row.get(13)?,
            });
        }
        Ok(out)
    }

    pub fn upsert_artifact(&self, artifact: &ArtifactRecord) -> StoreResult<()> {
        self.conn.execute(
            "INSERT INTO artifacts (id, attempt_id, name, sha256, rel_path, mime_type, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
               sha256 = excluded.sha256,
               rel_path = excluded.rel_path,
               mime_type = excluded.mime_type",
            params![
                artifact.id,
                artifact.attempt_id,
                artifact.name,
                artifact.sha256,
                artifact.rel_path,
                artifact.mime_type,
                artifact.created_at_ms,
            ],
        )?;
        Ok(())
    }

    pub fn list_artifacts(&self) -> StoreResult<Vec<ArtifactRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, attempt_id, name, sha256, rel_path, mime_type, created_at_ms
             FROM artifacts ORDER BY created_at_ms ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(ArtifactRecord {
                id: row.get(0)?,
                attempt_id: row.get(1)?,
                name: row.get(2)?,
                sha256: row.get(3)?,
                rel_path: row.get(4)?,
                mime_type: row.get(5)?,
                created_at_ms: row.get(6)?,
            })
        })?;
        collect_rows(rows)
    }

    // ---- Gates ----

    pub fn upsert_gate(&self, gate: &GateRecord) -> StoreResult<()> {
        let gate_type = encode_enum(&gate.gate_type)?;
        let status = encode_enum(&gate.status)?;
        let request_json = serde_json::to_string(&gate.request)?;
        let response_json = gate
            .response
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        self.conn.execute(
            "INSERT INTO gates (id, run_id, attempt_id, gate_type, status, request_json, response_json, created_at_ms, resolved_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
               status = excluded.status,
               response_json = excluded.response_json,
               resolved_at_ms = excluded.resolved_at_ms",
            params![
                gate.id,
                gate.run_id,
                gate.attempt_id,
                gate_type,
                status,
                request_json,
                response_json,
                gate.created_at_ms,
                gate.resolved_at_ms,
            ],
        )?;
        Ok(())
    }

    pub fn resolve_gate(
        &self,
        gate_id: &str,
        response: &serde_json::Value,
        resolved_at_ms: i64,
    ) -> StoreResult<()> {
        let status = encode_enum(&GateStatus::Resolved)?;
        let response_json = serde_json::to_string(response)?;
        let affected = self.conn.execute(
            "UPDATE gates SET status = ?1, response_json = ?2, resolved_at_ms = ?3 WHERE id = ?4",
            params![status, response_json, resolved_at_ms, gate_id],
        )?;
        if affected == 0 {
            return Err(StoreError::NotFound {
                entity: "gate",
                id: gate_id.to_string(),
            });
        }
        Ok(())
    }

    pub fn list_gates(&self, pending_only: bool) -> StoreResult<Vec<GateRecord>> {
        let sql = if pending_only {
            "SELECT id, run_id, attempt_id, gate_type, status, request_json, response_json, created_at_ms, resolved_at_ms
             FROM gates WHERE status = 'pending' ORDER BY created_at_ms ASC, id ASC"
        } else {
            "SELECT id, run_id, attempt_id, gate_type, status, request_json, response_json, created_at_ms, resolved_at_ms
             FROM gates ORDER BY created_at_ms ASC, id ASC"
        };
        let mut stmt = self.conn.prepare(sql)?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let gate_type_s: String = row.get(3)?;
            let status_s: String = row.get(4)?;
            let req_s: String = row.get(5)?;
            let res_s: Option<String> = row.get(6)?;
            out.push(GateRecord {
                id: row.get(0)?,
                run_id: row.get(1)?,
                attempt_id: row.get(2)?,
                gate_type: decode_enum("gates.gate_type", &gate_type_s)?,
                status: decode_enum("gates.status", &status_s)?,
                request: serde_json::from_str(&req_s)?,
                response: res_s.map(|s| serde_json::from_str(&s)).transpose()?,
                created_at_ms: row.get(7)?,
                resolved_at_ms: row.get(8)?,
            });
        }
        Ok(out)
    }

    // ---- Telemetry Events & Summaries ----

    pub fn append_telemetry_event(
        &self,
        run_id: &str,
        attempt_id: &str,
        event: &HarnessEvent,
    ) -> StoreResult<i64> {
        let event_json = serde_json::to_string(event)?;
        let value = serde_json::to_value(event)?;
        let event_kind = value
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();

        self.conn.execute(
            "INSERT INTO telemetry_events (run_id, attempt_id, event_kind, event_json, ts_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![run_id, attempt_id, event_kind, event_json, event.ts_ms()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn list_telemetry_events(&self, run_id: &str) -> StoreResult<Vec<HarnessEvent>> {
        let mut stmt = self.conn.prepare(
            "SELECT event_json FROM telemetry_events WHERE run_id = ?1 ORDER BY ts_ms ASC, id ASC",
        )?;
        let mut rows = stmt.query(params![run_id])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let raw: String = row.get(0)?;
            out.push(serde_json::from_str(&raw)?);
        }
        Ok(out)
    }

    pub fn summarize_run_telemetry(&self, run_id: &str) -> StoreResult<RunTelemetrySummary> {
        let events = self.list_telemetry_events(run_id)?;
        let attempts = self.list_stage_attempts(Some(run_id))?;

        let mut total_input_tokens = 0u64;
        let mut total_output_tokens = 0u64;
        let mut total_cache_read_tokens = 0u64;
        let mut total_cost_usd = 0.0f64;
        let mut model_failover_count = 0u32;

        for event in &events {
            match event {
                HarnessEvent::TurnEnded {
                    input_tokens,
                    output_tokens,
                    cache_read_tokens,
                    cost_usd,
                    ..
                } => {
                    total_input_tokens = total_input_tokens.saturating_add(*input_tokens);
                    total_output_tokens = total_output_tokens.saturating_add(*output_tokens);
                    total_cache_read_tokens =
                        total_cache_read_tokens.saturating_add(*cache_read_tokens);
                    if let Some(cost) = cost_usd {
                        total_cost_usd += *cost;
                    }
                }
                HarnessEvent::ModelSwitched { .. } => {
                    model_failover_count = model_failover_count.saturating_add(1);
                }
                _ => {}
            }
        }

        let retry_count = attempts.iter().filter(|a| a.attempt_no > 1).count() as u32;

        let min_ts = attempts.iter().map(|a| a.started_at_ms).min();
        let max_ts = attempts
            .iter()
            .filter_map(|a| a.ended_at_ms)
            .chain(events.iter().map(HarnessEvent::ts_ms))
            .max();
        let duration_ms = match (min_ts, max_ts) {
            (Some(start), Some(end)) if end >= start => end - start,
            _ => 0,
        };

        Ok(RunTelemetrySummary {
            run_id: run_id.to_string(),
            total_input_tokens,
            total_output_tokens,
            total_cache_read_tokens,
            total_cost_usd: (total_cost_usd * 10_000.0).round() / 10_000.0,
            model_failover_count,
            retry_count,
            duration_ms,
        })
    }

    // ---- Hybrid Layered Memory & FTS5 ----

    pub fn upsert_memory_doc(&self, doc: &MemoryDoc) -> StoreResult<()> {
        let layer = encode_enum(&doc.layer)?;
        self.conn.execute(
            "INSERT INTO memory_docs (id, layer, scope_id, rel_path, title, body, content_sha256, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
               layer = excluded.layer,
               scope_id = excluded.scope_id,
               rel_path = excluded.rel_path,
               title = excluded.title,
               body = excluded.body,
               content_sha256 = excluded.content_sha256,
               updated_at_ms = excluded.updated_at_ms",
            params![
                doc.id,
                layer,
                doc.scope_id,
                doc.rel_path,
                doc.title,
                doc.body,
                doc.content_sha256,
                doc.updated_at_ms,
            ],
        )?;
        Ok(())
    }

    pub fn list_memory_docs(&self) -> StoreResult<Vec<MemoryDoc>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, layer, scope_id, rel_path, title, body, content_sha256, updated_at_ms
             FROM memory_docs ORDER BY layer ASC, scope_id ASC, rel_path ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let layer_s: String = row.get(1)?;
            out.push(MemoryDoc {
                id: row.get(0)?,
                layer: decode_enum("memory_docs.layer", &layer_s)?,
                scope_id: row.get(2)?,
                rel_path: row.get(3)?,
                title: row.get(4)?,
                body: row.get(5)?,
                content_sha256: row.get(6)?,
                updated_at_ms: row.get(7)?,
            });
        }
        Ok(out)
    }

    pub fn search_memory(&self, fts_query: &str, limit: usize) -> StoreResult<Vec<MemoryDoc>> {
        let mut stmt = self.conn.prepare(
            "SELECT d.id, d.layer, d.scope_id, d.rel_path, d.title, d.body, d.content_sha256, d.updated_at_ms
             FROM memory_fts f
             JOIN memory_docs d ON d.rowid = f.rowid
             WHERE memory_fts MATCH ?1
             ORDER BY bm25(memory_fts) ASC
             LIMIT ?2",
        )?;
        let mut rows = stmt.query(params![fts_query, limit as i64])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let layer_s: String = row.get(1)?;
            out.push(MemoryDoc {
                id: row.get(0)?,
                layer: decode_enum("memory_docs.layer", &layer_s)?,
                scope_id: row.get(2)?,
                rel_path: row.get(3)?,
                title: row.get(4)?,
                body: row.get(5)?,
                content_sha256: row.get(6)?,
                updated_at_ms: row.get(7)?,
            });
        }
        Ok(out)
    }

    pub fn upsert_memory_proposal(&self, proposal: &MemoryProposal) -> StoreResult<()> {
        let layer = encode_enum(&proposal.target_layer)?;
        let status = encode_enum(&proposal.status)?;
        self.conn.execute(
            "INSERT INTO memory_proposals (id, run_id, target_layer, scope_id, target_path, rationale, diff_markdown, status, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
               status = excluded.status,
               diff_markdown = excluded.diff_markdown,
               rationale = excluded.rationale",
            params![
                proposal.id,
                proposal.run_id,
                layer,
                proposal.scope_id,
                proposal.target_path,
                proposal.rationale,
                proposal.diff_markdown,
                status,
                proposal.created_at_ms,
            ],
        )?;
        Ok(())
    }

    pub fn set_memory_proposal_status(
        &self,
        proposal_id: &str,
        status: MemoryProposalStatus,
    ) -> StoreResult<()> {
        let status_s = encode_enum(&status)?;
        let affected = self.conn.execute(
            "UPDATE memory_proposals SET status = ?1 WHERE id = ?2",
            params![status_s, proposal_id],
        )?;
        if affected == 0 {
            return Err(StoreError::NotFound {
                entity: "memory_proposal",
                id: proposal_id.to_string(),
            });
        }
        Ok(())
    }

    pub fn list_memory_proposals(&self) -> StoreResult<Vec<MemoryProposal>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, run_id, target_layer, scope_id, target_path, rationale, diff_markdown, status, created_at_ms
             FROM memory_proposals ORDER BY created_at_ms DESC, id ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let layer_s: String = row.get(2)?;
            let status_s: String = row.get(7)?;
            out.push(MemoryProposal {
                id: row.get(0)?,
                run_id: row.get(1)?,
                target_layer: decode_enum("memory_proposals.target_layer", &layer_s)?,
                scope_id: row.get(3)?,
                target_path: row.get(4)?,
                rationale: row.get(5)?,
                diff_markdown: row.get(6)?,
                status: decode_enum("memory_proposals.status", &status_s)?,
                created_at_ms: row.get(8)?,
            });
        }
        Ok(out)
    }

    // ---- Plugins ----

    pub fn upsert_plugin(&self, plugin: &PluginRecord) -> StoreResult<()> {
        let caps_json = serde_json::to_string(&plugin.capabilities)?;
        let status = encode_enum(&plugin.status)?;
        self.conn.execute(
            "INSERT INTO plugins (id, name, version, builtin, capabilities_json, status, message)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               version = excluded.version,
               builtin = excluded.builtin,
               capabilities_json = excluded.capabilities_json,
               status = excluded.status,
               message = excluded.message",
            params![
                plugin.id,
                plugin.name,
                plugin.version,
                bool_to_i64(plugin.builtin),
                caps_json,
                status,
                plugin.message,
            ],
        )?;
        Ok(())
    }

    pub fn list_plugins(&self) -> StoreResult<Vec<PluginRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, version, builtin, capabilities_json, status, message
             FROM plugins ORDER BY builtin DESC, id ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let caps_s: String = row.get(4)?;
            let status_s: String = row.get(5)?;
            out.push(PluginRecord {
                id: row.get(0)?,
                name: row.get(1)?,
                version: row.get(2)?,
                builtin: row.get::<_, i64>(3)? != 0,
                capabilities: serde_json::from_str(&caps_s)?,
                status: decode_enum("plugins.status", &status_s)?,
                message: row.get(6)?,
            });
        }
        Ok(out)
    }

    // ---- Global Local Feedback Items ----

    pub fn insert_feedback(&self, item: &FeedbackItem) -> StoreResult<()> {
        let kind = encode_enum(&item.kind)?;
        let status = encode_enum(&item.status)?;
        self.conn.execute(
            "INSERT INTO feedback_items (
                id, kind, title, notes, route, project_id, run_id, stage_id,
                screenshot_path, status, created_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(id) DO UPDATE SET
               kind = excluded.kind,
               title = excluded.title,
               notes = excluded.notes,
               status = excluded.status",
            params![
                item.id,
                kind,
                item.title,
                item.notes,
                item.route,
                item.project_id,
                item.run_id,
                item.stage_id,
                item.screenshot_path,
                status,
                item.created_at_ms,
            ],
        )?;
        Ok(())
    }

    pub fn update_feedback_status(&self, id: &str, status: FeedbackStatus) -> StoreResult<()> {
        let status_s = encode_enum(&status)?;
        let affected = self.conn.execute(
            "UPDATE feedback_items SET status = ?1 WHERE id = ?2",
            params![status_s, id],
        )?;
        if affected == 0 {
            return Err(StoreError::NotFound {
                entity: "feedback_item",
                id: id.to_string(),
            });
        }
        Ok(())
    }

    pub fn list_feedback(&self) -> StoreResult<Vec<FeedbackItem>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, title, notes, route, project_id, run_id, stage_id, screenshot_path, status, created_at_ms
             FROM feedback_items ORDER BY created_at_ms DESC, id ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let kind_s: String = row.get(1)?;
            let status_s: String = row.get(9)?;
            out.push(FeedbackItem {
                id: row.get(0)?,
                kind: decode_enum("feedback_items.kind", &kind_s)?,
                title: row.get(2)?,
                notes: row.get(3)?,
                route: row.get(4)?,
                project_id: row.get(5)?,
                run_id: row.get(6)?,
                stage_id: row.get(7)?,
                screenshot_path: row.get(8)?,
                status: decode_enum("feedback_items.status", &status_s)?,
                created_at_ms: row.get(10)?,
            });
        }
        Ok(out)
    }

    pub fn export_feedback_markdown(&self) -> StoreResult<String> {
        let items = self.list_feedback()?;
        let mut md = String::from("# Local Feedback Backlog\n\n");
        if items.is_empty() {
            md.push_str("_No feedback captured yet._\n");
            return Ok(md);
        }
        for item in items {
            let kind = encode_enum(&item.kind)?;
            let status = encode_enum(&item.status)?;
            md.push_str(&format!(
                "- **[{} | {}]** `{}` — {} (`route: {}`)\n",
                kind, status, item.id, item.title, item.route
            ));
            if !item.notes.is_empty() {
                md.push_str(&format!("  - {}\n", item.notes));
            }
        }
        Ok(md)
    }

    // ---- Full Snapshot ----

    pub fn load_snapshot(&self, demo_mode: bool) -> StoreResult<FactorySnapshot> {
        let runs = self.list_runs()?;
        let mut telemetry_summaries = Vec::with_capacity(runs.len());
        for run in &runs {
            telemetry_summaries.push(self.summarize_run_telemetry(&run.id)?);
        }
        Ok(FactorySnapshot {
            demo_mode,
            projects: self.list_projects()?,
            repositories: self.list_repositories()?,
            nodes: self.list_nodes()?,
            requirements: self.list_requirements()?,
            runs,
            stage_attempts: self.list_stage_attempts(None)?,
            artifacts: self.list_artifacts()?,
            gates: self.list_gates(false)?,
            telemetry_summaries,
            personas: self.list_personas()?,
            memory_docs: self.list_memory_docs()?,
            memory_proposals: self.list_memory_proposals()?,
            plugins: self.list_plugins()?,
            feedback_items: self.list_feedback()?,
        })
    }
}

fn bool_to_i64(b: bool) -> i64 {
    if b { 1 } else { 0 }
}

fn collect_rows<T>(
    rows: rusqlite::MappedRows<'_, impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>>,
) -> StoreResult<Vec<T>> {
    let mut out = Vec::new();
    for item in rows {
        out.push(item?);
    }
    Ok(out)
}

fn encode_enum<T: serde::Serialize>(value: &T) -> StoreResult<String> {
    match serde_json::to_value(value)? {
        serde_json::Value::String(s) => Ok(s),
        other => Ok(other.to_string()),
    }
}

fn decode_enum<T: serde::de::DeserializeOwned>(field: &'static str, raw: &str) -> StoreResult<T> {
    serde_json::from_value(serde_json::Value::String(raw.to_string())).map_err(|_| {
        StoreError::InvalidEnum {
            field,
            value: raw.to_string(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_seed_populates_consistent_snapshot_and_fts_index() {
        let store = FactoryStore::open_in_memory().expect("open in-memory store");
        demo::seed_demo(&store).expect("seed demo data");

        let snap = store.load_snapshot(true).expect("load snapshot");
        assert!(snap.demo_mode);
        assert_eq!(snap.projects.len(), 2);
        assert_eq!(snap.repositories.len(), 4);
        assert_eq!(snap.nodes.len(), 2);
        assert_eq!(snap.requirements.len(), 5);
        assert_eq!(snap.runs.len(), 5);
        assert!(snap.stage_attempts.len() >= 9);
        assert!(snap.gates.iter().any(|g| g.gate_type == GateType::Ask));
        assert!(snap.gates.iter().any(|g| g.gate_type == GateType::Brief));
        assert!(snap.gates.iter().any(|g| g.gate_type == GateType::Grill));
        assert!(
            snap.gates
                .iter()
                .any(|g| g.gate_type == GateType::StageApproval)
        );
        assert!(snap.personas.len() >= 4);
        assert!(snap.plugins.len() >= 4);
        assert!(!snap.feedback_items.is_empty());

        // Verify FTS5 search works over Git-backed Memory Layers 0-2
        let hits = store
            .search_memory("vendor neutral", 5)
            .expect("fts5 search");
        assert!(!hits.is_empty());
        assert_eq!(hits[0].layer, MemoryLayer::Project);

        // Verify Task-History Graph run has telemetry summary with retry + failover
        let rich_summary = snap
            .telemetry_summaries
            .iter()
            .find(|s| s.run_id == "run-atlas-checkout")
            .expect("rich run summary");
        assert!(rich_summary.retry_count >= 1);
        assert!(rich_summary.model_failover_count >= 1);
        assert!(rich_summary.total_input_tokens > 0);
        assert!(rich_summary.total_cost_usd > 0.0);
    }

    #[test]
    fn event_offset_advances_monotonically_and_fts_updates_on_conflict() {
        let store = FactoryStore::open_in_memory().expect("open store");
        demo::seed_demo(&store).expect("seed demo");

        let a1 = store
            .advance_event_offset("att-atlas-rev-1", 1024)
            .expect("advance offset");
        assert_eq!(a1, 1024);
        // Smaller offset must never move backward
        let a2 = store
            .advance_event_offset("att-atlas-rev-1", 512)
            .expect("monotonic guard");
        assert_eq!(a2, 1024);

        // Update existing memory doc and ensure FTS5 re-indexes cleanly
        store
            .upsert_memory_doc(&MemoryDoc {
                id: "mem-global-standards".into(),
                layer: MemoryLayer::Global,
                scope_id: "global".into(),
                rel_path: "global/standards.md".into(),
                title: "Global Engineering Standards".into(),
                body: "Always enforce deterministic_quantum_guard across all crates.".into(),
                content_sha256: "sha256-updated".into(),
                updated_at_ms: 1_760_000_999_000,
            })
            .expect("update memory doc");
        let hits = store
            .search_memory("deterministic_quantum_guard", 5)
            .expect("search updated doc");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "mem-global-standards");
    }

    #[test]
    fn gate_resolution_and_feedback_crud_work_end_to_end() {
        let store = FactoryStore::open_in_memory().expect("open store");
        demo::seed_demo(&store).expect("seed demo");

        let pending_before = store.list_gates(true).expect("pending gates");
        assert!(!pending_before.is_empty());

        let target_gate_id = pending_before[0].id.clone();
        store
            .resolve_gate(
                &target_gate_id,
                &serde_json::json!({ "selected": ["Approve"] }),
                1_760_000_888_000,
            )
            .expect("resolve gate");

        let pending_after = store.list_gates(true).expect("pending after");
        assert_eq!(pending_after.len(), pending_before.len() - 1);

        store
            .insert_feedback(&FeedbackItem {
                id: "fb-test-1".into(),
                kind: FeedbackKind::Polish,
                title: "Tighten Kanban card spacing".into(),
                notes: "Compact badges help when 6 runs are active.".into(),
                route: "/board".into(),
                project_id: Some("proj-factory".into()),
                run_id: None,
                stage_id: None,
                screenshot_path: None,
                status: FeedbackStatus::New,
                created_at_ms: 1_760_000_900_000,
            })
            .expect("insert feedback");
        store
            .update_feedback_status("fb-test-1", FeedbackStatus::Triaged)
            .expect("triage feedback");

        let md = store.export_feedback_markdown().expect("export markdown");
        assert!(md.contains("Tighten Kanban card spacing"));
        assert!(md.contains("triaged"));
    }

    #[test]
    fn persistent_file_store_enables_wal_and_reopens_idempotently() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "aifragments-factory-store-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).expect("create tmp dir");
        let db_path = tmp_dir.join("state.db");

        {
            let store = FactoryStore::open(&db_path).expect("open file store");
            let mode: String = store
                .conn
                .pragma_query_value(None, "journal_mode", |r| r.get(0))
                .expect("query journal_mode");
            assert_eq!(mode.to_lowercase(), "wal");
            let fk: i64 = store
                .conn
                .pragma_query_value(None, "foreign_keys", |r| r.get(0))
                .expect("query foreign_keys");
            assert_eq!(fk, 1);

            demo::seed_demo(&store).expect("seed demo on disk");
        }

        // Reopen to verify migrations are idempotent and data persists
        {
            let reopened = FactoryStore::open(&db_path).expect("reopen file store");
            let snap = reopened
                .load_snapshot(false)
                .expect("load reopened snapshot");
            assert_eq!(snap.projects.len(), 2);
            assert_eq!(snap.runs.len(), 5);
            assert!(matches!(
                reopened.update_run_status("nonexistent", RunStatus::Paused, None, 1),
                Err(StoreError::NotFound { entity: "run", .. })
            ));
        }

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
