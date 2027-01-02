pub mod auth;
pub mod demo;
pub mod error;
pub mod portability;
pub mod v2;

use std::collections::BTreeSet;
use std::path::Path;

use factory_domain::*;
use rusqlite::{
    Connection, ErrorCode, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};

pub use error::{StoreError, StoreResult};

/// Atomic attempt + run lifecycle transition persisted inside `ingest_stage_events_with_transition`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventLifecycleTransition {
    pub attempt_status: StageAttemptStatus,
    pub verdict: Option<StageVerdict>,
    /// Durable v2 transition key persisted atomically on StageCompleted (RFC-004 §4.1).
    pub outcome_transition: Option<String>,
    /// Optional durable plain-English `intervention_reason` persisted atomically alongside
    /// `NeedsIntervention` transitions (and cleared automatically on non-intervention states — PR 0).
    pub intervention_reason: Option<String>,
    pub ended_at_ms: Option<i64>,
    pub run_status: RunStatus,
    pub updated_at_ms: i64,
}

/// Outcome of the atomic pre-spawn boundary check (`mark_harness_spawn_started_atomic`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnStartOutcome {
    /// Durable `spawn_started_at_ms` written — safe to invoke `mux.spawn_block`.
    Marked,
    /// Human takeover (`PausedForTakeover`) became active on the Run or a sibling Change/attempt
    /// during async preparation; still-pre-spawn `admitted_at_ms` was safely released so the
    /// attempt stays `Queued` until explicit handback (RFC-006 §5.1, P1 #3).
    DeferredForTakeover,
    /// Reservation was already lost/cleared or lifecycle became ineligible — abort WITHOUT
    /// spawning or mutating lifecycle state (P1 #1).
    ReservationLost,
}

/// Atomic outcome of `FactoryStore::try_admit_harness_attempt_atomic` (RFC-006 §5.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarnessAdmissionOutcome {
    Admitted,
    DeferredForTakeover,
    ParkedNodeCap { active: usize, cap: usize },
    ParkedPlanCap { active: usize, cap: usize },
    AlreadyNotQueued,
}

/// Result of atomically archiving a Requirement and (when still live) cancelling its Run
/// (feedback `fb-6fa47fc4`: archive a task on any human step, including a stable final).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunClosureOutcome {
    /// Run touched by this call (if the Requirement had one).
    pub run_id: Option<String>,
    /// Pending gates cancelled (plus resolved-but-unconsumed coordinator gates retired) by this call.
    pub cancelled_gates: i64,
    /// Non-terminal stage attempts aborted by this call.
    pub aborted_attempts: i64,
    /// True when the Run was transitioned to `cancelled` by this call.
    pub run_cancelled: bool,
    /// An ephemeral closure completes rather than archives the requirement.
    pub ephemeral: bool,
    /// True on the first closure only.
    pub first_closure: bool,
}

/// Result of attempting to delete a harness profile atomically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarnessProfileDeleteOutcome {
    Deleted,
    NotFound,
    BuiltInProtected,
    ReferencedByGlobalDefault,
    ReferencedByProjects { project_ids: Vec<String> },
    ReferencedByActiveRuns { run_ids: Vec<String> },
    SoleHarnessOnNodes { node_ids: Vec<String> },
    SoleHarnessOnNodeGroups { group_ids: Vec<String> },
}

/// Result of attempting to delete a persona atomically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersonaDeleteOutcome {
    Deleted,
    NotFound,
    BuiltInProtected,
    InUse { attempt_count: usize },
}

/// Result of attempting to delete a Project atomically (Track 1A / `fb-047ebbda`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectDeleteOutcome {
    Deleted {
        deleted_repositories: u32,
        deleted_requirements: u32,
        deleted_runs: u32,
    },
    NotFound,
    HasActiveRuns {
        run_ids: Vec<String>,
    },
}

/// Result of atomically archiving or unarchiving a terminal Run from the DONE column (PR 3 / #28).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunArchiveOutcome {
    Updated(Box<Run>),
    NotFound,
    NotTerminal { status: RunStatus },
}

struct MigrationSpec {
    version: i64,
    sql: &'static str,
    requires_fk_rebuild: bool,
}

const MIGRATIONS: &[MigrationSpec] = &[
    MigrationSpec {
        version: 1,
        sql: include_str!("../migrations/0001_initial.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 2,
        sql: include_str!("../migrations/0002_gate_delivery.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 3,
        sql: include_str!("../migrations/0003_engine_transitions.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 4,
        sql: include_str!("../migrations/0004_workflow_v2_plans_memory.sql"),
        requires_fk_rebuild: true,
    },
    MigrationSpec {
        version: 5,
        sql: include_str!("../migrations/0005_intake_backlog_lazy_workspace.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 6,
        sql: include_str!("../migrations/0006_multinode_repos_portability.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 7,
        sql: include_str!("../migrations/0007_node_concurrency_cap.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 8,
        sql: include_str!("../migrations/0008_tracker_sync_cursors.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 9,
        sql: include_str!("../migrations/0009_requirement_work_kind.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 10,
        sql: include_str!("../migrations/0010_run_comments.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 11,
        sql: include_str!("../migrations/0011_harness_profiles.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 12,
        sql: include_str!("../migrations/0012_global_default_and_run_binding.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 13,
        sql: include_str!("../migrations/0013_node_groups_and_fallback_rules.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 14,
        sql: include_str!("../migrations/0014_intervention_reason_and_controller.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 15,
        sql: include_str!("../migrations/0015_run_archive_and_lineage.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 16,
        sql: include_str!(
            "../migrations/0016_track2a_pr_registry_metadata_and_approval_policy.sql"
        ),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 17,
        sql: include_str!("../migrations/0017_track2b_workflow_params_and_local_delivery.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 18,
        sql: include_str!("../migrations/0018_track2c_run_auto_merge.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 19,
        sql: include_str!("../migrations/0019_phase_d2_work_root_and_pr_lifecycle.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 20,
        sql: include_str!("../migrations/0020_phase_d6_plugin_bindings.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 21,
        sql: include_str!("../migrations/0021_run_mux_session_cleanup.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 22,
        sql: include_str!("../migrations/0022_operator_audit_log.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 23,
        sql: include_str!("../migrations/0023_project_memory_templates.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 24,
        sql: include_str!("../migrations/0024_pr_mergeable_state.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 25,
        sql: include_str!("../migrations/0025_ephemeral_runs.sql"),
        requires_fk_rebuild: false,
    },
    MigrationSpec {
        version: 26,
        sql: include_str!("../migrations/0026_project_tracker_link.sql"),
        requires_fk_rebuild: false,
    },
];

/// RAII guard restoring `PRAGMA foreign_keys = ON` after an outside-transaction table-rebuild migration.
struct ForeignKeyGuard<'a>(&'a Connection);

impl Drop for ForeignKeyGuard<'_> {
    fn drop(&mut self) {
        let _ = self.0.pragma_update(None, "foreign_keys", "ON");
    }
}

/// Maximum result count accepted by `search_memory` (prevents signed `i64` overflow to `-1`).
pub const MAX_MEMORY_SEARCH_LIMIT: usize = 200;

pub struct FactoryStore {
    conn: Connection,
}

fn tracker_link_json(project: &Project) -> StoreResult<Option<String>> {
    project
        .tracker_link
        .as_ref()
        .map(|link| {
            validate_project_tracker_link(link).map_err(StoreError::CorruptRecord)?;
            Ok(serde_json::to_string(link)?)
        })
        .transpose()
}

fn normalize_memory_templates(templates: &[String]) -> StoreResult<Vec<String>> {
    let mut seen = BTreeSet::new();
    let mut normalized = Vec::new();
    for slug in templates {
        let slug = slug.trim();
        validate_safe_domain_id(slug, "project.memory_templates")
            .map_err(StoreError::CorruptRecord)?;
        if seen.insert(slug) {
            normalized.push(slug.to_owned());
        }
    }
    Ok(normalized)
}

impl FactoryStore {
    /// Highest schema migration version compiled into this binary.
    pub fn latest_schema_version() -> i64 {
        MIGRATIONS.last().map(|m| m.version).unwrap_or(0)
    }

    /// Highest schema migration version currently applied to this open store.
    pub fn applied_schema_version(&self) -> StoreResult<i64> {
        let ver: Option<i64> = self
            .conn
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .optional()?
            .flatten();
        Ok(ver.unwrap_or(0))
    }

    /// Open an existing SQLite file strictly read-only without creating WAL/SHM sidecars
    /// when the database is quiescent (no `-wal` or `-shm` sidecar files present). When a live
    /// WAL sidecar exists, uses normal `SQLITE_OPEN_READ_ONLY` so live uncommitted WAL frames
    /// are still observed accurately.
    fn open_readonly_filesystem_neutral(path: &Path) -> StoreResult<Connection> {
        let mut wal_os = path.as_os_str().to_os_string();
        wal_os.push("-wal");
        let mut shm_os = path.as_os_str().to_os_string();
        shm_os.push("-shm");
        let has_live_wal = Path::new(&wal_os).exists() || Path::new(&shm_os).exists();

        if !has_live_wal {
            // Escape SQLite URI delimiters while preserving multi-byte UTF-8 characters (`café` etc.).
            let raw = path.to_string_lossy();
            let mut encoded = String::with_capacity(raw.len() + 16);
            encoded.push_str("file:");
            for ch in raw.chars() {
                match ch {
                    '?' => encoded.push_str("%3F"),
                    '#' => encoded.push_str("%23"),
                    '%' => encoded.push_str("%25"),
                    _ => encoded.push(ch),
                }
            }
            encoded.push_str("?immutable=1");
            return Ok(Connection::open_with_flags(
                &encoded,
                OpenFlags::SQLITE_OPEN_READ_ONLY
                    | OpenFlags::SQLITE_OPEN_URI
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?);
        }

        Ok(Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?)
    }

    /// Inspect an on-disk SQLite store's applied schema version strictly read-only without
    /// creating the file, sidecars, or running migrations (`Ok(None)` if the file does not exist).
    pub fn inspect_schema_version_readonly(path: &Path) -> StoreResult<Option<i64>> {
        if !path.exists() {
            return Ok(None);
        }
        let conn = Self::open_readonly_filesystem_neutral(path)?;
        let table_exists: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'schema_migrations'",
            [],
            |row| row.get(0),
        )?;
        if table_exists == 0 {
            return Ok(Some(0));
        }
        let ver: Option<i64> = conn
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .optional()?
            .flatten();
        Ok(Some(ver.unwrap_or(0)))
    }

    /// Read existing personas from an on-disk SQLite store strictly read-only without creating
    /// the database, sidecars, or running migrations (`Ok(vec![])` if file or table is absent).
    /// Verifies that every row's primary-key `id` matches the embedded JSON `persona.id`.
    pub fn list_personas_readonly(path: &Path) -> StoreResult<Vec<ResolvedPersona>> {
        if !path.exists() {
            return Ok(Vec::new());
        }
        let conn = Self::open_readonly_filesystem_neutral(path)?;
        let table_exists: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'personas'",
            [],
            |row| row.get(0),
        )?;
        if table_exists == 0 {
            return Ok(Vec::new());
        }
        let mut stmt = conn.prepare("SELECT id, persona_json FROM personas ORDER BY id ASC")?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let row_id: String = row.get(0)?;
            let raw: String = row.get(1)?;
            let parsed: ResolvedPersona = serde_json::from_str(&raw)?;
            if parsed.id != row_id {
                return Err(StoreError::CorruptRecord(format!(
                    "personas row id `{row_id}` does not match embedded persona_json.id `{}`",
                    parsed.id
                )));
            }
            out.push(parsed);
        }
        Ok(out)
    }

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
        // Set busy_timeout BEFORE journal_mode so normal statements wait cleanly.
        self.conn.pragma_update(None, "busy_timeout", 5000i64)?;
        if !in_memory {
            // SQLite's WAL-mode conversion upgrades a read lock to a write lock and can return
            // SQLITE_BUSY without invoking the busy handler during concurrent first-opens.
            const MAX_WAL_RETRIES: u32 = 25;
            let mut attempt = 0u32;
            loop {
                match self.conn.pragma_update(None, "journal_mode", "WAL") {
                    Ok(()) => break,
                    Err(rusqlite::Error::SqliteFailure(err, _))
                        if matches!(
                            err.code,
                            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked
                        ) && attempt < MAX_WAL_RETRIES =>
                    {
                        attempt += 1;
                        std::thread::sleep(std::time::Duration::from_millis(
                            u64::from(attempt.min(10)) * 5,
                        ));
                    }
                    Err(err) => return Err(StoreError::Sqlite(err)),
                }
            }
            self.conn.pragma_update(None, "synchronous", "NORMAL")?;
        }
        self.conn.pragma_update(None, "foreign_keys", "ON")?;
        Ok(())
    }

    fn begin_tx(&self, behavior: TransactionBehavior) -> StoreResult<Transaction<'_>> {
        Ok(Transaction::new_unchecked(&self.conn, behavior)?)
    }

    /// Execute `f` inside an `IMMEDIATE` write transaction if at top-level,
    /// or inside a nested `SAVEPOINT` if already inside an outer transaction.
    fn with_write_tx<T>(&self, f: impl FnOnce(&Connection) -> StoreResult<T>) -> StoreResult<T> {
        if self.conn.is_autocommit() {
            let tx = self.begin_tx(TransactionBehavior::Immediate)?;
            let res = f(&tx)?;
            tx.commit()?;
            Ok(res)
        } else {
            self.conn.execute_batch("SAVEPOINT factory_write_sp")?;
            match f(&self.conn) {
                Ok(val) => {
                    self.conn
                        .execute_batch("RELEASE SAVEPOINT factory_write_sp")?;
                    Ok(val)
                }
                Err(err) => {
                    let _ = self.conn.execute_batch(
                        "ROLLBACK TO SAVEPOINT factory_write_sp; RELEASE SAVEPOINT factory_write_sp",
                    );
                    Err(err)
                }
            }
        }
    }

    fn run_migrations(&self) -> StoreResult<()> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at_ms INTEGER NOT NULL
            );",
        )?;

        for spec in MIGRATIONS {
            let applied: Option<i64> = self
                .conn
                .query_row(
                    "SELECT version FROM schema_migrations WHERE version = ?1",
                    params![spec.version],
                    |row| row.get(0),
                )
                .optional()?;
            if applied.is_some() {
                continue;
            }

            if spec.requires_fk_rebuild {
                // RFC-004 §9.1: Safe outside-transaction FK-off table rebuild protocol!
                let pre_counts = self.dependent_attempt_row_counts()?;
                self.conn.pragma_update(None, "foreign_keys", "OFF")?;
                let fk_guard = ForeignKeyGuard(&self.conn);

                let tx = self.begin_tx(TransactionBehavior::Immediate)?;
                let still_unapplied: Option<i64> = tx
                    .query_row(
                        "SELECT version FROM schema_migrations WHERE version = ?1",
                        params![spec.version],
                        |row| row.get(0),
                    )
                    .optional()?;
                if still_unapplied.is_none() {
                    tx.execute_batch(spec.sql)?;

                    // Verify zero foreign-key violations BEFORE commit!
                    let mut fk_stmt = tx.prepare("PRAGMA foreign_key_check")?;
                    let has_fk_violation = fk_stmt.exists([])?;
                    drop(fk_stmt);
                    if has_fk_violation {
                        return Err(StoreError::TransitionConflict(format!(
                            "migration {} failed PRAGMA foreign_key_check",
                            spec.version
                        )));
                    }

                    // Assert zero cascade-deleted dependent records BEFORE commit!
                    let post_counts = Self::dependent_attempt_row_counts_on(&tx)?;
                    if post_counts != pre_counts {
                        return Err(StoreError::TransitionConflict(format!(
                            "migration {} altered dependent row counts: before={pre_counts:?}, after={post_counts:?}",
                            spec.version
                        )));
                    }

                    // Record migration version ATOMICALLY inside this transaction before COMMIT!
                    let now_ms = chrono::Utc::now().timestamp_millis();
                    tx.execute(
                        "INSERT INTO schema_migrations (version, applied_at_ms) VALUES (?1, ?2)",
                        params![spec.version, now_ms],
                    )?;
                }
                tx.commit()?;
                drop(fk_guard);
            } else {
                let tx = self.begin_tx(TransactionBehavior::Immediate)?;
                let still_unapplied: Option<i64> = tx
                    .query_row(
                        "SELECT version FROM schema_migrations WHERE version = ?1",
                        params![spec.version],
                        |row| row.get(0),
                    )
                    .optional()?;
                if still_unapplied.is_none() {
                    tx.execute_batch(spec.sql)?;
                    let now_ms = chrono::Utc::now().timestamp_millis();
                    tx.execute(
                        "INSERT INTO schema_migrations (version, applied_at_ms) VALUES (?1, ?2)",
                        params![spec.version, now_ms],
                    )?;
                }
                tx.commit()?;
            }
        }
        Ok(())
    }

    fn dependent_attempt_row_counts(&self) -> StoreResult<(i64, i64, i64, i64)> {
        Self::dependent_attempt_row_counts_on(&self.conn)
    }

    fn dependent_attempt_row_counts_on(conn: &Connection) -> StoreResult<(i64, i64, i64, i64)> {
        let attempts: i64 =
            conn.query_row("SELECT COUNT(*) FROM stage_attempts", [], |r| r.get(0))?;
        let artifacts: i64 = conn.query_row("SELECT COUNT(*) FROM artifacts", [], |r| r.get(0))?;
        let gates: i64 = conn.query_row("SELECT COUNT(*) FROM gates", [], |r| r.get(0))?;
        let telemetry: i64 =
            conn.query_row("SELECT COUNT(*) FROM telemetry_events", [], |r| r.get(0))?;
        Ok((attempts, artifacts, gates, telemetry))
    }

    // ---- Projects & Repositories ----

    pub fn upsert_project(&self, project: &Project) -> StoreResult<()> {
        let params_json = serde_json::to_string(&project.workflow_param_defaults)?;
        self.conn.execute(
            "INSERT INTO projects (id, slug, name, workflow_id, memory_root, trust_project_pi, trust_project_workflows, strict_arch_blocking, pr_auto_reply, default_harness_id, pr_plugin_id, workflow_param_defaults_json, created_at_ms, memory_templates_json, tracker_link_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT(id) DO UPDATE SET
               slug = excluded.slug,
               name = excluded.name,
               workflow_id = excluded.workflow_id,
               memory_root = excluded.memory_root,
               memory_templates_json = excluded.memory_templates_json,
               tracker_link_json = excluded.tracker_link_json,
               trust_project_pi = excluded.trust_project_pi,
               trust_project_workflows = excluded.trust_project_workflows,
               strict_arch_blocking = excluded.strict_arch_blocking,
               pr_auto_reply = excluded.pr_auto_reply,
               default_harness_id = excluded.default_harness_id,
               pr_plugin_id = excluded.pr_plugin_id,
               workflow_param_defaults_json = excluded.workflow_param_defaults_json",
            params![
                project.id,
                project.slug,
                project.name,
                project.workflow_id,
                project.memory_root,
                bool_to_i64(project.trust_project_pi),
                bool_to_i64(project.trust_project_workflows),
                bool_to_i64(project.strict_arch_blocking),
                bool_to_i64(project.pr_auto_reply),
                project.default_harness_id,
                project.pr_plugin_id,
                params_json,
                project.created_at_ms,
                serde_json::to_string(&normalize_memory_templates(&project.memory_templates)?)?,
                tracker_link_json(project)?,
            ],
        )?;
        Ok(())
    }

    pub fn list_projects(&self) -> StoreResult<Vec<Project>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, slug, name, workflow_id, memory_root, trust_project_pi, trust_project_workflows, strict_arch_blocking, pr_auto_reply, default_harness_id, pr_plugin_id, workflow_param_defaults_json, created_at_ms, memory_templates_json, tracker_link_json
             FROM projects ORDER BY created_at_ms ASC, id ASC",
        )?;
        let raw = collect_rows(stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, i64>(5)? != 0,
                row.get::<_, i64>(6)? != 0,
                row.get::<_, i64>(7)? != 0,
                row.get::<_, i64>(8)? != 0,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, String>(11)?,
                row.get::<_, i64>(12)?,
                row.get::<_, String>(13)?,
                row.get::<_, Option<String>>(14)?,
            ))
        })?)?;
        let mut out = Vec::with_capacity(raw.len());
        for (
            id,
            slug,
            name,
            workflow_id,
            memory_root,
            trust_project_pi,
            trust_project_workflows,
            strict_arch_blocking,
            pr_auto_reply,
            default_harness_id,
            pr_plugin_id,
            params_s,
            created_at_ms,
            templates_json,
            link_json,
        ) in raw
        {
            out.push(Project {
                tracker_link: link_json.as_deref().map(serde_json::from_str).transpose()?,
                memory_templates: serde_json::from_str(&templates_json)?,
                id,
                slug,
                name,
                workflow_id,
                memory_root,
                trust_project_pi,
                trust_project_workflows,
                strict_arch_blocking,
                pr_auto_reply,
                default_harness_id,
                pr_plugin_id,
                workflow_param_defaults: serde_json::from_str(&params_s)?,
                created_at_ms,
            });
        }
        Ok(out)
    }

    /// Replace ordered subscriptions atomically. A missing project rolls back the entire batch.
    pub fn update_project_memory_templates_bulk(
        &self,
        updates: &[(String, Vec<String>)],
    ) -> StoreResult<()> {
        self.with_write_tx(|tx| {
            let mut stmt =
                tx.prepare("UPDATE projects SET memory_templates_json = ?2 WHERE id = ?1")?;
            for (id, templates) in updates {
                let normalized = normalize_memory_templates(templates)?;
                if stmt.execute(params![id, serde_json::to_string(&normalized)?])? == 0 {
                    return Err(StoreError::NotFound {
                        entity: "project",
                        id: id.clone(),
                    });
                }
            }
            Ok(())
        })
    }

    pub fn update_project_default_harness(
        &self,
        project_id: &str,
        default_harness_id: Option<&str>,
    ) -> StoreResult<Project> {
        self.with_write_tx(|tx| {
            if let Some(hid) = default_harness_id {
                self.verify_workflow_harness_exists(hid)?;
            }
            let affected = tx.execute(
                "UPDATE projects SET default_harness_id = ?2 WHERE id = ?1",
                params![project_id, default_harness_id],
            )?;
            if affected == 0 {
                return Err(StoreError::NotFound {
                    entity: "project",
                    id: project_id.to_string(),
                });
            }
            self.list_projects()?
                .into_iter()
                .find(|p| p.id == project_id)
                .ok_or_else(|| StoreError::NotFound {
                    entity: "project",
                    id: project_id.to_string(),
                })
        })
    }

    /// Atomically update a Project's settings (`name`, `workflow_id`, `memory_root`, trust/arch flags,
    /// and optional `default_harness_id`), enforcing workflow-executable Pi validation on any
    /// explicit `default_harness_id` inside the write transaction (Phase D).
    pub fn update_project_settings(
        &self,
        project_id: &str,
        req: &UpdateProjectRequest,
    ) -> StoreResult<Project> {
        self.update_project_settings_with_memory_docs(project_id, req, None)
    }

    /// Same as [`Self::update_project_settings`], optionally committing the reconciled FTS5 memory
    /// document set inside the SAME `BEGIN IMMEDIATE` write transaction so settings and memory index
    /// never diverge on failure!
    pub fn update_project_settings_with_memory_docs(
        &self,
        project_id: &str,
        req: &UpdateProjectRequest,
        synced_memory_docs: Option<&[MemoryDoc]>,
    ) -> StoreResult<Project> {
        self.with_write_tx(|tx| {
            let mut project = self
                .list_projects()?
                .into_iter()
                .find(|p| p.id == project_id)
                .ok_or_else(|| StoreError::NotFound {
                    entity: "project",
                    id: project_id.to_string(),
                })?;

            if let Some(ref raw_name) = req.name {
                let name = raw_name.trim();
                if name.is_empty() || name.len() > 120 || name.chars().any(|c| c.is_control()) {
                    return Err(StoreError::CorruptRecord(
                        "project.name must be 1..=120 printable characters".into(),
                    ));
                }
                project.name = name.to_string();
            }
            if let Some(ref raw_wf) = req.workflow_id {
                let wf = raw_wf.trim();
                validate_safe_domain_id(wf, "project.workflow_id")
                    .map_err(StoreError::CorruptRecord)?;
                project.workflow_id = wf.to_string();
            }
            if let Some(link) = &req.tracker_link {
                project.tracker_link.clone_from(link);
            }
            if let Some(templates) = &req.memory_templates {
                project.memory_templates = normalize_memory_templates(templates)?;
            }
            if let Some(ref raw_mem) = req.memory_root {
                let mem = raw_mem.trim();
                if mem.is_empty()
                    || mem.len() > 512
                    || mem.chars().any(|c| c.is_control())
                    || !std::path::Path::new(mem).is_absolute()
                    || std::path::Path::new(mem)
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    return Err(StoreError::CorruptRecord(
                        "project.memory_root must be an absolute path without `..` traversal"
                            .into(),
                    ));
                }
                if mem != project.memory_root {
                    let active_awareness: i64 = tx.query_row(
                        "SELECT COUNT(*) FROM memory_awareness_events e
                         JOIN runs r ON r.id = e.run_id
                         JOIN requirements req ON req.id = r.requirement_id
                         WHERE req.project_id = ?1
                           AND e.status NOT IN ('reverted', 'failed')",
                        params![project.id],
                        |r| r.get(0),
                    )?;
                    if active_awareness > 0 {
                        return Err(StoreError::TransitionConflict(format!(
                            "cannot change memory_root on project `{}` while {active_awareness} non-reverted memory awareness operation(s) reference its existing memory root",
                            project.slug
                        )));
                    }
                }
                project.memory_root = mem.to_string();
            }
            if let Some(v) = req.trust_project_pi {
                project.trust_project_pi = v;
            }
            if let Some(v) = req.trust_project_workflows {
                project.trust_project_workflows = v;
            }
            if let Some(v) = req.strict_arch_blocking {
                project.strict_arch_blocking = v;
            }
            if let Some(v) = req.pr_auto_reply {
                project.pr_auto_reply = v;
            }
            if let Some(ref opt_hid) = req.default_harness_id {
                let normalized = opt_hid
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                if let Some(ref hid) = normalized {
                    validate_safe_domain_id(hid, "project.default_harness_id")
                        .map_err(StoreError::CorruptRecord)?;
                    self.verify_workflow_harness_exists(hid).map_err(|e| match e {
                        StoreError::TransitionConflict(msg) => StoreError::CorruptRecord(msg),
                        other => other,
                    })?;
                }
                project.default_harness_id = normalized;
            }
            if let Some(ref opt_pid) = req.pr_plugin_id {
                let normalized = opt_pid
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                if let Some(ref pid) = normalized {
                    validate_safe_domain_id(pid, "project.pr_plugin_id")
                        .map_err(StoreError::CorruptRecord)?;
                }
                project.pr_plugin_id = normalized;
            }
            if let Some(ref param_defaults) = req.workflow_param_defaults {
                project.workflow_param_defaults = param_defaults.clone();
            }

            let params_json = serde_json::to_string(&project.workflow_param_defaults)?;
            tx.execute(
                "UPDATE projects
                 SET name = ?2,
                     workflow_id = ?3,
                     memory_root = ?4,
                     trust_project_pi = ?5,
                     trust_project_workflows = ?6,
                     strict_arch_blocking = ?7,
                     pr_auto_reply = ?8,
                     default_harness_id = ?9,
                     pr_plugin_id = ?10,
                     workflow_param_defaults_json = ?11,
                     memory_templates_json = ?12,
                     tracker_link_json = ?13
                 WHERE id = ?1",
                params![
                    project.id,
                    project.name,
                    project.workflow_id,
                    project.memory_root,
                    i64::from(project.trust_project_pi),
                    i64::from(project.trust_project_workflows),
                    i64::from(project.strict_arch_blocking),
                    i64::from(project.pr_auto_reply),
                    project.default_harness_id,
                    project.pr_plugin_id,
                    params_json,
                    serde_json::to_string(&project.memory_templates)?,
                    tracker_link_json(&project)?,
                ],
            )?;
            if let Some(docs) = synced_memory_docs {
                self.replace_synced_memory_docs_tx(tx, docs)?;
            }
            Ok(project)
        })
    }

    /// Atomically update a Repository's settings (`default_branch`, `arch_role`, and
    /// `in_repo_memory_paths`) scoped strictly to `project_id` (Phase D).
    ///
    /// Rejects `default_branch` changes while this repository is referenced by any non-terminal
    /// Run or pending stacked restack so crash-recovery targets can never be redirected mid-flight.
    pub fn update_repository_settings(
        &self,
        project_id: &str,
        repo_id: &str,
        req: &UpdateRepositorySettingsRequest,
    ) -> StoreResult<Repository> {
        self.update_repository_settings_with_memory_docs(project_id, repo_id, req, None)
    }

    /// Same as [`Self::update_repository_settings`], optionally committing the reconciled FTS5 memory
    /// document set inside the SAME `BEGIN IMMEDIATE` write transaction so settings and memory index
    /// never diverge on failure!
    pub fn update_repository_settings_with_memory_docs(
        &self,
        project_id: &str,
        repo_id: &str,
        req: &UpdateRepositorySettingsRequest,
        synced_memory_docs: Option<&[MemoryDoc]>,
    ) -> StoreResult<Repository> {
        self.with_write_tx(|tx| {
            let mut repo = self
                .list_repositories()?
                .into_iter()
                .find(|r| r.id == repo_id && r.project_id == project_id)
                .ok_or_else(|| StoreError::NotFound {
                    entity: "repository",
                    id: repo_id.to_string(),
                })?;

            if let Some(ref raw_branch) = req.default_branch {
                let branch = normalize_default_branch_name(raw_branch)
                    .map_err(StoreError::CorruptRecord)?;
                if branch != repo.default_branch {
                    let active_runs: Vec<String> = self
                        .list_runs()?
                        .into_iter()
                        .filter(|r| {
                            !matches!(
                                r.status,
                                RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled
                            ) && r.workspace.repos.iter().any(|wt| wt.repo_id == repo.id)
                        })
                        .map(|r| r.id)
                        .collect();
                    if !active_runs.is_empty() {
                        return Err(StoreError::TransitionConflict(format!(
                            "cannot change default_branch on repository `{}` while active run(s) reference it: {}",
                            repo.slug,
                            active_runs.join(", ")
                        )));
                    }
                    let pending_restacks: i64 = tx.query_row(
                        "SELECT COUNT(*) FROM change_repo_prs
                         WHERE repo_id = ?1 AND restack_state != 'idle'",
                        params![repo.id],
                        |r| r.get(0),
                    )?;
                    if pending_restacks > 0 {
                        return Err(StoreError::TransitionConflict(format!(
                            "cannot change default_branch on repository `{}` while {pending_restacks} pending restack(s) are in flight",
                            repo.slug
                        )));
                    }
                }
                repo.default_branch = branch.to_string();
            }
            if let Some(ref raw_role) = req.arch_role {
                let role = raw_role.trim();
                if role.is_empty() || role.len() > 64 || role.chars().any(|c| c.is_control()) {
                    return Err(StoreError::CorruptRecord(
                        "repository.arch_role must be 1..=64 printable characters".into(),
                    ));
                }
                repo.arch_role = role.to_string();
            }
            if let Some(ref raw_paths) = req.in_repo_memory_paths {
                let mut deduped = Vec::with_capacity(raw_paths.len());
                for p in raw_paths {
                    let s = p.trim();
                    if s.is_empty() {
                        continue;
                    }
                    let normalized = s.trim_end_matches(['/', '\\']);
                    if normalized.is_empty()
                        || normalized.len() > 300
                        || normalized.starts_with('/')
                        || normalized.starts_with('\\')
                        || normalized.chars().any(|c| c.is_control())
                        || normalized
                            .split(['/', '\\'])
                            .any(|seg| seg == "." || seg == ".." || seg.is_empty())
                    {
                        return Err(StoreError::CorruptRecord(format!(
                            "in_repo_memory_paths entry `{s}` must be a clean relative path without `.` or `..`"
                        )));
                    }
                    if !deduped.iter().any(|e| e == normalized) {
                        deduped.push(normalized.to_string());
                    }
                }
                repo.in_repo_memory_paths = deduped;
            }
            if let Some(policy) = req.approval_policy {
                repo.approval_policy = policy;
            }
            if let Some(mode) = req.delivery_mode {
                repo.delivery_mode = mode;
            }
            if let Some(ref opt_pid) = req.pr_plugin_id {
                let normalized = opt_pid
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                if let Some(ref pid) = normalized {
                    validate_safe_domain_id(pid, "repository.pr_plugin_id")
                        .map_err(StoreError::CorruptRecord)?;
                }
                repo.pr_plugin_id = normalized;
            }

            let in_repo_json = serde_json::to_string(&repo.in_repo_memory_paths)?;
            let approval_policy_s = encode_enum(&repo.approval_policy)?;
            let delivery_mode_s = encode_enum(&repo.delivery_mode)?;
            tx.execute(
                "UPDATE repositories
                 SET default_branch = ?3,
                     arch_role = ?4,
                     in_repo_memory_paths_json = ?5,
                     approval_policy = ?6,
                     delivery_mode = ?7,
                     pr_plugin_id = ?8
                 WHERE id = ?1 AND project_id = ?2",
                params![
                    repo.id,
                    repo.project_id,
                    repo.default_branch,
                    repo.arch_role,
                    in_repo_json,
                    approval_policy_s,
                    delivery_mode_s,
                    repo.pr_plugin_id,
                ],
            )?;
            if let Some(docs) = synced_memory_docs {
                self.replace_synced_memory_docs_tx(tx, docs)?;
            }
            Ok(repo)
        })
    }

    /// Atomically delete a Project and all of its SQLite-owned records (repositories, requirements,
    /// terminal runs, plans, changes, attempts, artifacts, gates, waits, PR rows, tracker cursors,
    /// and project/repo-scoped `memory_docs` FTS5 rows) inside a `BEGIN IMMEDIATE` transaction
    /// (Track 1A / `fb-047ebbda`).
    ///
    /// Strictly refuses (`ProjectDeleteOutcome::HasActiveRuns`) while ANY non-terminal Run exists
    /// for this project. Preserves `feedback_items` (nulling `project_id`) and NEVER deletes or
    /// modifies user source git repositories on disk!
    pub fn delete_project_atomic(&self, project_id: &str) -> StoreResult<ProjectDeleteOutcome> {
        self.with_write_tx(|tx| {
            let proj_slug: Option<String> = tx
                .query_row(
                    "SELECT slug FROM projects WHERE id = ?1",
                    params![project_id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(proj_slug) = proj_slug else {
                return Ok(ProjectDeleteOutcome::NotFound);
            };

            let mut active_stmt = tx.prepare(
                "SELECT r.id
                 FROM runs r
                 JOIN requirements req ON req.id = r.requirement_id
                 WHERE req.project_id = ?1
                   AND r.status NOT IN ('completed', 'failed', 'cancelled')
                 ORDER BY r.created_at_ms DESC, r.id ASC",
            )?;
            let active_runs: Vec<String> = active_stmt
                .query_map(params![project_id], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
            drop(active_stmt);
            if !active_runs.is_empty() {
                return Ok(ProjectDeleteOutcome::HasActiveRuns {
                    run_ids: active_runs,
                });
            }

            let mut repo_stmt =
                tx.prepare("SELECT id, slug FROM repositories WHERE project_id = ?1")?;
            let repos: Vec<(String, String)> = repo_stmt
                .query_map(params![project_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            drop(repo_stmt);

            let deleted_repositories = repos.len() as u32;
            let deleted_requirements: i64 = tx.query_row(
                "SELECT COUNT(*) FROM requirements WHERE project_id = ?1",
                params![project_id],
                |r| r.get(0),
            )?;
            let deleted_runs: i64 = tx.query_row(
                "SELECT COUNT(*)
                 FROM runs r
                 JOIN requirements req ON req.id = r.requirement_id
                 WHERE req.project_id = ?1",
                params![project_id],
                |r| r.get(0),
            )?;

            // Clear self-referential RESTRICT/parent FKs inside this project before cascading delete.
            tx.execute(
                "UPDATE stage_attempts
                 SET parent_attempt_id = NULL
                 WHERE run_id IN (
                     SELECT r.id FROM runs r
                     JOIN requirements req ON req.id = r.requirement_id
                     WHERE req.project_id = ?1
                 )",
                params![project_id],
            )?;
            tx.execute(
                "UPDATE runs
                 SET parent_run_id = NULL
                 WHERE requirement_id IN (SELECT id FROM requirements WHERE project_id = ?1)",
                params![project_id],
            )?;
            tx.execute(
                "UPDATE change_repo_prs
                 SET parent_change_id = NULL
                 WHERE repo_id IN (SELECT id FROM repositories WHERE project_id = ?1)",
                params![project_id],
            )?;
            tx.execute(
                "DELETE FROM external_event_ledger
                 WHERE repo_id IN (SELECT id FROM repositories WHERE project_id = ?1)",
                params![project_id],
            )?;
            tx.execute(
                "DELETE FROM change_repo_prs
                 WHERE repo_id IN (SELECT id FROM repositories WHERE project_id = ?1)",
                params![project_id],
            )?;
            // P1 #2: `run_comments` has no foreign keys — explicitly delete all comments owned by
            // this project's requirements or runs so deleted project comments never leak into `/api/state`!
            tx.execute(
                "DELETE FROM run_comments
                 WHERE requirement_id IN (SELECT id FROM requirements WHERE project_id = ?1)
                    OR run_id IN (
                        SELECT r.id FROM runs r
                        JOIN requirements req ON req.id = r.requirement_id
                        WHERE req.project_id = ?1
                    )",
                params![project_id],
            )?;

            // P1 #4: Remove project- and repository-scoped memory_docs without ever clobbering
            // canonical ID-scoped or slug-scoped docs belonging to ANY surviving project/repository!
            tx.execute(
                "DELETE FROM memory_docs WHERE layer = 'project' AND scope_id = ?1",
                params![project_id],
            )?;
            let other_project_uses_slug: i64 = tx.query_row(
                "SELECT COUNT(*) FROM projects WHERE id != ?1 AND (id = ?2 OR slug = ?2)",
                params![project_id, proj_slug],
                |r| r.get(0),
            )?;
            if other_project_uses_slug == 0 {
                tx.execute(
                    "DELETE FROM memory_docs WHERE layer = 'project' AND scope_id = ?1",
                    params![proj_slug],
                )?;
            }
            for (repo_id, repo_slug) in &repos {
                tx.execute(
                    "DELETE FROM memory_docs WHERE layer = 'repository' AND scope_id = ?1",
                    params![repo_id],
                )?;
                let qualified = format!("{proj_slug}/{repo_slug}");
                let other_uses_qualified: i64 = tx.query_row(
                    "SELECT COUNT(*)
                     FROM repositories r
                     JOIN projects p ON p.id = r.project_id
                     WHERE p.id != ?1 AND (r.id = ?2 OR (p.slug || '/' || r.slug) = ?2)",
                    params![project_id, qualified],
                    |r| r.get(0),
                )?;
                if other_uses_qualified == 0 {
                    tx.execute(
                        "DELETE FROM memory_docs WHERE layer = 'repository' AND scope_id = ?1",
                        params![qualified],
                    )?;
                }
                // Delete unqualified `repo_slug` docs ONLY when no surviving repository uses `repo_slug`
                // as EITHER its canonical `id` OR its `slug`!
                let other_uses_slug_or_id: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM repositories WHERE project_id != ?1 AND (id = ?2 OR slug = ?2)",
                    params![project_id, repo_slug],
                    |r| r.get(0),
                )?;
                if other_uses_slug_or_id == 0 {
                    tx.execute(
                        "DELETE FROM memory_docs WHERE layer = 'repository' AND scope_id = ?1",
                        params![repo_slug],
                    )?;
                }
            }

            // Preserve operator feedback items while detaching their project/run references.
            tx.execute(
                "UPDATE feedback_items
                 SET project_id = CASE WHEN project_id = ?1 THEN NULL ELSE project_id END,
                     run_id = CASE
                         WHEN run_id IN (
                             SELECT r.id FROM runs r
                             JOIN requirements req ON req.id = r.requirement_id
                             WHERE req.project_id = ?1
                         ) THEN NULL
                         ELSE run_id
                     END
                 WHERE project_id = ?1
                    OR run_id IN (
                        SELECT r.id FROM runs r
                        JOIN requirements req ON req.id = r.requirement_id
                        WHERE req.project_id = ?1
                    )",
                params![project_id],
            )?;

            // Cascade delete project -> repositories, requirements, runs, plans, changes, attempts,
            // artifacts, gates, waits, telemetry_events, task_memory, proposals, awareness, comments,
            // tracker_sync_cursors, project_node_roots, repo_node_paths.
            tx.execute("DELETE FROM projects WHERE id = ?1", params![project_id])?;

            Ok(ProjectDeleteOutcome::Deleted {
                deleted_repositories,
                deleted_requirements: deleted_requirements as u32,
                deleted_runs: deleted_runs as u32,
            })
        })
    }

    pub fn upsert_repository(&self, repo: &Repository) -> StoreResult<()> {
        if let Some(ref url) = repo.git_url {
            validate_credential_free_git_url(url)?;
        }
        if let Some(ref rel) = repo.rel_path {
            validate_portable_rel_path(rel)?;
        }
        let in_repo_json = serde_json::to_string(&repo.in_repo_memory_paths)?;
        let approval_policy_s = encode_enum(&repo.approval_policy)?;
        let delivery_mode_s = encode_enum(&repo.delivery_mode)?;
        self.conn.execute(
            "INSERT INTO repositories (id, project_id, slug, git_url, rel_path, local_path, default_branch, arch_role, in_repo_memory_paths_json, approval_policy, delivery_mode, pr_plugin_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(id) DO UPDATE SET
               project_id = excluded.project_id,
               slug = excluded.slug,
               git_url = excluded.git_url,
               rel_path = excluded.rel_path,
               local_path = excluded.local_path,
               default_branch = excluded.default_branch,
               arch_role = excluded.arch_role,
               in_repo_memory_paths_json = excluded.in_repo_memory_paths_json,
               approval_policy = excluded.approval_policy,
               delivery_mode = excluded.delivery_mode,
               pr_plugin_id = excluded.pr_plugin_id",
            params![
                repo.id,
                repo.project_id,
                repo.slug,
                repo.git_url,
                repo.rel_path,
                repo.local_path,
                repo.default_branch,
                repo.arch_role,
                in_repo_json,
                approval_policy_s,
                delivery_mode_s,
                repo.pr_plugin_id,
            ],
        )?;
        Ok(())
    }

    pub fn list_repositories(&self) -> StoreResult<Vec<Repository>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, slug, git_url, rel_path, local_path, default_branch, arch_role, in_repo_memory_paths_json, approval_policy, delivery_mode, pr_plugin_id
             FROM repositories ORDER BY project_id ASC, slug ASC",
        )?;
        let raw = collect_rows(stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, String>(10)?,
                row.get::<_, Option<String>>(11)?,
            ))
        })?)?;
        let mut out = Vec::with_capacity(raw.len());
        for (
            id,
            project_id,
            slug,
            git_url,
            rel_path,
            local_path,
            default_branch,
            arch_role,
            paths_s,
            approval_policy_s,
            delivery_mode_s,
            pr_plugin_id,
        ) in raw
        {
            out.push(Repository {
                id,
                project_id,
                slug,
                git_url,
                rel_path,
                local_path,
                default_branch,
                arch_role,
                in_repo_memory_paths: serde_json::from_str(&paths_s)?,
                approval_policy: decode_enum("repositories.approval_policy", &approval_policy_s)?,
                delivery_mode: decode_enum("repositories.delivery_mode", &delivery_mode_s)?,
                pr_plugin_id,
            });
        }
        Ok(out)
    }

    // ---- Nodes & Personas ----

    pub fn upsert_node(&self, node: &Node) -> StoreResult<()> {
        if let Some(cap) = node.max_concurrent_stages
            && cap == 0
        {
            return Err(StoreError::CorruptRecord(
                "node.max_concurrent_stages must be >= 1 when specified".into(),
            ));
        }
        let transport_kind = encode_enum(&node.transport_kind)?;
        let mux_kind = encode_enum(&node.mux_kind)?;
        let health_json = serde_json::to_string(&node.health)?;
        let cap_i64 = node.max_concurrent_stages.map(i64::from);
        let harnesses_json = serde_json::to_string(&node.provided_harnesses)?;
        self.conn.execute(
            "INSERT INTO nodes (id, label, transport_kind, mux_kind, ssh_host, work_root, projects_root, max_concurrent_stages, provided_harnesses_json, health_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(id) DO UPDATE SET
               label = excluded.label,
               transport_kind = excluded.transport_kind,
               mux_kind = excluded.mux_kind,
               ssh_host = excluded.ssh_host,
               work_root = excluded.work_root,
               projects_root = excluded.projects_root,
               max_concurrent_stages = excluded.max_concurrent_stages,
               provided_harnesses_json = excluded.provided_harnesses_json,
               health_json = excluded.health_json",
            params![
                node.id.as_str(),
                node.label,
                transport_kind,
                mux_kind,
                node.ssh_host,
                node.work_root,
                node.projects_root,
                cap_i64,
                harnesses_json,
                health_json,
            ],
        )?;
        Ok(())
    }

    pub fn list_nodes(&self) -> StoreResult<Vec<Node>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, label, transport_kind, mux_kind, ssh_host, work_root, projects_root, max_concurrent_stages, provided_harnesses_json, health_json
             FROM nodes ORDER BY id ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let transport_s: String = row.get(2)?;
            let mux_s: String = row.get(3)?;
            let cap_i64: Option<i64> = row.get(7)?;
            let harnesses_s: String = row.get(8)?;
            let health_s: String = row.get(9)?;
            out.push(Node {
                id: NodeId(row.get(0)?),
                label: row.get(1)?,
                transport_kind: decode_enum("nodes.transport_kind", &transport_s)?,
                mux_kind: decode_enum("nodes.mux_kind", &mux_s)?,
                ssh_host: row.get(4)?,
                work_root: row.get(5)?,
                projects_root: row.get(6)?,
                max_concurrent_stages: cap_i64.and_then(|v| u32::try_from(v).ok()),
                provided_harnesses: serde_json::from_str(&harnesses_s)?,
                health: serde_json::from_str(&health_s)?,
            });
        }
        Ok(out)
    }

    /// Update the advertised `provided_harnesses` list on an existing Node atomically.
    pub fn update_node_provided_harnesses(
        &self,
        node_id: &str,
        provided_harnesses: &[String],
    ) -> StoreResult<Node> {
        let harnesses_json = serde_json::to_string(provided_harnesses)?;
        self.with_write_tx(|tx| {
            let affected = tx.execute(
                "UPDATE nodes SET provided_harnesses_json = ?2 WHERE id = ?1",
                params![node_id, harnesses_json],
            )?;
            if affected == 0 {
                return Err(StoreError::NotFound {
                    entity: "node",
                    id: node_id.to_string(),
                });
            }
            self.list_nodes()?
                .into_iter()
                .find(|n| n.id.as_str() == node_id)
                .ok_or_else(|| StoreError::NotFound {
                    entity: "node",
                    id: node_id.to_string(),
                })
        })
    }

    // ---- Harness Type Defaults & Harness Profiles ----

    pub fn upsert_harness_type(&self, cfg: &HarnessTypeConfig) -> StoreResult<()> {
        let kind_s = cfg.kind.slug();
        let config_json = serde_json::to_string(cfg)?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        self.conn.execute(
            "INSERT INTO harness_types (kind, config_json, updated_at_ms)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(kind) DO UPDATE SET
               config_json = excluded.config_json,
               updated_at_ms = excluded.updated_at_ms",
            params![kind_s, config_json, now_ms],
        )?;
        Ok(())
    }

    pub fn get_harness_type(&self, kind: HarnessKind) -> StoreResult<HarnessTypeConfig> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT config_json FROM harness_types WHERE kind = ?1",
                params![kind.slug()],
                |row| row.get(0),
            )
            .optional()?;
        match raw {
            Some(r) => Ok(serde_json::from_str(&r)?),
            None => Ok(HarnessTypeConfig::empty(kind)),
        }
    }

    pub fn list_harness_types(&self) -> StoreResult<Vec<HarnessTypeConfig>> {
        let mut by_kind: std::collections::BTreeMap<HarnessKind, HarnessTypeConfig> =
            default_harness_type_configs()
                .into_iter()
                .map(|c| (c.kind, c))
                .collect();
        let mut stmt = self
            .conn
            .prepare("SELECT config_json FROM harness_types ORDER BY kind ASC")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let raw: String = row.get(0)?;
            let parsed: HarnessTypeConfig = serde_json::from_str(&raw)?;
            by_kind.insert(parsed.kind, parsed);
        }
        Ok(by_kind.into_values().collect())
    }

    pub fn upsert_harness_profile(&self, profile: &HarnessProfile) -> StoreResult<()> {
        let kind_s = encode_enum(&profile.kind)?;
        let profile_json = serde_json::to_string(profile)?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        self.conn.execute(
            "INSERT INTO harness_profiles (id, name, kind, profile_json, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               kind = excluded.kind,
               profile_json = excluded.profile_json,
               updated_at_ms = excluded.updated_at_ms",
            params![profile.id, profile.name, kind_s, profile_json, now_ms],
        )?;
        Ok(())
    }

    pub fn insert_harness_profile_if_absent(&self, profile: &HarnessProfile) -> StoreResult<bool> {
        let kind_s = encode_enum(&profile.kind)?;
        let profile_json = serde_json::to_string(profile)?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        let rows = self.conn.execute(
            "INSERT OR IGNORE INTO harness_profiles (id, name, kind, profile_json, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![profile.id, profile.name, kind_s, profile_json, now_ms],
        )?;
        Ok(rows > 0)
    }

    pub fn update_harness_profile_if_exists(&self, profile: &HarnessProfile) -> StoreResult<bool> {
        let kind_s = encode_enum(&profile.kind)?;
        let profile_json = serde_json::to_string(profile)?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        let rows = self.conn.execute(
            "UPDATE harness_profiles
             SET name = ?2, kind = ?3, profile_json = ?4, updated_at_ms = ?5
             WHERE id = ?1",
            params![profile.id, profile.name, kind_s, profile_json, now_ms],
        )?;
        Ok(rows > 0)
    }

    pub fn get_harness_profile(&self, id: &str) -> StoreResult<Option<HarnessProfile>> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT profile_json FROM harness_profiles WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?;
        raw.map(|r| serde_json::from_str(&r).map_err(StoreError::from))
            .transpose()
    }

    pub fn list_harness_profiles(&self) -> StoreResult<Vec<HarnessProfile>> {
        let mut stmt = self
            .conn
            .prepare("SELECT profile_json FROM harness_profiles ORDER BY id ASC")?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let raw: String = row.get(0)?;
            out.push(serde_json::from_str(&raw)?);
        }
        Ok(out)
    }

    /// Atomically delete a harness profile only if it exists, is not the built-in default,
    /// and is not referenced by any Persona (`default_harness_id`, `harness_priority`, or
    /// `harness_model_overrides`). Also removes stale references from `nodes.provided_harnesses_json`.
    pub fn delete_harness_profile_if_unreferenced(
        &self,
        id: &str,
    ) -> StoreResult<HarnessProfileDeleteOutcome> {
        if id == DEFAULT_HARNESS_ID {
            return Ok(HarnessProfileDeleteOutcome::BuiltInProtected);
        }
        let tx = self.begin_tx(TransactionBehavior::Immediate)?;
        let existing_raw: Option<String> = tx
            .query_row(
                "SELECT profile_json FROM harness_profiles WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(existing_raw) = existing_raw else {
            tx.commit()?;
            return Ok(HarnessProfileDeleteOutcome::NotFound);
        };
        let existing: HarnessProfile = serde_json::from_str(&existing_raw)?;
        if existing.builtin {
            tx.commit()?;
            return Ok(HarnessProfileDeleteOutcome::BuiltInProtected);
        }

        let global_default: Option<String> = tx
            .query_row(
                "SELECT value FROM factory_settings WHERE key = 'default_harness_id'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if global_default.as_deref() == Some(id) {
            tx.commit()?;
            return Ok(HarnessProfileDeleteOutcome::ReferencedByGlobalDefault);
        }

        let projects = self.list_projects()?;
        let ref_projects: Vec<String> = projects
            .into_iter()
            .filter(|p| p.default_harness_id.as_deref() == Some(id))
            .map(|p| p.id)
            .collect();
        if !ref_projects.is_empty() {
            tx.commit()?;
            return Ok(HarnessProfileDeleteOutcome::ReferencedByProjects {
                project_ids: ref_projects,
            });
        }

        let active_runs = Self::active_run_ids_referencing_harness_on(&tx, id)?;
        if !active_runs.is_empty() {
            tx.commit()?;
            return Ok(HarnessProfileDeleteOutcome::ReferencedByActiveRuns {
                run_ids: active_runs,
            });
        }

        // P1 #12: Never silently turn a restricted Node (`provided_harnesses == [id]`) into an
        // unrestricted Node (`provided_harnesses == []`) on deletion!
        let nodes = self.list_nodes()?;
        let sole_nodes: Vec<String> = nodes
            .iter()
            .filter(|n| n.provided_harnesses.len() == 1 && n.provided_harnesses[0] == id)
            .map(|n| n.id.as_str().to_string())
            .collect();
        if !sole_nodes.is_empty() {
            tx.commit()?;
            return Ok(HarnessProfileDeleteOutcome::SoleHarnessOnNodes {
                node_ids: sole_nodes,
            });
        }

        // Same safety invariant for NodeGroups: never turn a restricted group (`[id]`) into unrestricted (`[]`).
        let node_groups = self.list_node_groups()?;
        let sole_groups: Vec<String> = node_groups
            .iter()
            .filter(|g| g.provided_harnesses.len() == 1 && g.provided_harnesses[0] == id)
            .map(|g| g.id.clone())
            .collect();
        if !sole_groups.is_empty() {
            tx.commit()?;
            return Ok(HarnessProfileDeleteOutcome::SoleHarnessOnNodeGroups {
                group_ids: sole_groups,
            });
        }

        let now_ms = chrono::Utc::now().timestamp_millis();
        tx.execute("DELETE FROM harness_profiles WHERE id = ?1", params![id])?;
        // Clean deleted harness ID out of multi-harness Nodes' `provided_harnesses_json`.
        for node in nodes {
            if node.provided_harnesses.iter().any(|h| h == id) {
                let filtered: Vec<String> = node
                    .provided_harnesses
                    .into_iter()
                    .filter(|h| h != id)
                    .collect();
                let json = serde_json::to_string(&filtered)?;
                tx.execute(
                    "UPDATE nodes SET provided_harnesses_json = ?2 WHERE id = ?1",
                    params![node.id.as_str(), json],
                )?;
            }
        }
        // Clean deleted harness ID out of multi-harness NodeGroups.
        for mut group in node_groups {
            if group.provided_harnesses.iter().any(|h| h == id) {
                group.provided_harnesses.retain(|h| h != id);
                let json = serde_json::to_string(&group)?;
                tx.execute(
                    "UPDATE node_groups SET group_json = ?2, updated_at_ms = ?3 WHERE id = ?1",
                    params![group.id, json, now_ms],
                )?;
            }
        }
        // Clean deleted harness ID out of HarnessFallbackRules (delete rule if no targets remain or `from` matches).
        for mut rule in self.list_harness_fallback_rules()? {
            if rule.from_harness_id.as_deref() == Some(id) {
                tx.execute(
                    "DELETE FROM harness_fallback_rules WHERE id = ?1",
                    params![rule.id],
                )?;
            } else if rule.target_harness_ids.iter().any(|h| h == id) {
                rule.target_harness_ids.retain(|h| h != id);
                if rule.target_harness_ids.is_empty() {
                    tx.execute(
                        "DELETE FROM harness_fallback_rules WHERE id = ?1",
                        params![rule.id],
                    )?;
                } else {
                    let json = serde_json::to_string(&rule)?;
                    tx.execute(
                        "UPDATE harness_fallback_rules SET rule_json = ?2, updated_at_ms = ?3 WHERE id = ?1",
                        params![rule.id, json, now_ms],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(HarnessProfileDeleteOutcome::Deleted)
    }

    // ---- Phase C: NodeGroups & Declarative Harness Fallback Rules ----

    pub fn list_node_groups(&self) -> StoreResult<Vec<NodeGroup>> {
        let mut stmt = self
            .conn
            .prepare("SELECT group_json FROM node_groups ORDER BY id ASC")?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let raw: String = row.get(0)?;
            out.push(serde_json::from_str(&raw)?);
        }
        Ok(out)
    }

    pub fn get_node_group(&self, id: &str) -> StoreResult<Option<NodeGroup>> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT group_json FROM node_groups WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        raw.map(|s| serde_json::from_str(&s).map_err(StoreError::from))
            .transpose()
    }

    pub fn upsert_node_group(&self, group: &NodeGroup) -> StoreResult<()> {
        let normalized =
            validate_and_normalize_node_group(group.clone()).map_err(StoreError::CorruptRecord)?;
        let json = serde_json::to_string(&normalized)?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        self.with_write_tx(|tx| {
            let mut next_groups: Vec<NodeGroup> = self
                .list_node_groups()?
                .into_iter()
                .filter(|g| g.id != normalized.id)
                .collect();
            next_groups.push(normalized.clone());
            validate_node_group_path_conflicts(&next_groups)
                .map_err(StoreError::TransitionConflict)?;
            tx.execute(
                "INSERT INTO node_groups (id, name, group_json, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(id) DO UPDATE SET
                   name = excluded.name,
                   group_json = excluded.group_json,
                   updated_at_ms = excluded.updated_at_ms",
                params![normalized.id, normalized.name, json, now_ms],
            )?;
            Ok(())
        })
    }

    /// Update per-Node `work_root` (empty string = inherit NodeGroup / daemon default) and/or
    /// `projects_root` overrides inside a single write transaction (Phase D2).
    pub fn update_node_paths(
        &self,
        node_id: &str,
        work_root: Option<Option<String>>,
        projects_root: Option<Option<String>>,
    ) -> StoreResult<Node> {
        self.with_write_tx(|tx| {
            let mut node = self
                .list_nodes()?
                .into_iter()
                .find(|n| n.id.as_str() == node_id)
                .ok_or_else(|| StoreError::NotFound {
                    entity: "node",
                    id: node_id.to_string(),
                })?;
            if let Some(wr_opt) = work_root {
                let norm = normalize_optional_node_path(wr_opt, "node.work_root")
                    .map_err(StoreError::CorruptRecord)?;
                node.work_root = norm.unwrap_or_default();
            }
            if let Some(pr_opt) = projects_root {
                node.projects_root = normalize_optional_node_path(pr_opt, "node.projects_root")
                    .map_err(StoreError::CorruptRecord)?;
            }
            tx.execute(
                "UPDATE nodes SET work_root = ?1, projects_root = ?2 WHERE id = ?3",
                params![node.work_root, node.projects_root, node_id],
            )?;
            Ok(node)
        })
    }

    pub fn delete_node_group(&self, id: &str) -> StoreResult<bool> {
        let tx = self.begin_tx(TransactionBehavior::Immediate)?;
        let active_runs: i64 = tx.query_row(
            "SELECT COUNT(*) FROM runs
             WHERE node_group_id = ?1
               AND status NOT IN ('completed', 'failed', 'cancelled')",
            params![id],
            |r| r.get(0),
        )?;
        if active_runs > 0 {
            return Err(StoreError::TransitionConflict(format!(
                "cannot delete node group `{id}` while {active_runs} active run(s) remain bound to it"
            )));
        }
        let rows = tx.execute("DELETE FROM node_groups WHERE id = ?1", params![id])?;
        tx.commit()?;
        Ok(rows > 0)
    }

    pub fn list_harness_fallback_rules(&self) -> StoreResult<Vec<HarnessFallbackRule>> {
        let mut stmt = self.conn.prepare(
            "SELECT rule_json FROM harness_fallback_rules ORDER BY priority ASC, id ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let raw: String = row.get(0)?;
            out.push(serde_json::from_str(&raw)?);
        }
        Ok(out)
    }

    pub fn get_harness_fallback_rule(&self, id: &str) -> StoreResult<Option<HarnessFallbackRule>> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT rule_json FROM harness_fallback_rules WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        raw.map(|s| serde_json::from_str(&s).map_err(StoreError::from))
            .transpose()
    }

    pub fn upsert_harness_fallback_rule(&self, rule: &HarnessFallbackRule) -> StoreResult<()> {
        let normalized = validate_and_normalize_harness_fallback_rule(rule.clone())
            .map_err(StoreError::CorruptRecord)?;
        let json = serde_json::to_string(&normalized)?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        self.conn.execute(
            "INSERT INTO harness_fallback_rules (id, priority, rule_json, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
               priority = excluded.priority,
               rule_json = excluded.rule_json,
               updated_at_ms = excluded.updated_at_ms",
            params![normalized.id, normalized.priority, json, now_ms],
        )?;
        Ok(())
    }

    pub fn delete_harness_fallback_rule(&self, id: &str) -> StoreResult<bool> {
        let rows = self.conn.execute(
            "DELETE FROM harness_fallback_rules WHERE id = ?1",
            params![id],
        )?;
        Ok(rows > 0)
    }

    /// Read the active Global Factory Default Harness Profile ID (defaults to `pi-plain`).
    pub fn get_global_default_harness(&self) -> StoreResult<String> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM factory_settings WHERE key = 'default_harness_id'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(raw
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_HARNESS_ID.to_string()))
    }

    /// Atomically update the Global Factory Default Harness Profile ID after verifying the target
    /// profile exists (or equals `pi-plain`) and is executable by the workflow engine (`HarnessKind::Pi`).
    pub fn set_global_default_harness(&self, harness_id: &str) -> StoreResult<String> {
        let clean = harness_id.trim();
        validate_safe_domain_id(clean, "default_harness_id").map_err(StoreError::CorruptRecord)?;
        let tx = self.begin_tx(TransactionBehavior::Immediate)?;
        let raw: Option<String> = tx
            .query_row(
                "SELECT profile_json FROM harness_profiles WHERE id = ?1",
                params![clean],
                |row| row.get(0),
            )
            .optional()?;
        match raw {
            Some(r) => {
                let profile: HarnessProfile = serde_json::from_str(&r)?;
                if profile.kind != HarnessKind::Pi {
                    return Err(StoreError::CorruptRecord(format!(
                        "harness profile `{clean}` uses kind `{:?}` which is not yet executable by the workflow engine (Pi profiles only; non-Pi profiles remain testable via Test in Rex)",
                        profile.kind
                    )));
                }
            }
            None if clean == DEFAULT_HARNESS_ID => {}
            None => {
                return Err(StoreError::NotFound {
                    entity: "harness_profile",
                    id: clean.to_string(),
                });
            }
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        tx.execute(
            "INSERT INTO factory_settings (key, value, updated_at_ms)
             VALUES ('default_harness_id', ?1, ?2)
             ON CONFLICT(key) DO UPDATE SET
               value = excluded.value,
               updated_at_ms = excluded.updated_at_ms",
            params![clean, now_ms],
        )?;
        tx.commit()?;
        Ok(clean.to_string())
    }

    /// Reject changing a workflow-protected profile (`pi-plain`, active Global Default, Project
    /// default, or any profile referenced by a non-terminal Run / StageAttempt) to a non-Pi kind.
    pub fn check_harness_kind_change_allowed(&self, profile: &HarnessProfile) -> StoreResult<()> {
        if profile.kind == HarnessKind::Pi {
            return Ok(());
        }
        if profile.id == DEFAULT_HARNESS_ID {
            return Err(StoreError::CorruptRecord(format!(
                "built-in harness `{}` must remain kind `pi`",
                DEFAULT_HARNESS_ID
            )));
        }
        if self.get_global_default_harness()? == profile.id {
            return Err(StoreError::TransitionConflict(format!(
                "cannot change harness `{}` to non-Pi kind `{:?}` while it is the Global Factory Default (switch the default first)",
                profile.id, profile.kind
            )));
        }
        let ref_projects: Vec<String> = self
            .list_projects()?
            .into_iter()
            .filter(|p| p.default_harness_id.as_deref() == Some(profile.id.as_str()))
            .map(|p| p.id)
            .collect();
        if !ref_projects.is_empty() {
            return Err(StoreError::TransitionConflict(format!(
                "cannot change harness `{}` to non-Pi kind `{:?}`: set as default on project(s): {}",
                profile.id,
                profile.kind,
                ref_projects.join(", ")
            )));
        }
        let active_runs = Self::active_run_ids_referencing_harness_on(&self.conn, &profile.id)?;
        if !active_runs.is_empty() {
            return Err(StoreError::TransitionConflict(format!(
                "cannot change harness `{}` to non-Pi kind `{:?}`: actively used by run(s): {}",
                profile.id,
                profile.kind,
                active_runs.join(", ")
            )));
        }
        Ok(())
    }

    /// Extract every explicit non-empty outer and nested `stage.harness` override from `workflow_yaml`.
    fn collect_workflow_yaml_harness_overrides(wf_yaml: &str) -> Vec<String> {
        let Ok(spec) = serde_yaml::from_str::<WorkflowSpecV2>(wf_yaml) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for st in &spec.stages {
            if let Some(h) = st
                .harness
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && !out.iter().any(|x| x == h)
            {
                out.push(h.to_string());
            }
            for inner in &st.stages {
                if let Some(h) = inner
                    .harness
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    && !out.iter().any(|x| x == h)
                {
                    out.push(h.to_string());
                }
            }
        }
        out
    }

    /// Return all non-terminal Run IDs referencing `harness_id` via:
    /// 1. `runs.harness_id` (Run-level binding),
    /// 2. any `stage_attempts.harness_id` belonging to the Run, OR
    /// 3. any explicit outer or nested `stage.harness` override in the Run's pinned `workflow_yaml`
    ///    (protecting future stages on runs currently parked at an earlier stage such as `enqueue`).
    fn active_run_ids_referencing_harness_on(
        conn: &Connection,
        harness_id: &str,
    ) -> StoreResult<Vec<String>> {
        let mut stmt = conn.prepare(
            "SELECT r.id, r.harness_id, r.workflow_yaml,
                    EXISTS (
                      SELECT 1 FROM stage_attempts a
                      WHERE a.run_id = r.id AND a.harness_id = ?1
                    ) AS has_attempt_ref
             FROM runs r
             WHERE r.status NOT IN ('completed', 'failed', 'cancelled')
             ORDER BY r.id ASC",
        )?;
        let mut rows = stmt.query(params![harness_id])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let run_id: String = row.get(0)?;
            let run_harness: String = row.get(1)?;
            let wf_yaml: String = row.get(2)?;
            let has_attempt_ref: i64 = row.get(3)?;
            let referenced = run_harness == harness_id
                || has_attempt_ref != 0
                || Self::collect_workflow_yaml_harness_overrides(&wf_yaml)
                    .iter()
                    .any(|h| h == harness_id);
            if referenced {
                out.push(run_id);
            }
        }
        Ok(out)
    }

    /// Revalidate inside an active write transaction that `run.harness_id`, `attempt.harness_id`,
    /// every explicit outer/nested `stage.harness` override in `run.workflow_yaml`, AND any
    /// bound `run.node_group_id` (existence, member node inclusion, and harness allowlist) remain
    /// valid, preventing concurrent DELETE from stripping a Run's policy or leaving dangling bindings.
    pub(crate) fn verify_run_workflow_harnesses_exist(
        &self,
        run: &Run,
        attempt: &StageAttempt,
    ) -> StoreResult<()> {
        self.verify_workflow_harness_exists(&run.harness_id)?;
        if let Some(ref att_h) = attempt.harness_id {
            self.verify_workflow_harness_exists(att_h)?;
        }
        for stage_h in Self::collect_workflow_yaml_harness_overrides(&run.workflow_yaml) {
            self.verify_workflow_harness_exists(&stage_h)?;
        }
        if let Some(ref gid) = run.node_group_id {
            let group = self.get_node_group(gid)?.ok_or_else(|| {
                StoreError::TransitionConflict(format!(
                    "node group `{gid}` was deleted concurrently before run creation"
                ))
            })?;
            if !group.node_ids.iter().any(|n| n == &run.node_id) {
                return Err(StoreError::TransitionConflict(format!(
                    "node `{}` is no longer a member of node group `{gid}`",
                    run.node_id.as_str()
                )));
            }
            if !group.provided_harnesses.is_empty()
                && !group
                    .provided_harnesses
                    .iter()
                    .any(|h| h == &run.harness_id)
            {
                return Err(StoreError::TransitionConflict(format!(
                    "node group `{gid}` no longer allows harness `{}`",
                    run.harness_id
                )));
            }
        }
        Ok(())
    }

    /// Revalidate inside an active write transaction that `harness_id` still exists and is
    /// workflow-executable (`HarnessKind::Pi`), preventing concurrent DELETE or non-Pi downgrade
    /// from leaving dangling Run/Attempt bindings.
    pub(crate) fn verify_workflow_harness_exists(&self, harness_id: &str) -> StoreResult<()> {
        let clean = harness_id.trim();
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT profile_json FROM harness_profiles WHERE id = ?1",
                params![clean],
                |row| row.get(0),
            )
            .optional()?;
        match raw {
            Some(r) => {
                let profile: HarnessProfile = serde_json::from_str(&r)?;
                if profile.kind != HarnessKind::Pi {
                    return Err(StoreError::TransitionConflict(format!(
                        "harness profile `{clean}` uses kind `{:?}` which is not executable by workflow runs",
                        profile.kind
                    )));
                }
                Ok(())
            }
            None if clean == DEFAULT_HARNESS_ID => Ok(()),
            None => Err(StoreError::TransitionConflict(format!(
                "harness profile `{clean}` was deleted concurrently before run creation; retry with an existing harness"
            ))),
        }
    }

    /// Count active or admitted `kind: harness` stage attempts currently occupying execution slots
    /// on `node_id` summed across ALL Runs:
    /// - `Running`, `WaitingForHuman`, `PausedForTakeover`,
    /// - `Queued` with an active `admitted_at_ms` reservation (`mux_handle_json IS NULL`),
    /// - `NeedsIntervention` whose process exit has NOT been confirmed (`process_exited_at_ms IS NULL`)
    ///   and which either holds a live `mux_handle_json` OR an ambiguous pre-handle `admitted_at_ms`
    ///   reservation (P1: live intervention stays occupied; confirmed `Exited`/`Missing` immediately frees!).
    pub fn count_active_harness_attempts_on_node(
        &self,
        node_id: &str,
        exclude_attempt_id: Option<&str>,
    ) -> StoreResult<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM stage_attempts
             WHERE node_id = ?1
               AND stage_kind = 'harness'
               AND (
                 status IN ('running', 'paused_for_takeover')
                 OR (status = 'waiting_for_human' AND mux_handle_json IS NOT NULL)
                 OR (status = 'queued' AND admitted_at_ms IS NOT NULL AND mux_handle_json IS NULL)
                 OR (
                   status = 'needs_intervention'
                   AND process_exited_at_ms IS NULL
                   AND (mux_handle_json IS NOT NULL OR admitted_at_ms IS NOT NULL)
                 )
               )
               AND (?2 IS NULL OR id != ?2)",
            params![node_id, exclude_attempt_id],
            |r| r.get(0),
        )?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// Count distinct Changes currently occupying an active Plan concurrency slot in `plan_id` (RFC-006 §5.1).
    /// Counts strictly Changes that have an **admitted, active, or un-exited intervention harness attempt**
    /// (matching `count_active_harness_attempts_on_node` identically so ambiguous spawn reservations &
    /// still-live `NeedsIntervention` harnesses occupy Plan capacity too, while parked restack attempts
    /// never self-block and confirmed-exited harnesses immediately free capacity!), plus Changes in
    /// `WaitingForExternal` when `count_external_waits` is true.
    pub fn count_active_changes_in_plan(
        &self,
        plan_id: &str,
        count_external_waits: bool,
        exclude_change_id: Option<&str>,
    ) -> StoreResult<usize> {
        let count: i64 = if count_external_waits {
            self.conn.query_row(
                "SELECT COUNT(DISTINCT c.id) FROM changes c
                 WHERE c.plan_id = ?1
                   AND (?2 IS NULL OR c.id != ?2)
                   AND (
                     c.status = 'waiting_for_external'
                     OR EXISTS (
                       SELECT 1 FROM stage_attempts a
                       WHERE a.change_id = c.id
                         AND a.stage_kind = 'harness'
                         AND (
                           a.status IN ('running', 'paused_for_takeover')
                           OR (a.status = 'waiting_for_human' AND a.mux_handle_json IS NOT NULL)
                           OR (a.status = 'queued' AND a.admitted_at_ms IS NOT NULL AND a.mux_handle_json IS NULL)
                           OR (
                             a.status = 'needs_intervention'
                             AND a.process_exited_at_ms IS NULL
                             AND (a.mux_handle_json IS NOT NULL OR a.admitted_at_ms IS NOT NULL)
                           )
                         )
                     )
                   )",
                params![plan_id, exclude_change_id],
                |r| r.get(0),
            )?
        } else {
            self.conn.query_row(
                "SELECT COUNT(DISTINCT c.id) FROM changes c
                 WHERE c.plan_id = ?1
                   AND (?2 IS NULL OR c.id != ?2)
                   AND EXISTS (
                     SELECT 1 FROM stage_attempts a
                     WHERE a.change_id = c.id
                       AND a.stage_kind = 'harness'
                       AND (
                         a.status IN ('running', 'paused_for_takeover')
                         OR (a.status = 'waiting_for_human' AND a.mux_handle_json IS NOT NULL)
                         OR (a.status = 'queued' AND a.admitted_at_ms IS NOT NULL AND a.mux_handle_json IS NULL)
                         OR (
                           a.status = 'needs_intervention'
                           AND a.process_exited_at_ms IS NULL
                           AND (a.mux_handle_json IS NOT NULL OR a.admitted_at_ms IS NOT NULL)
                         )
                       )
                   )",
                params![plan_id, exclude_change_id],
                |r| r.get(0),
            )?
        };
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// List strictly eligible parked `Queued` harness attempts in deterministic FIFO + insertion
    /// order (`started_at_ms ASC, rowid ASC`, preserving Plan YAML declaration order for ties — P0 #2 & P1 #7).
    /// Excludes terminal/intervention/takeover Runs, already-admitted attempts, inactive Plans, and
    /// takeover/terminal Changes.
    pub fn list_eligible_queued_harness_attempts_fifo(&self) -> StoreResult<Vec<StageAttempt>> {
        let mut stmt = self.conn.prepare(
            "SELECT a.id
             FROM stage_attempts a
             INNER JOIN runs r ON r.id = a.run_id
             LEFT JOIN changes c ON c.id = a.change_id
             LEFT JOIN plans p ON p.id = c.plan_id
             WHERE a.stage_kind = 'harness'
               AND a.status = 'queued'
               AND a.mux_handle_json IS NULL
               AND a.admitted_at_ms IS NULL
               AND a.consumed_at_ms IS NULL
               AND COALESCE(a.transition_reason, '') != 'manual_m0_launch'
               AND r.status NOT IN ('completed', 'failed', 'cancelled', 'paused_for_takeover')
               AND (a.change_id IS NOT NULL OR r.status != 'needs_intervention')
               AND (a.change_id IS NULL OR (
                 c.status NOT IN ('merged', 'superseded', 'cancelled', 'paused_for_takeover', 'needs_intervention')
                 AND p.status = 'active'
               ))
             ORDER BY a.started_at_ms ASC, a.rowid ASC",
        )?;
        let ids: Vec<String> = stmt
            .query_map([], |r| r.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let by_id: std::collections::BTreeMap<String, StageAttempt> = self
            .list_stage_attempts(None)?
            .into_iter()
            .map(|a| (a.id.clone(), a))
            .collect();
        Ok(ids
            .into_iter()
            .filter_map(|id| by_id.get(&id).cloned())
            .collect())
    }

    /// Persist a durable spawn-in-progress marker immediately BEFORE calling `mux.spawn_block`,
    /// atomically rechecking Run/Change/attempt takeover & lifecycle eligibility inside ONE
    /// `BEGIN IMMEDIATE` transaction (P0 #1, P1 #1 & P1 #3):
    /// - If the reservation was lost or lifecycle became terminal/intervention -> `ReservationLost` (no mutation!).
    /// - If the Run or any attempt/Change of the Run entered `PausedForTakeover` during async
    ///   preparation -> releases the still-pre-spawn `admitted_at_ms = NULL` and returns `DeferredForTakeover`!
    /// - Otherwise sets `spawn_started_at_ms = now_ms` and returns `Marked`!
    pub fn mark_harness_spawn_started_atomic(
        &self,
        run_id: &str,
        attempt_id: &str,
        now_ms: i64,
    ) -> StoreResult<SpawnStartOutcome> {
        self.with_write_tx(|tx| {
            struct SpawnRow {
                status: String,
                admitted_at_ms: Option<i64>,
                mux_handle_json: Option<String>,
                change_id: Option<String>,
            }
            let row: Option<SpawnRow> = tx
                .query_row(
                    "SELECT status, admitted_at_ms, mux_handle_json, change_id
                     FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
                    params![attempt_id, run_id],
                    |r| {
                        Ok(SpawnRow {
                            status: r.get(0)?,
                            admitted_at_ms: r.get(1)?,
                            mux_handle_json: r.get(2)?,
                            change_id: r.get(3)?,
                        })
                    },
                )
                .optional()?;
            let Some(SpawnRow {
                status: att_status,
                admitted_at_ms: admitted,
                mux_handle_json: mux_json,
                change_id,
            }) = row else {
                return Ok(SpawnStartOutcome::ReservationLost);
            };
            if att_status != "queued" || admitted.is_none() || mux_json.is_some() {
                return Ok(SpawnStartOutcome::ReservationLost);
            }

            let run_status: Option<String> = tx
                .query_row(
                    "SELECT status FROM runs WHERE id = ?1",
                    params![run_id],
                    |r| r.get(0),
                )
                .optional()?;
            let att_paused: i64 = tx.query_row(
                "SELECT COUNT(*) FROM stage_attempts WHERE run_id = ?1 AND status = 'paused_for_takeover'",
                params![run_id],
                |r| r.get(0),
            )?;
            let ch_paused: i64 = tx.query_row(
                "SELECT COUNT(*) FROM changes WHERE run_id = ?1 AND status = 'paused_for_takeover'",
                params![run_id],
                |r| r.get(0),
            )?;
            if run_status.as_deref() == Some("paused_for_takeover")
                || att_paused > 0
                || ch_paused > 0
            {
                // Still demonstrably pre-spawn (`spawn_started_at_ms IS NULL`) — release `admitted_at_ms` safely!
                tx.execute(
                    "UPDATE stage_attempts
                     SET admitted_at_ms = NULL
                     WHERE id = ?1 AND status = 'queued' AND spawn_started_at_ms IS NULL AND mux_handle_json IS NULL",
                    params![attempt_id],
                )?;
                return Ok(SpawnStartOutcome::DeferredForTakeover);
            }

            if matches!(
                run_status.as_deref(),
                None | Some("completed" | "failed" | "cancelled")
            ) || (run_status.as_deref() == Some("needs_intervention") && change_id.is_none())
            {
                // P1 #1: Release demonstrably pre-spawn reservation so ineligible Runs never leak capacity!
                tx.execute(
                    "UPDATE stage_attempts
                     SET admitted_at_ms = NULL
                     WHERE id = ?1 AND status = 'queued' AND spawn_started_at_ms IS NULL AND mux_handle_json IS NULL",
                    params![attempt_id],
                )?;
                return Ok(SpawnStartOutcome::ReservationLost);
            }

            if let Some(ref cid) = change_id {
                let ch_and_plan: Option<(String, String)> = tx
                    .query_row(
                        "SELECT c.status, p.status
                         FROM changes c
                         JOIN plans p ON p.id = c.plan_id
                         WHERE c.id = ?1 AND c.run_id = ?2",
                        params![cid, run_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                let ineligible = match ch_and_plan {
                    None => true,
                    Some((c_status, p_status)) => {
                        p_status != "active"
                            || matches!(
                                c_status.as_str(),
                                "merged" | "superseded" | "cancelled" | "needs_intervention"
                            )
                    }
                };
                if ineligible {
                    tx.execute(
                        "UPDATE stage_attempts
                         SET admitted_at_ms = NULL
                         WHERE id = ?1 AND status = 'queued' AND spawn_started_at_ms IS NULL AND mux_handle_json IS NULL",
                        params![attempt_id],
                    )?;
                    return Ok(SpawnStartOutcome::ReservationLost);
                }
            }

            let updated = tx.execute(
                "UPDATE stage_attempts
                 SET spawn_started_at_ms = ?1
                 WHERE id = ?2 AND run_id = ?3
                   AND status = 'queued' AND admitted_at_ms IS NOT NULL AND mux_handle_json IS NULL",
                params![now_ms, attempt_id, run_id],
            )?;
            if updated == 1 {
                Ok(SpawnStartOutcome::Marked)
            } else {
                Ok(SpawnStartOutcome::ReservationLost)
            }
        })
    }

    /// Release an un-spawned admission reservation (`admitted_at_ms = NULL, spawn_started_at_ms = NULL`)
    /// on pre-spawn error (P0 #1).
    pub fn release_harness_admission_atomic(&self, attempt_id: &str) -> StoreResult<bool> {
        let updated = self.conn.execute(
            "UPDATE stage_attempts
             SET admitted_at_ms = NULL, spawn_started_at_ms = NULL
             WHERE id = ?1 AND status = 'queued' AND mux_handle_json IS NULL AND admitted_at_ms IS NOT NULL",
            params![attempt_id],
        )?;
        Ok(updated > 0)
    }

    /// Startup crash recovery (P0 #1):
    /// 1. Ambiguous crash DURING/AFTER `mux.spawn_block` before `finalize_stage_launch`
    ///    (`admitted_at_ms IS NOT NULL AND spawn_started_at_ms IS NOT NULL AND mux_handle_json IS NULL`):
    ///    fail closed by quarantining Attempt, Run, AND Change as `NeedsIntervention` while
    ///    RETAINING `admitted_at_ms` so its Node slot remains occupied and NO duplicate session can spawn!
    /// 2. Demonstrably pre-spawn crash (`status = 'queued'`, `admitted_at_ms IS NOT NULL`,
    ///    `spawn_started_at_ms IS NULL`, `mux_handle_json IS NULL`): safely reclaim
    ///    `admitted_at_ms = NULL` across all Runs (including Runs that entered `NeedsIntervention`
    ///    or terminal status during async pre-spawn preparation, preserving Run status) and return
    ///    the reclaimed count!
    pub fn clear_stale_harness_admissions(&self) -> StoreResult<usize> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let ni_att = encode_enum(&StageAttemptStatus::NeedsIntervention)?;
        let ni_run = encode_enum(&RunStatus::NeedsIntervention)?;
        let ni_ch = encode_enum(&ChangeStatus::NeedsIntervention)?;
        self.with_write_tx(|tx| {
            // Step 1: Quarantine ambiguous spawn-in-progress rows WITHOUT clearing `admitted_at_ms`!
            let mut stmt = tx.prepare(
                "SELECT id, run_id, change_id
                 FROM stage_attempts
                 WHERE status = 'queued'
                   AND mux_handle_json IS NULL
                   AND admitted_at_ms IS NOT NULL
                   AND spawn_started_at_ms IS NOT NULL",
            )?;
            let ambiguous: Vec<(String, String, Option<String>)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            drop(stmt);
            for (att_id, run_id, ch_id) in ambiguous {
                tx.execute(
                    "UPDATE stage_attempts
                     SET status = ?1, ended_at_ms = COALESCE(ended_at_ms, ?2)
                     WHERE id = ?3",
                    params![ni_att, now_ms, att_id],
                )?;
                // P1 #2: Preserve sibling `paused_for_takeover` and terminal Run states while
                // recording durable `NeedsIntervention` on the owning Change!
                if let Some(cid) = ch_id {
                    tx.execute(
                        "UPDATE changes SET status = ?1, updated_at_ms = ?2
                         WHERE id = ?3 AND run_id = ?4
                           AND status NOT IN ('merged', 'superseded', 'cancelled', 'paused_for_takeover')",
                        params![ni_ch, now_ms, cid, run_id],
                    )?;
                    let all_chs = self.list_changes(Some(&run_id), None)?;
                    let agg = aggregate_run_status_from_changes(&all_chs);
                    let agg_s = encode_enum(&agg)?;
                    tx.execute(
                        "UPDATE runs SET status = ?1, updated_at_ms = ?2
                         WHERE id = ?3
                           AND status NOT IN ('paused_for_takeover', 'completed', 'failed', 'cancelled')",
                        params![agg_s, now_ms, run_id],
                    )?;
                } else {
                    tx.execute(
                        "UPDATE runs SET status = ?1, updated_at_ms = ?2
                         WHERE id = ?3
                           AND status NOT IN ('paused_for_takeover', 'completed', 'failed', 'cancelled')",
                        params![ni_run, now_ms, run_id],
                    )?;
                }
            }

            // Step 2: Reclaim ALL demonstrably pre-spawn (`spawn_started_at_ms IS NULL`)
            // reservations on still-`Queued` handle-less attempts (including Runs that entered
            // `NeedsIntervention` or terminal status during async pre-spawn preparation, since
            // Step 1 already quarantined every `spawn_started_at_ms IS NOT NULL` row!).
            let cleared = tx.execute(
                "UPDATE stage_attempts
                 SET admitted_at_ms = NULL
                 WHERE status = 'queued'
                   AND mux_handle_json IS NULL
                   AND admitted_at_ms IS NOT NULL
                   AND spawn_started_at_ms IS NULL",
                [],
            )?;
            Ok(cleared)
        })
    }

    /// Atomically verify Run/Plan/Change lifecycle eligibility, strict `PausedForTakeover` veto,
    /// per-Node cap + Node FIFO precedence, and per-Plan Change cap + same-Plan FIFO precedence,
    /// then reserve the slot (`admitted_at_ms = now_ms`, keeping `status = 'queued'` AND
    /// `changes.status` untouched until `finalize_stage_launch` commits `mux_handle`) inside ONE
    /// `BEGIN IMMEDIATE` transaction (RFC-006 §5.1, P0 #1, P0 #2 & P1 #3)!
    #[allow(clippy::too_many_arguments)]
    pub fn try_admit_harness_attempt_atomic(
        &self,
        run_id: &str,
        attempt_id: &str,
        node_id: &str,
        node_cap: Option<u32>,
        plan_id: Option<&str>,
        change_id: Option<&str>,
        plan_cap: Option<u32>,
        count_external_waits: bool,
        blocked_plan_ids: &[String],
        now_ms: i64,
    ) -> StoreResult<HarnessAdmissionOutcome> {
        self.with_write_tx(|tx| {
            // 1. Strict Run lifecycle eligibility + Human Takeover Lease veto precedence!
            let run_status: Option<String> = tx
                .query_row(
                    "SELECT status FROM runs WHERE id = ?1",
                    params![run_id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(rs) = run_status else {
                return Ok(HarnessAdmissionOutcome::AlreadyNotQueued);
            };
            if rs == "paused_for_takeover" {
                return Ok(HarnessAdmissionOutcome::DeferredForTakeover);
            }
            if matches!(rs.as_str(), "completed" | "failed" | "cancelled")
                || (rs == "needs_intervention" && change_id.is_none())
            {
                return Ok(HarnessAdmissionOutcome::AlreadyNotQueued);
            }

            let att_paused: i64 = tx.query_row(
                "SELECT COUNT(*) FROM stage_attempts WHERE run_id = ?1 AND status = 'paused_for_takeover'",
                params![run_id],
                |r| r.get(0),
            )?;
            let change_paused: i64 = if let Some(cid) = change_id {
                tx.query_row(
                    "SELECT COUNT(*) FROM changes WHERE id = ?1 AND status = 'paused_for_takeover'",
                    params![cid],
                    |r| r.get(0),
                )?
            } else {
                0
            };
            if att_paused > 0 || change_paused > 0 {
                return Ok(HarnessAdmissionOutcome::DeferredForTakeover);
            }

            // 2. Verify Plan is active & Change is eligible if Change-scoped!
            if let Some(pid) = plan_id {
                let p_status: Option<String> = tx
                    .query_row(
                        "SELECT status FROM plans WHERE id = ?1",
                        params![pid],
                        |r| r.get(0),
                    )
                    .optional()?;
                if p_status.as_deref() != Some("active") {
                    return Ok(HarnessAdmissionOutcome::AlreadyNotQueued);
                }
            }
            if let Some(cid) = change_id {
                let c_status: Option<String> = tx
                    .query_row(
                        "SELECT status FROM changes WHERE id = ?1",
                        params![cid],
                        |r| r.get(0),
                    )
                    .optional()?;
                if matches!(
                    c_status.as_deref(),
                    None | Some("merged" | "superseded" | "cancelled" | "needs_intervention")
                ) {
                    return Ok(HarnessAdmissionOutcome::AlreadyNotQueued);
                }
            }

            // 3. Verify target attempt is still un-admitted `Queued` with no `mux_handle`!
            struct AttemptAdmissionRow {
                status: String,
                admitted_at_ms: Option<i64>,
                mux_handle_json: Option<String>,
                started_at_ms: i64,
                rowid: i64,
            }
            let att_row: Option<AttemptAdmissionRow> = tx
                .query_row(
                    "SELECT status, admitted_at_ms, mux_handle_json, started_at_ms, rowid
                     FROM stage_attempts WHERE id = ?1",
                    params![attempt_id],
                    |r| {
                        Ok(AttemptAdmissionRow {
                            status: r.get(0)?,
                            admitted_at_ms: r.get(1)?,
                            mux_handle_json: r.get(2)?,
                            started_at_ms: r.get(3)?,
                            rowid: r.get(4)?,
                        })
                    },
                )
                .optional()?;
            let Some(AttemptAdmissionRow {
                status: cur_status,
                admitted_at_ms: cur_admitted,
                mux_handle_json: cur_mux,
                started_at_ms: cur_started,
                rowid: cur_rowid,
            }) = att_row
            else {
                return Ok(HarnessAdmissionOutcome::AlreadyNotQueued);
            };
            if cur_status != "queued" || cur_admitted.is_some() || cur_mux.is_some() {
                return Ok(HarnessAdmissionOutcome::AlreadyNotQueued);
            }

            // 4. Enforce per-Node cap summed across ALL active/admitted Runs on `node_id`, PLUS
            //    strict Node FIFO precedence across ALL incoming requests (including manual M0
            //    launches!) against older eligible automatic work (P1 #2 & P1 #3)!
            if let Some(cap) = node_cap {
                let active_node =
                    self.count_active_harness_attempts_on_node(node_id, Some(attempt_id))?;
                if active_node >= cap as usize {
                    return Ok(HarnessAdmissionOutcome::ParkedNodeCap {
                        active: active_node,
                        cap: cap as usize,
                    });
                }
                let remaining_slots = (cap as usize).saturating_sub(active_node);
                let mut older_stmt = tx.prepare(
                    "SELECT c.plan_id
                     FROM stage_attempts a
                     JOIN runs r ON r.id = a.run_id
                     LEFT JOIN changes c ON c.id = a.change_id
                     LEFT JOIN plans p ON p.id = c.plan_id
                     WHERE COALESCE(a.node_id, 'local') = ?1
                       AND a.id != ?2
                       AND a.status = 'queued'
                       AND a.stage_kind = 'harness'
                       AND a.admitted_at_ms IS NULL
                       AND a.mux_handle_json IS NULL
                       AND COALESCE(a.transition_reason, '') != 'manual_m0_launch'
                       AND (
                         r.status IN ('queued', 'running', 'waiting_for_external', 'waiting_for_human')
                         OR (r.status = 'needs_intervention' AND a.change_id IS NOT NULL)
                       )
                       AND (
                         a.change_id IS NULL
                         OR (
                           p.status = 'active'
                           AND c.status IN ('queued', 'running', 'waiting_for_external', 'waiting_for_human')
                         )
                       )
                       AND (a.started_at_ms < ?3 OR (a.started_at_ms = ?3 AND a.rowid < ?4))",
                )?;
                let older_eligible = older_stmt
                    .query_map(
                        params![node_id, attempt_id, cur_started, cur_rowid],
                        |r| r.get::<_, Option<String>>(0),
                    )?
                    .filter_map(|r| r.ok())
                    .filter(|pid_opt| {
                        pid_opt
                            .as_ref()
                            .map(|pid| !blocked_plan_ids.iter().any(|b| b == pid))
                            .unwrap_or(true)
                    })
                    .count();
                if older_eligible >= remaining_slots {
                    return Ok(HarnessAdmissionOutcome::ParkedNodeCap {
                        active: active_node,
                        cap: cap as usize,
                    });
                }
            }

            // 5. Enforce per-Plan Change cap AND strict same-Plan FIFO precedence (P1 #3):
            //    newly scheduled Changes NEVER jump ahead of older parked attempts in the same Plan!
            if let (Some(pid), Some(cap)) = (plan_id, plan_cap) {
                let active_plan = self.count_active_changes_in_plan(
                    pid,
                    count_external_waits,
                    change_id,
                )?;
                if active_plan >= cap as usize {
                    return Ok(HarnessAdmissionOutcome::ParkedPlanCap {
                        active: active_plan,
                        cap: cap as usize,
                    });
                }
                let remaining_plan_slots = (cap as usize).saturating_sub(active_plan);
                let older_in_plan: i64 = tx.query_row(
                    "SELECT COUNT(DISTINCT a.change_id)
                     FROM stage_attempts a
                     JOIN changes c ON c.id = a.change_id
                     WHERE c.plan_id = ?1
                       AND (?2 IS NULL OR a.change_id != ?2)
                       AND a.status = 'queued'
                       AND a.stage_kind = 'harness'
                       AND a.admitted_at_ms IS NULL
                       AND a.mux_handle_json IS NULL
                       AND c.status IN ('queued', 'running', 'waiting_for_external', 'waiting_for_human')
                       AND (a.started_at_ms < ?3 OR (a.started_at_ms = ?3 AND a.rowid < ?4))",
                    params![pid, change_id, cur_started, cur_rowid],
                    |r| r.get(0),
                )?;
                if usize::try_from(older_in_plan).unwrap_or(0) >= remaining_plan_slots {
                    return Ok(HarnessAdmissionOutcome::ParkedPlanCap {
                        active: active_plan,
                        cap: cap as usize,
                    });
                }
            }

            // 6. Atomically reserve the execution slot (`admitted_at_ms = now_ms`); `finalize_stage_launch`
            //    transitions `status` -> `running` ONLY once `mux_handle` is genuinely spawned!
            let reserved = tx.execute(
                "UPDATE stage_attempts
                 SET admitted_at_ms = ?1
                 WHERE id = ?2 AND status = 'queued' AND admitted_at_ms IS NULL AND mux_handle_json IS NULL",
                params![now_ms, attempt_id],
            )?;
            if reserved == 0 {
                return Ok(HarnessAdmissionOutcome::AlreadyNotQueued);
            }
            Ok(HarnessAdmissionOutcome::Admitted)
        })
    }

    /// Atomically quarantine BOTH the Run AND its Change (when Change-scoped) as
    /// Atomically quarantine Attempt, Run, AND Change (when Change-scoped) as `NeedsIntervention`
    /// on an ambiguous `spawn_block` or post-spawn `finalize_stage_launch` failure WITHOUT
    /// releasing `admitted_at_ms` so neither reconciliation nor startup recovery can ever overwrite
    /// quarantine or double-spawn a duplicate harness session (P0 #1).
    pub fn quarantine_post_spawn_failure_atomic(
        &self,
        run_id: &str,
        attempt_id: &str,
        change_id: Option<&str>,
        now_ms: i64,
    ) -> StoreResult<()> {
        let att_ni = encode_enum(&StageAttemptStatus::NeedsIntervention)?;
        let run_ni = encode_enum(&RunStatus::NeedsIntervention)?;
        let ch_ni = encode_enum(&ChangeStatus::NeedsIntervention)?;
        self.with_write_tx(|tx| {
            // Durable closure guard: a Run closed while `spawn_block` was in flight keeps its
            // aborted attempt truthfully instead of being overwritten with `NeedsIntervention`.
            let run_closed = run_is_durably_closed(tx, run_id)?;
            let reason = "Post-spawn DB finalization failed after starting harness; quarantined until operator confirms pane state.";
            tx.execute(
                "UPDATE stage_attempts
                 SET status = ?1,
                     intervention_reason = COALESCE(intervention_reason, ?6),
                     ended_at_ms = COALESCE(ended_at_ms, ?2)
                 WHERE id = ?3 AND run_id = ?4
                   AND NOT ?5",
                params![att_ni, now_ms, attempt_id, run_id, run_closed, reason],
            )?;
            // P1 #2: Preserve sibling `paused_for_takeover` and terminal Run states while marking
            // the owning Change `NeedsIntervention` so post-handback aggregation exposes it!
            if let Some(cid) = change_id {
                tx.execute(
                    "UPDATE changes SET status = ?1, updated_at_ms = ?2
                     WHERE id = ?3 AND run_id = ?4
                       AND status NOT IN ('merged', 'superseded', 'cancelled', 'paused_for_takeover')",
                    params![ch_ni, now_ms, cid, run_id],
                )?;
                let all_chs = self.list_changes(Some(run_id), None)?;
                let agg = aggregate_run_status_from_changes(&all_chs);
                let agg_s = encode_enum(&agg)?;
                tx.execute(
                    "UPDATE runs
                     SET status = ?1,
                         intervention_reason = CASE WHEN ?1 = 'needs_intervention' THEN COALESCE(intervention_reason, ?4) ELSE NULL END,
                         updated_at_ms = ?2
                     WHERE id = ?3
                       AND status NOT IN ('paused_for_takeover', 'completed', 'failed', 'cancelled')",
                    params![agg_s, now_ms, run_id, reason],
                )?;
            } else {
                tx.execute(
                    "UPDATE runs
                     SET status = ?1,
                         intervention_reason = COALESCE(intervention_reason, ?4),
                         updated_at_ms = ?2
                     WHERE id = ?3
                       AND status NOT IN ('paused_for_takeover', 'completed', 'failed', 'cancelled')",
                    params![run_ni, now_ms, run_id, reason],
                )?;
            }
            Ok(())
        })
    }

    /// Record confirmed mux process exit/missing (`process_exited_at_ms = exited_at_ms`),
    /// transitioning Attempt + owning Change (when Change-scoped) to `NeedsIntervention`,
    /// preserving `PausedForTakeover` and terminal Run states via Change-aggregate precedence,
    /// AND immediately releasing Node/Plan capacity (P1 #2).
    pub fn mark_attempt_process_exited_atomic(
        &self,
        run_id: &str,
        attempt_id: &str,
        exited_at_ms: i64,
    ) -> StoreResult<()> {
        let att_ni = encode_enum(&StageAttemptStatus::NeedsIntervention)?;
        let run_ni = encode_enum(&RunStatus::NeedsIntervention)?;
        let ch_ni = encode_enum(&ChangeStatus::NeedsIntervention)?;
        self.with_write_tx(|tx| {
            // Durable closure guard: a closed (aborted/archived) Run records the process-exit
            // evidence only — the lifecycle projection (attempt/Change/Run status) is preserved.
            if run_is_durably_closed(tx, run_id)? {
                tx.execute(
                    "UPDATE stage_attempts SET process_exited_at_ms = ?1
                     WHERE id = ?2 AND run_id = ?3",
                    params![exited_at_ms, attempt_id, run_id],
                )?;
                return Ok(());
            }
            // Item #12 (defense-in-depth): Never let a stale, already-ended, or superseded
            // attempt's pane exit overwrite Change/Run lifecycle status! If this attempt ALREADY
            // has a verdict, ended_at_ms, terminal/needs_intervention status, OR a newer
            // non-controller attempt exists in the same `(run_id, change_id)` scope, record ONLY
            // `process_exited_at_ms` and return cleanly!
            type AttemptExitMeta = (
                String,
                String,
                Option<String>,
                Option<i64>,
                Option<String>,
                i64,
            );
            let att_meta: Option<AttemptExitMeta> = tx
                .query_row(
                    "SELECT stage_id, status, verdict, ended_at_ms, change_id, started_at_ms
                     FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
                    params![attempt_id, run_id],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                        ))
                    },
                )
                .optional()?;
            let Some((
                att_stage_id,
                att_status_s,
                att_verdict,
                att_ended_at,
                change_id,
                att_started_at,
            )) = att_meta
            else {
                return Ok(());
            };
            let superseded_by_successor: bool = match change_id.as_deref() {
                Some(cid) => tx.query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM stage_attempts
                        WHERE run_id = ?1 AND change_id = ?2
                          AND id != ?3
                          AND stage_id != 'factory-controller-recover'
                          AND (
                              parent_attempt_id = ?3
                              OR (stage_id = ?5 AND (started_at_ms > ?4 OR (started_at_ms = ?4 AND rowid > (SELECT rowid FROM stage_attempts WHERE id = ?3))))
                          )
                    )",
                    params![run_id, cid, attempt_id, att_started_at, att_stage_id],
                    |r| r.get::<_, i64>(0),
                )? != 0,
                None => tx.query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM stage_attempts
                        WHERE run_id = ?1 AND change_id IS NULL
                          AND id != ?2
                          AND stage_id != 'factory-controller-recover'
                          AND (
                              parent_attempt_id = ?2
                              OR (stage_id = ?4 AND (started_at_ms > ?3 OR (started_at_ms = ?3 AND rowid > (SELECT rowid FROM stage_attempts WHERE id = ?2))))
                          )
                    )",
                    params![run_id, attempt_id, att_started_at, att_stage_id],
                    |r| r.get::<_, i64>(0),
                )? != 0,
            };
            if att_verdict.is_some()
                || att_ended_at.is_some()
                || matches!(
                    att_status_s.as_str(),
                    "succeeded" | "failed" | "aborted" | "needs_intervention"
                )
                || superseded_by_successor
            {
                // Batch A+B P1 #2: If a superseded attempt is STILL recorded as `running` or
                // `waiting_for_human`, retire that superseded attempt as `aborted` right here so
                // its confirmed-dead pane immediately releases its node/Plan capacity slot without
                // ever touching Change/Run status!
                if superseded_by_successor
                    && matches!(att_status_s.as_str(), "running" | "waiting_for_human")
                {
                    tx.execute(
                        "UPDATE stage_attempts
                         SET status = 'aborted',
                             ended_at_ms = COALESCE(ended_at_ms, ?1),
                             process_exited_at_ms = ?1
                         WHERE id = ?2 AND run_id = ?3",
                        params![exited_at_ms, attempt_id, run_id],
                    )?;
                } else {
                    tx.execute(
                        "UPDATE stage_attempts SET process_exited_at_ms = ?1
                         WHERE id = ?2 AND run_id = ?3",
                        params![exited_at_ms, attempt_id, run_id],
                    )?;
                }
                return Ok(());
            }
            let exit_reason = format!(
                "Stage harness process for attempt `{attempt_id}` exited unexpectedly before calling `factory_complete_stage`."
            );
            tx.execute(
                "UPDATE stage_attempts
                 SET status = ?1,
                     intervention_reason = COALESCE(intervention_reason, ?5),
                     ended_at_ms = COALESCE(ended_at_ms, ?2),
                     process_exited_at_ms = ?2
                 WHERE id = ?3 AND run_id = ?4",
                params![att_ni, exited_at_ms, attempt_id, run_id, exit_reason],
            )?;
            if let Some(ref cid) = change_id {
                tx.execute(
                    "UPDATE changes
                     SET status = ?1, updated_at_ms = ?2
                     WHERE id = ?3 AND run_id = ?4
                       AND status NOT IN ('merged', 'superseded', 'cancelled', 'paused_for_takeover')",
                    params![ch_ni, exited_at_ms, cid, run_id],
                )?;
                let all_chs = self.list_changes(Some(run_id), None)?;
                let agg = aggregate_run_status_from_changes(&all_chs);
                let agg_s = encode_enum(&agg)?;
                tx.execute(
                    "UPDATE runs
                     SET status = ?1,
                         intervention_reason = CASE WHEN ?1 = 'needs_intervention' THEN COALESCE(intervention_reason, ?4) ELSE NULL END,
                         updated_at_ms = ?2
                     WHERE id = ?3
                       AND status NOT IN ('paused_for_takeover', 'completed', 'failed', 'cancelled')",
                    params![agg_s, exited_at_ms, run_id, exit_reason],
                )?;
            } else {
                tx.execute(
                    "UPDATE runs
                     SET status = ?1,
                         intervention_reason = COALESCE(intervention_reason, ?4),
                         updated_at_ms = ?2
                     WHERE id = ?3
                       AND status NOT IN ('paused_for_takeover', 'completed', 'failed', 'cancelled')",
                    params![run_ni, exited_at_ms, run_id, exit_reason],
                )?;
            }
            Ok(())
        })
    }

    /// True if Rex has already confirmed this attempt's mux block exited or is missing.
    pub fn is_attempt_process_exited(&self, attempt_id: &str) -> StoreResult<bool> {
        let exited: Option<Option<i64>> = self
            .conn
            .query_row(
                "SELECT process_exited_at_ms FROM stage_attempts WHERE id = ?1",
                params![attempt_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(exited.flatten().is_some())
    }

    /// True if this attempt's completion has already been consumed by `FactoryEngine` (PR 1).
    pub fn is_attempt_consumed(&self, attempt_id: &str) -> StoreResult<bool> {
        let consumed: Option<Option<i64>> = self
            .conn
            .query_row(
                "SELECT consumed_at_ms FROM stage_attempts WHERE id = ?1",
                params![attempt_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(consumed.flatten().is_some())
    }

    /// List terminal, already-consumed stage attempts whose Rex mux block has not yet been
    /// confirmed exited/cleaned up (PR 1 / feedback `fb-eb83bad6`).
    pub fn list_consumed_completed_attempts_with_live_mux(&self) -> StoreResult<Vec<StageAttempt>> {
        let mut stmt = self.conn.prepare(
            "SELECT id
             FROM stage_attempts
             WHERE status IN ('succeeded', 'failed', 'aborted')
               AND consumed_at_ms IS NOT NULL
               AND mux_handle_json IS NOT NULL
               AND process_exited_at_ms IS NULL
             ORDER BY started_at_ms ASC, rowid ASC",
        )?;
        let ids: Vec<String> = stmt
            .query_map([], |r| r.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let id_set: std::collections::BTreeSet<&str> = ids.iter().map(String::as_str).collect();
        Ok(self
            .list_stage_attempts(None)?
            .into_iter()
            .filter(|a| id_set.contains(a.id.as_str()))
            .collect())
    }

    /// True if this attempt's pane has already completed scrollback archival + block closure.
    pub fn is_attempt_pane_cleaned(&self, attempt_id: &str) -> StoreResult<bool> {
        let cleaned: Option<Option<i64>> = self
            .conn
            .query_row(
                "SELECT pane_cleaned_at_ms FROM stage_attempts WHERE id = ?1",
                params![attempt_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(cleaned.flatten().is_some())
    }

    /// Record BOTH `process_exited_at_ms` and `pane_cleaned_at_ms` once scrollback archival and
    /// Rex block closure (or confirmed `Missing`) have succeeded (idempotent).
    pub fn mark_attempt_pane_cleaned(
        &self,
        attempt_id: &str,
        cleaned_at_ms: i64,
    ) -> StoreResult<()> {
        self.conn.execute(
            "UPDATE stage_attempts
             SET process_exited_at_ms = COALESCE(process_exited_at_ms, ?1),
                 pane_cleaned_at_ms = COALESCE(pane_cleaned_at_ms, ?1)
             WHERE id = ?2",
            params![cleaned_at_ms, attempt_id],
        )?;
        Ok(())
    }

    /// True if this terminal Run's enclosing Rex/multiplexer session has already been torn down.
    pub fn is_run_mux_session_closed(&self, run_id: &str) -> StoreResult<bool> {
        let closed: Option<Option<i64>> = self
            .conn
            .query_row(
                "SELECT mux_session_closed_at_ms FROM runs WHERE id = ?1",
                params![run_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(closed.flatten().is_some())
    }

    /// Mark a terminal Run's enclosing Rex/multiplexer session as torn down (idempotent).
    /// Returns `Ok(true)` if the row matched a terminal Run and was updated.
    pub fn mark_run_mux_session_closed(
        &self,
        run_id: &str,
        closed_at_ms: i64,
    ) -> StoreResult<bool> {
        let updated = self.conn.execute(
            "UPDATE runs
             SET mux_session_closed_at_ms = COALESCE(mux_session_closed_at_ms, ?1)
             WHERE id = ?2
               AND status IN ('completed', 'failed', 'cancelled')",
            params![closed_at_ms, run_id],
        )?;
        Ok(updated > 0)
    }

    /// List terminal Run IDs whose enclosing Rex/multiplexer session has not yet been torn down.
    pub fn list_terminal_runs_needing_mux_session_cleanup(&self) -> StoreResult<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT id
             FROM runs
             WHERE status IN ('completed', 'failed', 'cancelled')
               AND mux_session_closed_at_ms IS NULL
             ORDER BY updated_at_ms ASC, rowid ASC",
        )?;
        let ids: Vec<String> = stmt
            .query_map([], |r| r.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ids)
    }

    /// Record `process_exited_at_ms` on an attempt after its non-takeover Rex block has been
    /// terminated (freeing its node concurrency slot without altering its historical status — PR 0).
    pub fn mark_attempt_process_exited_only(
        &self,
        attempt_id: &str,
        exited_at_ms: i64,
    ) -> StoreResult<()> {
        self.conn.execute(
            "UPDATE stage_attempts
             SET process_exited_at_ms = COALESCE(process_exited_at_ms, ?1)
             WHERE id = ?2",
            params![exited_at_ms, attempt_id],
        )?;
        Ok(())
    }

    /// Atomically clean up a rejected or failed manual M0 launch across Attempt, Run, AND
    /// Requirement in ONE transaction so no active orphan Requirement remains (P2 #10).
    #[allow(clippy::too_many_arguments)]
    pub fn cleanup_manual_launch_atomic(
        &self,
        requirement_id: &str,
        run_id: &str,
        attempt_id: &str,
        attempt_status: StageAttemptStatus,
        run_status: RunStatus,
        req_status: RequirementStatus,
        now_ms: i64,
    ) -> StoreResult<()> {
        let att_s = encode_enum(&attempt_status)?;
        let run_s = encode_enum(&run_status)?;
        let req_s = encode_enum(&req_status)?;
        self.with_write_tx(|tx| {
            tx.execute(
                "UPDATE stage_attempts
                 SET status = ?1, admitted_at_ms = NULL, ended_at_ms = COALESCE(ended_at_ms, ?2)
                 WHERE id = ?3 AND run_id = ?4",
                params![att_s, now_ms, attempt_id, run_id],
            )?;
            tx.execute(
                "UPDATE runs SET status = ?1, updated_at_ms = ?2 WHERE id = ?3",
                params![run_s, now_ms, run_id],
            )?;
            tx.execute(
                "UPDATE requirements SET status = ?1 WHERE id = ?2",
                params![req_s, requirement_id],
            )?;
            Ok(())
        })
    }

    /// Read the last persisted incremental sync cursor for `(project_id, plugin_id, scope_key)`.
    pub fn get_tracker_sync_cursor(
        &self,
        project_id: &str,
        plugin_id: &str,
        scope_key: &str,
    ) -> StoreResult<Option<String>> {
        self.conn
            .query_row(
                "SELECT cursor_json FROM tracker_sync_cursors
                 WHERE project_id = ?1 AND plugin_id = ?2 AND scope_key = ?3",
                params![project_id, plugin_id, scope_key],
                |r| r.get(0),
            )
            .optional()
            .map_err(StoreError::from)
    }

    /// Upsert the incremental sync cursor for `(project_id, plugin_id, scope_key)`.
    pub fn upsert_tracker_sync_cursor(
        &self,
        project_id: &str,
        plugin_id: &str,
        scope_key: &str,
        cursor_json: &str,
        updated_at_ms: i64,
    ) -> StoreResult<()> {
        self.conn.execute(
            "INSERT INTO tracker_sync_cursors (project_id, plugin_id, scope_key, cursor_json, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(project_id, plugin_id, scope_key) DO UPDATE SET
               cursor_json = excluded.cursor_json,
               updated_at_ms = excluded.updated_at_ms",
            params![project_id, plugin_id, scope_key, cursor_json, updated_at_ms],
        )?;
        Ok(())
    }

    pub fn upsert_node_project_root(&self, mapping: &NodeProjectRoot) -> StoreResult<()> {
        if mapping.root_path.trim().is_empty() {
            return Err(StoreError::CorruptRecord(
                "node_project_roots.root_path must not be empty".into(),
            ));
        }
        self.conn.execute(
            "INSERT INTO node_project_roots (node_id, project_id, root_path)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(node_id, project_id) DO UPDATE SET root_path = excluded.root_path",
            params![
                mapping.node_id.as_str(),
                mapping.project_id,
                mapping.root_path
            ],
        )?;
        Ok(())
    }

    pub fn list_node_project_roots(&self) -> StoreResult<Vec<NodeProjectRoot>> {
        let mut stmt = self.conn.prepare(
            "SELECT node_id, project_id, root_path FROM node_project_roots ORDER BY node_id ASC, project_id ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(NodeProjectRoot {
                node_id: NodeId(row.get(0)?),
                project_id: row.get(1)?,
                root_path: row.get(2)?,
            });
        }
        Ok(out)
    }

    pub fn upsert_node_repo_override(&self, mapping: &NodeRepoOverride) -> StoreResult<()> {
        if mapping.repo_path.trim().is_empty() {
            return Err(StoreError::CorruptRecord(
                "node_repo_overrides.repo_path must not be empty".into(),
            ));
        }
        self.conn.execute(
            "INSERT INTO node_repo_overrides (node_id, repo_id, repo_path)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(node_id, repo_id) DO UPDATE SET repo_path = excluded.repo_path",
            params![mapping.node_id.as_str(), mapping.repo_id, mapping.repo_path],
        )?;
        Ok(())
    }

    pub fn list_node_repo_overrides(&self) -> StoreResult<Vec<NodeRepoOverride>> {
        let mut stmt = self.conn.prepare(
            "SELECT node_id, repo_id, repo_path FROM node_repo_overrides ORDER BY node_id ASC, repo_id ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(NodeRepoOverride {
                node_id: NodeId(row.get(0)?),
                repo_id: row.get(1)?,
                repo_path: row.get(2)?,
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

    /// Atomically insert a new persona, returning `Ok(false)` if a persona with the same id already exists.
    pub fn insert_persona_if_absent(&self, persona: &ResolvedPersona) -> StoreResult<bool> {
        let persona_json = serde_json::to_string(persona)?;
        let rows = self.conn.execute(
            "INSERT OR IGNORE INTO personas (id, name, role, persona_json)
             VALUES (?1, ?2, ?3, ?4)",
            params![persona.id, persona.name, persona.role, persona_json],
        )?;
        Ok(rows > 0)
    }

    /// Atomically update an existing persona, returning `Ok(false)` if no row matches `persona.id`.
    pub fn update_persona_if_exists(&self, persona: &ResolvedPersona) -> StoreResult<bool> {
        let persona_json = serde_json::to_string(persona)?;
        let rows = self.conn.execute(
            "UPDATE personas SET name = ?2, role = ?3, persona_json = ?4 WHERE id = ?1",
            params![persona.id, persona.name, persona.role, persona_json],
        )?;
        Ok(rows > 0)
    }

    pub fn get_persona(&self, id: &str) -> StoreResult<Option<ResolvedPersona>> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT persona_json FROM personas WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?;
        raw.map(|r| serde_json::from_str(&r).map_err(StoreError::from))
            .transpose()
    }

    /// Atomically delete a persona only if it exists, is not a required built-in persona,
    /// and is not referenced by any `stage_attempts`.
    pub fn delete_persona_if_unreferenced(&self, id: &str) -> StoreResult<PersonaDeleteOutcome> {
        if is_builtin_persona_id(id) {
            return Ok(PersonaDeleteOutcome::BuiltInProtected);
        }
        self.delete_persona_inner(id)
    }

    /// Atomically delete a persona only if it exists, is not in `protected_ids` (e.g. personas
    /// referenced by workflows loaded from the active local config directory), and is not
    /// referenced by any `stage_attempts`.
    pub fn delete_persona_with_protected_ids(
        &self,
        id: &str,
        protected_ids: &BTreeSet<String>,
    ) -> StoreResult<PersonaDeleteOutcome> {
        if protected_ids.contains(id) {
            return Ok(PersonaDeleteOutcome::BuiltInProtected);
        }
        self.delete_persona_inner(id)
    }

    fn delete_persona_inner(&self, id: &str) -> StoreResult<PersonaDeleteOutcome> {
        let tx = self.begin_tx(TransactionBehavior::Immediate)?;
        let exists: i64 = tx.query_row(
            "SELECT COUNT(*) FROM personas WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )?;
        if exists == 0 {
            tx.commit()?;
            return Ok(PersonaDeleteOutcome::NotFound);
        }
        let attempt_count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM stage_attempts WHERE persona_id = ?1",
            params![id],
            |row| row.get(0),
        )?;
        if attempt_count > 0 {
            tx.commit()?;
            return Ok(PersonaDeleteOutcome::InUse {
                attempt_count: usize::try_from(attempt_count).unwrap_or(usize::MAX),
            });
        }
        tx.execute("DELETE FROM personas WHERE id = ?1", params![id])?;
        // Prune persona-specific HarnessFallbackRules (strictly preserving `"*"` wildcard rules).
        for rule in self.list_harness_fallback_rules()? {
            if rule.persona_id == id {
                tx.execute(
                    "DELETE FROM harness_fallback_rules WHERE id = ?1",
                    params![rule.id],
                )?;
            }
        }
        tx.commit()?;
        Ok(PersonaDeleteOutcome::Deleted)
    }

    fn verify_persona_exists_for_new_attempt(
        &self,
        attempt_id: &str,
        persona_id: Option<&str>,
    ) -> StoreResult<()> {
        let Some(pid) = persona_id else {
            return Ok(());
        };
        let attempt_exists: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM stage_attempts WHERE id = ?1",
            params![attempt_id],
            |row| row.get(0),
        )?;
        if attempt_exists > 0 {
            return Ok(());
        }
        let persona_exists: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM personas WHERE id = ?1",
            params![pid],
            |row| row.get(0),
        )?;
        if persona_exists == 0 {
            return Err(StoreError::NotFound {
                entity: "persona",
                id: pid.to_string(),
            });
        }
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
        let status = encode_enum(&req.status)?;
        let priority = encode_enum(&req.priority)?;
        let work_kind = encode_enum(&req.work_kind)?;
        let labels_json = serde_json::to_string(&req.labels)?;
        let pref_params_json = serde_json::to_string(&req.preferred_workflow_params)?;
        let (source_plugin, external_id, external_key, external_url) = match &req.external_ref {
            Some(er) => (
                Some(er.source_plugin.as_str()),
                Some(er.external_id.as_str()),
                er.external_key.as_deref(),
                er.external_url.as_deref(),
            ),
            None => (None, None, None, None),
        };
        self.conn.execute(
            "INSERT INTO requirements (
                id, project_id, slug, title, description, target_repos_json, workflow_family,
                status, source_plugin, external_id, external_key, external_url,
                work_kind, priority, labels_json, preferred_workflow_id, preferred_workflow_params_json,
                preferred_harness_id, external_metadata_json, created_at_ms, ephemeral
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)
             ON CONFLICT(id) DO UPDATE SET
               project_id = excluded.project_id,
               slug = excluded.slug,
               title = excluded.title,
               description = excluded.description,
               target_repos_json = excluded.target_repos_json,
               workflow_family = excluded.workflow_family,
               status = excluded.status,
               source_plugin = excluded.source_plugin,
               external_id = excluded.external_id,
               external_key = excluded.external_key,
               external_url = excluded.external_url,
               work_kind = excluded.work_kind,
               priority = excluded.priority,
               labels_json = excluded.labels_json,
               preferred_workflow_id = excluded.preferred_workflow_id,
               preferred_workflow_params_json = excluded.preferred_workflow_params_json,
               preferred_harness_id = excluded.preferred_harness_id,
               ephemeral = excluded.ephemeral,
               external_metadata_json = excluded.external_metadata_json",
            params![
                req.id,
                req.project_id,
                req.slug,
                req.title,
                req.description,
                repos_json,
                req.workflow_family,
                status,
                source_plugin,
                external_id,
                external_key,
                external_url,
                work_kind,
                priority,
                labels_json,
                req.preferred_workflow_id,
                pref_params_json,
                req.preferred_harness_id,
                req.external_metadata_json,
                req.created_at_ms,
                req.ephemeral,
            ],
        )?;
        Ok(())
    }

    fn decode_requirement_row(row: &rusqlite::Row<'_>) -> StoreResult<Requirement> {
        let repos_s: String = row.get(5)?;
        let workflow_family: String = row.get(6)?;
        let status_s: String = row.get(7)?;
        let source_plugin: Option<String> = row.get(8)?;
        let external_id: Option<String> = row.get(9)?;
        let external_key: Option<String> = row.get(10)?;
        let external_url: Option<String> = row.get(11)?;
        let work_kind_s: String = row.get(12)?;
        let priority_s: String = row.get(13)?;
        let labels_s: String = row.get(14)?;
        let preferred_workflow_id: Option<String> = row.get(15)?;
        let pref_params_s: String = row.get(16)?;
        let preferred_harness_id: Option<String> = row.get(17)?;
        let external_metadata_json: Option<String> = row.get(18)?;
        let external_ref = match (source_plugin, external_id) {
            (Some(sp), Some(eid)) => Some(ExternalRequirementRef {
                source_plugin: sp,
                external_id: eid,
                external_key,
                external_url,
            }),
            _ => None,
        };
        Ok(Requirement {
            ephemeral: row.get(20)?,
            id: row.get(0)?,
            project_id: row.get(1)?,
            slug: row.get(2)?,
            title: row.get(3)?,
            description: row.get(4)?,
            target_repo_ids: serde_json::from_str(&repos_s)?,
            workflow_family,
            status: decode_enum("requirements.status", &status_s)?,
            external_ref,
            work_kind: decode_enum("requirements.work_kind", &work_kind_s)?,
            priority: decode_enum("requirements.priority", &priority_s)?,
            labels: serde_json::from_str(&labels_s)?,
            preferred_workflow_id,
            preferred_workflow_params: serde_json::from_str(&pref_params_s)?,
            preferred_harness_id,
            external_metadata_json,
            created_at_ms: row.get(19)?,
        })
    }

    pub fn get_requirement(&self, id: &str) -> StoreResult<Option<Requirement>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, slug, title, description, target_repos_json, workflow_family,
                    status, source_plugin, external_id, external_key, external_url,
                    work_kind, priority, labels_json, preferred_workflow_id, preferred_workflow_params_json,
                    preferred_harness_id, external_metadata_json, created_at_ms, ephemeral
             FROM requirements WHERE id = ?1",
        )?;
        let mut rows = stmt.query(params![id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(Self::decode_requirement_row(row)?))
        } else {
            Ok(None)
        }
    }

    pub fn list_requirements(&self) -> StoreResult<Vec<Requirement>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, slug, title, description, target_repos_json, workflow_family,
                    status, source_plugin, external_id, external_key, external_url,
                    work_kind, priority, labels_json, preferred_workflow_id, preferred_workflow_params_json,
                    preferred_harness_id, external_metadata_json, created_at_ms, ephemeral
             FROM requirements ORDER BY created_at_ms DESC, id ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(Self::decode_requirement_row(row)?);
        }
        Ok(out)
    }

    /// Atomically enqueue a `Queued` Requirement or idempotently deduplicate/upsert by
    /// `(project_id, source_plugin, external_id)` inside a single `IMMEDIATE` transaction (RFC-006 §2.2).
    /// Returns `(requirement, deduped, updated)`.
    pub fn enqueue_or_upsert_requirement_atomic(
        &self,
        incoming: &Requirement,
        force_update_non_queued: bool,
    ) -> StoreResult<(Requirement, bool, bool)> {
        self.enqueue_or_upsert_requirement_with_kind_atomic(incoming, true, force_update_non_queued)
    }

    /// Same as `enqueue_or_upsert_requirement_atomic`, but preserves `existing.work_kind` when
    /// `incoming_work_kind_present == false` (e.g. external tracker resync with no type labels).
    pub fn enqueue_or_upsert_requirement_with_kind_atomic(
        &self,
        incoming: &Requirement,
        incoming_work_kind_present: bool,
        force_update_non_queued: bool,
    ) -> StoreResult<(Requirement, bool, bool)> {
        self.with_write_tx(|tx| {
            if let Some(ref er) = incoming.external_ref {
                let existing_id: Option<String> = tx
                    .query_row(
                        "SELECT id FROM requirements
                         WHERE project_id = ?1 AND source_plugin = ?2 AND external_id = ?3",
                        params![incoming.project_id, er.source_plugin, er.external_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(eid) = existing_id {
                    let existing =
                        self.get_requirement(&eid)?
                            .ok_or_else(|| StoreError::NotFound {
                                entity: "requirement",
                                id: eid.clone(),
                            })?;
                    let (merged, changed) = merge_requirement_for_upsert_with_kind(
                        &existing,
                        incoming,
                        incoming_work_kind_present,
                        force_update_non_queued,
                    );
                    if changed {
                        self.upsert_requirement(&merged)?;
                    }
                    return Ok((merged, true, changed));
                }
            }

            self.upsert_requirement(incoming)?;
            Ok((incoming.clone(), false, false))
        })
    }

    /// Restore a standalone archived Requirement. Run-backed history must use Run unarchive.
    pub fn unarchive_queued_requirement_atomic(&self, id: &str) -> StoreResult<Requirement> {
        self.with_write_tx(|tx| {
            let changed = tx.execute(
                "UPDATE requirements SET status = 'queued'
                 WHERE id = ?1 AND status = 'archived'
                   AND NOT EXISTS (SELECT 1 FROM runs WHERE requirement_id = ?1)",
                params![id],
            )?;
            let requirement = self
                .get_requirement(id)?
                .ok_or_else(|| StoreError::NotFound {
                    entity: "requirement",
                    id: id.to_string(),
                })?;
            if changed == 0 {
                return Err(StoreError::TransitionConflict(format!(
                    "requirement `{id}` must be archived and have no runs to return to the queue"
                )));
            }
            Ok(requirement)
        })
    }

    /// Atomically patch a `Queued` Requirement's fields or archive it (`Queued -> Archived`).
    /// Refuses edits once a Requirement is no longer `Queued` (RFC-006 §2.3).
    pub fn patch_queued_requirement(
        &self,
        id: &str,
        patch: &PatchRequirementRequest,
    ) -> StoreResult<Requirement> {
        self.with_write_tx(|_tx| {
            let mut req = self.get_requirement(id)?.ok_or_else(|| StoreError::NotFound {
                entity: "requirement",
                id: id.to_string(),
            })?;
            if patch.archive == Some(true) && req.ephemeral {
                return Err(StoreError::EphemeralArchive);
            }
            if req.status != RequirementStatus::Queued {
                return Err(StoreError::TransitionConflict(format!(
                    "requirement `{id}` cannot be edited in status `{:?}` (only `queued` requirements may be patched)",
                    req.status
                )));
            }
            if let Some(ref title) = patch.title {
                let t = title.trim();
                if t.is_empty() {
                    return Err(StoreError::CorruptRecord(
                        "requirement title must not be empty".into(),
                    ));
                }
                req.title = t.to_string();
            }
            if let Some(ref desc) = patch.description {
                req.description = desc.trim().to_string();
            }
            if let Some(ref repos) = patch.target_repo_ids {
                req.target_repo_ids = repos.clone();
            }
            if let Some(work_kind) = patch.work_kind {
                req.work_kind = work_kind;
            }
            if let Some(priority) = patch.priority {
                req.priority = priority;
            }
            if let Some(ref labels) = patch.labels {
                req.labels = labels.clone();
            }
            if let Some(ref pref) = patch.preferred_workflow_id {
                req.preferred_workflow_id = pref
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
            }
            if let Some(ref pref_params) = patch.preferred_workflow_params {
                req.preferred_workflow_params = pref_params.clone();
            }
            if let Some(ref pref_h) = patch.preferred_harness_id {
                req.preferred_harness_id = pref_h
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
            }
            if patch.archive == Some(true) {
                req.status = RequirementStatus::Archived;
            }
            self.upsert_requirement(&req)?;
            Ok(req)
        })
    }

    /// Atomically mark a local `FeedbackItem` as `Promoted` and idempotently enqueue a `Queued`
    /// Requirement referencing `source_plugin = "feedback"`, `external_id = feedback_id` (RFC-006 §2.3).
    pub fn promote_feedback_to_requirement_atomic(
        &self,
        feedback_id: &str,
        incoming_req: &Requirement,
    ) -> StoreResult<(FeedbackItem, Requirement, bool)> {
        self.with_write_tx(|tx| {
            let mut fb = self
                .list_feedback()?
                .into_iter()
                .find(|f| f.id == feedback_id)
                .ok_or_else(|| StoreError::NotFound {
                    entity: "feedback_item",
                    id: feedback_id.to_string(),
                })?;
            let (req, deduped, _updated) =
                self.enqueue_or_upsert_requirement_atomic(incoming_req, false)?;
            let promoted_s = encode_enum(&FeedbackStatus::Promoted)?;
            tx.execute(
                "UPDATE feedback_items SET status = ?1 WHERE id = ?2",
                params![promoted_s, feedback_id],
            )?;
            fb.status = FeedbackStatus::Promoted;
            Ok((fb, req, deduped))
        })
    }

    pub fn upsert_run(&self, run: &Run) -> StoreResult<()> {
        run.workspace.validate()?;
        let status = encode_enum(&run.status)?;
        let workflow_params_json = serde_json::to_string(&run.workflow_params)?;
        let pinned_delivery_modes_json = serde_json::to_string(&run.pinned_delivery_modes)?;
        let workspace_json = serde_json::to_string(&run.workspace)?;
        let pr_set_json = serde_json::to_string(&run.pr_set)?;
        self.conn.execute(
            "INSERT INTO runs (
                id, requirement_id, workflow_id, workflow_yaml, workflow_params_json, pinned_delivery_modes_json,
                auto_merge_when_green, harness_id, node_id, node_group_id, pinned_work_root, status, current_stage,
                intervention_reason, workspace_json, workspace_materialized, pr_set_json, archived_at_ms, parent_run_id,
                created_at_ms, updated_at_ms, ephemeral
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)
             ON CONFLICT(id) DO UPDATE SET
               workflow_id = excluded.workflow_id,
               workflow_yaml = excluded.workflow_yaml,
               workflow_params_json = excluded.workflow_params_json,
               pinned_delivery_modes_json = excluded.pinned_delivery_modes_json,
               auto_merge_when_green = excluded.auto_merge_when_green,
               harness_id = excluded.harness_id,
               node_id = excluded.node_id,
               node_group_id = excluded.node_group_id,
               pinned_work_root = COALESCE(runs.pinned_work_root, excluded.pinned_work_root),
               status = excluded.status,
               current_stage = excluded.current_stage,
               intervention_reason = excluded.intervention_reason,
               workspace_json = excluded.workspace_json,
               workspace_materialized = excluded.workspace_materialized,
               pr_set_json = excluded.pr_set_json,
               ephemeral = excluded.ephemeral,
               archived_at_ms = excluded.archived_at_ms,
               parent_run_id = COALESCE(runs.parent_run_id, excluded.parent_run_id),
               updated_at_ms = excluded.updated_at_ms",
            params![
                run.id,
                run.requirement_id,
                run.workflow_id,
                run.workflow_yaml,
                workflow_params_json,
                pinned_delivery_modes_json,
                i64::from(run.auto_merge_when_green),
                run.harness_id,
                run.node_id.as_str(),
                run.node_group_id,
                run.pinned_work_root,
                status,
                run.current_stage,
                run.intervention_reason,
                workspace_json,
                i64::from(run.workspace_materialized),
                pr_set_json,
                run.archived_at_ms,
                run.parent_run_id,
                run.created_at_ms,
                run.updated_at_ms,
                run.ephemeral,
            ],
        )?;
        Ok(())
    }

    /// Atomically toggle a Run's opt-in `auto_merge_when_green` flag (Track 2C).
    pub fn update_run_auto_merge(
        &self,
        run_id: &str,
        enabled: bool,
        now_ms: i64,
    ) -> StoreResult<Run> {
        self.with_write_tx(|tx| {
            let affected = tx.execute(
                "UPDATE runs SET auto_merge_when_green = ?1, updated_at_ms = ?2 WHERE id = ?3",
                params![i64::from(enabled), now_ms, run_id],
            )?;
            if affected == 0 {
                return Err(StoreError::NotFound {
                    entity: "run",
                    id: run_id.to_string(),
                });
            }
            self.list_runs()?
                .into_iter()
                .find(|r| r.id == run_id)
                .ok_or_else(|| StoreError::NotFound {
                    entity: "run",
                    id: run_id.to_string(),
                })
        })
    }

    /// Atomically archive or unarchive a Run inside a `BEGIN IMMEDIATE` transaction (PR 3 / #28).
    /// BOTH archiving (`archived_at_ms.is_some()`) and restoring (`archived_at_ms.is_none()`) are
    /// strictly permitted ONLY for terminal Runs (`Completed`, `Failed`, `Cancelled`); active Runs
    /// return `RunArchiveOutcome::NotTerminal` without mutating any timestamps.
    ///
    /// When restoring (`archived_at_ms.is_none()`) a terminal Run whose Requirement was previously
    /// archived (e.g. via `abortRun` / `archiveRequirement`), the Requirement status is atomically
    /// restored from `archived` to `completed` so the Run becomes immediately visible in DONE!
    pub fn set_run_archived_at_atomic(
        &self,
        run_id: &str,
        archived_at_ms: Option<i64>,
        updated_at_ms: i64,
    ) -> StoreResult<RunArchiveOutcome> {
        self.with_write_tx(|tx| {
            let row_opt: Option<(String, String, bool)> = tx
                .query_row(
                    "SELECT status, requirement_id, ephemeral FROM runs WHERE id = ?1",
                    params![run_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let Some((status_s, requirement_id, ephemeral)) = row_opt else {
                return Ok(RunArchiveOutcome::NotFound);
            };
            if ephemeral {
                return Err(StoreError::EphemeralArchive);
            }
            let status: RunStatus = decode_enum("runs.status", &status_s)?;
            if !matches!(
                status,
                RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled
            ) {
                return Ok(RunArchiveOutcome::NotTerminal { status });
            }
            tx.execute(
                "UPDATE runs SET archived_at_ms = ?1, updated_at_ms = ?2 WHERE id = ?3",
                params![archived_at_ms, updated_at_ms, run_id],
            )?;
            if archived_at_ms.is_none() {
                tx.execute(
                    "UPDATE requirements SET status = 'completed' WHERE id = ?1 AND status = 'archived'",
                    params![requirement_id],
                )?;
            }
            let run = tx.query_row(
                "SELECT id, requirement_id, workflow_id, workflow_yaml, workflow_params_json, pinned_delivery_modes_json,
                        auto_merge_when_green, harness_id, node_id, node_group_id, pinned_work_root, status, current_stage,
                        intervention_reason, workspace_json, workspace_materialized, pr_set_json, archived_at_ms, parent_run_id,
                        created_at_ms, updated_at_ms
                 FROM runs WHERE id = ?1",
                params![run_id],
                |row| {
                    let wf_params_s: String = row.get(4)?;
                    let pinned_del_s: String = row.get(5)?;
                    let auto_merge_i: i64 = row.get(6)?;
                    let node_s: String = row.get(8)?;
                    let node_group_id: Option<String> = row.get(9)?;
                    let pinned_work_root: Option<String> = row.get(10)?;
                    let status_s: String = row.get(11)?;
                    let intervention_reason: Option<String> = row.get(13)?;
                    let workspace_s: String = row.get(14)?;
                    let materialized_i: i64 = row.get(15)?;
                    let pr_set_s: String = row.get(16)?;
                    let archived_at_ms: Option<i64> = row.get(17)?;
                    let parent_run_id: Option<String> = row.get(18)?;
                    Ok((
                        (
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            wf_params_s,
                            pinned_del_s,
                            auto_merge_i != 0,
                            pinned_work_root,
                        ),
                        (
                            row.get::<_, String>(7)?,
                            node_s,
                            node_group_id,
                            status_s,
                            row.get::<_, String>(12)?,
                            intervention_reason,
                            workspace_s,
                            materialized_i,
                            pr_set_s,
                            archived_at_ms,
                            parent_run_id,
                            row.get::<_, i64>(19)?,
                            row.get::<_, i64>(20)?,
                        ),
                    ))
                },
            )?;
            let (p1, p2) = run;
            Ok(RunArchiveOutcome::Updated(Box::new(Run {
                ephemeral,
                id: p1.0,
                requirement_id: p1.1,
                workflow_id: p1.2,
                workflow_yaml: p1.3,
                workflow_params: serde_json::from_str(&p1.4)?,
                pinned_delivery_modes: serde_json::from_str(&p1.5)?,
                auto_merge_when_green: p1.6,
                harness_id: p2.0,
                node_id: NodeId(p2.1),
                node_group_id: p2.2,
                pinned_work_root: p1.7,
                status: decode_enum("runs.status", &p2.3)?,
                current_stage: p2.4,
                intervention_reason: p2.5,
                workspace: serde_json::from_str(&p2.6)?,
                workspace_materialized: p2.7 != 0,
                pr_set: serde_json::from_str(&p2.8)?,
                archived_at_ms: p2.9,
                parent_run_id: p2.10,
                created_at_ms: p2.11,
                updated_at_ms: p2.12,
            })))
        })
    }

    pub fn update_run_harness(
        &self,
        run_id: &str,
        harness_id: &str,
        updated_at_ms: i64,
    ) -> StoreResult<()> {
        let affected = self.conn.execute(
            "UPDATE runs SET harness_id = ?1, updated_at_ms = ?2 WHERE id = ?3",
            params![harness_id, updated_at_ms, run_id],
        )?;
        if affected == 0 {
            return Err(StoreError::NotFound {
                entity: "run",
                id: run_id.to_string(),
            });
        }
        Ok(())
    }

    pub fn update_stage_attempt_harness(
        &self,
        attempt_id: &str,
        harness_id: &str,
    ) -> StoreResult<()> {
        let affected = self.conn.execute(
            "UPDATE stage_attempts SET harness_id = ?1 WHERE id = ?2",
            params![harness_id, attempt_id],
        )?;
        if affected == 0 {
            return Err(StoreError::NotFound {
                entity: "stage_attempt",
                id: attempt_id.to_string(),
            });
        }
        Ok(())
    }

    /// Atomically update a Run's workspace descriptor, `workspace_materialized` flag, and optional
    /// updated `workflow_yaml` (used when editing `enqueue` or materializing outer worktrees).
    pub fn update_run_workspace_state(
        &self,
        run_id: &str,
        workspace: &RequirementWorkspace,
        workspace_materialized: bool,
        workflow_yaml: Option<&str>,
        updated_at_ms: i64,
    ) -> StoreResult<()> {
        workspace.validate()?;
        let workspace_json = serde_json::to_string(workspace)?;
        let affected = if let Some(wf_yaml) = workflow_yaml {
            self.conn.execute(
                "UPDATE runs
                 SET workspace_json = ?1, workspace_materialized = ?2, workflow_yaml = ?3, updated_at_ms = ?4
                 WHERE id = ?5",
                params![
                    workspace_json,
                    i64::from(workspace_materialized),
                    wf_yaml,
                    updated_at_ms,
                    run_id
                ],
            )?
        } else {
            self.conn.execute(
                "UPDATE runs
                 SET workspace_json = ?1, workspace_materialized = ?2, updated_at_ms = ?3
                 WHERE id = ?4",
                params![
                    workspace_json,
                    i64::from(workspace_materialized),
                    updated_at_ms,
                    run_id
                ],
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

    pub fn update_run_status(
        &self,
        run_id: &str,
        status: RunStatus,
        current_stage: Option<&str>,
        updated_at_ms: i64,
    ) -> StoreResult<()> {
        self.update_run_status_with_reason(run_id, status, current_stage, None, updated_at_ms)
    }

    /// Update a Run's status and optional `current_stage`, setting `intervention_reason` when
    /// `status == RunStatus::NeedsIntervention` and clearing it automatically on non-intervention
    /// transitions (PR 0).
    pub fn update_run_status_with_reason(
        &self,
        run_id: &str,
        status: RunStatus,
        current_stage: Option<&str>,
        intervention_reason: Option<&str>,
        updated_at_ms: i64,
    ) -> StoreResult<()> {
        let status_s = encode_enum(&status)?;
        let clean_reason = intervention_reason.map(str::trim).filter(|s| !s.is_empty());
        let affected = if status == RunStatus::NeedsIntervention {
            if let Some(stage) = current_stage {
                self.conn.execute(
                    "UPDATE runs
                     SET status = ?1, current_stage = ?2,
                         intervention_reason = COALESCE(?3, intervention_reason),
                         updated_at_ms = ?4
                     WHERE id = ?5",
                    params![status_s, stage, clean_reason, updated_at_ms, run_id],
                )?
            } else {
                self.conn.execute(
                    "UPDATE runs
                     SET status = ?1,
                         intervention_reason = COALESCE(?2, intervention_reason),
                         updated_at_ms = ?3
                     WHERE id = ?4",
                    params![status_s, clean_reason, updated_at_ms, run_id],
                )?
            }
        } else if let Some(stage) = current_stage {
            self.conn.execute(
                "UPDATE runs
                 SET status = ?1, current_stage = ?2, intervention_reason = NULL, updated_at_ms = ?3
                 WHERE id = ?4",
                params![status_s, stage, updated_at_ms, run_id],
            )?
        } else {
            self.conn.execute(
                "UPDATE runs
                 SET status = ?1, intervention_reason = NULL, updated_at_ms = ?2
                 WHERE id = ?3",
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

    /// Persist a durable plain-English `intervention_reason` on `runs` and optionally a specific
    /// `stage_attempts` row (PR 0).
    pub fn record_intervention_reason(
        &self,
        run_id: &str,
        attempt_id: Option<&str>,
        reason: &str,
        updated_at_ms: i64,
    ) -> StoreResult<()> {
        let trimmed = reason.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        self.with_write_tx(|tx| {
            tx.execute(
                "UPDATE runs SET intervention_reason = ?1, updated_at_ms = ?2 WHERE id = ?3",
                params![trimmed, updated_at_ms, run_id],
            )?;
            if let Some(att_id) = attempt_id {
                tx.execute(
                    "UPDATE stage_attempts SET intervention_reason = ?1 WHERE id = ?2 AND run_id = ?3",
                    params![trimmed, att_id, run_id],
                )?;
            }
            Ok(())
        })
    }

    /// Reset a stuck `NeedsIntervention` stage attempt back to unconsumed `Succeeded` ONLY when
    /// it holds an authentic recorded completion verdict (`verdict IS NOT NULL`, never synthesizing
    /// a passing verdict for crashed/incomplete attempts — PR 0 P0 #3) and is still the current
    /// latest workflow attempt in its `(run_id, change_id)` scope!
    pub fn prepare_stuck_attempt_for_reingest(
        &self,
        run_id: &str,
        attempt_id: &str,
        repaired_outcome_transition: Option<&str>,
        updated_at_ms: i64,
    ) -> StoreResult<()> {
        self.with_write_tx(|tx| {
            Self::assert_no_run_takeover_tx(tx, run_id)?;
            struct ReingestAttemptMeta {
                change_id: Option<String>,
                status: String,
                verdict: Option<String>,
                consumed_at_ms: Option<i64>,
            }
            let meta: Option<ReingestAttemptMeta> = tx
                .query_row(
                    "SELECT change_id, status, verdict, consumed_at_ms
                     FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
                    params![attempt_id, run_id],
                    |r| {
                        Ok(ReingestAttemptMeta {
                            change_id: r.get(0)?,
                            status: r.get(1)?,
                            verdict: r.get(2)?,
                            consumed_at_ms: r.get(3)?,
                        })
                    },
                )
                .optional()?;
            let Some(ReingestAttemptMeta {
                change_id,
                status: status_s,
                verdict: verdict_s,
                consumed_at_ms: consumed_at,
            }) = meta
            else {
                return Err(StoreError::NotFound {
                    entity: "stage_attempt",
                    id: attempt_id.to_string(),
                });
            };
            let run_status: String = tx.query_row(
                "SELECT status FROM runs WHERE id = ?1",
                params![run_id],
                |r| r.get(0),
            )?;
            if run_status != "needs_intervention" && status_s != "needs_intervention" {
                return Err(StoreError::TransitionConflict(format!(
                    "run `{run_id}` (`{run_status}`) / attempt `{attempt_id}` (`{status_s}`) is not in `needs_intervention`"
                )));
            }
            if consumed_at.is_some() {
                return Err(StoreError::TransitionConflict(format!(
                    "attempt `{attempt_id}` was already consumed and cannot be re-ingested; use Retry Stage instead"
                )));
            }
            let Some(authentic_verdict) = verdict_s else {
                return Err(StoreError::TransitionConflict(format!(
                    "attempt `{attempt_id}` exited without an authentic completion verdict and cannot be re-ingested; use Retry Stage instead"
                )));
            };
            if let Some(cid) = change_id.as_deref() {
                Self::assert_change_recoverable_tx(tx, run_id, cid)?;
                Self::retire_dead_controller_if_blocking_tx(tx, run_id, Some(cid), updated_at_ms)?;
            } else {
                Self::retire_dead_controller_if_blocking_tx(tx, run_id, None, updated_at_ms)?;
            }
            let latest = Self::latest_workflow_attempt_id_tx(tx, run_id, change_id.as_deref())?;
            if latest.as_deref() != Some(attempt_id) {
                return Err(StoreError::TransitionConflict(format!(
                    "attempt `{attempt_id}` is no longer the latest attempt for run `{run_id}`"
                )));
            }
            let restored_status = if authentic_verdict == "pass" {
                "succeeded"
            } else if authentic_verdict == "backtrack_implement"
                || authentic_verdict == "backtrack_plan"
            {
                "failed"
            } else {
                return Err(StoreError::TransitionConflict(format!(
                    "attempt `{attempt_id}` verdict `{authentic_verdict}` is not eligible for artifact re-ingestion; use Retry Stage instead"
                )));
            };
            if let Some(cid) = change_id.as_deref() {
                tx.execute(
                    "UPDATE changes SET status = 'running', updated_at_ms = ?1
                     WHERE id = ?2 AND run_id = ?3 AND status = 'needs_intervention'",
                    params![updated_at_ms, cid, run_id],
                )?;
            }
            tx.execute(
                "UPDATE stage_attempts
                 SET status = ?1,
                     outcome_transition = COALESCE(?5, outcome_transition),
                     intervention_reason = NULL,
                     ended_at_ms = COALESCE(ended_at_ms, ?2)
                 WHERE id = ?3 AND run_id = ?4",
                params![
                    restored_status,
                    updated_at_ms,
                    attempt_id,
                    run_id,
                    repaired_outcome_transition
                ],
            )?;
            if change_id.is_some() {
                self.recompute_run_status_and_reason_for_changes_tx(tx, run_id, None, updated_at_ms)?;
            } else {
                tx.execute(
                    "UPDATE runs SET status = 'running', intervention_reason = NULL, updated_at_ms = ?1
                     WHERE id = ?2",
                    params![updated_at_ms, run_id],
                )?;
            }
            Ok(())
        })
    }

    /// If the latest attempt in `(run_id, change_id)` is a crashed/exited unconsumed
    /// `factory-controller-recover` attempt (`status == 'needs_intervention'` AND
    /// `process_exited_at_ms IS NOT NULL`), retire it atomically (`consumed_at_ms = now_ms`) so the
    /// operator can recover its parent stuck workflow stage without being permanently blocked
    /// (PR 0 P1 #3). Refuses to retire a live or ambiguous (non-exited) controller attempt!
    fn retire_dead_controller_if_blocking_tx(
        tx: &Connection,
        run_id: &str,
        change_id: Option<&str>,
        now_ms: i64,
    ) -> StoreResult<()> {
        struct TopAttempt {
            id: String,
            stage_id: String,
            status: String,
            consumed_at_ms: Option<i64>,
            process_exited_at_ms: Option<i64>,
        }
        let top: Option<TopAttempt> = match change_id {
            None => tx
                .query_row(
                    "SELECT id, stage_id, status, consumed_at_ms, process_exited_at_ms
                     FROM stage_attempts
                     WHERE run_id = ?1 AND change_id IS NULL
                       AND NOT (stage_id = 'factory-controller-recover' AND consumed_at_ms IS NOT NULL)
                     ORDER BY started_at_ms DESC, rowid DESC LIMIT 1",
                    params![run_id],
                    |r| {
                        Ok(TopAttempt {
                            id: r.get(0)?,
                            stage_id: r.get(1)?,
                            status: r.get(2)?,
                            consumed_at_ms: r.get(3)?,
                            process_exited_at_ms: r.get(4)?,
                        })
                    },
                )
                .optional()?,
            Some(cid) => tx
                .query_row(
                    "SELECT id, stage_id, status, consumed_at_ms, process_exited_at_ms
                     FROM stage_attempts
                     WHERE run_id = ?1 AND change_id = ?2
                       AND NOT (stage_id = 'factory-controller-recover' AND consumed_at_ms IS NOT NULL)
                     ORDER BY started_at_ms DESC, rowid DESC LIMIT 1",
                    params![run_id, cid],
                    |r| {
                        Ok(TopAttempt {
                            id: r.get(0)?,
                            stage_id: r.get(1)?,
                            status: r.get(2)?,
                            consumed_at_ms: r.get(3)?,
                            process_exited_at_ms: r.get(4)?,
                        })
                    },
                )
                .optional()?,
        };
        if let Some(t) = top
            && t.stage_id == CONTROLLER_RECOVER_STAGE_ID
            && t.consumed_at_ms.is_none()
        {
            if t.status == "needs_intervention" && t.process_exited_at_ms.is_some() {
                tx.execute(
                    "UPDATE stage_attempts
                     SET consumed_at_ms = ?1
                     WHERE id = ?2 AND run_id = ?3 AND consumed_at_ms IS NULL",
                    params![now_ms, t.id, run_id],
                )?;
            } else {
                return Err(StoreError::TransitionConflict(format!(
                    "controller attempt `{}` is still active or unconfirmed (`status={}`, `exited={:?}`); wait for exit or terminate it before recovering its parent",
                    t.id, t.status, t.process_exited_at_ms
                )));
            }
        }
        Ok(())
    }

    /// Recompute aggregate `runs.status` and remaining `runs.intervention_reason` across ALL
    /// Changes of `run_id` inside an active write transaction so recovering one Change NEVER hides
    /// a sibling Change still in `NeedsIntervention` (PR 0 P1 #4)!
    fn recompute_run_status_and_reason_for_changes_tx(
        &self,
        tx: &Connection,
        run_id: &str,
        current_stage: Option<&str>,
        now_ms: i64,
    ) -> StoreResult<()> {
        let changes = self.list_changes(Some(run_id), None)?;
        let agg = aggregate_run_status_from_changes(&changes);
        let agg_s = encode_enum(&agg)?;
        let remaining_reason: Option<String> = if agg == RunStatus::NeedsIntervention {
            tx.query_row(
                "SELECT a.intervention_reason
                 FROM stage_attempts a
                 JOIN changes c ON c.id = a.change_id
                 WHERE a.run_id = ?1
                   AND c.status = 'needs_intervention'
                   AND a.intervention_reason IS NOT NULL
                 ORDER BY a.started_at_ms DESC, a.rowid DESC LIMIT 1",
                params![run_id],
                |r| r.get(0),
            )
            .optional()?
        } else {
            None
        };
        if let Some(st) = current_stage {
            tx.execute(
                "UPDATE runs
                 SET status = ?1,
                     current_stage = ?2,
                     intervention_reason = ?3,
                     updated_at_ms = ?4
                 WHERE id = ?5",
                params![agg_s, st, remaining_reason, now_ms, run_id],
            )?;
        } else {
            tx.execute(
                "UPDATE runs
                 SET status = ?1,
                     intervention_reason = ?2,
                     updated_at_ms = ?3
                 WHERE id = ?4",
                params![agg_s, remaining_reason, now_ms, run_id],
            )?;
        }
        Ok(())
    }

    /// Atomically escalate a completed workflow stage attempt into `NeedsIntervention` (keeping
    /// `stage_attempts.status = 'needs_intervention'` and recording `intervention_reason` on BOTH
    /// attempt and Run so both automatic `factory-controller` and manual operator recovery have a
    /// valid recoverable target — PR 0 P1 #1).
    pub fn transition_completed_attempt_to_intervention(
        &self,
        run_id: &str,
        attempt_id: &str,
        change_id: Option<&str>,
        reason: &str,
        mark_consumed: bool,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.transition_completed_attempt_to_intervention_with_outputs(
            run_id,
            attempt_id,
            change_id,
            reason,
            mark_consumed,
            &[],
            &[],
            now_ms,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn transition_completed_attempt_to_intervention_with_outputs(
        &self,
        run_id: &str,
        attempt_id: &str,
        change_id: Option<&str>,
        reason: &str,
        mark_consumed: bool,
        artifacts: &[ArtifactRecord],
        proposals: &[MemoryProposal],
        now_ms: i64,
    ) -> StoreResult<()> {
        let trimmed = reason.trim();
        self.with_write_tx(|tx| {
            verify_consumable_parent_attempt(tx, run_id, attempt_id)?;
            for art in artifacts {
                self.upsert_artifact(art)?;
            }
            for prop in proposals {
                self.register_memory_proposal_idempotent(prop)?;
            }
            if mark_consumed {
                tx.execute(
                    "UPDATE stage_attempts
                     SET status = 'needs_intervention',
                         intervention_reason = ?1,
                         consumed_at_ms = ?2
                     WHERE id = ?3 AND run_id = ?4",
                    params![trimmed, now_ms, attempt_id, run_id],
                )?;
            } else {
                tx.execute(
                    "UPDATE stage_attempts
                     SET status = 'needs_intervention',
                         intervention_reason = ?1
                     WHERE id = ?2 AND run_id = ?3",
                    params![trimmed, attempt_id, run_id],
                )?;
            }
            if let Some(cid) = change_id {
                tx.execute(
                    "UPDATE changes SET status = 'needs_intervention', updated_at_ms = ?1
                     WHERE id = ?2 AND run_id = ?3
                       AND status NOT IN ('merged', 'superseded', 'cancelled', 'paused_for_takeover')",
                    params![now_ms, cid, run_id],
                )?;
            }
            tx.execute(
                "UPDATE runs
                 SET status = 'needs_intervention',
                     intervention_reason = ?1,
                     updated_at_ms = ?2
                 WHERE id = ?3",
                params![trimmed, now_ms, run_id],
            )?;
            tx.execute(
                "UPDATE requirements SET status = 'waiting_for_human'
                 WHERE id = (SELECT requirement_id FROM runs WHERE id = ?1)",
                params![run_id],
            )?;
            Ok(())
        })
    }

    fn assert_no_run_takeover_tx(tx: &Connection, run_id: &str) -> StoreResult<()> {
        let run_status: Option<String> = tx
            .query_row(
                "SELECT status FROM runs WHERE id = ?1",
                params![run_id],
                |r| r.get(0),
            )
            .optional()?;
        match run_status.as_deref() {
            None => {
                return Err(StoreError::NotFound {
                    entity: "run",
                    id: run_id.to_string(),
                });
            }
            Some("paused_for_takeover") => {
                return Err(StoreError::TransitionConflict(format!(
                    "run `{run_id}` is paused for Human Takeover; release takeover first"
                )));
            }
            Some("completed" | "failed" | "cancelled") => {
                return Err(StoreError::TransitionConflict(format!(
                    "run `{run_id}` is already terminal"
                )));
            }
            _ => {}
        }
        let att_paused: i64 = tx.query_row(
            "SELECT COUNT(*) FROM stage_attempts WHERE run_id = ?1 AND status = 'paused_for_takeover'",
            params![run_id],
            |r| r.get(0),
        )?;
        let ch_paused: i64 = tx.query_row(
            "SELECT COUNT(*) FROM changes WHERE run_id = ?1 AND status = 'paused_for_takeover'",
            params![run_id],
            |r| r.get(0),
        )?;
        if att_paused > 0 || ch_paused > 0 {
            return Err(StoreError::TransitionConflict(format!(
                "run `{run_id}` has an active Human Takeover lease; release takeover first"
            )));
        }
        Ok(())
    }

    fn assert_change_recoverable_tx(
        tx: &Connection,
        run_id: &str,
        change_id: &str,
    ) -> StoreResult<()> {
        let row: Option<(String, String)> = tx
            .query_row(
                "SELECT plan_id, status FROM changes WHERE id = ?1 AND run_id = ?2",
                params![change_id, run_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((plan_id, ch_status)) = row else {
            return Err(StoreError::NotFound {
                entity: "change",
                id: change_id.to_string(),
            });
        };
        if matches!(
            ch_status.as_str(),
            "merged" | "superseded" | "cancelled" | "paused_for_takeover"
        ) {
            return Err(StoreError::TransitionConflict(format!(
                "change `{change_id}` is `{ch_status}` and cannot be recovered"
            )));
        }
        let active_plan: Option<String> = tx
            .query_row(
                "SELECT id FROM plans WHERE run_id = ?1 AND status = 'active'",
                params![run_id],
                |r| r.get(0),
            )
            .optional()?;
        if active_plan.as_deref() != Some(plan_id.as_str()) {
            return Err(StoreError::TransitionConflict(format!(
                "change `{change_id}` belongs to non-active plan `{plan_id}`"
            )));
        }
        Ok(())
    }

    fn latest_workflow_attempt_id_tx(
        tx: &Connection,
        run_id: &str,
        change_id: Option<&str>,
    ) -> StoreResult<Option<String>> {
        match change_id {
            None => Ok(tx
                .query_row(
                    "SELECT id FROM stage_attempts
                     WHERE run_id = ?1
                       AND change_id IS NULL
                       AND NOT (stage_id = 'factory-controller-recover' AND consumed_at_ms IS NOT NULL)
                     ORDER BY started_at_ms DESC, rowid DESC LIMIT 1",
                    params![run_id],
                    |r| r.get(0),
                )
                .optional()?),
            Some(cid) => Ok(tx
                .query_row(
                    "SELECT id FROM stage_attempts
                     WHERE run_id = ?1
                       AND change_id = ?2
                       AND NOT (stage_id = 'factory-controller-recover' AND consumed_at_ms IS NOT NULL)
                     ORDER BY started_at_ms DESC, rowid DESC LIMIT 1",
                    params![run_id, cid],
                    |r| r.get(0),
                )
                .optional()?),
        }
    }

    /// Persist a custom recovery prompt (controller/retry prompt + operator notes) on an attempt
    /// so deferred FIFO launches & daemon restarts reconstruct it faithfully (PR 0 P1 #10).
    pub fn get_attempt_recovery_prompt(&self, attempt_id: &str) -> StoreResult<Option<String>> {
        let raw: Option<Option<String>> = self
            .conn
            .query_row(
                "SELECT recovery_context_json FROM stage_attempts WHERE id = ?1",
                params![attempt_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(Some(json_str)) = raw else {
            return Ok(None);
        };
        let v: serde_json::Value = serde_json::from_str(&json_str)?;
        Ok(v.get("prompt")
            .and_then(|p| p.as_str())
            .map(ToOwned::to_owned))
    }

    /// Persist a custom prompt payload in `stage_attempts.recovery_context_json` so queued /
    /// deferred FIFO launches preserve operator steering notes across admission & restarts
    /// (Phase D1 #6).
    pub fn set_attempt_recovery_prompt(&self, attempt_id: &str, prompt: &str) -> StoreResult<()> {
        let payload = serde_json::json!({ "prompt": prompt }).to_string();
        self.with_write_tx(|tx| {
            tx.execute(
                "UPDATE stage_attempts SET recovery_context_json = ?1 WHERE id = ?2",
                params![payload, attempt_id],
            )?;
            Ok(())
        })
    }

    /// Atomically create a `factory-controller-recover` attempt for a currently stuck `NeedsIntervention`
    /// attempt, restoring Change (if Change-scoped and on the active Plan) and Run to `Running`
    /// inside ONE `BEGIN IMMEDIATE` transaction (PR 0 P0 #2 & P0 #4 & P1 #10).
    pub fn create_controller_recovery_attempt_atomic(
        &self,
        run_id: &str,
        stuck_attempt_id: &str,
        controller_attempt: &StageAttempt,
        recovery_prompt: &str,
        now_ms: i64,
    ) -> StoreResult<()> {
        let recovery_json = serde_json::json!({ "prompt": recovery_prompt }).to_string();
        self.with_write_tx(|tx| {
            Self::assert_no_run_takeover_tx(tx, run_id)?;
            let meta: Option<(Option<String>, String, Option<i64>)> = tx
                .query_row(
                    "SELECT change_id, status, consumed_at_ms
                     FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
                    params![stuck_attempt_id, run_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let Some((change_id, att_status, _consumed)) = meta else {
                return Err(StoreError::NotFound {
                    entity: "stage_attempt",
                    id: stuck_attempt_id.to_string(),
                });
            };
            let run_status: String = tx.query_row(
                "SELECT status FROM runs WHERE id = ?1",
                params![run_id],
                |r| r.get(0),
            )?;
            if run_status != "needs_intervention" && att_status != "needs_intervention" {
                return Err(StoreError::TransitionConflict(format!(
                    "run `{run_id}` / attempt `{stuck_attempt_id}` is not in `needs_intervention`"
                )));
            }
            Self::retire_dead_controller_if_blocking_tx(tx, run_id, change_id.as_deref(), now_ms)?;
            let latest = Self::latest_workflow_attempt_id_tx(tx, run_id, change_id.as_deref())?;
            if latest.as_deref() != Some(stuck_attempt_id) {
                return Err(StoreError::TransitionConflict(format!(
                    "attempt `{stuck_attempt_id}` is no longer the latest attempt for run `{run_id}`"
                )));
            }
            if let Some(cid) = change_id.as_deref() {
                Self::assert_change_recoverable_tx(tx, run_id, cid)?;
                tx.execute(
                    "UPDATE changes SET status = 'running', updated_at_ms = ?1
                     WHERE id = ?2 AND run_id = ?3",
                    params![now_ms, cid, run_id],
                )?;
            }
            self.upsert_stage_attempt(controller_attempt)?;
            tx.execute(
                "UPDATE stage_attempts SET recovery_context_json = ?1 WHERE id = ?2",
                params![recovery_json, controller_attempt.id],
            )?;
            if change_id.is_some() {
                self.recompute_run_status_and_reason_for_changes_tx(
                    tx,
                    run_id,
                    Some(&controller_attempt.stage_id),
                    now_ms,
                )?;
            } else {
                tx.execute(
                    "UPDATE runs
                     SET status = 'running',
                         current_stage = ?1,
                         intervention_reason = NULL,
                         updated_at_ms = ?2
                     WHERE id = ?3",
                    params![controller_attempt.stage_id, now_ms, run_id],
                )?;
            }
            Ok(())
        })
    }

    /// Atomically consume a completed `factory-controller-recover` attempt (`reingest`), update
    /// repaired artifact SHA-256 digests on `stuck_attempt_id`, and reset `stuck_attempt_id` for
    /// re-ingestion in ONE `BEGIN IMMEDIATE` transaction (PR 0 P0 #3, P0 #5, P0 #6).
    pub fn commit_controller_reingest_atomic(
        &self,
        run_id: &str,
        controller_attempt_id: &str,
        stuck_attempt_id: &str,
        repaired_artifacts: &[ArtifactRecord],
        repaired_outcome_transition: Option<&str>,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.with_write_tx(|tx| {
            Self::assert_no_run_takeover_tx(tx, run_id)?;
            verify_consumable_parent_attempt(tx, run_id, controller_attempt_id)?;

            let meta: Option<(Option<String>, Option<String>, Option<i64>)> = tx
                .query_row(
                    "SELECT change_id, verdict, consumed_at_ms
                     FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
                    params![stuck_attempt_id, run_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let Some((change_id, verdict_s, consumed_at)) = meta else {
                return Err(StoreError::NotFound {
                    entity: "stage_attempt",
                    id: stuck_attempt_id.to_string(),
                });
            };
            if consumed_at.is_some() {
                return Err(StoreError::TransitionConflict(format!(
                    "stuck attempt `{stuck_attempt_id}` was already consumed and cannot be re-ingested"
                )));
            }
            let Some(authentic_verdict) = verdict_s else {
                return Err(StoreError::TransitionConflict(format!(
                    "stuck attempt `{stuck_attempt_id}` has no authentic completion verdict; retry_stage is required"
                )));
            };
            let restored_status = match authentic_verdict.as_str() {
                "pass" => "succeeded",
                "backtrack_implement" | "backtrack_plan" => "failed",
                other => {
                    return Err(StoreError::TransitionConflict(format!(
                        "stuck attempt `{stuck_attempt_id}` verdict `{other}` cannot be re-ingested"
                    )));
                }
            };
            if let Some(cid) = change_id.as_deref() {
                Self::assert_change_recoverable_tx(tx, run_id, cid)?;
                tx.execute(
                    "UPDATE changes SET status = 'running', updated_at_ms = ?1
                     WHERE id = ?2 AND run_id = ?3",
                    params![now_ms, cid, run_id],
                )?;
            }
            // Finalize controller attempt as terminal & consumed (status='succeeded' immediately
            // frees node capacity while leaving `process_exited_at_ms` NULL so PR 1's pane cleanup
            // archives its ANSI scrollback and closes its Rex block cleanly!).
            tx.execute(
                "UPDATE stage_attempts
                 SET status = 'succeeded',
                     consumed_at_ms = ?1,
                     ended_at_ms = COALESCE(ended_at_ms, ?1)
                 WHERE id = ?2 AND run_id = ?3",
                params![now_ms, controller_attempt_id, run_id],
            )?;
            // Update repaired artifact records with exact verified digests!
            for art in repaired_artifacts {
                if !art.has_valid_sha256() {
                    return Err(StoreError::InvalidArtifactDigest {
                        artifact_id: art.id.clone(),
                        sha256: art.sha256.clone(),
                    });
                }
                tx.execute(
                    "DELETE FROM artifacts WHERE attempt_id = ?1 AND rel_path = ?2 AND id != ?3",
                    params![art.attempt_id, art.rel_path, art.id],
                )?;
                self.upsert_artifact(art)?;
            }
            tx.execute(
                "UPDATE stage_attempts
                 SET status = ?1,
                     outcome_transition = COALESCE(?5, outcome_transition),
                     intervention_reason = NULL,
                     ended_at_ms = COALESCE(ended_at_ms, ?2)
                 WHERE id = ?3 AND run_id = ?4",
                params![
                    restored_status,
                    now_ms,
                    stuck_attempt_id,
                    run_id,
                    repaired_outcome_transition
                ],
            )?;
            if change_id.is_some() {
                self.recompute_run_status_and_reason_for_changes_tx(tx, run_id, None, now_ms)?;
            } else {
                tx.execute(
                    "UPDATE runs
                     SET status = 'running',
                         intervention_reason = NULL,
                         updated_at_ms = ?1
                     WHERE id = ?2",
                    params![now_ms, run_id],
                )?;
            }
            Ok(())
        })
    }

    /// Atomically consume a completed `factory-controller-recover` attempt (`retry_stage`),
    /// retire `stuck_attempt_id`, and insert the new `retry_attempt` with its persisted recovery
    /// prompt in ONE `BEGIN IMMEDIATE` transaction (PR 0 P0 #6 & P1 #10).
    pub fn commit_controller_retry_atomic(
        &self,
        run_id: &str,
        controller_attempt_id: &str,
        stuck_attempt_id: &str,
        retry_attempt: &StageAttempt,
        retry_prompt: &str,
        now_ms: i64,
    ) -> StoreResult<()> {
        let recovery_json = serde_json::json!({ "prompt": retry_prompt }).to_string();
        self.with_write_tx(|tx| {
            Self::assert_no_run_takeover_tx(tx, run_id)?;
            verify_consumable_parent_attempt(tx, run_id, controller_attempt_id)?;
            if let Some(cid) = retry_attempt.change_id.as_deref() {
                Self::assert_change_recoverable_tx(tx, run_id, cid)?;
                tx.execute(
                    "UPDATE changes SET status = 'running', updated_at_ms = ?1
                     WHERE id = ?2 AND run_id = ?3",
                    params![now_ms, cid, run_id],
                )?;
            }
            tx.execute(
                "UPDATE stage_attempts
                 SET status = 'succeeded',
                     consumed_at_ms = ?1,
                     ended_at_ms = COALESCE(ended_at_ms, ?1)
                 WHERE id = ?2 AND run_id = ?3",
                params![now_ms, controller_attempt_id, run_id],
            )?;
            tx.execute(
                "UPDATE stage_attempts
                 SET consumed_at_ms = COALESCE(consumed_at_ms, ?1)
                 WHERE id = ?2 AND run_id = ?3",
                params![now_ms, stuck_attempt_id, run_id],
            )?;
            self.upsert_stage_attempt(retry_attempt)?;
            tx.execute(
                "UPDATE stage_attempts SET recovery_context_json = ?1 WHERE id = ?2",
                params![recovery_json, retry_attempt.id],
            )?;
            if retry_attempt.change_id.is_some() {
                self.recompute_run_status_and_reason_for_changes_tx(
                    tx,
                    run_id,
                    Some(&retry_attempt.stage_id),
                    now_ms,
                )?;
            } else {
                tx.execute(
                    "UPDATE runs
                     SET status = 'running',
                         current_stage = ?1,
                         intervention_reason = NULL,
                         updated_at_ms = ?2
                     WHERE id = ?3",
                    params![retry_attempt.stage_id, now_ms, run_id],
                )?;
            }
            Ok(())
        })
    }

    /// Atomically retry a stuck `kind: wait` stage (e.g. `pr_review_wait`) from a completed
    /// `factory-controller-recover` attempt: consumes controller + stuck wait attempt, inserts a
    /// fresh `WaitingForExternal` attempt + pending `ExternalWait`, clears `intervention_reason`,
    /// and updates Change/Run status cleanly!
    pub fn commit_controller_wait_retry_atomic(
        &self,
        run_id: &str,
        controller_attempt_id: &str,
        stuck_attempt_id: &str,
        retry_attempt: &StageAttempt,
        retry_wait: &ExternalWait,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.with_write_tx(|tx| {
            Self::assert_no_run_takeover_tx(tx, run_id)?;
            verify_consumable_parent_attempt(tx, run_id, controller_attempt_id)?;
            if let Some(cid) = retry_attempt.change_id.as_deref() {
                Self::assert_change_recoverable_tx(tx, run_id, cid)?;
                tx.execute(
                    "UPDATE changes SET status = 'waiting_for_external', current_stage = ?1, updated_at_ms = ?2
                     WHERE id = ?3 AND run_id = ?4",
                    params![retry_attempt.stage_id, now_ms, cid, run_id],
                )?;
            }
            tx.execute(
                "UPDATE stage_attempts
                 SET status = 'succeeded',
                     consumed_at_ms = ?1,
                     ended_at_ms = COALESCE(ended_at_ms, ?1)
                 WHERE id = ?2 AND run_id = ?3",
                params![now_ms, controller_attempt_id, run_id],
            )?;
            tx.execute(
                "UPDATE stage_attempts
                 SET consumed_at_ms = COALESCE(consumed_at_ms, ?1)
                 WHERE id = ?2 AND run_id = ?3",
                params![now_ms, stuck_attempt_id, run_id],
            )?;
            self.upsert_stage_attempt(retry_attempt)?;
            self.upsert_external_wait(retry_wait)?;
            if retry_attempt.change_id.is_some() {
                self.recompute_run_status_and_reason_for_changes_tx(
                    tx,
                    run_id,
                    Some(&retry_attempt.stage_id),
                    now_ms,
                )?;
            } else {
                tx.execute(
                    "UPDATE runs
                     SET status = 'waiting_for_external',
                         current_stage = ?1,
                         intervention_reason = NULL,
                         updated_at_ms = ?2
                     WHERE id = ?3",
                    params![retry_attempt.stage_id, now_ms, run_id],
                )?;
            }
            Ok(())
        })
    }

    /// Atomically retry a stuck `kind: wait` stage (e.g. `pr_review_wait`) from an explicit
    /// operator `RetryStage` action: retires any dead controller + stuck wait attempt, inserts a
    /// fresh `WaitingForExternal` attempt + pending `ExternalWait`, clears `intervention_reason`,
    /// and updates Change/Run status cleanly!
    pub fn create_operator_wait_retry_attempt_atomic(
        &self,
        run_id: &str,
        stuck_attempt_id: &str,
        retry_attempt: &StageAttempt,
        retry_wait: &ExternalWait,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.retry_wait_atomic(
            run_id,
            stuck_attempt_id,
            retry_attempt,
            retry_wait,
            now_ms,
            |_| Ok(()),
        )
    }

    /// Complete the middleware's pending audit in the same commit as the override,
    /// even if the coordinator crashes before returning the HTTP response.
    #[allow(clippy::too_many_arguments)]
    pub fn accept_external_merge_and_retry_wait_atomic(
        &self,
        stuck: &StageAttempt,
        retry: &StageAttempt,
        wait: &ExternalWait,
        pr: &ChangeRepoPr,
        repo: &Repository,
        head: &str,
        comment: &RunComment,
        audit_id: &str,
    ) -> StoreResult<()> {
        self.retry_wait_atomic(
            &stuck.run_id,
            &stuck.id,
            retry,
            wait,
            retry.started_at_ms,
            |tx| {
                if pr.run_id != stuck.run_id
                    || stuck.change_id.as_ref() != Some(&pr.change_id)
                    || self.get_change_repo_pr(&pr.id)?.as_ref() != Some(pr)
                    || self.get_active_plan(&pr.run_id)?.map(|p| p.id) != Some(pr.plan_id.clone())
                    || pr.repo_id != repo.id
                    || !self.list_repositories()?.contains(repo)
                    || !pr.can_recover_external_head(head)
                {
                    return Err(StoreError::TransitionConflict(
                        "external merge target changed".into(),
                    ));
                }
                if let Some(parent) = &pr.parent_change_id
                    && !self.list_change_repo_prs(Some(parent))?.iter().any(|p| {
                        p.run_id == pr.run_id
                            && p.plan_id == pr.plan_id
                            && p.repo_id == pr.repo_id
                            && p.state == ChangePrState::Merged
                    })
                {
                    return Err(StoreError::TransitionConflict(
                        "external merge parent is not merged".into(),
                    ));
                }
                let mut synced = pr.with_operator_external_head(head);
                synced.base_branch.clone_from(&repo.default_branch);
                synced.updated_at_ms = retry.started_at_ms;
                self.upsert_change_repo_pr(&synced)?;
                self.delete_task_memory_entry_by_key(
                    &pr.run_id,
                    Some(&pr.change_id),
                    &format!("control/restack_target_base/{}", pr.repo_id),
                )?;
                self.insert_run_comment(comment)?;
                let pending: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM operator_audit_log WHERE id=?1 AND run_id=?2
                 AND action='intervene:accept_external_merge' AND outcome='pending')",
                    params![audit_id, pr.run_id],
                    |r| r.get(0),
                )?;
                if !pending {
                    return Err(StoreError::TransitionConflict(
                        "missing external merge audit".into(),
                    ));
                }
                self.finish_operator_audit(audit_id, 200, Some(&retry.id), None)
            },
        )
    }

    fn retry_wait_atomic(
        &self,
        run_id: &str,
        stuck_attempt_id: &str,
        retry_attempt: &StageAttempt,
        retry_wait: &ExternalWait,
        now_ms: i64,
        on_retry: impl FnOnce(&Connection) -> StoreResult<()>,
    ) -> StoreResult<()> {
        self.with_write_tx(|tx| {
            Self::assert_no_run_takeover_tx(tx, run_id)?;
            let meta: Option<(Option<String>, String)> = tx
                .query_row(
                    "SELECT change_id, status FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
                    params![stuck_attempt_id, run_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((change_id, att_status)) = meta else {
                return Err(StoreError::NotFound {
                    entity: "stage_attempt",
                    id: stuck_attempt_id.to_string(),
                });
            };
            let run_status: String = tx.query_row(
                "SELECT status FROM runs WHERE id = ?1",
                params![run_id],
                |r| r.get(0),
            )?;
            if run_status != "needs_intervention" && att_status != "needs_intervention" {
                return Err(StoreError::TransitionConflict(format!(
                    "run `{run_id}` / attempt `{stuck_attempt_id}` is not in `needs_intervention`"
                )));
            }
            Self::retire_dead_controller_if_blocking_tx(tx, run_id, change_id.as_deref(), now_ms)?;
            let latest = Self::latest_workflow_attempt_id_tx(tx, run_id, change_id.as_deref())?;
            if latest.as_deref() != Some(stuck_attempt_id) {
                return Err(StoreError::TransitionConflict(format!(
                    "attempt `{stuck_attempt_id}` is no longer the latest attempt for run `{run_id}`"
                )));
            }
            if let Some(cid) = change_id.as_deref() {
                Self::assert_change_recoverable_tx(tx, run_id, cid)?;
                tx.execute(
                    "UPDATE changes SET status = 'waiting_for_external', current_stage = ?1, updated_at_ms = ?2
                     WHERE id = ?3 AND run_id = ?4",
                    params![retry_attempt.stage_id, now_ms, cid, run_id],
                )?;
            }
            tx.execute(
                "UPDATE stage_attempts
                 SET consumed_at_ms = COALESCE(consumed_at_ms, ?1)
                 WHERE id = ?2 AND run_id = ?3",
                params![now_ms, stuck_attempt_id, run_id],
            )?;
            self.upsert_stage_attempt(retry_attempt)?;
            self.upsert_external_wait(retry_wait)?;
            on_retry(tx)?;
            if change_id.is_some() {
                self.recompute_run_status_and_reason_for_changes_tx(
                    tx,
                    run_id,
                    Some(&retry_attempt.stage_id),
                    now_ms,
                )?;
            } else {
                tx.execute(
                    "UPDATE runs
                     SET status = 'waiting_for_external',
                         current_stage = ?1,
                         intervention_reason = NULL,
                         updated_at_ms = ?2
                     WHERE id = ?3",
                    params![retry_attempt.stage_id, now_ms, run_id],
                )?;
            }
            Ok(())
        })
    }

    /// Atomically finalize a `factory-controller-recover` attempt that escalated `needs_human`
    /// as terminal & consumed (freeing node capacity and preventing unexpected-exit overwrites — PR 0 P1 #9),
    /// recording the controller's plain-English diagnosis on Run and attempt!
    pub fn commit_controller_diagnosis_atomic(
        &self,
        run_id: &str,
        controller_attempt_id: &str,
        stuck_stage_id: &str,
        change_id: Option<&str>,
        reason: &str,
        now_ms: i64,
    ) -> StoreResult<()> {
        let trimmed = reason.trim();
        self.with_write_tx(|tx| {
            Self::assert_no_run_takeover_tx(tx, run_id)?;
            verify_consumable_parent_attempt(tx, run_id, controller_attempt_id)?;
            tx.execute(
                "UPDATE stage_attempts
                 SET status = 'succeeded',
                     intervention_reason = ?1,
                     consumed_at_ms = ?2,
                     ended_at_ms = COALESCE(ended_at_ms, ?2)
                 WHERE id = ?3 AND run_id = ?4",
                params![trimmed, now_ms, controller_attempt_id, run_id],
            )?;
            if let Some(cid) = change_id {
                tx.execute(
                    "UPDATE changes SET status = 'needs_intervention', updated_at_ms = ?1
                     WHERE id = ?2 AND run_id = ?3
                       AND status NOT IN ('merged', 'superseded', 'cancelled', 'paused_for_takeover')",
                    params![now_ms, cid, run_id],
                )?;
            }
            tx.execute(
                "UPDATE runs
                 SET status = 'needs_intervention',
                     current_stage = ?1,
                     intervention_reason = ?2,
                     updated_at_ms = ?3
                 WHERE id = ?4",
                params![stuck_stage_id, trimmed, now_ms, run_id],
            )?;
            tx.execute(
                "UPDATE requirements SET status = 'waiting_for_human'
                 WHERE id = (SELECT requirement_id FROM runs WHERE id = ?1)",
                params![run_id],
            )?;
            Ok(())
        })
    }

    /// Atomically launch an operator-authorized retry attempt for a currently stuck
    /// `NeedsIntervention` stage attempt, retiring the stuck attempt and persisting the recovery
    /// prompt in ONE `BEGIN IMMEDIATE` transaction (PR 0 P0 #3 & P1 #10).
    pub fn create_operator_retry_attempt_atomic(
        &self,
        run_id: &str,
        stuck_attempt_id: &str,
        retry_attempt: &StageAttempt,
        retry_prompt: &str,
        now_ms: i64,
    ) -> StoreResult<()> {
        let recovery_json = serde_json::json!({ "prompt": retry_prompt }).to_string();
        self.with_write_tx(|tx| {
            Self::assert_no_run_takeover_tx(tx, run_id)?;
            let meta: Option<(Option<String>, String)> = tx
                .query_row(
                    "SELECT change_id, status FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
                    params![stuck_attempt_id, run_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((change_id, att_status)) = meta else {
                return Err(StoreError::NotFound {
                    entity: "stage_attempt",
                    id: stuck_attempt_id.to_string(),
                });
            };
            let run_status: String = tx.query_row(
                "SELECT status FROM runs WHERE id = ?1",
                params![run_id],
                |r| r.get(0),
            )?;
            if run_status != "needs_intervention" && att_status != "needs_intervention" {
                return Err(StoreError::TransitionConflict(format!(
                    "run `{run_id}` / attempt `{stuck_attempt_id}` is not in `needs_intervention`"
                )));
            }
            Self::retire_dead_controller_if_blocking_tx(tx, run_id, change_id.as_deref(), now_ms)?;
            let latest = Self::latest_workflow_attempt_id_tx(tx, run_id, change_id.as_deref())?;
            if latest.as_deref() != Some(stuck_attempt_id) {
                return Err(StoreError::TransitionConflict(format!(
                    "attempt `{stuck_attempt_id}` is no longer the latest attempt for run `{run_id}`"
                )));
            }
            if let Some(cid) = change_id.as_deref() {
                Self::assert_change_recoverable_tx(tx, run_id, cid)?;
                tx.execute(
                    "UPDATE changes SET status = 'running', updated_at_ms = ?1
                     WHERE id = ?2 AND run_id = ?3",
                    params![now_ms, cid, run_id],
                )?;
            }
            tx.execute(
                "UPDATE stage_attempts
                 SET consumed_at_ms = COALESCE(consumed_at_ms, ?1),
                     status = CASE WHEN status = 'queued' THEN 'aborted' ELSE status END,
                     ended_at_ms = CASE WHEN status = 'queued' THEN COALESCE(ended_at_ms, ?1) ELSE ended_at_ms END
                 WHERE id = ?2 AND run_id = ?3",
                params![now_ms, stuck_attempt_id, run_id],
            )?;
            self.upsert_stage_attempt(retry_attempt)?;
            tx.execute(
                "UPDATE stage_attempts SET recovery_context_json = ?1 WHERE id = ?2",
                params![recovery_json, retry_attempt.id],
            )?;
            if change_id.is_some() {
                self.recompute_run_status_and_reason_for_changes_tx(
                    tx,
                    run_id,
                    Some(&retry_attempt.stage_id),
                    now_ms,
                )?;
            } else {
                tx.execute(
                    "UPDATE runs
                     SET status = 'running',
                         current_stage = ?1,
                         intervention_reason = NULL,
                         updated_at_ms = ?2
                     WHERE id = ?3",
                    params![retry_attempt.stage_id, now_ms, run_id],
                )?;
            }
            Ok(())
        })
    }

    pub fn list_runs(&self) -> StoreResult<Vec<Run>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, requirement_id, workflow_id, workflow_yaml, workflow_params_json, pinned_delivery_modes_json,
                    auto_merge_when_green, harness_id, node_id, node_group_id, pinned_work_root, status, current_stage,
                    intervention_reason, workspace_json, workspace_materialized, pr_set_json, archived_at_ms, parent_run_id,
                    created_at_ms, updated_at_ms, ephemeral
             FROM runs ORDER BY updated_at_ms DESC, id ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let workflow_params_s: String = row.get(4)?;
            let pinned_del_s: String = row.get(5)?;
            let auto_merge_i: i64 = row.get(6)?;
            let node_s: String = row.get(8)?;
            let node_group_id: Option<String> = row.get(9)?;
            let pinned_work_root: Option<String> = row.get(10)?;
            let status_s: String = row.get(11)?;
            let intervention_reason: Option<String> = row.get(13)?;
            let workspace_s: String = row.get(14)?;
            let materialized_i: i64 = row.get(15)?;
            let pr_set_s: String = row.get(16)?;
            let archived_at_ms: Option<i64> = row.get(17)?;
            let parent_run_id: Option<String> = row.get(18)?;
            out.push(Run {
                ephemeral: row.get(21)?,
                id: row.get(0)?,
                requirement_id: row.get(1)?,
                workflow_id: row.get(2)?,
                workflow_yaml: row.get(3)?,
                workflow_params: serde_json::from_str(&workflow_params_s)?,
                pinned_delivery_modes: serde_json::from_str(&pinned_del_s)?,
                auto_merge_when_green: auto_merge_i != 0,
                harness_id: row.get(7)?,
                node_id: NodeId(node_s),
                node_group_id,
                pinned_work_root,
                status: decode_enum("runs.status", &status_s)?,
                current_stage: row.get(12)?,
                intervention_reason,
                workspace: serde_json::from_str(&workspace_s)?,
                workspace_materialized: materialized_i != 0,
                pr_set: serde_json::from_str(&pr_set_s)?,
                archived_at_ms,
                parent_run_id,
                created_at_ms: row.get(19)?,
                updated_at_ms: row.get(20)?,
            });
        }
        Ok(out)
    }

    /// Insert or update stage attempt metadata.
    ///
    /// Note: on conflict, `last_event_offset` is intentionally preserved — event checkpoints
    /// MUST only advance atomically alongside event persistence via `ingest_stage_events`.
    pub fn upsert_stage_attempt(&self, attempt: &StageAttempt) -> StoreResult<()> {
        let offset = validate_safe_offset(attempt.last_event_offset)?;
        let mux_handle_json = attempt
            .mux_handle
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let stage_kind = encode_enum(&attempt.stage_kind)?;
        let board_column = encode_enum(&attempt.board_column)?;
        let status = encode_enum(&attempt.status)?;
        let verdict = attempt.verdict.as_ref().map(encode_enum).transpose()?;

        self.with_write_tx(|tx| {
            self.verify_persona_exists_for_new_attempt(
                &attempt.id,
                attempt.persona_id.as_deref(),
            )?;
            tx.execute(
                "INSERT INTO stage_attempts (
                    id, run_id, change_id, stage_id, stage_kind, board_column, stage_label,
                    attempt_no, parent_attempt_id, transition_reason,
                    node_id, harness_id, persona_id, mux_handle_json, last_event_offset, status, verdict,
                    outcome_transition, intervention_reason, started_at_ms, ended_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)
                 ON CONFLICT(id) DO UPDATE SET
                   harness_id = COALESCE(excluded.harness_id, stage_attempts.harness_id),
                   mux_handle_json = excluded.mux_handle_json,
                   status = excluded.status,
                   verdict = excluded.verdict,
                   outcome_transition = COALESCE(excluded.outcome_transition, stage_attempts.outcome_transition),
                   intervention_reason = COALESCE(excluded.intervention_reason, stage_attempts.intervention_reason),
                   ended_at_ms = excluded.ended_at_ms",
                params![
                    attempt.id,
                    attempt.run_id,
                    attempt.change_id,
                    attempt.stage_id,
                    stage_kind,
                    board_column,
                    attempt.stage_label,
                    attempt.attempt_no,
                    attempt.parent_attempt_id,
                    attempt.transition_reason,
                    attempt.node_id.as_ref().map(NodeId::as_str),
                    attempt.harness_id,
                    attempt.persona_id,
                    mux_handle_json,
                    offset,
                    status,
                    verdict,
                    attempt.outcome_transition,
                    attempt.intervention_reason,
                    attempt.started_at_ms,
                    attempt.ended_at_ms,
                ],
            )?;
            Ok(())
        })
    }

    /// Atomically persist a batch of decoded `events.jsonl` events and advance `last_event_offset`
    /// inside a single `IMMEDIATE` transaction (P0-1 crash-safe & replay-safe ingestion).
    ///
    /// - Rejects offsets exceeding `MAX_SAFE_JS_INT`.
    /// - Rejects stale/competing batches where stored `last_event_offset != expected_offset`
    ///   with `StoreError::StaleOffset`, rolling back all inserts cleanly.
    pub fn ingest_stage_events(
        &self,
        run_id: &str,
        attempt_id: &str,
        expected_offset: u64,
        consumed_bytes: u64,
        events: &[HarnessEvent],
    ) -> StoreResult<u64> {
        self.ingest_stage_events_with_transition(
            run_id,
            attempt_id,
            expected_offset,
            consumed_bytes,
            events,
            None,
        )
    }

    /// Atomically persist telemetry events, advance `last_event_offset`, apply any
    /// derived attempt + run lifecycle transition, AND upsert emitted artifacts (keeping one
    /// canonical latest record per `(attempt_id, rel_path)` so stale digests never coexist — P0 #2 & P1 #11).
    #[allow(clippy::too_many_arguments)]
    pub fn ingest_stage_events_with_transition_and_artifacts(
        &self,
        run_id: &str,
        attempt_id: &str,
        expected_offset: u64,
        consumed_bytes: u64,
        events: &[HarnessEvent],
        transition: Option<EventLifecycleTransition>,
        artifacts: &[ArtifactRecord],
    ) -> StoreResult<u64> {
        if !events.is_empty() && consumed_bytes == 0 {
            return Err(StoreError::ZeroByteEventBatch {
                event_count: events.len(),
            });
        }
        let expected_i64 = validate_safe_offset(expected_offset)?;
        let next_offset =
            expected_offset
                .checked_add(consumed_bytes)
                .ok_or(StoreError::OffsetOutOfRange {
                    offset: u64::MAX,
                    max: MAX_SAFE_JS_INT,
                })?;
        let next_i64 = validate_safe_offset(next_offset)?;

        self.with_write_tx(|tx| {
            let stored: Option<i64> = tx
                .query_row(
                    "SELECT last_event_offset FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
                    params![attempt_id, run_id],
                    |row| row.get(0),
                )
                .optional()?;

            let actual = match stored {
                Some(v) => v as u64,
                None => {
                    return Err(StoreError::NotFound {
                        entity: "stage_attempt",
                        id: format!("{run_id}/{attempt_id}"),
                    });
                }
            };

            if actual != expected_offset {
                return Err(StoreError::StaleOffset {
                    attempt_id: attempt_id.to_string(),
                    expected: expected_offset,
                    actual,
                });
            }

            for (idx, event) in events.iter().enumerate() {
                let event_json = serde_json::to_string(event)?;
                let value = serde_json::to_value(event)?;
                let event_kind = value
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string();
                tx.execute(
                    "INSERT INTO telemetry_events (run_id, attempt_id, source_offset, event_index, event_kind, event_json, ts_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        run_id,
                        attempt_id,
                        expected_i64,
                        idx as i64,
                        event_kind,
                        event_json,
                        event.ts_ms(),
                    ],
                )?;
            }

            let updated = tx.execute(
                "UPDATE stage_attempts
                 SET last_event_offset = ?1
                 WHERE id = ?2 AND run_id = ?3 AND last_event_offset = ?4",
                params![next_i64, attempt_id, run_id, expected_i64],
            )?;
            if updated != 1 {
                return Err(StoreError::StaleOffset {
                    attempt_id: attempt_id.to_string(),
                    expected: expected_offset,
                    actual,
                });
            }

            // Replace any prior artifact pointing at the same mutable `(attempt_id, rel_path)`
            // so gate artifact listings never show stale digests for overwritten files (P1 #11).
            for art in artifacts {
                if !art.has_valid_sha256() {
                    return Err(StoreError::InvalidArtifactDigest {
                        artifact_id: art.id.clone(),
                        sha256: art.sha256.clone(),
                    });
                }
                tx.execute(
                    "DELETE FROM artifacts WHERE attempt_id = ?1 AND rel_path = ?2 AND id != ?3",
                    params![art.attempt_id, art.rel_path, art.id],
                )?;
                tx.execute(
                    "INSERT INTO artifacts (id, attempt_id, name, sha256, rel_path, mime_type, created_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT(id) DO UPDATE SET
                       sha256 = excluded.sha256,
                       rel_path = excluded.rel_path,
                       mime_type = excluded.mime_type",
                    params![
                        art.id,
                        art.attempt_id,
                        art.name,
                        art.sha256,
                        art.rel_path,
                        art.mime_type,
                        art.created_at_ms,
                    ],
                )?;
            }

            // Durable closure guard: once a Run is closed NO late/stale worker projection may
            // mutate attempt/run/change lifecycle. Telemetry & artifact rows above are still
            // persisted for the audit trail.
            let run_closed = run_is_durably_closed(tx, run_id)?;

            if let Some(tr) = transition.filter(|_| !run_closed) {
                // P0 #2 & P1 #13: Scope current-attempt eligibility to `(run_id, change_id)` so
                // concurrent Changes NEVER drop each other's completion outcomes while late events
                // on stale/consumed attempts still cannot overwrite an already-advanced lifecycle!
                let (attempt_change_id, consumed_at_ms, live_att_status_s): (
                    Option<String>,
                    Option<i64>,
                    String,
                ) = tx.query_row(
                    "SELECT change_id, consumed_at_ms, status FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
                    params![attempt_id, run_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?;
                let latest_attempt_id =
                    Self::latest_workflow_attempt_id_tx(tx, run_id, attempt_change_id.as_deref())?;
                let is_current_unconsumed =
                    latest_attempt_id.as_deref() == Some(attempt_id) && consumed_at_ms.is_none();

                if is_current_unconsumed {
                    // PR 2 P0 #1: If a concurrent Web raw-input takeover transitioned this attempt
                    // to `paused_for_takeover` AFTER the watcher snapshotted `Running`, NEVER let
                    // a stale non-handback projection overwrite `paused_for_takeover` (while still
                    // durably recording any `verdict`/`outcome_transition` for post-handback)!
                    let batch_releases_takeover = events
                        .iter()
                        .any(|e| matches!(e, HarnessEvent::HumanTakeoverReleased { .. }));
                    let preserve_live_takeover = live_att_status_s == "paused_for_takeover"
                        && !batch_releases_takeover;
                    let eff_att_status = if preserve_live_takeover {
                        StageAttemptStatus::PausedForTakeover
                    } else {
                        tr.attempt_status
                    };
                    let eff_tr_run_status = if preserve_live_takeover {
                        RunStatus::PausedForTakeover
                    } else {
                        tr.run_status
                    };
                    let att_status_s = encode_enum(&eff_att_status)?;
                    let verdict_s = tr.verdict.as_ref().map(encode_enum).transpose()?;
                    let clean_reason = tr
                        .intervention_reason
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    tx.execute(
                        "UPDATE stage_attempts
                         SET status = ?1,
                             verdict = COALESCE(?2, verdict),
                             outcome_transition = COALESCE(?3, outcome_transition),
                             intervention_reason = COALESCE(?4, intervention_reason),
                             ended_at_ms = COALESCE(?5, ended_at_ms)
                         WHERE id = ?6 AND run_id = ?7",
                        params![
                            att_status_s,
                            verdict_s,
                            tr.outcome_transition,
                            clean_reason,
                            tr.ended_at_ms,
                            attempt_id,
                            run_id
                        ],
                    )?;

                    if let Some(cid) = attempt_change_id.as_deref() {
                        // Update Change status and aggregate RunStatus cleanly across active Changes!
                        let ch_status = match eff_att_status {
                            StageAttemptStatus::Queued => ChangeStatus::Queued,
                            StageAttemptStatus::Running | StageAttemptStatus::Succeeded => {
                                ChangeStatus::Running
                            }
                            StageAttemptStatus::WaitingForHuman => ChangeStatus::WaitingForHuman,
                            StageAttemptStatus::WaitingForExternal => {
                                ChangeStatus::WaitingForExternal
                            }
                            StageAttemptStatus::PausedForTakeover => {
                                ChangeStatus::PausedForTakeover
                            }
                            StageAttemptStatus::NeedsIntervention => {
                                ChangeStatus::NeedsIntervention
                            }
                            StageAttemptStatus::Failed => {
                                if matches!(
                                    tr.verdict,
                                    Some(
                                        StageVerdict::BacktrackImplement
                                            | StageVerdict::BacktrackPlan
                                    )
                                ) {
                                    ChangeStatus::Running
                                } else {
                                    ChangeStatus::NeedsIntervention
                                }
                            }
                            StageAttemptStatus::Aborted => ChangeStatus::Cancelled,
                        };
                        let ch_status_s = encode_enum(&ch_status)?;
                        tx.execute(
                            "UPDATE changes SET status = ?1, updated_at_ms = ?2 WHERE id = ?3 AND run_id = ?4",
                            params![ch_status_s, tr.updated_at_ms, cid, run_id],
                        )?;
                        let changes = self.list_changes(Some(run_id), None)?;
                        let agg_status = aggregate_run_status_from_changes(&changes);
                        let run_status_s = encode_enum(&agg_status)?;
                        tx.execute(
                            "UPDATE runs
                             SET status = ?1,
                                 intervention_reason = CASE
                                     WHEN ?1 = 'needs_intervention' THEN COALESCE(?3, intervention_reason)
                                     ELSE NULL
                                 END,
                                 updated_at_ms = ?2
                             WHERE id = ?4",
                            params![run_status_s, tr.updated_at_ms, clean_reason, run_id],
                        )?;
                    } else {
                        let effective_run_status = if eff_tr_run_status == RunStatus::Running {
                            let has_pending_gate: i64 = tx.query_row(
                                "SELECT COUNT(*) FROM gates WHERE run_id = ?1 AND status = 'pending'",
                                params![run_id],
                                |r| r.get(0),
                            )?;
                            if has_pending_gate > 0 {
                                RunStatus::WaitingForHuman
                            } else {
                                eff_tr_run_status
                            }
                        } else {
                            eff_tr_run_status
                        };
                        let run_status_s = encode_enum(&effective_run_status)?;
                        tx.execute(
                            "UPDATE runs
                             SET status = ?1,
                                 intervention_reason = CASE
                                     WHEN ?1 = 'needs_intervention' THEN COALESCE(?3, intervention_reason)
                                     ELSE NULL
                                 END,
                                 updated_at_ms = ?2
                             WHERE id = ?4",
                            params![run_status_s, tr.updated_at_ms, clean_reason, run_id],
                        )?;
                    }
                }
            }

            Ok(next_offset)
        })
    }

    pub fn ingest_stage_events_with_transition(
        &self,
        run_id: &str,
        attempt_id: &str,
        expected_offset: u64,
        consumed_bytes: u64,
        events: &[HarnessEvent],
        transition: Option<EventLifecycleTransition>,
    ) -> StoreResult<u64> {
        self.ingest_stage_events_with_transition_and_artifacts(
            run_id,
            attempt_id,
            expected_offset,
            consumed_bytes,
            events,
            transition,
            &[],
        )
    }

    /// Atomically register an incoming gate request AND transition attempt/run to
    /// `WaitingForHuman` if newly created and not under `PausedForTakeover` or terminal (P0-3).
    /// Returns `(record, was_newly_inserted)`.
    pub fn register_gate_and_transition(
        &self,
        gate: &GateRecord,
        now_ms: i64,
    ) -> StoreResult<(GateRecord, bool)> {
        self.with_write_tx(|tx| {
            // Durable closure guard: a closed Run never accepts a NEW gate request, so a late
            // worker gate can not resurrect a human step after abort/archive.
            if run_is_durably_closed(tx, &gate.run_id)? {
                return Ok((gate.clone(), false));
            }

            let existed: Option<String> = tx
                .query_row(
                    "SELECT id FROM gates WHERE id = ?1",
                    params![gate.id],
                    |row| row.get(0),
                )
                .optional()?;
            let record = self.register_gate_request(gate)?;
            let newly_inserted = existed.is_none();

            if newly_inserted && record.status == GateStatus::Pending {
                let current_att_status_s: String = tx.query_row(
                    "SELECT status FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
                    params![record.attempt_id, record.run_id],
                    |row| row.get(0),
                )?;
                let current_att_status: StageAttemptStatus =
                    decode_enum("stage_attempts.status", &current_att_status_s)?;
                if matches!(
                    current_att_status,
                    StageAttemptStatus::Queued
                        | StageAttemptStatus::Running
                        | StageAttemptStatus::WaitingForHuman
                ) {
                    let wait_att = encode_enum(&StageAttemptStatus::WaitingForHuman)?;
                    let wait_run = encode_enum(&RunStatus::WaitingForHuman)?;
                    tx.execute(
                        "UPDATE stage_attempts SET status = ?1 WHERE id = ?2 AND run_id = ?3",
                        params![wait_att, record.attempt_id, record.run_id],
                    )?;
                    // P1: Preserve Run `needs_intervention` / `paused_for_takeover` / terminal states
                    // when a sibling Change registers a worker gate!
                    tx.execute(
                        "UPDATE runs SET status = ?1, updated_at_ms = ?2
                         WHERE id = ?3
                           AND status NOT IN ('needs_intervention', 'paused_for_takeover', 'completed', 'failed', 'cancelled')",
                        params![wait_run, now_ms, record.run_id],
                    )?;
                } else if current_att_status == StageAttemptStatus::Succeeded
                    && record.gate_type == GateType::StageApproval
                {
                    // Stage-boundary approval gate opens AFTER the stage attempt Succeeded:
                    // keep attempt Succeeded while transitioning the Run to WaitingForHuman.
                    let wait_run = encode_enum(&RunStatus::WaitingForHuman)?;
                    tx.execute(
                        "UPDATE runs SET status = ?1, updated_at_ms = ?2
                         WHERE id = ?3
                           AND status NOT IN ('needs_intervention', 'paused_for_takeover', 'completed', 'failed', 'cancelled')",
                        params![wait_run, now_ms, record.run_id],
                    )?;
                }
            }

            Ok((record, newly_inserted))
        })
    }

    /// Mark a resolved gate as durably delivered to its worker `.res.json` file, and
    /// transition attempt/run from `WaitingForHuman` -> `Running` ONLY when no other
    /// pending or undelivered gates remain on that run (P0-4).
    pub fn mark_gate_delivered(&self, gate_id: &str, delivered_at_ms: i64) -> StoreResult<()> {
        self.with_write_tx(|tx| {
            let row: Option<(String, String, String, String)> = tx
                .query_row(
                    "SELECT run_id, attempt_id, gate_type, status FROM gates WHERE id = ?1",
                    params![gate_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            let Some((run_id, attempt_id, gate_type_s, status_s)) = row else {
                return Err(StoreError::NotFound {
                    entity: "gate",
                    id: gate_id.to_string(),
                });
            };
            let gate_type: GateType = decode_enum("gates.gate_type", &gate_type_s)?;
            // P0 #1 (RFC-004 §3.4): Coordinator-only gates NEVER enter worker `.res.json` delivery!
            if gate_type.is_coordinator_only() {
                return Err(StoreError::GateConflict {
                    gate_id: gate_id.to_string(),
                    reason: format!(
                        "coordinator-only gate `{gate_type:?}` cannot be marked worker-delivered"
                    ),
                });
            }
            let status: GateStatus = decode_enum("gates.status", &status_s)?;
            if status != GateStatus::Resolved {
                return Err(StoreError::GateConflict {
                    gate_id: gate_id.to_string(),
                    reason: "only resolved gates can be marked delivered".into(),
                });
            }

            tx.execute(
                "UPDATE gates SET delivered_at_ms = COALESCE(delivered_at_ms, ?1) WHERE id = ?2",
                params![delivered_at_ms, gate_id],
            )?;

            let remaining: i64 = tx.query_row(
                "SELECT COUNT(*) FROM gates
                 WHERE run_id = ?1
                   AND gate_type IN ('ask', 'brief', 'grill')
                   AND (status = 'pending' OR (status = 'resolved' AND delivered_at_ms IS NULL))",
                params![run_id],
                |r| r.get(0),
            )?;

            if remaining == 0 {
                let att_status_s: String = tx.query_row(
                    "SELECT status FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
                    params![attempt_id, run_id],
                    |r| r.get(0),
                )?;
                let att_status: StageAttemptStatus =
                    decode_enum("stage_attempts.status", &att_status_s)?;
                if att_status == StageAttemptStatus::WaitingForHuman {
                    let running_att = encode_enum(&StageAttemptStatus::Running)?;
                    let running_run = encode_enum(&RunStatus::Running)?;
                    tx.execute(
                        "UPDATE stage_attempts SET status = ?1 WHERE id = ?2 AND run_id = ?3",
                        params![running_att, attempt_id, run_id],
                    )?;
                    // P1: Preserve Run `needs_intervention` / `paused_for_takeover` / terminal states
                    // when a sibling Change delivers a worker gate!
                    tx.execute(
                        "UPDATE runs SET status = ?1, updated_at_ms = ?2
                         WHERE id = ?3
                           AND status NOT IN ('needs_intervention', 'paused_for_takeover', 'completed', 'failed', 'cancelled')",
                        params![running_run, delivered_at_ms, run_id],
                    )?;
                }
            }
            Ok(())
        })
    }

    /// List resolved worker-blocking gates (`Ask`/`Brief`/`Grill`) whose `.res.json` file has not
    /// yet been confirmed delivered (explicitly excludes coordinator-owned `StageApproval` — P0 #3).
    pub fn list_undelivered_resolved_gates(&self) -> StoreResult<Vec<GateRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, run_id, attempt_id, gate_type, status, request_json, response_json, created_at_ms, resolved_at_ms
             FROM gates
             WHERE status = 'resolved' AND delivered_at_ms IS NULL
               AND gate_type IN ('ask', 'brief', 'grill')
             ORDER BY resolved_at_ms ASC, id ASC",
        )?;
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

    /// List coordinator-owned `StageApproval` gates that are `Resolved` but not yet consumed by
    /// `FactoryEngine::advance_after_stage_gate` (enables crash recovery — P0 #3).
    pub fn list_unconsumed_resolved_stage_approvals(&self) -> StoreResult<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT run_id, id FROM gates
             WHERE gate_type = 'stage_approval' AND status = 'resolved' AND consumed_at_ms IS NULL
               AND EXISTS (SELECT 1 FROM runs r
                           WHERE r.id = gates.run_id
                             AND r.status NOT IN ('cancelled', 'failed'))
             ORDER BY resolved_at_ms ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        collect_rows(rows)
    }

    /// Check if `gate_id` is an already-consumed `StageApproval` gate with an identical response
    /// (so idempotent HTTP retries return 200 OK instead of 409 Conflict — P0 #3).
    pub fn is_stage_approval_consumed_with_response(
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
        let Some((gt_s, res_s, consumed)) = row else {
            return Ok(false);
        };
        if consumed.is_none() || gt_s != "stage_approval" {
            return Ok(false);
        }
        let stored: Option<serde_json::Value> =
            res_s.as_deref().map(serde_json::from_str).transpose()?;
        Ok(stored.as_ref() == Some(response))
    }

    /// List latest DAG stage attempts with a terminal verdict whose completion has not yet been
    /// consumed by `FactoryEngine` (excludes `manual_m0_launch` and `PausedForTakeover` — P0 #1, #2, #6).
    pub fn list_unconsumed_completed_dag_attempts(&self) -> StoreResult<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT a.run_id, a.id
             FROM stage_attempts a
             JOIN runs r ON r.id = a.run_id
             LEFT JOIN changes c ON c.id = a.change_id
             WHERE a.verdict IS NOT NULL
               AND a.consumed_at_ms IS NULL
               AND COALESCE(a.transition_reason, '') != 'manual_m0_launch'
               AND a.status NOT IN ('paused_for_takeover', 'needs_intervention')
               AND r.status NOT IN ('paused_for_takeover', 'cancelled')
               AND (
                 (a.change_id IS NULL AND r.status != 'needs_intervention')
                 OR (a.change_id IS NOT NULL AND c.status NOT IN ('paused_for_takeover', 'needs_intervention', 'merged', 'superseded', 'cancelled'))
               )
               AND a.id = (
                   SELECT a2.id FROM stage_attempts a2
                   WHERE a2.run_id = a.run_id
                     AND ((a.change_id IS NULL AND a2.change_id IS NULL) OR a2.change_id = a.change_id)
                     AND NOT (a2.stage_id = 'factory-controller-recover' AND a2.consumed_at_ms IS NOT NULL)
                   ORDER BY a2.started_at_ms DESC, a2.rowid DESC LIMIT 1
               )
             ORDER BY a.started_at_ms ASC, a.rowid ASC",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        collect_rows(rows)
    }

    /// Check whether `attempt_id` is still the latest attempt within its `(run_id, change_id)`
    /// scope AND has not been consumed by `FactoryEngine` (P1 & P1 #13).
    pub fn is_attempt_current_and_unconsumed(
        &self,
        run_id: &str,
        attempt_id: &str,
    ) -> StoreResult<bool> {
        let meta: Option<(Option<String>, Option<i64>)> = self
            .conn
            .query_row(
                "SELECT change_id, consumed_at_ms FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
                params![attempt_id, run_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((change_id, None)) = meta else {
            return Ok(false);
        };
        let latest = Self::latest_workflow_attempt_id_tx(&self.conn, run_id, change_id.as_deref())?;
        Ok(latest.as_deref() == Some(attempt_id))
    }

    /// Keep an operator-stopped attempt retryable without consuming a completion or closing siblings.
    pub fn park_operator_attempt(
        &self,
        run_id: &str,
        attempt_id: &str,
        reason: &str,
        now_ms: i64,
    ) -> StoreResult<()> {
        Self::assert_no_run_takeover_tx(&self.conn, run_id)?;
        let recoverable: bool = self.conn.query_row(
            "SELECT EXISTS (
                SELECT 1 FROM stage_attempts a
                LEFT JOIN changes c ON c.id = a.change_id AND c.run_id = a.run_id
                WHERE a.run_id = ?1 AND a.id = ?2
                  AND a.status IN ('running', 'queued', 'waiting_for_external', 'needs_intervention')
                  AND (a.change_id IS NULL OR c.status NOT IN ('merged', 'cancelled', 'superseded'))
             )",
            params![run_id, attempt_id], |row| row.get(0),
        )?;
        if !recoverable
            || !self.is_run_advanceable(run_id)?
            || !self.escalate_run_if_attempt_current_unconsumed(
                run_id,
                attempt_id,
                Some(reason),
                now_ms,
            )?
        {
            return Err(StoreError::TransitionConflict(
                "attempt is stale or not recoverable".into(),
            ));
        }
        Ok(())
    }

    /// Atomically escalate `runs.status = 'needs_intervention'` ONLY if `attempt_id` is STILL
    /// the latest attempt within its `(run_id, change_id)` scope AND unconsumed (P1 & P1 #13),
    /// persisting `reason` on BOTH the stuck `stage_attempts` row and `runs` row (PR 0).
    pub fn escalate_run_if_attempt_current_unconsumed(
        &self,
        run_id: &str,
        attempt_id: &str,
        reason: Option<&str>,
        updated_at_ms: i64,
    ) -> StoreResult<bool> {
        let clean_reason = reason.map(str::trim).filter(|s| !s.is_empty());
        self.with_write_tx(|tx| {
            let meta: Option<(Option<String>, Option<i64>)> = tx
                .query_row(
                    "SELECT change_id, consumed_at_ms FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
                    params![attempt_id, run_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((change_id, None)) = meta else {
                return Ok(false);
            };
            let latest = Self::latest_workflow_attempt_id_tx(tx, run_id, change_id.as_deref())?;
            if latest.as_deref() != Some(attempt_id) {
                return Ok(false);
            }
            if let Some(cid) = change_id.as_deref() {
                tx.execute(
                    "UPDATE changes SET status = 'needs_intervention', updated_at_ms = ?1
                     WHERE id = ?2 AND run_id = ?3 AND status != 'paused_for_takeover'",
                    params![updated_at_ms, cid, run_id],
                )?;
            }
            tx.execute(
                "UPDATE stage_attempts
                 SET status = 'needs_intervention',
                     intervention_reason = COALESCE(?3, intervention_reason)
                 WHERE id = ?1 AND run_id = ?2 AND status != 'paused_for_takeover'",
                params![attempt_id, run_id, clean_reason],
            )?;
            tx.execute(
                "UPDATE runs
                 SET status = 'needs_intervention',
                     intervention_reason = COALESCE(?3, intervention_reason),
                     updated_at_ms = ?1
                 WHERE id = ?2 AND status != 'paused_for_takeover'",
                params![updated_at_ms, run_id, clean_reason],
            )?;
            Ok(true)
        })
    }

    /// Atomically create a brand-new Project + its Repositories using insert-only SQL (P1 #8).
    /// Rejects conflicting existing project slug or duplicate repository slugs cleanly.
    pub fn create_project_with_repositories(
        &self,
        project: &Project,
        repositories: &[Repository],
    ) -> StoreResult<()> {
        self.with_write_tx(|tx| {
            let exists: Option<String> = tx
                .query_row(
                    "SELECT id FROM projects WHERE id = ?1 OR slug = ?2",
                    params![project.id, project.slug],
                    |r| r.get(0),
                )
                .optional()?;
            if exists.is_some() {
                return Err(StoreError::TransitionConflict(format!(
                    "project `{}` already exists",
                    project.slug
                )));
            }
            // P1: Revalidate `project.default_harness_id` atomically inside the write transaction
            // so concurrent harness deletion cannot leave a dangling reference!
            if let Some(ref hid) = project.default_harness_id
                && hid != DEFAULT_HARNESS_ID
            {
                let h_exists: Option<String> = tx
                    .query_row(
                        "SELECT id FROM harness_profiles WHERE id = ?1",
                        params![hid],
                        |row| row.get(0),
                    )
                    .optional()?;
                if h_exists.is_none() {
                    return Err(StoreError::NotFound {
                        entity: "harness_profile",
                        id: hid.clone(),
                    });
                }
            }
            tx.execute(
                "INSERT INTO projects (id, slug, name, workflow_id, memory_root, trust_project_pi, trust_project_workflows, strict_arch_blocking, default_harness_id, pr_plugin_id, created_at_ms, memory_templates_json, tracker_link_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    project.id,
                    project.slug,
                    project.name,
                    project.workflow_id,
                    project.memory_root,
                    bool_to_i64(project.trust_project_pi),
                    bool_to_i64(project.trust_project_workflows),
                    bool_to_i64(project.strict_arch_blocking),
                    project.default_harness_id,
                    project.pr_plugin_id,
                    project.created_at_ms,
                    serde_json::to_string(&normalize_memory_templates(&project.memory_templates)?)?,
                    tracker_link_json(project)?,
                ],
            )?;
            for repo in repositories {
                if let Some(ref url) = repo.git_url {
                    validate_credential_free_git_url(url)?;
                }
                if let Some(ref rel) = repo.rel_path {
                    validate_portable_rel_path(rel)?;
                }
                let paths_json = serde_json::to_string(&repo.in_repo_memory_paths)?;
                let delivery_mode_s = encode_enum(&repo.delivery_mode)?;
                tx.execute(
                    "INSERT INTO repositories (id, project_id, slug, git_url, rel_path, local_path, default_branch, arch_role, in_repo_memory_paths_json, delivery_mode, pr_plugin_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        repo.id,
                        repo.project_id,
                        repo.slug,
                        repo.git_url,
                        repo.rel_path,
                        repo.local_path,
                        repo.default_branch,
                        repo.arch_role,
                        paths_json,
                        delivery_mode_s,
                        repo.pr_plugin_id,
                    ],
                )?;
            }
            Ok(())
        })
    }

    /// Atomically mark a Pending/Accepted memory proposal `Accepted` AND upsert the promoted
    /// `MemoryDoc` into SQLite FTS5 in ONE transaction (rejecting if already `Rejected` — P0 #4).
    pub fn accept_memory_proposal_and_upsert_doc(
        &self,
        proposal_id: &str,
        doc: &MemoryDoc,
    ) -> StoreResult<()> {
        let accepted_s = encode_enum(&MemoryProposalStatus::Accepted)?;
        self.with_write_tx(|tx| {
            let cur_s: Option<String> = tx
                .query_row(
                    "SELECT status FROM memory_proposals WHERE id = ?1",
                    params![proposal_id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(status_s) = cur_s else {
                return Err(StoreError::NotFound {
                    entity: "memory_proposal",
                    id: proposal_id.to_string(),
                });
            };
            let status: MemoryProposalStatus = decode_enum("memory_proposals.status", &status_s)?;
            if status == MemoryProposalStatus::Rejected {
                return Err(StoreError::TransitionConflict(format!(
                    "memory proposal `{proposal_id}` was already rejected"
                )));
            }
            tx.execute(
                "UPDATE memory_proposals SET status = ?1 WHERE id = ?2",
                params![accepted_s, proposal_id],
            )?;
            self.upsert_memory_doc(doc)?;
            Ok(())
        })
    }

    /// Atomically reject a memory proposal ONLY if currently `Pending` (or already `Rejected` — P0 #4).
    pub fn reject_memory_proposal_if_pending(&self, proposal_id: &str) -> StoreResult<()> {
        let rejected_s = encode_enum(&MemoryProposalStatus::Rejected)?;
        self.with_write_tx(|tx| {
            let cur_s: Option<String> = tx
                .query_row(
                    "SELECT status FROM memory_proposals WHERE id = ?1",
                    params![proposal_id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(status_s) = cur_s else {
                return Err(StoreError::NotFound {
                    entity: "memory_proposal",
                    id: proposal_id.to_string(),
                });
            };
            let status: MemoryProposalStatus = decode_enum("memory_proposals.status", &status_s)?;
            if status == MemoryProposalStatus::Accepted {
                return Err(StoreError::TransitionConflict(format!(
                    "memory proposal `{proposal_id}` was already accepted"
                )));
            }
            tx.execute(
                "UPDATE memory_proposals SET status = ?1 WHERE id = ?2",
                params![rejected_s, proposal_id],
            )?;
            Ok(())
        })
    }

    /// Synchronize a full scanned set of Git-backed Memory Layers 0–2 docs into SQLite FTS5,
    /// pruning any previously indexed docs whose files were deleted from disk (P1 #9).
    pub fn replace_synced_memory_docs(&self, docs: &[MemoryDoc]) -> StoreResult<()> {
        self.with_write_tx(|tx| self.replace_synced_memory_docs_tx(tx, docs))
    }

    pub(crate) fn replace_synced_memory_docs_tx(
        &self,
        tx: &rusqlite::Connection,
        docs: &[MemoryDoc],
    ) -> StoreResult<()> {
        let keep_ids: std::collections::BTreeSet<&str> =
            docs.iter().map(|d| d.id.as_str()).collect();
        for doc in docs {
            self.upsert_memory_doc(doc)?;
        }
        let mut stmt = tx.prepare("SELECT id FROM memory_docs")?;
        let existing_ids: Vec<String> = collect_rows(stmt.query_map([], |r| r.get(0))?)?;
        drop(stmt);
        for id in existing_ids {
            if !keep_ids.contains(id.as_str()) {
                tx.execute("DELETE FROM memory_docs WHERE id = ?1", params![id])?;
            }
        }
        Ok(())
    }

    /// Verify inside an active write transaction that every repository's `default_branch` still
    /// matches the branch observed before asynchronous worktree preparation (Phase D P1 #6).
    pub(crate) fn verify_repo_default_branches_tx(
        tx: &rusqlite::Connection,
        expected_repo_branches: &[(String, String)],
    ) -> StoreResult<()> {
        for (repo_id, expected_branch) in expected_repo_branches {
            let live_branch: Option<String> = tx
                .query_row(
                    "SELECT default_branch FROM repositories WHERE id = ?1",
                    params![repo_id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(live_branch) = live_branch else {
                return Err(StoreError::NotFound {
                    entity: "repository",
                    id: repo_id.clone(),
                });
            };
            if live_branch != *expected_branch {
                return Err(StoreError::TransitionConflict(format!(
                    "repository `{repo_id}` default_branch changed concurrently during run creation (`{expected_branch}` -> `{live_branch}`); retry start"
                )));
            }
        }
        Ok(())
    }

    /// Atomically insert a brand-new `Requirement`, `Run` (`Queued`), and initial `StageAttempt` (`Queued`)
    /// using insert-only SQL so colliding IDs never overwrite another run (P0 #3 & P1 #12).
    pub fn create_requirement_run_intent(
        &self,
        requirement: &Requirement,
        run: &Run,
        initial_attempt: &StageAttempt,
    ) -> StoreResult<()> {
        self.create_requirement_run_intent_checked(requirement, run, initial_attempt, &[])
    }

    /// Same as [`Self::create_requirement_run_intent`], plus transactional revalidation of each
    /// repository's observed `default_branch` before persisting the Run (Phase D P1 #6).
    pub fn create_requirement_run_intent_checked(
        &self,
        requirement: &Requirement,
        run: &Run,
        initial_attempt: &StageAttempt,
        expected_repo_branches: &[(String, String)],
    ) -> StoreResult<()> {
        run.workspace.validate()?;
        let offset = validate_safe_offset(initial_attempt.last_event_offset)?;
        let req_repos = serde_json::to_string(&requirement.target_repo_ids)?;
        let req_status = encode_enum(&requirement.status)?;
        let run_status = encode_enum(&run.status)?;
        let ws_json = serde_json::to_string(&run.workspace)?;
        let pr_set_json = serde_json::to_string(&run.pr_set)?;
        let mux_json = initial_attempt
            .mux_handle
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let att_status = encode_enum(&initial_attempt.status)?;
        let verdict = initial_attempt
            .verdict
            .as_ref()
            .map(encode_enum)
            .transpose()?;

        self.with_write_tx(|tx| {
            Self::verify_repo_default_branches_tx(tx, expected_repo_branches)?;
            self.verify_run_workflow_harnesses_exist(run, initial_attempt)?;
            let req_pref_params = serde_json::to_string(&requirement.preferred_workflow_params)?;
            let run_wf_params = serde_json::to_string(&run.workflow_params)?;
            let run_pinned_del = serde_json::to_string(&run.pinned_delivery_modes)?;
            tx.execute(
                "INSERT INTO requirements (id, project_id, slug, title, description, target_repos_json, status, preferred_workflow_params_json, preferred_harness_id, created_at_ms, ephemeral)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    requirement.id,
                    requirement.project_id,
                    requirement.slug,
                    requirement.title,
                    requirement.description,
                    req_repos,
                    req_status,
                    req_pref_params,
                    requirement.preferred_harness_id,
                    requirement.created_at_ms,
                    requirement.ephemeral,
                ],
            )?;
            tx.execute(
                "INSERT INTO runs (id, requirement_id, workflow_id, workflow_yaml, workflow_params_json, pinned_delivery_modes_json, auto_merge_when_green, harness_id, node_id, node_group_id, pinned_work_root, status, current_stage, workspace_json, pr_set_json, archived_at_ms, parent_run_id, created_at_ms, updated_at_ms, ephemeral)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
                params![
                    run.id,
                    run.requirement_id,
                    run.workflow_id,
                    run.workflow_yaml,
                    run_wf_params,
                    run_pinned_del,
                    i64::from(run.auto_merge_when_green),
                    run.harness_id,
                    run.node_id.as_str(),
                    run.node_group_id,
                    run.pinned_work_root,
                    run_status,
                    run.current_stage,
                    ws_json,
                    pr_set_json,
                    run.archived_at_ms,
                    run.parent_run_id,
                    run.created_at_ms,
                    run.updated_at_ms,
                    run.ephemeral,
                ],
            )?;
            self.verify_persona_exists_for_new_attempt(
                &initial_attempt.id,
                initial_attempt.persona_id.as_deref(),
            )?;
            let stage_kind = encode_enum(&initial_attempt.stage_kind)?;
            let board_column = encode_enum(&initial_attempt.board_column)?;
            tx.execute(
                "INSERT INTO stage_attempts (
                    id, run_id, change_id, stage_id, stage_kind, board_column, stage_label,
                    attempt_no, parent_attempt_id, transition_reason,
                    node_id, harness_id, persona_id, mux_handle_json, last_event_offset, status, verdict,
                    outcome_transition, started_at_ms, ended_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
                params![
                    initial_attempt.id,
                    initial_attempt.run_id,
                    initial_attempt.change_id,
                    initial_attempt.stage_id,
                    stage_kind,
                    board_column,
                    initial_attempt.stage_label,
                    initial_attempt.attempt_no,
                    initial_attempt.parent_attempt_id,
                    initial_attempt.transition_reason,
                    initial_attempt.node_id.as_ref().map(NodeId::as_str),
                    initial_attempt.harness_id,
                    initial_attempt.persona_id,
                    mux_json,
                    offset,
                    att_status,
                    verdict,
                    initial_attempt.outcome_transition,
                    initial_attempt.started_at_ms,
                    initial_attempt.ended_at_ms,
                ],
            )?;
            Ok(())
        })
    }

    /// Record a launch failure atomically if bundle/harness/mux fails before finalization (P0 #3).
    /// P0 #1: If `admitted_at_ms IS NOT NULL` (meaning spawn succeeded and post-spawn quarantine
    /// retained the reservation!), mark the attempt `NeedsIntervention` (preserving `admitted_at_ms`!)
    /// instead of `Failed` so the occupied Node slot is NEVER silently lost!
    pub fn record_attempt_launch_failure(
        &self,
        run_id: &str,
        attempt_id: &str,
        failed_at_ms: i64,
    ) -> StoreResult<()> {
        let failed_att = encode_enum(&StageAttemptStatus::Failed)?;
        let ni_att = encode_enum(&StageAttemptStatus::NeedsIntervention)?;
        let failed_run = encode_enum(&RunStatus::NeedsIntervention)?;
        self.with_write_tx(|tx| {
            tx.execute(
                "UPDATE stage_attempts
                 SET status = CASE
                     WHEN status = 'queued' AND admitted_at_ms IS NOT NULL THEN ?1
                     WHEN status = 'queued' THEN ?2
                     ELSE status
                 END,
                     ended_at_ms = COALESCE(ended_at_ms, ?3)
                 WHERE id = ?4 AND run_id = ?5",
                params![ni_att, failed_att, failed_at_ms, attempt_id, run_id],
            )?;
            tx.execute(
                "UPDATE runs
                 SET status = CASE WHEN status = 'queued' THEN ?1 ELSE status END,
                     updated_at_ms = ?2
                 WHERE id = ?3",
                params![failed_run, failed_at_ms, run_id],
            )?;
            Ok(())
        })
    }

    /// Insert-only / decision-preserving memory proposal registration (P1 #10).
    /// Never overwrites an existing proposal's human decision (`Accepted`/`Rejected`) or another run's proposal.
    pub fn register_memory_proposal_idempotent(
        &self,
        proposal: &MemoryProposal,
    ) -> StoreResult<MemoryProposal> {
        let layer = encode_enum(&proposal.target_layer)?;
        let status = encode_enum(&proposal.status)?;
        struct ExistingProposalRow {
            run_id: String,
            layer: String,
            scope_id: String,
            target_path: String,
            rationale: String,
            diff_markdown: String,
            status: String,
            created_at_ms: i64,
        }
        self.with_write_tx(|tx| {
            let existing: Option<ExistingProposalRow> = tx
                .query_row(
                    "SELECT run_id, target_layer, scope_id, target_path, rationale, diff_markdown, status, created_at_ms
                     FROM memory_proposals WHERE id = ?1",
                    params![proposal.id],
                    |r| {
                        Ok(ExistingProposalRow {
                            run_id: r.get(0)?,
                            layer: r.get(1)?,
                            scope_id: r.get(2)?,
                            target_path: r.get(3)?,
                            rationale: r.get(4)?,
                            diff_markdown: r.get(5)?,
                            status: r.get(6)?,
                            created_at_ms: r.get(7)?,
                        })
                    },
                )
                .optional()?;

            if let Some(ex) = existing {
                if ex.run_id != proposal.run_id {
                    return Err(StoreError::TransitionConflict(format!(
                        "memory proposal `{}` already belongs to run `{}`",
                        proposal.id, ex.run_id
                    )));
                }
                return Ok(MemoryProposal {
                    id: proposal.id.clone(),
                    run_id: ex.run_id,
                    target_layer: decode_enum("memory_proposals.target_layer", &ex.layer)?,
                    scope_id: ex.scope_id,
                    target_path: ex.target_path,
                    rationale: ex.rationale,
                    diff_markdown: ex.diff_markdown,
                    status: decode_enum("memory_proposals.status", &ex.status)?,
                    created_at_ms: ex.created_at_ms,
                });
            }

            tx.execute(
                "INSERT INTO memory_proposals (id, run_id, target_layer, scope_id, target_path, rationale, diff_markdown, status, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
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
            Ok(proposal.clone())
        })
    }

    /// Atomically consume a completed latest stage attempt and transition to a child `StageAttempt`
    /// (verifying single-consumption, latest attempt, non-takeover, and zero outstanding gates — P0 #2 & #3).
    #[allow(clippy::too_many_arguments)]
    pub fn transition_completed_attempt_to_next(
        &self,
        run_id: &str,
        parent_attempt_id: &str,
        next_attempt: &StageAttempt,
        pr_set: Option<&[PrSetEntry]>,
        artifacts: &[ArtifactRecord],
        proposals: &[MemoryProposal],
        now_ms: i64,
    ) -> StoreResult<()> {
        let offset = validate_safe_offset(next_attempt.last_event_offset)?;
        let att_status = encode_enum(&next_attempt.status)?;
        let queued_run = encode_enum(&RunStatus::Queued)?;
        let pr_json = pr_set.map(serde_json::to_string).transpose()?;

        self.with_write_tx(|tx| {
            verify_consumable_parent_attempt(tx, run_id, parent_attempt_id)?;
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
            let stage_kind = encode_enum(&next_attempt.stage_kind)?;
            let board_column = encode_enum(&next_attempt.board_column)?;
            self.verify_persona_exists_for_new_attempt(
                &next_attempt.id,
                next_attempt.persona_id.as_deref(),
            )?;
            tx.execute(
                "INSERT INTO stage_attempts (
                    id, run_id, change_id, stage_id, stage_kind, board_column, stage_label,
                    attempt_no, parent_attempt_id, transition_reason,
                    node_id, harness_id, persona_id, mux_handle_json, last_event_offset, status, verdict,
                    outcome_transition, started_at_ms, ended_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, NULL, ?14, ?15, NULL, NULL, ?16, NULL)",
                params![
                    next_attempt.id,
                    next_attempt.run_id,
                    next_attempt.change_id,
                    next_attempt.stage_id,
                    stage_kind,
                    board_column,
                    next_attempt.stage_label,
                    next_attempt.attempt_no,
                    next_attempt.parent_attempt_id,
                    next_attempt.transition_reason,
                    next_attempt.node_id.as_ref().map(NodeId::as_str),
                    next_attempt.harness_id,
                    next_attempt.persona_id,
                    offset,
                    att_status,
                    next_attempt.started_at_ms,
                ],
            )?;
            if let Some(ref cid) = next_attempt.change_id {
                let rev_inc = i64::from(crate::v2::is_remediation_implement_attempt(next_attempt));
                tx.execute(
                    "UPDATE changes
                     SET current_stage = ?1,
                         review_cycle_count = review_cycle_count + ?4,
                         updated_at_ms = ?2
                     WHERE id = ?3 AND run_id = ?5",
                    params![next_attempt.stage_id, now_ms, cid, rev_inc, run_id],
                )?;
            }
            if let Some(ref pj) = pr_json {
                tx.execute(
                    "UPDATE runs SET status = ?1, current_stage = ?2, pr_set_json = ?3, updated_at_ms = ?4 WHERE id = ?5",
                    params![queued_run, next_attempt.stage_id, pj, now_ms, run_id],
                )?;
            } else {
                tx.execute(
                    "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                    params![queued_run, next_attempt.stage_id, now_ms, run_id],
                )?;
            }
            Ok(())
        })
    }

    /// Atomically consume a completed latest stage attempt and open its `StageApproval` gate (P0 #2 & #3).
    #[allow(clippy::too_many_arguments)]
    pub fn transition_completed_attempt_to_gate(
        &self,
        run_id: &str,
        parent_attempt_id: &str,
        gate: &GateRecord,
        pr_set: Option<&[PrSetEntry]>,
        artifacts: &[ArtifactRecord],
        proposals: &[MemoryProposal],
        now_ms: i64,
    ) -> StoreResult<GateRecord> {
        let pr_json = pr_set.map(serde_json::to_string).transpose()?;
        let wait_req = encode_enum(&RequirementStatus::WaitingForHuman)?;

        self.with_write_tx(|tx| {
            verify_consumable_parent_attempt(tx, run_id, parent_attempt_id)?;
            for art in artifacts {
                self.upsert_artifact(art)?;
            }
            for prop in proposals {
                self.register_memory_proposal_idempotent(prop)?;
            }
            if let Some(ref pj) = pr_json {
                tx.execute(
                    "UPDATE runs SET pr_set_json = ?1, updated_at_ms = ?2 WHERE id = ?3",
                    params![pj, now_ms, run_id],
                )?;
            }
            tx.execute(
                "UPDATE stage_attempts SET consumed_at_ms = ?1 WHERE id = ?2 AND run_id = ?3",
                params![now_ms, parent_attempt_id, run_id],
            )?;
            let (record, _) = self.register_gate_and_transition(gate, now_ms)?;
            tx.execute(
                "UPDATE requirements SET status = ?1 WHERE id = (SELECT requirement_id FROM runs WHERE id = ?2)",
                params![wait_req, run_id],
            )?;
            Ok(record)
        })
    }

    /// Atomically consume a completed latest stage attempt into a terminal or escalated run status.
    #[allow(clippy::too_many_arguments)]
    pub fn transition_completed_attempt_terminal(
        &self,
        run_id: &str,
        parent_attempt_id: &str,
        run_status: RunStatus,
        req_status: RequirementStatus,
        pr_set: Option<&[PrSetEntry]>,
        artifacts: &[ArtifactRecord],
        proposals: &[MemoryProposal],
        now_ms: i64,
    ) -> StoreResult<()> {
        let run_status_s = encode_enum(&run_status)?;
        let req_status_s = encode_enum(&req_status)?;
        let pr_json = pr_set.map(serde_json::to_string).transpose()?;

        self.with_write_tx(|tx| {
            verify_consumable_parent_attempt(tx, run_id, parent_attempt_id)?;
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
            if let Some(ref pj) = pr_json {
                tx.execute(
                    "UPDATE runs
                     SET status = ?1,
                         pr_set_json = ?2,
                         intervention_reason = CASE WHEN ?1 = 'needs_intervention' THEN intervention_reason ELSE NULL END,
                         updated_at_ms = ?3
                     WHERE id = ?4",
                    params![run_status_s, pj, now_ms, run_id],
                )?;
            } else {
                tx.execute(
                    "UPDATE runs
                     SET status = ?1,
                         intervention_reason = CASE WHEN ?1 = 'needs_intervention' THEN intervention_reason ELSE NULL END,
                         updated_at_ms = ?2
                     WHERE id = ?3",
                    params![run_status_s, now_ms, run_id],
                )?;
            }
            tx.execute(
                "UPDATE requirements SET status = ?1 WHERE id = (SELECT requirement_id FROM runs WHERE id = ?2)",
                params![req_status_s, run_id],
            )?;
            Ok(())
        })
    }

    /// Pre-check whether `parent_attempt_id` is currently consumable (latest, unconsumed,
    /// non-takeover, zero outstanding gates) before doing external side effects like artifact writes.
    pub fn check_attempt_consumable(
        &self,
        run_id: &str,
        parent_attempt_id: &str,
    ) -> StoreResult<()> {
        verify_consumable_parent_attempt(&self.conn, run_id, parent_attempt_id)
    }

    /// Load & validate a persisted `Resolved` `StageApproval` gate (must not be pending, cancelled,
    /// or already consumed, AND its attempt must have `Succeeded` with `Pass` and been consumed by
    /// the coordinator completion transition — P0 #1).
    pub fn load_consumable_stage_approval_gate(
        &self,
        run_id: &str,
        gate_id: &str,
    ) -> StoreResult<(GateRecord, bool)> {
        struct ConsumableGateRow {
            run_id: String,
            attempt_id: String,
            gate_type_s: String,
            status_s: String,
            req_s: String,
            res_s: Option<String>,
            created_at_ms: i64,
            resolved_at_ms: Option<i64>,
            consumed_at_ms: Option<i64>,
        }
        let row: Option<ConsumableGateRow> = self
            .conn
            .query_row(
                "SELECT run_id, attempt_id, gate_type, status, request_json, response_json, created_at_ms, resolved_at_ms, consumed_at_ms
                 FROM gates WHERE id = ?1",
                params![gate_id],
                |r| {
                    Ok(ConsumableGateRow {
                        run_id: r.get(0)?,
                        attempt_id: r.get(1)?,
                        gate_type_s: r.get(2)?,
                        status_s: r.get(3)?,
                        req_s: r.get(4)?,
                        res_s: r.get(5)?,
                        created_at_ms: r.get(6)?,
                        resolved_at_ms: r.get(7)?,
                        consumed_at_ms: r.get(8)?,
                    })
                },
            )
            .optional()?;

        let Some(g) = row else {
            return Err(StoreError::NotFound {
                entity: "gate",
                id: gate_id.to_string(),
            });
        };
        if g.run_id != run_id {
            return Err(StoreError::TransitionConflict(format!(
                "gate `{gate_id}` belongs to run `{}`, not `{run_id}`",
                g.run_id
            )));
        }
        let gate_type: GateType = decode_enum("gates.gate_type", &g.gate_type_s)?;
        if gate_type != GateType::StageApproval {
            return Err(StoreError::TransitionConflict(format!(
                "gate `{gate_id}` has type `{gate_type:?}`, expected `StageApproval`"
            )));
        }
        let status: GateStatus = decode_enum("gates.status", &g.status_s)?;
        if status != GateStatus::Resolved {
            return Err(StoreError::TransitionConflict(format!(
                "gate `{gate_id}` is `{status:?}`, must be `Resolved` before advancing"
            )));
        }
        if g.consumed_at_ms.is_some() {
            return Err(StoreError::TransitionConflict(format!(
                "gate `{gate_id}` has already been consumed"
            )));
        }
        let response: serde_json::Value = g
            .res_s
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .ok_or_else(|| {
                StoreError::TransitionConflict(format!("gate `{gate_id}` lacks response payload"))
            })?;
        let approved = response
            .get("approved")
            .and_then(|v| v.as_bool())
            .ok_or_else(|| {
                StoreError::TransitionConflict(format!(
                    "gate `{gate_id}` response missing boolean `approved` decision"
                ))
            })?;

        // Verify the gated attempt completed with Succeeded + Pass and was consumed into this boundary gate (P0).
        verify_stage_approval_attempt_binding(&self.conn, run_id, &g.attempt_id, gate_id)?;

        let record = GateRecord {
            id: gate_id.to_string(),
            run_id: g.run_id,
            attempt_id: g.attempt_id,
            gate_type,
            status,
            request: serde_json::from_str(&g.req_s)?,
            response: Some(response),
            created_at_ms: g.created_at_ms,
            resolved_at_ms: g.resolved_at_ms,
        };
        Ok((record, approved))
    }

    /// Atomically consume a verified `Resolved` `StageApproval` gate and either launch the
    /// next/revised `StageAttempt` OR mark the run `Completed` (P0 #1 & #2).
    pub fn consume_stage_gate_and_transition(
        &self,
        run_id: &str,
        gate_id: &str,
        next_attempt: Option<&StageAttempt>,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.consume_stage_gate_and_transition_with_prompt(
            run_id,
            gate_id,
            next_attempt,
            None,
            now_ms,
        )
    }

    /// Atomically consume a resolved `StageApproval` gate, insert the successor attempt (if any),
    /// and persist an optional steering prompt in `recovery_context_json` inside the SAME SQLite
    /// transaction (Phase D1 #6).
    pub fn consume_stage_gate_and_transition_with_prompt(
        &self,
        run_id: &str,
        gate_id: &str,
        next_attempt: Option<&StageAttempt>,
        recovery_prompt: Option<&str>,
        now_ms: i64,
    ) -> StoreResult<()> {
        let recovery_json = recovery_prompt.map(|p| serde_json::json!({ "prompt": p }).to_string());
        self.with_write_tx(|tx| {
            let run_status_s: String = tx.query_row(
                "SELECT status FROM runs WHERE id = ?1",
                params![run_id],
                |r| r.get(0),
            )?;
            let run_status: RunStatus = decode_enum("runs.status", &run_status_s)?;
            if run_status == RunStatus::PausedForTakeover {
                return Err(StoreError::TransitionConflict(
                    "cannot advance gate while run is PausedForTakeover".into(),
                ));
            }

            let row: Option<(String, String, String, String, Option<i64>)> = tx
                .query_row(
                    "SELECT run_id, attempt_id, gate_type, status, consumed_at_ms FROM gates WHERE id = ?1",
                    params![gate_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()?;
            let Some((g_run, g_att, g_type_s, g_status_s, g_consumed)) = row else {
                return Err(StoreError::NotFound {
                    entity: "gate",
                    id: gate_id.to_string(),
                });
            };
            if g_run != run_id
                || decode_enum::<GateType>("gates.gate_type", &g_type_s)? != GateType::StageApproval
                || decode_enum::<GateStatus>("gates.status", &g_status_s)? != GateStatus::Resolved
                || g_consumed.is_some()
            {
                return Err(StoreError::TransitionConflict(format!(
                    "gate `{gate_id}` is not consumable"
                )));
            }

            // Ensure the gated attempt is still the latest workflow attempt (ignoring already-consumed
            // offside `factory-controller-recover` rows — PR 0 P1 #7) AND succeeded/passed/consumed (P0).
            let latest_att_id = Self::latest_workflow_attempt_id_tx(tx, run_id, None)?
                .ok_or_else(|| StoreError::NotFound {
                    entity: "stage_attempt",
                    id: g_att.clone(),
                })?;
            if latest_att_id != g_att {
                return Err(StoreError::TransitionConflict(format!(
                    "gate `{gate_id}` belongs to stale attempt `{g_att}` (latest is `{latest_att_id}`)"
                )));
            }
            verify_stage_approval_attempt_binding(tx, run_id, &g_att, gate_id)?;

            let affected = tx.execute(
                "UPDATE gates
                 SET consumed_at_ms = ?1, delivered_at_ms = COALESCE(delivered_at_ms, ?1)
                 WHERE id = ?2 AND consumed_at_ms IS NULL AND status = 'resolved'",
                params![now_ms, gate_id],
            )?;
            if affected != 1 {
                return Err(StoreError::TransitionConflict(format!(
                    "gate `{gate_id}` was concurrently consumed"
                )));
            }

            if let Some(att) = next_attempt {
                let offset = validate_safe_offset(att.last_event_offset)?;
                let att_status = encode_enum(&att.status)?;
                let queued_run = encode_enum(&RunStatus::Queued)?;
                let active_req = encode_enum(&RequirementStatus::Active)?;
                let stage_kind = encode_enum(&att.stage_kind)?;
                self.verify_persona_exists_for_new_attempt(&att.id, att.persona_id.as_deref())?;
                let board_column = encode_enum(&att.board_column)?;
                tx.execute(
                    "INSERT INTO stage_attempts (
                        id, run_id, change_id, stage_id, stage_kind, board_column, stage_label,
                        attempt_no, parent_attempt_id, transition_reason,
                        node_id, harness_id, persona_id, mux_handle_json, last_event_offset, status, verdict,
                        outcome_transition, started_at_ms, ended_at_ms
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, NULL, ?14, ?15, NULL, NULL, ?16, NULL)",
                    params![
                        att.id,
                        att.run_id,
                        att.change_id,
                        att.stage_id,
                        stage_kind,
                        board_column,
                        att.stage_label,
                        att.attempt_no,
                        att.parent_attempt_id,
                        att.transition_reason,
                        att.node_id.as_ref().map(NodeId::as_str),
                        att.harness_id,
                        att.persona_id,
                        offset,
                        att_status,
                        att.started_at_ms,
                    ],
                )?;
                if let Some(ref rec_json) = recovery_json {
                    tx.execute(
                        "UPDATE stage_attempts SET recovery_context_json = ?1 WHERE id = ?2",
                        params![rec_json, att.id],
                    )?;
                }
                tx.execute(
                    "UPDATE runs SET status = ?1, current_stage = ?2, updated_at_ms = ?3 WHERE id = ?4",
                    params![queued_run, att.stage_id, now_ms, run_id],
                )?;
                tx.execute(
                    "UPDATE requirements SET status = ?1 WHERE id = (SELECT requirement_id FROM runs WHERE id = ?2)",
                    params![active_req, run_id],
                )?;
            } else {
                let done_run = encode_enum(&RunStatus::Completed)?;
                let done_req = encode_enum(&RequirementStatus::Completed)?;
                tx.execute(
                    "UPDATE runs SET status = ?1, updated_at_ms = ?2 WHERE id = ?3",
                    params![done_run, now_ms, run_id],
                )?;
                tx.execute(
                    "UPDATE requirements SET status = ?1 WHERE id = (SELECT requirement_id FROM runs WHERE id = ?2)",
                    params![done_req, run_id],
                )?;
            }
            Ok(())
        })
    }

    /// Atomically attach `mux_handle` after spawn completes and transition `Queued` -> `Running`
    /// WITHOUT overwriting any lifecycle transition (e.g. `PausedForTakeover` or terminal verdict)
    /// already ingested by the watcher while spawn was in flight (P0-2).
    pub fn finalize_stage_launch(
        &self,
        run_id: &str,
        attempt_id: &str,
        mux_handle: &MuxHandle,
        started_at_ms: i64,
    ) -> StoreResult<()> {
        let mux_json = serde_json::to_string(mux_handle)?;
        let running_att = encode_enum(&StageAttemptStatus::Running)?;
        let running_run = encode_enum(&RunStatus::Running)?;
        self.with_write_tx(|tx| {
            // P1: Clear pre-spawn reservation markers once `mux_handle_json` & `Running` status
            // are durably committed, so a subsequent confirmed `Exited`/`Missing` escalation to
            // `NeedsIntervention` immediately frees the Node capacity slot!
            let affected = tx.execute(
                "UPDATE stage_attempts
                 SET mux_handle_json = ?1,
                     admitted_at_ms = NULL,
                     spawn_started_at_ms = NULL,
                     status = CASE WHEN status = 'queued' THEN ?2 ELSE status END
                 WHERE id = ?3 AND run_id = ?4",
                params![mux_json, running_att, attempt_id, run_id],
            )?;
            if affected == 0 {
                return Err(StoreError::NotFound {
                    entity: "stage_attempt",
                    id: format!("{run_id}/{attempt_id}"),
                });
            }
            tx.execute(
                "UPDATE runs
                 SET status = CASE WHEN status IN ('queued', 'waiting_for_external') THEN ?1 ELSE status END,
                     updated_at_ms = ?2
                 WHERE id = ?3",
                params![running_run, started_at_ms, run_id],
            )?;
            // P0 #1 & P2 #11: Transition Change status -> `running` strictly when spawn succeeds
            // (and promote `RunStatus::WaitingForExternal` -> `Running` inside the SAME tx while
            // strictly preserving `paused_for_takeover`, `needs_intervention`, `waiting_for_human`!).
            tx.execute(
                "UPDATE changes
                 SET status = 'running', updated_at_ms = ?1
                 WHERE id = (SELECT change_id FROM stage_attempts WHERE id = ?2 AND change_id IS NOT NULL)
                   AND status IN ('queued', 'waiting_for_external', 'waiting_for_human')",
                params![started_at_ms, attempt_id],
            )?;
            Ok(())
        })
    }

    /// Return all gate IDs for `run_id` that are either still `pending` or `resolved`
    /// List worker-delivered gates (`Ask`/`Brief`/`Grill`) that are pending or awaiting `.res.json`
    /// delivery — explicitly excludes ALL coordinator-only gates (`StageApproval`, `HumanStageDecision`)
    /// so pending coordinator gates never contaminate worker lifecycle projection (RFC-004 §3.4 & P1 #1).
    pub fn list_outstanding_gate_ids(&self, run_id: &str) -> StoreResult<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT id FROM gates
             WHERE run_id = ?1
               AND gate_type IN ('ask', 'brief', 'grill')
               AND (status = 'pending' OR (status = 'resolved' AND delivered_at_ms IS NULL))
             ORDER BY created_at_ms ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![run_id], |row| row.get(0))?;
        collect_rows(rows)
    }

    /// Atomically establish a durable `PausedForTakeover` lease on `attempt_id` (plus its owning
    /// Change if Change-scoped, and Run) BEFORE delivering raw PTY input to a live Pi pane so no
    /// concurrent auto-advance or completed-stage cleanup can race the operator (PR 2 P0 #1).
    pub fn mark_attempt_paused_for_takeover_atomic(
        &self,
        run_id: &str,
        attempt_id: &str,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.with_write_tx(|tx| {
            struct TakeoverTarget {
                change_id: Option<String>,
                status: String,
                verdict: Option<String>,
                exited: Option<i64>,
                mux_handle_json: Option<String>,
            }
            let row: Option<TakeoverTarget> = tx
                .query_row(
                    "SELECT change_id, status, verdict, process_exited_at_ms, mux_handle_json
                     FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
                    params![attempt_id, run_id],
                    |r| {
                        Ok(TakeoverTarget {
                            change_id: r.get(0)?,
                            status: r.get(1)?,
                            verdict: r.get(2)?,
                            exited: r.get(3)?,
                            mux_handle_json: r.get(4)?,
                        })
                    },
                )
                .optional()?;
            let Some(t) = row else {
                return Err(StoreError::NotFound {
                    entity: "stage_attempt",
                    id: attempt_id.to_string(),
                });
            };
            if t.exited.is_some()
                || t.verdict.is_some()
                || t.mux_handle_json.is_none()
                || matches!(t.status.as_str(), "succeeded" | "failed" | "aborted")
            {
                return Err(StoreError::TransitionConflict(format!(
                    "stage attempt `{attempt_id}` is already completed or closed (`status={}`, `verdict={:?}`)",
                    t.status, t.verdict
                )));
            }
            let run_status: Option<String> = tx
                .query_row(
                    "SELECT status FROM runs WHERE id = ?1",
                    params![run_id],
                    |r| r.get(0),
                )
                .optional()?;
            if matches!(
                run_status.as_deref(),
                None | Some("completed" | "failed" | "cancelled")
            ) {
                return Err(StoreError::TransitionConflict(format!(
                    "run `{run_id}` is already terminal"
                )));
            }
            tx.execute(
                "UPDATE stage_attempts SET status = 'paused_for_takeover' WHERE id = ?1 AND run_id = ?2",
                params![attempt_id, run_id],
            )?;
            if let Some(ref cid) = t.change_id {
                tx.execute(
                    "UPDATE changes SET status = 'paused_for_takeover', updated_at_ms = ?1
                     WHERE id = ?2 AND run_id = ?3
                       AND status NOT IN ('merged', 'superseded', 'cancelled')",
                    params![now_ms, cid, run_id],
                )?;
            }
            tx.execute(
                "UPDATE runs
                 SET status = 'paused_for_takeover',
                     intervention_reason = NULL,
                     updated_at_ms = ?1
                 WHERE id = ?2",
                params![now_ms, run_id],
            )?;
            Ok(())
        })
    }

    /// List persisted telemetry events for a single stage attempt (ordered chronologically).
    pub fn list_attempt_telemetry_events(
        &self,
        attempt_id: &str,
    ) -> StoreResult<Vec<HarnessEvent>> {
        let mut stmt = self.conn.prepare(
            "SELECT event_json FROM telemetry_events WHERE attempt_id = ?1 ORDER BY ts_ms ASC, id ASC",
        )?;
        let mut rows = stmt.query(params![attempt_id])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let raw: String = row.get(0)?;
            out.push(serde_json::from_str(&raw)?);
        }
        Ok(out)
    }

    /// List at most the most recent `limit` telemetry events for `attempt_id` in chronological order,
    /// returning `(events, truncated)` without loading unbounded event history (PR 2 P1 #3).
    pub fn list_attempt_telemetry_events_tail(
        &self,
        attempt_id: &str,
        limit: usize,
    ) -> StoreResult<(Vec<HarnessEvent>, bool)> {
        let fetch_limit = i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX);
        let mut stmt = self.conn.prepare(
            "SELECT event_json FROM telemetry_events
             WHERE attempt_id = ?1
             ORDER BY ts_ms DESC, id DESC
             LIMIT ?2",
        )?;
        let mut rows = stmt.query(params![attempt_id, fetch_limit])?;
        let mut rev_out = Vec::with_capacity(limit.min(1024));
        while let Some(row) = rows.next()? {
            let raw: String = row.get(0)?;
            rev_out.push(serde_json::from_str(&raw)?);
        }
        let truncated = rev_out.len() > limit;
        if truncated {
            rev_out.truncate(limit);
        }
        rev_out.reverse();
        Ok((rev_out, truncated))
    }

    /// Atomically persist a pre-spawn launch intent (`Project` if new, `Repository` if new,
    /// `Requirement`, `Run`, `StageAttempt`) in ONE `IMMEDIATE` transaction without overwriting
    /// existing project policy or conflicting repository paths (P1-6 & P1-8).
    pub fn persist_launch_intent(
        &self,
        default_project: &Project,
        repo: &Repository,
        requirement: &Requirement,
        run: &Run,
        attempt: &StageAttempt,
    ) -> StoreResult<Project> {
        run.workspace.validate()?;
        self.with_write_tx(|tx| {
            let existing_proj: Option<Project> = tx
                .query_row(
                    "SELECT id, slug, name, workflow_id, memory_root, trust_project_pi, trust_project_workflows, strict_arch_blocking, pr_auto_reply, default_harness_id, pr_plugin_id, created_at_ms, memory_templates_json, tracker_link_json
                     FROM projects WHERE slug = ?1",
                    params![default_project.slug],
                    |row| {
                        Ok(Project {
                            id: row.get(0)?,
                            slug: row.get(1)?,
                            name: row.get(2)?,
                            workflow_id: row.get(3)?,
                            memory_root: row.get(4)?,
                            trust_project_pi: row.get::<_, i64>(5)? != 0,
                            trust_project_workflows: row.get::<_, i64>(6)? != 0,
                            strict_arch_blocking: row.get::<_, i64>(7)? != 0,
                            pr_auto_reply: row.get::<_, i64>(8)? != 0,
                            default_harness_id: row.get(9)?,
                            pr_plugin_id: row.get(10)?,
                            created_at_ms: row.get(11)?,
                            memory_templates: serde_json::from_str(&row.get::<_,String>(12)?).map_err(|err| rusqlite::Error::FromSqlConversionFailure(12, rusqlite::types::Type::Text, Box::new(err)))?,
                            tracker_link: row.get::<_,Option<String>>(13)?.as_deref().map(serde_json::from_str).transpose().map_err(|err| rusqlite::Error::FromSqlConversionFailure(13, rusqlite::types::Type::Text, Box::new(err)))?,
                            workflow_param_defaults: Default::default(),
                        })
                    },
                )
                .optional()?;

            let project = match existing_proj {
                Some(p) => p,
                None => {
                    self.upsert_project(default_project)?;
                    default_project.clone()
                }
            };

            // P1 #9: Look up existing repository by canonical (project_id, slug),
            // (project_id, local_path), or repo.id, and reuse its persisted UUID ID
            // throughout requirement & workspace!
            let existing_repo: Option<(String, String)> = tx
                .query_row(
                    "SELECT id, local_path FROM repositories WHERE project_id = ?1 AND slug = ?2",
                    params![project.id, repo.slug],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .or(tx
                    .query_row(
                        "SELECT id, local_path FROM repositories WHERE project_id = ?1 AND local_path = ?2",
                        params![project.id, repo.local_path],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?)
                .or(tx
                    .query_row(
                        "SELECT id, local_path FROM repositories WHERE id = ?1",
                        params![repo.id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?);

            let resolved_repo_id = if let Some((existing_id, prev_path)) = existing_repo {
                if prev_path != repo.local_path {
                    return Err(StoreError::GateConflict {
                        gate_id: existing_id,
                        reason: format!(
                            "repository `{}` already registered at `{prev_path}`",
                            repo.slug
                        ),
                    });
                }
                existing_id
            } else {
                let mut repo_owned = repo.clone();
                repo_owned.project_id = project.id.clone();
                self.upsert_repository(&repo_owned)?;
                repo_owned.id
            };

            let mut req_owned = requirement.clone();
            req_owned.project_id = project.id.clone();
            for rid in &mut req_owned.target_repo_ids {
                if *rid == repo.id {
                    *rid = resolved_repo_id.clone();
                }
            }
            let mut run_owned = run.clone();
            for wt in &mut run_owned.workspace.repos {
                if wt.repo_id == repo.id {
                    wt.repo_id = resolved_repo_id.clone();
                }
            }
            self.verify_run_workflow_harnesses_exist(&run_owned, attempt)?;
            self.upsert_requirement(&req_owned)?;
            self.upsert_run(&run_owned)?;
            self.upsert_stage_attempt(attempt)?;
            Ok(project)
        })
    }

    pub fn list_stage_attempts(&self, run_id: Option<&str>) -> StoreResult<Vec<StageAttempt>> {
        let sql = if run_id.is_some() {
            "SELECT id, run_id, change_id, stage_id, stage_kind, board_column, stage_label,
                    attempt_no, parent_attempt_id, transition_reason,
                    node_id, harness_id, persona_id, mux_handle_json, last_event_offset, status, verdict,
                    outcome_transition, intervention_reason, started_at_ms, ended_at_ms
             FROM stage_attempts WHERE run_id = ?1 ORDER BY started_at_ms ASC, rowid ASC"
        } else {
            "SELECT id, run_id, change_id, stage_id, stage_kind, board_column, stage_label,
                    attempt_no, parent_attempt_id, transition_reason,
                    node_id, harness_id, persona_id, mux_handle_json, last_event_offset, status, verdict,
                    outcome_transition, intervention_reason, started_at_ms, ended_at_ms
             FROM stage_attempts ORDER BY started_at_ms ASC, rowid ASC"
        };
        let mut stmt = self.conn.prepare(sql)?;
        let mut rows = if let Some(rid) = run_id {
            stmt.query(params![rid])?
        } else {
            stmt.query([])?
        };
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let stage_kind_s: String = row.get(4)?;
            let board_col_s: String = row.get(5)?;
            let node_s: Option<String> = row.get(10)?;
            let harness_id: Option<String> = row.get(11)?;
            let mux_s: Option<String> = row.get(13)?;
            let offset_i64: i64 = row.get(14)?;
            let status_s: String = row.get(15)?;
            let verdict_s: Option<String> = row.get(16)?;
            out.push(StageAttempt {
                id: row.get(0)?,
                run_id: row.get(1)?,
                change_id: row.get(2)?,
                stage_id: row.get(3)?,
                stage_kind: decode_enum("stage_attempts.stage_kind", &stage_kind_s)?,
                board_column: decode_enum("stage_attempts.board_column", &board_col_s)?,
                stage_label: row.get(6)?,
                attempt_no: row.get(7)?,
                parent_attempt_id: row.get(8)?,
                transition_reason: row.get(9)?,
                node_id: node_s.map(NodeId),
                harness_id,
                persona_id: row.get(12)?,
                mux_handle: mux_s.map(|s| serde_json::from_str(&s)).transpose()?,
                last_event_offset: offset_i64.max(0) as u64,
                status: decode_enum("stage_attempts.status", &status_s)?,
                verdict: verdict_s
                    .map(|s| decode_enum("stage_attempts.verdict", &s))
                    .transpose()?,
                outcome_transition: row.get(17)?,
                intervention_reason: row.get(18)?,
                started_at_ms: row.get(19)?,
                ended_at_ms: row.get(20)?,
            });
        }
        Ok(out)
    }

    pub fn upsert_artifact(&self, artifact: &ArtifactRecord) -> StoreResult<()> {
        if !artifact.has_valid_sha256() {
            return Err(StoreError::InvalidArtifactDigest {
                artifact_id: artifact.id.clone(),
                sha256: artifact.sha256.clone(),
            });
        }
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

    // ---- Replay-Safe Gates (P0-2 & P1-7) ----

    /// Register an incoming gate request idempotently.
    ///
    /// - Validates payload cardinality & `gate_type` discriminator consistency.
    /// - If `gate.id` already exists with identical `(run_id, attempt_id, gate_type, request)`,
    ///   preserves its existing `status`/`response`/`resolved_at_ms` (never erasing human decisions).
    /// - If `gate.id` already exists with a *different* request or attempt, returns `GateConflict`.
    pub fn register_gate_request(&self, gate: &GateRecord) -> StoreResult<GateRecord> {
        gate.validate()?;
        if gate.status != GateStatus::Pending {
            return Err(StoreError::GateInvalid(
                GateValidationError::InvalidLifecycleState {
                    status: gate.status,
                    has_response: gate.response.is_some(),
                    has_resolved_at: gate.resolved_at_ms.is_some(),
                },
            ));
        }
        let gate_type_s = encode_enum(&gate.gate_type)?;
        let status_s = encode_enum(&gate.status)?;
        let request_json = serde_json::to_string(&gate.request)?;
        let response_json = gate
            .response
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;

        struct ExistingGateRow {
            run_id: String,
            attempt_id: String,
            gate_type_s: String,
            status_s: String,
            req_json: String,
            res_json: Option<String>,
            created_ms: i64,
            resolved_ms: Option<i64>,
        }

        self.with_write_tx(|tx| {
            let existing: Option<ExistingGateRow> = tx
                .query_row(
                    "SELECT run_id, attempt_id, gate_type, status, request_json, response_json, created_at_ms, resolved_at_ms
                     FROM gates WHERE id = ?1",
                    params![gate.id],
                    |row| {
                        Ok(ExistingGateRow {
                            run_id: row.get(0)?,
                            attempt_id: row.get(1)?,
                            gate_type_s: row.get(2)?,
                            status_s: row.get(3)?,
                            req_json: row.get(4)?,
                            res_json: row.get(5)?,
                            created_ms: row.get(6)?,
                            resolved_ms: row.get(7)?,
                        })
                    },
                )
                .optional()?;

            if let Some(ex) = existing {
                let ex_request: GatePayload = serde_json::from_str(&ex.req_json)?;
                if ex.run_id != gate.run_id
                    || ex.attempt_id != gate.attempt_id
                    || ex.gate_type_s != gate_type_s
                    || ex_request != gate.request
                {
                    return Err(StoreError::GateConflict {
                        gate_id: gate.id.clone(),
                        reason: "duplicate gate id carries different attempt or payload".into(),
                    });
                }
                return Ok(GateRecord {
                    id: gate.id.clone(),
                    run_id: ex.run_id,
                    attempt_id: ex.attempt_id,
                    gate_type: decode_enum("gates.gate_type", &ex.gate_type_s)?,
                    status: decode_enum("gates.status", &ex.status_s)?,
                    request: ex_request,
                    response: ex.res_json.map(|s| serde_json::from_str(&s)).transpose()?,
                    created_at_ms: ex.created_ms,
                    resolved_at_ms: ex.resolved_ms,
                });
            }

            tx.execute(
                "INSERT INTO gates (id, run_id, attempt_id, gate_type, status, request_json, response_json, created_at_ms, resolved_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    gate.id,
                    gate.run_id,
                    gate.attempt_id,
                    gate_type_s,
                    status_s,
                    request_json,
                    response_json,
                    gate.created_at_ms,
                    gate.resolved_at_ms,
                ],
            )?;
            Ok(gate.clone())
        })
    }

    /// Resolve a pending gate atomically.
    ///
    /// - `Pending` -> transitions to `Resolved`.
    /// - Already `Resolved` with identical `response` -> idempotent `Ok(())`.
    /// - Already `Resolved` with different `response` -> `Err(StoreError::GateConflict)`.
    /// - `Cancelled` -> `Err(StoreError::GateAlreadyClosed)`.
    pub fn resolve_gate(
        &self,
        gate_id: &str,
        response: &serde_json::Value,
        resolved_at_ms: i64,
    ) -> StoreResult<()> {
        let _ = self.resolve_gate_returning_transitioned(gate_id, response, resolved_at_ms)?;
        Ok(())
    }

    /// Resolve a pending gate atomically, returning `Ok(true)` ONLY when THIS call transitioned
    /// the gate from `Pending -> Resolved`, or `Ok(false)` when it was already `Resolved` with
    /// the identical `response` (idempotent retry).
    pub fn resolve_gate_returning_transitioned(
        &self,
        gate_id: &str,
        response: &serde_json::Value,
        resolved_at_ms: i64,
    ) -> StoreResult<bool> {
        self.with_write_tx(|tx| {
            let existing: Option<(String, Option<String>)> = tx
                .query_row(
                    "SELECT status, response_json FROM gates WHERE id = ?1",
                    params![gate_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;

            let Some((status_s, existing_res_s)) = existing else {
                return Err(StoreError::NotFound {
                    entity: "gate",
                    id: gate_id.to_string(),
                });
            };

            let status: GateStatus = decode_enum("gates.status", &status_s)?;
            match status {
                GateStatus::Pending => {
                    let resolved_s = encode_enum(&GateStatus::Resolved)?;
                    let response_json = serde_json::to_string(response)?;
                    let affected = tx.execute(
                        "UPDATE gates SET status = ?1, response_json = ?2, resolved_at_ms = ?3
                         WHERE id = ?4 AND status = 'pending'",
                        params![resolved_s, response_json, resolved_at_ms, gate_id],
                    )?;
                    if affected != 1 {
                        return Err(StoreError::GateConflict {
                            gate_id: gate_id.to_string(),
                            reason: "concurrent status transition".into(),
                        });
                    }
                    Ok(true)
                }
                GateStatus::Resolved => {
                    let existing_val: Option<serde_json::Value> = existing_res_s
                        .map(|s| serde_json::from_str(&s))
                        .transpose()?;
                    if existing_val.as_ref() == Some(response) {
                        Ok(false)
                    } else {
                        Err(StoreError::GateConflict {
                            gate_id: gate_id.to_string(),
                            reason: "gate already resolved with a different response".into(),
                        })
                    }
                }
                GateStatus::Cancelled => Err(StoreError::GateAlreadyClosed {
                    gate_id: gate_id.to_string(),
                    status: GateStatus::Cancelled,
                }),
            }
        })
    }

    /// Reopen a coordinator-owned gate (`HumanStageDecision` or `StageApproval`) back to `Pending`
    /// ONLY if it is currently `Resolved` and has NOT been consumed (`consumed_at_ms IS NULL`).
    ///
    /// Used when synchronous transition advancement fails before atomic consumption (e.g. git
    /// worktree error on an invalid/unborn base branch) so the gate is never stranded in a
    /// permanently unconsumed `Resolved` state. Never reopens worker-delivered gates (`Ask`,
    /// `Brief`, `Grill`) or already-consumed gates.
    pub fn reopen_unconsumed_gate(&self, gate_id: &str) -> StoreResult<bool> {
        self.with_write_tx(|tx| {
            let pending_s = encode_enum(&GateStatus::Pending)?;
            let resolved_s = encode_enum(&GateStatus::Resolved)?;
            let hsd_s = encode_enum(&GateType::HumanStageDecision)?;
            let sa_s = encode_enum(&GateType::StageApproval)?;
            let affected = tx.execute(
                "UPDATE gates
                 SET status = ?1, response_json = NULL, resolved_at_ms = NULL
                 WHERE id = ?2
                   AND status = ?3
                   AND consumed_at_ms IS NULL
                   AND gate_type IN (?4, ?5)",
                params![pending_s, gate_id, resolved_s, hsd_s, sa_s],
            )?;
            Ok(affected == 1)
        })
    }

    pub fn cancel_gate(&self, gate_id: &str, cancelled_at_ms: i64) -> StoreResult<()> {
        self.with_write_tx(|tx| {
            let existing: Option<String> = tx
                .query_row(
                    "SELECT status FROM gates WHERE id = ?1",
                    params![gate_id],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(status_s) = existing else {
                return Err(StoreError::NotFound {
                    entity: "gate",
                    id: gate_id.to_string(),
                });
            };
            let status: GateStatus = decode_enum("gates.status", &status_s)?;
            match status {
                GateStatus::Pending => {
                    let cancelled_s = encode_enum(&GateStatus::Cancelled)?;
                    tx.execute(
                        "UPDATE gates SET status = ?1, resolved_at_ms = ?2 WHERE id = ?3 AND status = 'pending'",
                        params![cancelled_s, cancelled_at_ms, gate_id],
                    )?;
                    Ok(())
                }
                GateStatus::Cancelled => Ok(()),
                GateStatus::Resolved => Err(StoreError::GateAlreadyClosed {
                    gate_id: gate_id.to_string(),
                    status: GateStatus::Resolved,
                }),
            }
        })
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
                HarnessEvent::ModelSwitched {
                    switch_kind: ModelSwitchKind::AutomaticFailover,
                    ..
                } => {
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
        let source_kind = encode_enum(&doc.source_kind)?;
        self.conn.execute(
            "INSERT INTO memory_docs (id, layer, source_kind, scope_id, rel_path, title, body, content_sha256, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
               layer = excluded.layer,
               source_kind = excluded.source_kind,
               scope_id = excluded.scope_id,
               rel_path = excluded.rel_path,
               title = excluded.title,
               body = excluded.body,
               content_sha256 = excluded.content_sha256,
               updated_at_ms = excluded.updated_at_ms",
            params![
                doc.id,
                layer,
                source_kind,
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

    pub fn delete_memory_doc(&self, id: &str) -> StoreResult<()> {
        let affected = self
            .conn
            .execute("DELETE FROM memory_docs WHERE id = ?1", params![id])?;
        if affected == 0 {
            return Err(StoreError::NotFound {
                entity: "memory_doc",
                id: id.to_string(),
            });
        }
        Ok(())
    }

    pub fn list_memory_docs(&self) -> StoreResult<Vec<MemoryDoc>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, layer, source_kind, scope_id, rel_path, title, body, content_sha256, updated_at_ms
             FROM memory_docs ORDER BY layer ASC, scope_id ASC, rel_path ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let layer_s: String = row.get(1)?;
            let source_s: String = row.get(2)?;
            out.push(MemoryDoc {
                id: row.get(0)?,
                layer: decode_enum("memory_docs.layer", &layer_s)?,
                source_kind: decode_enum("memory_docs.source_kind", &source_s)?,
                scope_id: row.get(3)?,
                rel_path: row.get(4)?,
                title: row.get(5)?,
                body: row.get(6)?,
                content_sha256: row.get(7)?,
                updated_at_ms: row.get(8)?,
            });
        }
        Ok(out)
    }

    pub fn search_memory(&self, fts_query: &str, limit: usize) -> StoreResult<Vec<MemoryDoc>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        if limit > MAX_MEMORY_SEARCH_LIMIT {
            return Err(StoreError::SearchLimitOutOfRange {
                requested: limit,
                max: MAX_MEMORY_SEARCH_LIMIT,
            });
        }
        let limit_i64 = i64::try_from(limit).map_err(|_| StoreError::SearchLimitOutOfRange {
            requested: limit,
            max: MAX_MEMORY_SEARCH_LIMIT,
        })?;

        let mut stmt = self.conn.prepare(
            "SELECT d.id, d.layer, d.source_kind, d.scope_id, d.rel_path, d.title, d.body, d.content_sha256, d.updated_at_ms
             FROM memory_fts f
             JOIN memory_docs d ON d.rowid = f.rowid
             WHERE memory_fts MATCH ?1
             ORDER BY bm25(memory_fts) ASC
             LIMIT ?2",
        )?;
        let mut rows = stmt.query(params![fts_query, limit_i64])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let layer_s: String = row.get(1)?;
            let source_s: String = row.get(2)?;
            out.push(MemoryDoc {
                id: row.get(0)?,
                layer: decode_enum("memory_docs.layer", &layer_s)?,
                source_kind: decode_enum("memory_docs.source_kind", &source_s)?,
                scope_id: row.get(3)?,
                rel_path: row.get(4)?,
                title: row.get(5)?,
                body: row.get(6)?,
                content_sha256: row.get(7)?,
                updated_at_ms: row.get(8)?,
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

    // ---- Run operator comments & Requirement closure (feedback fb-37dc8f1d / fb-6fa47fc4) ----

    /// Maximum accepted operator-comment body length in characters.
    pub const MAX_RUN_COMMENT_CHARS: usize = 8_192;

    /// Persist one operator comment attached to a Run.
    ///
    /// The body is trimmed; empty bodies and bodies longer than
    /// `MAX_RUN_COMMENT_CHARS` are rejected so a comment can never be silently truncated.
    pub fn insert_run_comment(&self, comment: &RunComment) -> StoreResult<()> {
        let body = validate_run_comment_body(&comment.body)?;
        self.conn.execute(
            "INSERT INTO run_comments (id, run_id, requirement_id, stage_id, attempt_id, body, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
               body = excluded.body,
               stage_id = excluded.stage_id,
               attempt_id = excluded.attempt_id",
            params![
                comment.id,
                comment.run_id,
                comment.requirement_id,
                comment.stage_id,
                comment.attempt_id,
                body,
                comment.created_at_ms
            ],
        )?;
        Ok(())
    }

    /// Non-terminal attempts of a Run whose harness spawn was STARTED (or whose admission slot was
    /// reserved) but which never persisted a mux handle. These may still hold a live process and
    /// therefore must be reported as uncontactable during an abort fan-out.
    pub fn list_started_spawn_attempt_ids(&self, run_id: &str) -> StoreResult<Vec<String>> {
        let mut stmt = self.conn.prepare(
            // Ambiguous spawn = spawn evidence with NO mux handle and NO confirmed process exit.
            // `aborted` is included so repeated closure retries keep reporting a potentially live,
            // uncontactable process instead of silently claiming a clean stop.
            "SELECT id FROM stage_attempts
             WHERE run_id = ?1
               AND status IN ('queued', 'running', 'waiting_for_human',
                 'waiting_for_external', 'paused_for_takeover', 'needs_intervention', 'aborted')
               AND mux_handle_json IS NULL
               AND process_exited_at_ms IS NULL
               AND (spawn_started_at_ms IS NOT NULL OR admitted_at_ms IS NOT NULL)
             ORDER BY started_at_ms ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![run_id], |r| r.get::<_, String>(0))?;
        collect_rows(rows)
    }

    /// True when the Run exists and is still allowed to advance automated work
    /// (i.e. not `cancelled`, `failed`, `completed` or missing).
    ///
    /// Used by sensor polling, restack recovery and control-action reconciliation as a single
    /// fail-closed gate so a closed (aborted/archived) Run never resumes automated work.
    pub fn is_run_advanceable(&self, run_id: &str) -> StoreResult<bool> {
        Ok(!run_is_durably_closed(&self.conn, run_id)?)
    }

    /// Commit intent before dispatch. Resolve stage/gate owners in the same statement.
    pub fn begin_operator_audit(&self, e: &OperatorAuditEntry) -> StoreResult<()> {
        self.conn.execute(
            "INSERT INTO operator_audit_log
             (id, actor_token_id, actor_label, actor_scope, action, run_id, attempt_id, gate_id, wait_id, reason, outcome, details_json, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5,
                COALESCE(?6, (SELECT run_id FROM stage_attempts WHERE id=?7), (SELECT run_id FROM gates WHERE id=?8)),
                COALESCE(?7, (SELECT attempt_id FROM gates WHERE id=?8), (SELECT attempt_id FROM external_waits WHERE id=?9 AND run_id=?6)), ?8, ?9, ?10, 'pending', '{}', ?11)",
            params![e.id,e.actor_token_id,e.actor_label,e.actor_scope,e.action,e.run_id,e.attempt_id,e.gate_id,e.wait_id,e.reason,e.created_at_ms],
        )?;
        Ok(())
    }

    pub fn finish_operator_audit(
        &self,
        id: &str,
        status: u16,
        attempt_id: Option<&str>,
        gate_id: Option<&str>,
    ) -> StoreResult<()> {
        let outcome = match status {
            200..=299 => "success",
            500.. => "error",
            _ => "rejected",
        };
        self.conn.execute(
            "UPDATE operator_audit_log SET outcome=?2, details_json=?3,
                attempt_id=COALESCE(attempt_id,?4), gate_id=COALESCE(gate_id,?5) WHERE id=?1",
            params![
                id,
                outcome,
                serde_json::json!({"http_status":status}).to_string(),
                attempt_id,
                gate_id
            ],
        )?;
        Ok(())
    }

    /// Full per-run history, or the latest 500 entries for global snapshots.
    pub fn list_operator_audit(
        &self,
        run_id: Option<&str>,
    ) -> StoreResult<Vec<OperatorAuditEntry>> {
        let filter = if run_id.is_some() {
            "WHERE run_id=?1"
        } else {
            "WHERE rowid IN (SELECT rowid FROM operator_audit_log
                             ORDER BY created_at_ms DESC, rowid DESC LIMIT 500)"
        };
        let mut stmt = self.conn.prepare(&format!(
            "SELECT id, actor_token_id, actor_label, actor_scope, action, run_id,
                    attempt_id, gate_id, wait_id, reason, outcome, details_json, created_at_ms
             FROM operator_audit_log {filter} ORDER BY created_at_ms, rowid"
        ))?;
        let entries = stmt.query_map(rusqlite::params_from_iter(run_id), |r| {
            Ok(OperatorAuditEntry {
                id: r.get(0)?,
                actor_token_id: r.get(1)?,
                actor_label: r.get(2)?,
                actor_scope: r.get(3)?,
                action: r.get(4)?,
                run_id: r.get(5)?,
                attempt_id: r.get(6)?,
                gate_id: r.get(7)?,
                wait_id: r.get(8)?,
                reason: r.get(9)?,
                outcome: r.get(10)?,
                details_json: r.get(11)?,
                created_at_ms: r.get(12)?,
            })
        })?;
        Ok(entries.collect::<Result<_, _>>()?)
    }

    /// List operator comments in chronological order, optionally scoped to one Run.
    pub fn list_run_comments(&self, run_id: Option<&str>) -> StoreResult<Vec<RunComment>> {
        let mut out = Vec::new();
        match run_id {
            Some(id) => {
                let mut stmt = self.conn.prepare(
                    "SELECT id, run_id, requirement_id, stage_id, attempt_id, body, created_at_ms
                     FROM run_comments WHERE run_id = ?1 ORDER BY created_at_ms ASC, id ASC",
                )?;
                let mut rows = stmt.query(params![id])?;
                while let Some(row) = rows.next()? {
                    out.push(Self::decode_run_comment(row)?);
                }
            }
            None => {
                let mut stmt = self.conn.prepare(
                    "SELECT id, run_id, requirement_id, stage_id, attempt_id, body, created_at_ms
                     FROM run_comments ORDER BY created_at_ms ASC, id ASC",
                )?;
                let mut rows = stmt.query([])?;
                while let Some(row) = rows.next()? {
                    out.push(Self::decode_run_comment(row)?);
                }
            }
        }
        Ok(out)
    }

    fn decode_run_comment(row: &rusqlite::Row<'_>) -> StoreResult<RunComment> {
        Ok(RunComment {
            id: row.get(0)?,
            run_id: row.get(1)?,
            requirement_id: row.get(2)?,
            stage_id: row.get(3)?,
            attempt_id: row.get(4)?,
            body: row.get(5)?,
            created_at_ms: row.get(6)?,
        })
    }

    /// Archive a Requirement and, when it still has a live Run, cancel that Run inside ONE
    /// `BEGIN IMMEDIATE` transaction (feedback `fb-6fa47fc4` & `fb-5d70e3ee`):
    ///
    /// - Every pending gate of the Run becomes `cancelled` (never resurrecting a human step).
    /// - Every resolved-but-unconsumed coordinator gate is retired (`consumed_at_ms`) so post-restart
    ///   reconciliation can never resume an archived Run.
    /// - EVERY non-terminal stage attempt becomes `aborted` (including `waiting_for_external` and
    ///   `needs_intervention`) with `ended_at_ms` stamped.
    /// - Pending `external_waits` and non-terminal `changes` are cancelled so no external sensor
    ///   event or restack recovery can spawn a successor attempt.
    /// - A non-terminal Run becomes `cancelled`; an already terminal Run (e.g. a stable final
    ///   `completed` Run) keeps its terminal status so history stays truthful.
    /// - The Requirement becomes `archived`.
    ///
    /// Idempotent: re-archiving an already archived Requirement reports zero mutations.
    pub fn close_run_and_archive_requirement_atomic(
        &self,
        requirement_id: &str,
        run_id: Option<&str>,
        now_ms: i64,
    ) -> StoreResult<RunClosureOutcome> {
        self.close_run_and_archive_requirement_with_reason(requirement_id, run_id, None, now_ms)
    }

    /// Like `close_run_and_archive_requirement_atomic`, additionally persisting the operator's
    /// closure `reason` (as a `RunComment`) INSIDE the same transaction — but only on the FIRST
    /// closure so idempotent retries never duplicate it and a crash cannot lose it.
    pub fn close_run_and_archive_requirement_with_reason(
        &self,
        requirement_id: &str,
        run_id: Option<&str>,
        reason: Option<(&str, &str)>,
        now_ms: i64,
    ) -> StoreResult<RunClosureOutcome> {
        self.with_write_tx(|tx| {
            let previous_req_status_s: Option<String> = tx
                .query_row(
                    "SELECT status FROM requirements WHERE id = ?1",
                    params![requirement_id],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(previous_req_status_s) = previous_req_status_s else {
                return Err(StoreError::NotFound {
                    entity: "requirement",
                    id: requirement_id.to_string(),
                });
            };
            let previous_req_status: RequirementStatus =
                decode_enum("requirements.status", &previous_req_status_s)?;

            let target_run: Option<String> = match run_id {
                Some(id) => {
                    let owner: Option<String> = tx
                        .query_row(
                            "SELECT requirement_id FROM runs WHERE id = ?1",
                            params![id],
                            |row| row.get(0),
                        )
                        .optional()?;
                    match owner {
                        Some(req_of_run) if req_of_run == requirement_id => Some(id.to_string()),
                        Some(_) => {
                            return Err(StoreError::TransitionConflict(format!(
                                "run `{id}` does not belong to requirement `{requirement_id}`"
                            )));
                        }
                        None => {
                            return Err(StoreError::NotFound {
                                entity: "run",
                                id: id.to_string(),
                            });
                        }
                    }
                }
                None => tx
                    .query_row(
                        "SELECT id FROM runs WHERE requirement_id = ?1
                         ORDER BY updated_at_ms DESC, created_at_ms DESC, id DESC LIMIT 1",
                        params![requirement_id],
                        |row| row.get(0),
                    )
                    .optional()?,
            };

            let ephemeral: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM requirements WHERE id=?1 AND ephemeral)
                     OR EXISTS(SELECT 1 FROM runs WHERE id=?2 AND ephemeral)",
                params![requirement_id, target_run], |r| r.get(0))?;
            let final_status = if ephemeral {
                if !matches!(reason, Some(("aborted", _))) {
                    return Err(StoreError::EphemeralArchive);
                }
                RequirementStatus::Completed
            } else {
                RequirementStatus::Archived
            };
            let req_status_s = encode_enum(&final_status)?;
            let mut outcome = RunClosureOutcome {
                ephemeral,
                run_id: target_run.clone(),
                ..Default::default()
            };
            if let Some(ref run) = target_run {
                let cancelled_gates = tx.execute(
                    "UPDATE gates SET status = ?1, resolved_at_ms = ?2
                     WHERE run_id = ?3 AND status = 'pending'",
                    params![encode_enum(&GateStatus::Cancelled)?, now_ms, run],
                )?;
                outcome.cancelled_gates = cancelled_gates as i64;

                // Retire durably-resolved coordinator gates that were never consumed (crash window)
                // so `reconcile_unconsumed_*` can never resume an archived Run after a restart.
                let retired_gates = tx.execute(
                    "UPDATE gates SET consumed_at_ms = ?1
                     WHERE run_id = ?2 AND status = 'resolved' AND consumed_at_ms IS NULL
                       AND gate_type IN (?3, ?4)",
                    params![
                        now_ms,
                        run,
                        encode_enum(&GateType::StageApproval)?,
                        encode_enum(&GateType::HumanStageDecision)?
                    ],
                )?;
                outcome.cancelled_gates += retired_gates as i64;

                // Abort EVERY non-terminal attempt (external waits & intervention included).
                let aborted_attempts = tx.execute(
                    "UPDATE stage_attempts SET status = ?1, ended_at_ms = COALESCE(ended_at_ms, ?2)
                     WHERE run_id = ?3 AND status IN ('queued', 'running', 'waiting_for_human',
                       'waiting_for_external', 'paused_for_takeover', 'needs_intervention')",
                    params![encode_enum(&StageAttemptStatus::Aborted)?, now_ms, run],
                )?;
                outcome.aborted_attempts = aborted_attempts as i64;

                // Neutralize asynchronous work: no pending sensor wait and no non-terminal Change
                // may survive closure (otherwise a later PR event could spawn a successor).
                tx.execute(
                    "UPDATE external_waits SET status = ?1, resolved_at_ms = COALESCE(resolved_at_ms, ?2)
                     WHERE run_id = ?3 AND status = ?4",
                    params![
                        encode_enum(&ExternalWaitStatus::Cancelled)?,
                        now_ms,
                        run,
                        encode_enum(&ExternalWaitStatus::Pending)?
                    ],
                )?;
                tx.execute(
                    "UPDATE changes SET status = ?1, updated_at_ms = ?2
                     WHERE run_id = ?3 AND status IN ('queued', 'running', 'waiting_for_human',
                       'waiting_for_external', 'paused_for_takeover', 'needs_intervention')",
                    params![encode_enum(&ChangeStatus::Cancelled)?, now_ms, run],
                )?;

                let cancelled_run = tx.execute(
                    "UPDATE runs SET status = ?1, intervention_reason = NULL, updated_at_ms = ?2
                     WHERE id = ?3 AND status NOT IN ('completed', 'failed', 'cancelled')",
                    params![encode_enum(&RunStatus::Cancelled)?, now_ms, run],
                )?;
                outcome.run_cancelled = cancelled_run == 1;
            }

            tx.execute(
                "UPDATE requirements SET status = ?1 WHERE id = ?2",
                params![req_status_s, requirement_id],
            )?;
            // True only for the first closure: the operator reason comment is persisted once,
            // transactionally, so retries never duplicate it and a crash cannot lose it.
            outcome.first_closure = previous_req_status != final_status;
            if outcome.first_closure
                && let Some((label, reason)) = reason
                && let Some(ref run) = outcome.run_id
            {
                let body = format!("{label}: {}", reason.trim());
                let body = validate_run_comment_body(&body)?;
                tx.execute(
                    "INSERT INTO run_comments (id, run_id, requirement_id, stage_id, attempt_id, body, created_at_ms)
                     VALUES (?1, ?2, ?3, NULL, NULL, ?4, ?5)
                     ON CONFLICT(id) DO NOTHING",
                    params![
                        format!("rc-{}", uuid::Uuid::new_v4().simple()),
                        run,
                        requirement_id,
                        body,
                        now_ms
                    ],
                )?;
            }
            Ok(outcome)
        })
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

    // ---- Atomic Single-Revision Snapshot (P1-6) ----

    /// Load a consistent point-in-time snapshot across all tables inside a single WAL read transaction.
    pub fn load_snapshot(&self, demo_mode: bool) -> StoreResult<FactorySnapshot> {
        let tx = self.begin_tx(TransactionBehavior::Deferred)?;
        let runs = self.list_runs()?;
        let mut telemetry_summaries = Vec::with_capacity(runs.len());
        for run in &runs {
            telemetry_summaries.push(self.summarize_run_telemetry(&run.id)?);
        }
        let snapshot = FactorySnapshot {
            demo_mode,
            default_harness_id: self.get_global_default_harness()?,
            default_work_root: String::new(),
            projects: self.list_projects()?,
            repositories: self.list_repositories()?,
            nodes: self.list_nodes()?,
            node_groups: self.list_node_groups()?,
            requirements: self.list_requirements()?,
            runs,
            plans: self.list_plans(None)?,
            changes: self.list_changes(None, None)?,
            change_repo_prs: self.list_change_repo_prs(None)?,
            stage_attempts: self.list_stage_attempts(None)?,
            artifacts: self.list_artifacts()?,
            gates: self.list_gates(false)?,
            external_waits: self.list_external_waits(None, false)?,
            external_events: self.list_external_event_ledger(500)?,
            telemetry_summaries,
            personas: self.list_personas()?,
            harness_types: self.list_harness_types()?,
            harness_profiles: self.list_harness_profiles()?,
            harness_fallback_rules: self.list_harness_fallback_rules()?,
            memory_docs: self.list_memory_docs()?,
            memory_proposals: self.list_memory_proposals()?,
            memory_awareness_events: self.list_memory_awareness_events()?,
            plugins: self.list_plugins()?,
            plugin_profiles: Vec::new(),
            feedback_items: self.list_feedback()?,
            run_comments: self.list_run_comments(None)?,
            operator_audit_log: self.list_operator_audit(None)?,
        };
        tx.commit()?;
        Ok(snapshot)
    }
}

/// Validate (and trim) an operator-comment body, rejecting empty/oversized input so a comment is
/// never silently truncated or dropped.
pub(crate) fn validate_run_comment_body(raw: &str) -> StoreResult<&str> {
    let body = raw.trim();
    if body.is_empty() {
        return Err(StoreError::CorruptRecord(
            "run comment body must not be empty".into(),
        ));
    }
    if body.chars().count() > FactoryStore::MAX_RUN_COMMENT_CHARS {
        return Err(StoreError::CorruptRecord(format!(
            "run comment body exceeds {} characters",
            FactoryStore::MAX_RUN_COMMENT_CHARS
        )));
    }
    Ok(body)
}

/// Single durable-closure predicate shared by every lifecycle-mutating store path.
///
/// A Run is considered CLOSED (and therefore must never receive another lifecycle mutation —
/// only telemetry, artifacts and process-exit evidence) when:
/// - its status is `cancelled`, `failed` or `completed`, OR
/// - its owning Requirement is `archived` (covers archiving a stable final Run), OR
/// - the Run row is missing entirely (fail closed).
pub(crate) fn run_is_durably_closed(conn: &Connection, run_id: &str) -> StoreResult<bool> {
    let row: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT r.status, req.status FROM runs r
             LEFT JOIN requirements req ON req.id = r.requirement_id
             WHERE r.id = ?1",
            params![run_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((run_status_s, req_status_s)) = row else {
        return Ok(true);
    };
    let run_status: RunStatus = decode_enum("runs.status", &run_status_s)?;
    if matches!(
        run_status,
        RunStatus::Cancelled | RunStatus::Failed | RunStatus::Completed
    ) {
        return Ok(true);
    }
    match req_status_s {
        Some(s) => Ok(decode_enum::<RequirementStatus>("requirements.status", &s)?
            == RequirementStatus::Archived),
        None => Ok(false),
    }
}

fn verify_stage_approval_attempt_binding(
    tx: &Connection,
    run_id: &str,
    attempt_id: &str,
    gate_id: &str,
) -> StoreResult<()> {
    let row: Option<(String, Option<String>, Option<i64>)> = tx
        .query_row(
            "SELECT status, verdict, consumed_at_ms FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
            params![attempt_id, run_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((status_s, verdict_s, consumed_at_ms)) = row else {
        return Err(StoreError::NotFound {
            entity: "stage_attempt",
            id: attempt_id.to_string(),
        });
    };
    let status: StageAttemptStatus = decode_enum("stage_attempts.status", &status_s)?;
    let verdict: Option<StageVerdict> = verdict_s
        .as_deref()
        .map(|s| decode_enum("stage_attempts.verdict", s))
        .transpose()?;
    if status != StageAttemptStatus::Succeeded
        || verdict != Some(StageVerdict::Pass)
        || consumed_at_ms.is_none()
    {
        return Err(StoreError::TransitionConflict(format!(
            "stage approval gate `{gate_id}` cannot advance attempt `{attempt_id}` (requires Succeeded + Pass + completed coordinator boundary transition)"
        )));
    }
    Ok(())
}

pub(crate) fn verify_consumable_parent_attempt(
    tx: &Connection,
    run_id: &str,
    parent_attempt_id: &str,
) -> StoreResult<()> {
    let run_status_s: String = tx
        .query_row(
            "SELECT status FROM runs WHERE id = ?1",
            params![run_id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound {
            entity: "run",
            id: run_id.to_string(),
        })?;
    let run_status: RunStatus = decode_enum("runs.status", &run_status_s)?;
    if run_status == RunStatus::PausedForTakeover {
        return Err(StoreError::TransitionConflict(
            "run is PausedForTakeover; automated progression blocked".into(),
        ));
    }

    let (change_id, att_status_s, consumed): (Option<String>, String, Option<i64>) = tx
        .query_row(
            "SELECT change_id, status, consumed_at_ms FROM stage_attempts WHERE id = ?1 AND run_id = ?2",
            params![parent_attempt_id, run_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound {
            entity: "stage_attempt",
            id: parent_attempt_id.to_string(),
        })?;

    // P1 #1: If attempt belongs to a Change, reject completion from non-active/superseded Plans
    // or Changes that are Superseded/Cancelled/PausedForTakeover!
    if let Some(ref cid) = change_id {
        let (c_plan_id, c_status_s): (String, String) = tx
            .query_row(
                "SELECT plan_id, status FROM changes WHERE id = ?1 AND run_id = ?2",
                params![cid, run_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound {
                entity: "change",
                id: cid.clone(),
            })?;
        let c_status: ChangeStatus = decode_enum("changes.status", &c_status_s)?;
        if matches!(
            c_status,
            ChangeStatus::Superseded | ChangeStatus::Cancelled | ChangeStatus::PausedForTakeover
        ) {
            return Err(StoreError::TransitionConflict(format!(
                "change `{cid}` is `{c_status:?}` and cannot advance"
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
                "change `{cid}` belongs to non-active plan `{c_plan_id}` (active={active_plan_id:?})"
            )));
        }
    }

    // P1 #13 + PR 0: Scope latest-attempt eligibility strictly to `(run_id, change_id)` so
    // concurrent Changes independently pass consumption validation, and ignore already-consumed
    // offside `factory-controller-recover` attempts so a repaired stuck attempt can cleanly reingest!
    let latest_att_id: Option<String> = match change_id.as_deref() {
        None => tx
            .query_row(
                "SELECT id FROM stage_attempts
                 WHERE run_id = ?1
                   AND change_id IS NULL
                   AND NOT (stage_id = 'factory-controller-recover' AND consumed_at_ms IS NOT NULL)
                 ORDER BY started_at_ms DESC, rowid DESC LIMIT 1",
                params![run_id],
                |r| r.get(0),
            )
            .optional()?,
        Some(cid) => tx
            .query_row(
                "SELECT id FROM stage_attempts
                 WHERE run_id = ?1
                   AND change_id = ?2
                   AND NOT (stage_id = 'factory-controller-recover' AND consumed_at_ms IS NOT NULL)
                 ORDER BY started_at_ms DESC, rowid DESC LIMIT 1",
                params![run_id, cid],
                |r| r.get(0),
            )
            .optional()?,
    };
    if latest_att_id.as_deref() != Some(parent_attempt_id) {
        return Err(StoreError::TransitionConflict(format!(
            "attempt `{parent_attempt_id}` is not the current latest attempt for run `{run_id}` (change={change_id:?})"
        )));
    }
    let att_status: StageAttemptStatus = decode_enum("stage_attempts.status", &att_status_s)?;
    if att_status == StageAttemptStatus::PausedForTakeover {
        return Err(StoreError::TransitionConflict(
            "attempt is PausedForTakeover; automated progression blocked".into(),
        ));
    }
    if consumed.is_some() {
        return Err(StoreError::TransitionConflict(format!(
            "attempt `{parent_attempt_id}` completion has already been consumed"
        )));
    }

    // P1 #1: Check outstanding worker-delivered gates on this attempt (excluding coordinator-only gates
    // from worker pending/delivery counts), plus any pending coordinator gate bound to THIS attempt!
    let outstanding_worker_gates: i64 = tx.query_row(
        "SELECT COUNT(*) FROM gates
         WHERE run_id = ?1
           AND attempt_id = ?2
           AND gate_type IN ('ask', 'brief', 'grill')
           AND (status = 'pending' OR (status = 'resolved' AND delivered_at_ms IS NULL))",
        params![run_id, parent_attempt_id],
        |r| r.get(0),
    )?;
    let pending_self_coord_gates: i64 = tx.query_row(
        "SELECT COUNT(*) FROM gates
         WHERE run_id = ?1
           AND attempt_id = ?2
           AND gate_type IN ('stage_approval', 'human_stage_decision', 'harness_selection')
           AND status = 'pending'",
        params![run_id, parent_attempt_id],
        |r| r.get(0),
    )?;
    let outstanding_gates = outstanding_worker_gates + pending_self_coord_gates;
    if outstanding_gates > 0 {
        return Err(StoreError::TransitionConflict(format!(
            "run `{run_id}` still has {outstanding_gates} outstanding gate(s)"
        )));
    }

    Ok(())
}

fn validate_safe_offset(offset: u64) -> StoreResult<i64> {
    if offset > MAX_SAFE_JS_INT {
        return Err(StoreError::OffsetOutOfRange {
            offset,
            max: MAX_SAFE_JS_INT,
        });
    }
    Ok(offset as i64)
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

/// Pure Requirement upsert-merge decision shared identically by live
/// `FactoryStore::enqueue_or_upsert_requirement_atomic` AND `--dry-run` tracker previews (P2 #9).
pub fn merge_requirement_for_upsert(
    existing: &Requirement,
    incoming: &Requirement,
    force_update_non_queued: bool,
) -> (Requirement, bool) {
    merge_requirement_for_upsert_with_kind(existing, incoming, true, force_update_non_queued)
}

/// Shared merge rule preserving `existing.work_kind` when `incoming_work_kind_present == false`
/// (e.g. a tracker resync carrying no recognized classification labels).
pub fn merge_requirement_for_upsert_with_kind(
    existing: &Requirement,
    incoming: &Requirement,
    incoming_work_kind_present: bool,
    force_update_non_queued: bool,
) -> (Requirement, bool) {
    if existing.status != RequirementStatus::Queued && !force_update_non_queued {
        return (existing.clone(), false);
    }
    let mut merged = existing.clone();
    let mut changed = false;
    if merged.title != incoming.title {
        merged.title = incoming.title.clone();
        changed = true;
    }
    if merged.description != incoming.description {
        merged.description = incoming.description.clone();
        changed = true;
    }
    if !incoming.target_repo_ids.is_empty() && merged.target_repo_ids != incoming.target_repo_ids {
        merged.target_repo_ids = incoming.target_repo_ids.clone();
        changed = true;
    }
    if incoming_work_kind_present && merged.work_kind != incoming.work_kind {
        merged.work_kind = incoming.work_kind;
        changed = true;
    }
    if merged.priority != incoming.priority {
        merged.priority = incoming.priority;
        changed = true;
    }
    if merged.labels != incoming.labels {
        merged.labels = incoming.labels.clone();
        changed = true;
    }
    if incoming.preferred_workflow_id.is_some()
        && merged.preferred_workflow_id != incoming.preferred_workflow_id
    {
        merged.preferred_workflow_id = incoming.preferred_workflow_id.clone();
        changed = true;
    }
    if incoming.preferred_harness_id.is_some()
        && merged.preferred_harness_id != incoming.preferred_harness_id
    {
        merged.preferred_harness_id = incoming.preferred_harness_id.clone();
        changed = true;
    }
    if merged.external_ref != incoming.external_ref {
        merged.external_ref = incoming.external_ref.clone();
        changed = true;
    }
    if incoming.external_metadata_json.is_some()
        && merged.external_metadata_json != incoming.external_metadata_json
    {
        merged.external_metadata_json = incoming.external_metadata_json.clone();
        changed = true;
    }
    (merged, changed)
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
    fn run_comments_roundtrip_validation_and_snapshot_publication() {
        let store = FactoryStore::open_in_memory().unwrap();
        demo::seed_demo(&store).unwrap();
        let run_id = "run-atlas-checkout";
        let requirement_id = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run_id)
            .unwrap()
            .requirement_id;

        let comment = RunComment {
            id: "rc-1".into(),
            run_id: run_id.into(),
            requirement_id: requirement_id.clone(),
            stage_id: Some("plan_signoff".into()),
            attempt_id: None,
            body: "  keep the public SDK backwards compatible  ".into(),
            created_at_ms: 100,
        };
        store.insert_run_comment(&comment).unwrap();

        let listed = store.list_run_comments(Some(run_id)).unwrap();
        // One operator comment plus the seeded demo comment on the same Run.
        assert_eq!(listed.len(), 2);
        let mine = listed.iter().find(|c| c.id == "rc-1").unwrap();
        assert_eq!(mine.body, "keep the public SDK backwards compatible");
        assert_eq!(mine.stage_id.as_deref(), Some("plan_signoff"));

        // Snapshot publishes comments so the Web Run view can render them.
        let snapshot = store.load_snapshot(false).unwrap();
        assert_eq!(snapshot.run_comments.len(), 2);
        assert!(snapshot.run_comments.iter().any(|c| c.id == "rc-1"));

        // Empty and oversized bodies are rejected instead of being silently truncated.
        let mut empty = comment.clone();
        empty.id = "rc-empty".into();
        empty.body = "   ".into();
        assert!(store.insert_run_comment(&empty).is_err());
        let mut huge = comment.clone();
        huge.id = "rc-huge".into();
        huge.body = "x".repeat(FactoryStore::MAX_RUN_COMMENT_CHARS + 1);
        assert!(store.insert_run_comment(&huge).is_err());
        assert_eq!(store.list_run_comments(None).unwrap().len(), 2);
    }

    #[test]
    fn close_run_and_archive_requirement_is_atomic_and_idempotent() {
        let store = FactoryStore::open_in_memory().unwrap();
        demo::seed_demo(&store).unwrap();
        let project_id = store.list_projects().unwrap()[0].id.clone();
        let requirement = Requirement {
            ephemeral: false,
            id: "req-close-1".into(),
            project_id,
            slug: "close-1".into(),
            title: "Close me".into(),
            description: "desc".into(),
            target_repo_ids: vec![],
            workflow_family: "feature-sdlc".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            work_kind: Default::default(),
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 1,
            preferred_workflow_params: Default::default(),
        };
        store.upsert_requirement(&requirement).unwrap();
        let run = Run {
            ephemeral: false,
            id: "run-close-1".into(),
            requirement_id: requirement.id.clone(),
            workflow_id: "feature-sdlc-v2".into(),
            workflow_yaml: "id: wf\nversion: 2\nworkflow_family: test\nstages: []\n".into(),
            auto_merge_when_green: false,
            harness_id: DEFAULT_HARNESS_ID.into(),
            node_id: NodeId::local(),
            node_group_id: None,
            pinned_work_root: None,
            status: RunStatus::WaitingForHuman,
            current_stage: "plan_signoff".into(),
            intervention_reason: None,
            workspace: RequirementWorkspace::new(
                "/tmp/ws-close-1".to_string(),
                vec![RepoWorktree {
                    repo_id: "repo-x".into(),
                    slug: "repo-x".into(),
                    path: "/tmp/ws-close-1/repo-x".into(),
                    branch: "factory/close-1".into(),
                    base_ref: "main".into(),
                }],
            )
            .unwrap(),
            workspace_materialized: true,
            pr_set: vec![],
            archived_at_ms: None,
            parent_run_id: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            workflow_params: Default::default(),
            pinned_delivery_modes: Default::default(),
        };
        store.upsert_run(&run).unwrap();
        let attempt = StageAttempt {
            id: "att-close-1".into(),
            run_id: run.id.clone(),
            change_id: None,
            stage_id: "plan_signoff".into(),
            stage_kind: StageKind::Human,
            board_column: SemanticBoardColumn::Plan,
            stage_label: None,
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: None,
            harness_id: None,
            persona_id: None,
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::WaitingForHuman,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 1,
            ended_at_ms: None,
        };
        store.upsert_stage_attempt(&attempt).unwrap();
        store
            .register_gate_request(&GateRecord {
                id: "gate-close-1".into(),
                run_id: run.id.clone(),
                attempt_id: attempt.id.clone(),
                gate_type: GateType::HumanStageDecision,
                status: GateStatus::Pending,
                request: GatePayload::HumanStageDecision {
                    stage_id: "plan_signoff".into(),
                    stage_label: None,
                    prompt: None,
                    artifact_ids: vec![],
                    transitions: vec!["approve".into()],
                    allow_plan_edit: false,
                    concurrency_review_required: false,
                },
                response: None,
                created_at_ms: 1,
                resolved_at_ms: None,
            })
            .unwrap();

        // Additional non-terminal asynchronous work that closure must neutralize:
        // a pending external wait, an active Change, and a durably-resolved-but-unconsumed gate.
        let plan = Plan {
            id: "plan-close-1".into(),
            run_id: run.id.clone(),
            version: 1,
            implicit: true,
            status: PlanStatus::Active,
            summary: "close".into(),
            plan_yaml: String::new(),
            delivery_override_json: None,
            created_at_ms: 1,
            approved_at_ms: Some(1),
        };
        store.upsert_plan(&plan).unwrap();
        store
            .upsert_change(&Change {
                id: "ch-close-1".into(),
                run_id: run.id.clone(),
                plan_id: plan.id.clone(),
                slug: "close-change".into(),
                title: "Close change".into(),
                target_repos: vec!["repo-x".into()],
                depends_on: vec![],
                acceptance_criteria: vec![],
                workspace: run.workspace.clone(),
                branch_strategy: BranchStrategy::RebaseOnMain,
                status: ChangeStatus::Running,
                current_stage: Some("push_pr".into()),
                review_cycle_count: 0,
                created_at_ms: 1,
                updated_at_ms: 1,
                merged_at_ms: None,
            })
            .unwrap();
        store
            .upsert_external_wait(&ExternalWait {
                id: "wait-close-1".into(),
                run_id: run.id.clone(),
                attempt_id: attempt.id.clone(),
                plugin_id: "stub-pr".into(),
                status: ExternalWaitStatus::Pending,
                sensor_config_json: "{}".into(),
                created_at_ms: 1,
                resolved_at_ms: None,
                consumed_at_ms: None,
            })
            .unwrap();
        store
            .resolve_gate("gate-close-1", &serde_json::json!({"approved": true}), 50)
            .unwrap();
        store
            .register_gate_request(&GateRecord {
                id: "gate-pending-1".into(),
                run_id: run.id.clone(),
                attempt_id: attempt.id.clone(),
                gate_type: GateType::Ask,
                status: GateStatus::Pending,
                request: GatePayload::Ask {
                    questions: vec![AskQuestion {
                        id: "q1".into(),
                        question: "Proceed?".into(),
                        context: None,
                        multi_select: false,
                        options: vec![
                            AskOption {
                                label: "Yes".into(),
                                description: None,
                                recommended: true,
                                tradeoffs: vec![],
                            },
                            AskOption {
                                label: "No".into(),
                                description: None,
                                recommended: false,
                                tradeoffs: vec![],
                            },
                        ],
                    }],
                },
                response: None,
                created_at_ms: 60,
                resolved_at_ms: None,
            })
            .unwrap();

        assert!(store.is_run_advanceable(&run.id).unwrap());
        let outcome = store
            .close_run_and_archive_requirement_atomic(&requirement.id, Some(&run.id), 500)
            .unwrap();
        assert_eq!(outcome.run_id.as_deref(), Some("run-close-1"));
        assert_eq!(outcome.cancelled_gates, 2);
        assert_eq!(outcome.aborted_attempts, 1);
        assert!(outcome.run_cancelled);
        assert!(outcome.first_closure);

        let run_after = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "run-close-1")
            .unwrap();
        assert_eq!(run_after.status, RunStatus::Cancelled);
        let attempt_after = store
            .list_stage_attempts(Some("run-close-1"))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-close-1")
            .unwrap();
        assert_eq!(attempt_after.status, StageAttemptStatus::Aborted);
        assert_eq!(attempt_after.ended_at_ms, Some(500));
        let gates_after = store.list_gates(false).unwrap();
        let retired = gates_after.iter().find(|g| g.id == "gate-close-1").unwrap();
        assert_eq!(retired.status, GateStatus::Resolved);
        assert!(
            store
                .is_human_stage_decision_consumed_with_response(
                    "gate-close-1",
                    &serde_json::json!({"approved": true})
                )
                .unwrap(),
            "resolved-but-unconsumed coordinator gate must be retired on closure"
        );
        let cancelled = gates_after
            .iter()
            .find(|g| g.id == "gate-pending-1")
            .unwrap();
        assert_eq!(cancelled.status, GateStatus::Cancelled);
        assert_eq!(
            store
                .get_requirement(&requirement.id)
                .unwrap()
                .unwrap()
                .status,
            RequirementStatus::Archived
        );

        // Pending external wait / active Change neutralized; resolved-unconsumed gate retired.
        assert_eq!(
            store
                .list_external_waits(Some("run-close-1"), false)
                .unwrap()[0]
                .status,
            ExternalWaitStatus::Cancelled
        );
        assert_eq!(
            store
                .list_changes(Some("run-close-1"), None)
                .unwrap()
                .into_iter()
                .find(|c| c.id == "ch-close-1")
                .unwrap()
                .status,
            ChangeStatus::Cancelled
        );
        assert!(
            store
                .list_unconsumed_resolved_stage_approvals()
                .unwrap()
                .is_empty(),
            "closure must retire durably-resolved-but-unconsumed coordinator gates"
        );
        assert!(!store.is_run_advanceable("run-close-1").unwrap());

        // A late worker gate request and a stale lifecycle projection can no longer resurrect it.
        let (late_gate, newly_inserted) = store
            .register_gate_and_transition(
                &GateRecord {
                    id: "gate-late-worker".into(),
                    run_id: run.id.clone(),
                    attempt_id: attempt.id.clone(),
                    gate_type: GateType::Ask,
                    status: GateStatus::Pending,
                    request: GatePayload::Ask { questions: vec![] },
                    response: None,
                    created_at_ms: 900,
                    resolved_at_ms: None,
                },
                900,
            )
            .unwrap();
        assert!(!newly_inserted);
        assert_eq!(late_gate.status, GateStatus::Pending);
        assert!(
            store
                .list_gates(false)
                .unwrap()
                .iter()
                .all(|g| g.id != "gate-late-worker"),
            "cancelled Run must reject late gate registration"
        );

        // A stale in-flight worker projection (computed BEFORE closure) must not rewrite lifecycle.
        let stale_events = vec![HarnessEvent::TurnEnded {
            turn_index: 1,
            model: "anthropic/claude-sonnet-4-6".into(),
            input_tokens: 1,
            output_tokens: 1,
            cache_read_tokens: 0,
            cost_usd: Some(0.0),
            ts_ms: 950,
        }];
        store
            .ingest_stage_events_with_transition_and_artifacts(
                "run-close-1",
                "att-close-1",
                0,
                u64::try_from(serde_json::to_string(&stale_events).unwrap().len() + 1).unwrap(),
                &stale_events,
                Some(EventLifecycleTransition {
                    attempt_status: StageAttemptStatus::Running,
                    verdict: None,
                    outcome_transition: None,
                    intervention_reason: None,
                    ended_at_ms: None,
                    run_status: RunStatus::Running,
                    updated_at_ms: 950,
                }),
                &[],
            )
            .unwrap();
        assert_eq!(
            store
                .list_stage_attempts(Some("run-close-1"))
                .unwrap()
                .into_iter()
                .find(|a| a.id == "att-close-1")
                .unwrap()
                .status,
            StageAttemptStatus::Aborted,
            "late worker lifecycle projection must never resurrect a closed Run"
        );
        assert_eq!(
            store
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == "run-close-1")
                .unwrap()
                .status,
            RunStatus::Cancelled
        );

        // Idempotent re-archive reports zero further mutations.
        let again = store
            .close_run_and_archive_requirement_atomic(&requirement.id, Some(&run.id), 600)
            .unwrap();
        assert_eq!(again.cancelled_gates, 0);
        assert_eq!(again.aborted_attempts, 0);
        assert!(!again.run_cancelled);
        assert!(!again.first_closure);

        // Archiving a COMPLETED run keeps its terminal status (stable final archive).
        store
            .update_run_status("run-close-1", RunStatus::Completed, None, 700)
            .unwrap();
        let completed = store
            .close_run_and_archive_requirement_atomic(&requirement.id, None, 800)
            .unwrap();
        assert!(!completed.run_cancelled);
        assert_eq!(
            store
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == "run-close-1")
                .unwrap()
                .status,
            RunStatus::Completed
        );

        // Unknown requirement is a clean NotFound.
        assert!(matches!(
            store.close_run_and_archive_requirement_atomic("req-missing", None, 900),
            Err(StoreError::NotFound { .. })
        ));
    }

    #[test]
    fn project_tracker_round_trip_redaction_and_secret_rejection() {
        let store = FactoryStore::open_in_memory().unwrap();
        demo::seed_demo(&store).unwrap();
        let mut project = store.list_projects().unwrap().remove(0);
        assert!(project.tracker_link.is_none());
        let link: ProjectTrackerLink = serde_json::from_value(serde_json::json!({
            "plugin_id":"tracker", "enabled":false, "limit":20,
            "config":{"project_key":"demo", "filters":[{"repo_path":"/Users/local/work"}]}
        }))
        .unwrap();
        let settings = |link| UpdateProjectRequest {
            tracker_link: Some(link),
            ..Default::default()
        };
        store
            .update_project_settings(&project.id, &settings(Some(link.clone())))
            .unwrap();
        project.tracker_link = Some(link);
        store
            .update_project_settings(&project.id, &UpdateProjectRequest::default())
            .unwrap();
        assert_eq!(store.list_projects().unwrap()[0], project);
        let created = FactoryStore::open_in_memory().unwrap();
        created
            .create_project_with_repositories(&project, &[])
            .unwrap();
        assert_eq!(
            created.list_projects().unwrap()[0].tracker_link,
            project.tracker_link
        );
        let mut bundle = store
            .export_bundle(&portability::ExportBundleOptions {
                entities: vec!["projects".into()],
                with_deps: false,
                redact_paths: true,
                ..Default::default()
            })
            .unwrap();
        let redacted = bundle.data.projects[0].tracker_link.as_ref().unwrap();
        assert_eq!(redacted.config["project_key"], "demo");
        assert!(!redacted.config.to_string().contains("/Users/local"));
        let imported = FactoryStore::open_in_memory().unwrap();
        imported
            .import_bundle(&bundle, &Default::default())
            .unwrap();
        assert_eq!(
            imported.list_projects().unwrap()[0].tracker_link.as_ref(),
            Some(redacted)
        );
        let mut invalid = redacted.clone();
        invalid.config["filters"][0]["apiKey"] = "not allowed".into();
        bundle.data.projects[0].tracker_link = Some(invalid.clone());
        assert!(
            imported
                .import_bundle(&bundle, &Default::default())
                .is_err()
        );
        assert!(store.upsert_project(&bundle.data.projects[0]).is_err());
        assert!(
            store
                .update_project_settings(&project.id, &settings(Some(invalid)))
                .is_err()
        );
        assert_eq!(store.list_projects().unwrap()[0], project);
        store
            .update_project_settings(&project.id, &settings(None))
            .unwrap();
        assert!(store.list_projects().unwrap()[0].tracker_link.is_none());
    }

    #[test]
    fn project_templates_round_trip_and_bulk_updates_are_atomic() {
        let store = FactoryStore::open_in_memory().unwrap();
        demo::seed_demo(&store).unwrap();
        let projects = store.list_projects().unwrap();
        let id = projects[0].id.clone();
        let packs = vec!["ui".to_owned(), "api".to_owned()];
        store
            .update_project_memory_templates_bulk(&[
                (id.clone(), vec![" ui ".into(), "api".into(), "ui".into()]),
                (projects[1].id.clone(), vec!["api".into()]),
            ])
            .unwrap();
        assert!(
            store
                .update_project_memory_templates_bulk(&[
                    (id.clone(), vec![]),
                    ("missing".into(), vec![])
                ])
                .is_err()
        );
        assert_eq!(store.list_projects().unwrap()[0].memory_templates, packs);
        let bundle = store
            .export_bundle(&portability::ExportBundleOptions {
                entities: vec!["projects".into()],
                with_deps: false,
                ..Default::default()
            })
            .unwrap();
        let imported = FactoryStore::open_in_memory().unwrap();
        imported
            .import_bundle(&bundle, &Default::default())
            .unwrap();
        assert_eq!(imported.list_projects().unwrap()[0].memory_templates, packs);
        assert!(matches!(
            store.update_project_memory_templates_bulk(&[
                (id.clone(), vec![]),
                (projects[1].id.clone(), vec!["../bad".into()]),
            ]),
            Err(StoreError::CorruptRecord(_))
        ));
        let settings = |templates| UpdateProjectRequest {
            memory_templates: Some(templates),
            ..Default::default()
        };
        assert!(matches!(
            store.update_project_settings(&id, &settings(vec!["  ".into()])),
            Err(StoreError::CorruptRecord(_))
        ));
        assert_eq!(store.list_projects().unwrap()[0].memory_templates, packs);
        let updated = store
            .update_project_settings(&id, &settings(vec![" api".into(), "api ".into()]))
            .unwrap();
        assert_eq!(updated.memory_templates, ["api"]);
        let clear = UpdateProjectRequest {
            memory_templates: Some(vec![]),
            ..Default::default()
        };
        store.update_project_settings(&id, &clear).unwrap();
        assert!(
            store.list_projects().unwrap()[0]
                .memory_templates
                .is_empty()
        );
    }

    #[test]
    fn ephemeral_bundle_roundtrip_preserves_delete_policy_and_shared_requirement() {
        let source = FactoryStore::open_in_memory().unwrap();
        demo::seed_demo(&source).unwrap();
        let mut run = source
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "run-atlas-checkout")
            .unwrap();
        let mut req = source
            .get_requirement(&run.requirement_id)
            .unwrap()
            .unwrap();
        run.ephemeral = true;
        req.ephemeral = true;
        source.upsert_requirement(&req).unwrap();
        source.upsert_run(&run).unwrap();
        let mut bundle = source
            .export_bundle(&portability::ExportBundleOptions {
                include_runs: true,
                ..Default::default()
            })
            .unwrap();
        let dest = FactoryStore::open_in_memory().unwrap();
        dest.import_bundle(&bundle, &Default::default()).unwrap();
        assert!(dest.get_requirement(&req.id).unwrap().unwrap().ephemeral);
        assert!(
            dest.list_runs()
                .unwrap()
                .iter()
                .any(|r| r.id == run.id && r.ephemeral)
        );
        bundle
            .data
            .runs
            .iter_mut()
            .find(|r| r.id == run.id)
            .unwrap()
            .ephemeral = false;
        assert!(dest.import_bundle(&bundle, &Default::default()).is_err());
        run.id = "sibling".into();
        run.status = RunStatus::Completed;
        dest.upsert_run(&run).unwrap();
        dest.delete_ephemeral_run_atomic(&run.id).unwrap();
        assert!(dest.get_requirement(&req.id).unwrap().is_some());
    }

    #[test]
    fn ephemeral_delete_detaches_events_and_cascades_stacked_plan_only() {
        let store = FactoryStore::open_in_memory().unwrap();
        demo::seed_demo(&store).unwrap();
        let before = store.load_snapshot(true).unwrap();
        let id = "run-atlas-stacked-v2";
        let mut run = before.runs.iter().find(|r| r.id == id).unwrap().clone();
        assert!(!run.ephemeral);
        assert!(store.delete_ephemeral_run_atomic(id).is_err());
        run.ephemeral = true;
        store.upsert_run(&run).unwrap();
        assert!(store.delete_ephemeral_run_atomic(id).is_err());
        store.conn.execute("INSERT INTO external_event_ledger
            (id,provider,repo_id,pr_number,external_event_id,event_type,payload_json,observed_at_ms,consumed_by_wait_id)
            SELECT 'ev','git',?1,1,'external','merge','{}',1,id FROM external_waits WHERE run_id=?2",
            params![before.repositories[0].id,id]).unwrap();
        store
            .close_run_and_archive_requirement_with_reason(
                &run.requirement_id,
                Some(id),
                Some(("aborted", "test")),
                100,
            )
            .unwrap();
        store.delete_ephemeral_run_atomic(id).unwrap();
        let after = store.load_snapshot(true).unwrap();
        assert_eq!(after.requirements.len(), before.requirements.len());
        assert_eq!(after.runs.len() + 1, before.runs.len());
        assert!(after.stage_attempts.iter().all(|a| a.run_id != id));
        assert_eq!(
            after.change_repo_prs,
            before
                .change_repo_prs
                .into_iter()
                .filter(|p| p.run_id != id)
                .collect::<Vec<_>>()
        );
        let detached: bool = store
            .conn
            .query_row(
                "SELECT consumed_by_wait_id IS NULL FROM external_event_ledger WHERE id='ev'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(detached);
    }

    #[test]
    fn demo_seed_is_repeatable_and_populates_canonical_workflows_and_all_pending_gates() {
        let store = FactoryStore::open_in_memory().expect("open in-memory store");
        demo::seed_demo(&store).expect("seed demo data first time");
        let snap1 = store.load_snapshot(true).expect("load snapshot 1");

        // Seeding a second time must be idempotent (zero duplicated telemetry or rows)
        demo::seed_demo(&store).expect("seed demo data second time");
        let snap2 = store.load_snapshot(true).expect("load snapshot 2");
        assert_eq!(snap1, snap2);

        assert!(snap1.demo_mode);
        assert_eq!(snap1.projects.len(), 2);
        assert_eq!(snap1.repositories.len(), 4);
        assert_eq!(snap1.nodes.len(), 2);
        assert_eq!(snap1.requirements.len(), 7);
        assert_eq!(snap1.runs.len(), 7);
        // P1 #5: Strict Rust `--demo` <-> Static Demo Mode parity on `run-atlas-stacked-v2`!
        assert_eq!(snap1.plans.len(), 2);
        assert_eq!(snap1.changes.len(), 5);
        assert_eq!(snap1.change_repo_prs.len(), 3);
        assert_eq!(snap1.external_waits.len(), 1);
        assert_eq!(
            snap1
                .stage_attempts
                .iter()
                .filter(|a| a.run_id == "run-atlas-stacked-v2")
                .count(),
            11
        );
        assert!(
            snap1.change_repo_prs.iter().any(|p| p.id == "pr-gw-web-sdk"
                && p.parent_change_id.as_deref() == Some("ch-gw-v2-sdk"))
        );
        assert!(
            snap1
                .artifacts
                .iter()
                .any(|a| a.id == "art-gw-merge-verify")
        );
        assert!(snap1.artifacts.iter().any(|a| a.id == "art-gw-web-review"));

        // Every seeded run's workflow_yaml must deserialize into WorkflowSpec (v1) or WorkflowSpecV2 (v2)
        for run in &snap1.runs {
            if run.workflow_id.ends_with("-v2") {
                let wf: WorkflowSpecV2 = serde_yaml::from_str(&run.workflow_yaml)
                    .expect("parse seeded v2 workflow_yaml");
                assert_eq!(wf.id, run.workflow_id);
                assert!(!wf.stages.is_empty());
            } else {
                let wf: WorkflowSpec =
                    serde_yaml::from_str(&run.workflow_yaml).expect("parse seeded workflow_yaml");
                assert_eq!(wf.id, run.workflow_id);
                assert_eq!(wf.stages.len(), 6);
            }
        }

        // All 5 gate types must be present as PENDING gates in Demo Mode
        let pending = store.list_gates(true).expect("pending gates");
        assert!(pending.iter().any(|g| g.gate_type == GateType::Ask));
        assert!(pending.iter().any(|g| g.gate_type == GateType::Brief));
        assert!(pending.iter().any(|g| g.gate_type == GateType::Grill));
        assert!(
            pending
                .iter()
                .any(|g| g.gate_type == GateType::StageApproval)
        );
        assert!(
            pending
                .iter()
                .any(|g| g.gate_type == GateType::HumanStageDecision)
        );

        // All seeded artifacts must have valid 64-hex SHA-256 digests
        for art in &snap1.artifacts {
            assert!(art.has_valid_sha256(), "invalid digest on {}", art.id);
        }

        // Verify telemetry distinguishes AutomaticFailover from ManualOverride (P1-8)
        let rich_summary = snap1
            .telemetry_summaries
            .iter()
            .find(|s| s.run_id == "run-atlas-checkout")
            .expect("rich run summary");
        assert_eq!(rich_summary.retry_count, 2);
        // Seeded 1 AutomaticFailover + 1 ManualOverride -> failover count MUST be 1
        assert_eq!(rich_summary.model_failover_count, 1);
        assert!(rich_summary.total_input_tokens > 0);
        assert!(rich_summary.total_cost_usd > 0.0);
    }

    #[test]
    fn transactional_event_ingestion_prevents_duplicates_stale_writes_and_overflow() {
        let store = FactoryStore::open_in_memory().expect("open store");
        demo::seed_demo(&store).expect("seed demo");

        // Feed real LF-framed raw bytes with a trailing partial line
        let line1 = serde_json::to_string(&HarnessEvent::TurnEnded {
            turn_index: 1,
            model: "anthropic/claude-sonnet-4-6".into(),
            input_tokens: 1_000,
            output_tokens: 200,
            cache_read_tokens: 500,
            cost_usd: Some(0.05),
            ts_ms: 1_760_000_050_000,
        })
        .unwrap();
        let raw = format!("{line1}\n{{\"kind\":\"agent_started\",\"ts_ms\":1760");
        let (complete_lines, consumed) = extract_complete_lf_lines(raw.as_bytes());
        assert_eq!(complete_lines.len(), 1);
        assert!(consumed < raw.len());
        let decoded: Vec<HarnessEvent> = complete_lines
            .iter()
            .map(|b| serde_json::from_slice(b).unwrap())
            .collect();

        // First ingestion at expected offset 512 succeeds
        let next = store
            .ingest_stage_events(
                "run-atlas-checkout",
                "att-atlas-rev-1",
                512,
                consumed as u64,
                &decoded,
            )
            .expect("ingest batch");
        assert_eq!(next, 512 + consumed as u64);

        // Replaying the exact same batch at offset 512 MUST fail as StaleOffset without duplicating events
        let count_before = store
            .list_telemetry_events("run-atlas-checkout")
            .unwrap()
            .len();
        let replay = store.ingest_stage_events(
            "run-atlas-checkout",
            "att-atlas-rev-1",
            512,
            consumed as u64,
            &decoded,
        );
        assert!(matches!(replay, Err(StoreError::StaleOffset { .. })));
        let count_after = store
            .list_telemetry_events("run-atlas-checkout")
            .unwrap()
            .len();
        assert_eq!(count_before, count_after);

        // Zero-byte nonempty event batch MUST be rejected without mutating telemetry or offset
        let count_before_zero = store
            .list_telemetry_events("run-atlas-checkout")
            .unwrap()
            .len();
        let zero_err =
            store.ingest_stage_events("run-atlas-checkout", "att-atlas-rev-1", next, 0, &decoded);
        assert!(matches!(
            zero_err,
            Err(StoreError::ZeroByteEventBatch { event_count: 1 })
        ));
        assert_eq!(
            store
                .list_telemetry_events("run-atlas-checkout")
                .unwrap()
                .len(),
            count_before_zero
        );

        // Out-of-range offset rejected without mutation
        let overflow = store.ingest_stage_events(
            "run-atlas-checkout",
            "att-atlas-rev-1",
            next,
            MAX_SAFE_JS_INT,
            &[],
        );
        assert!(matches!(overflow, Err(StoreError::OffsetOutOfRange { .. })));

        // Cross-run attempt mismatch rejected as NotFound
        let wrong_run =
            store.ingest_stage_events("run-m2-ssh", "att-atlas-rev-1", next, 10, &decoded);
        assert!(matches!(wrong_run, Err(StoreError::NotFound { .. })));
    }

    #[test]
    fn gate_registration_and_resolution_are_replay_safe_and_conflict_checked() {
        let store = FactoryStore::open_in_memory().expect("open store");
        demo::seed_demo(&store).expect("seed demo");

        let pending = store.list_gates(true).expect("pending gates");
        let original = pending
            .iter()
            .find(|g| g.id == "gate-m2-herder-ask")
            .expect("ask gate")
            .clone();

        let answer = serde_json::json!({ "selected": ["2,000 lines (Recommended)"] });
        store
            .resolve_gate(&original.id, &answer, 1_760_000_888_000)
            .expect("first resolve");

        // Replaying identical resolution is idempotent
        store
            .resolve_gate(&original.id, &answer, 1_760_000_889_000)
            .expect("idempotent duplicate resolve");

        // Conflicting second resolution MUST fail
        let other = serde_json::json!({ "selected": ["10,000 lines"] });
        assert!(matches!(
            store.resolve_gate(&original.id, &other, 1_760_000_890_000),
            Err(StoreError::GateConflict { .. })
        ));

        // Replaying the original Pending gate request MUST NOT erase the human decision!
        let replayed = store
            .register_gate_request(&original)
            .expect("replay gate request");
        assert_eq!(replayed.status, GateStatus::Resolved);
        assert_eq!(replayed.response, Some(answer));

        // Reusing gate ID with a different payload/attempt MUST fail with GateConflict
        let mut tampered = original.clone();
        tampered.attempt_id = "att-atlas-rev-1".into();
        tampered.run_id = "run-atlas-checkout".into();
        assert!(matches!(
            store.register_gate_request(&tampered),
            Err(StoreError::GateConflict { .. })
        ));

        // Registering a pre-resolved or incomplete gate directly MUST fail validation
        let mut pre_resolved = original.clone();
        pre_resolved.id = "gate-pre-resolved".into();
        pre_resolved.status = GateStatus::Resolved;
        pre_resolved.response = None;
        pre_resolved.resolved_at_ms = None;
        assert!(matches!(
            store.register_gate_request(&pre_resolved),
            Err(StoreError::GateInvalid(
                GateValidationError::InvalidLifecycleState { .. }
            ))
        ));

        // Cancelling a pending gate then trying to resolve it MUST fail with GateAlreadyClosed
        store
            .cancel_gate("gate-m2-ssh-brief", 1_760_000_891_000)
            .expect("cancel pending gate");
        assert!(matches!(
            store.resolve_gate(
                "gate-m2-ssh-brief",
                &serde_json::json!({"ok": true}),
                1_760_000_892_000
            ),
            Err(StoreError::GateAlreadyClosed {
                status: GateStatus::Cancelled,
                ..
            })
        ));
    }

    #[test]
    fn composite_foreign_keys_block_cross_run_gates_parents_and_duplicate_attempts() {
        let store = FactoryStore::open_in_memory().expect("open store");
        demo::seed_demo(&store).expect("seed demo");

        // Cross-run gate (run-atlas-checkout paired with attempt belonging to run-m2-ssh)
        let cross_gate = GateRecord {
            id: "gate-cross-run".into(),
            run_id: "run-atlas-checkout".into(),
            attempt_id: "att-m2-ssh-plan-1".into(),
            gate_type: GateType::StageApproval,
            status: GateStatus::Pending,
            request: GatePayload::StageApproval {
                stage_id: "plan".into(),
                artifact_ids: vec![],
                memory_proposal_ids: vec![],
            },
            response: None,
            created_at_ms: 1,
            resolved_at_ms: None,
        };
        assert!(matches!(
            store.register_gate_request(&cross_gate),
            Err(StoreError::Sqlite(_))
        ));

        // Cross-run parent_attempt_id
        let cross_parent = StageAttempt {
            id: "att-cross-parent".into(),
            run_id: "run-m2-ssh".into(),
            change_id: None,
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: None,
            attempt_no: 1,
            parent_attempt_id: Some("att-atlas-disc-1".into()),
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 100,
            ended_at_ms: None,
        };
        assert!(matches!(
            store.upsert_stage_attempt(&cross_parent),
            Err(StoreError::Sqlite(_))
        ));

        // Duplicate (run_id, stage_id, attempt_no) with distinct id
        let dup_attempt = StageAttempt {
            id: "att-dup-no".into(),
            run_id: "run-m2-ssh".into(),
            change_id: None,
            stage_id: "plan".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Plan,
            stage_label: None,
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("staff-architect".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 100,
            ended_at_ms: None,
        };
        assert!(matches!(
            store.upsert_stage_attempt(&dup_attempt),
            Err(StoreError::Sqlite(_))
        ));

        // Invalid workspace passed directly to upsert_run rejected at store boundary (P1-1)
        let bad_run = Run {
            ephemeral: false,
            id: "run-bad-ws".into(),
            requirement_id: "req-m2-ssh".into(),
            workflow_id: "default-sdlc-v1".into(),
            workflow_yaml: DEFAULT_WORKFLOW_YAML.into(),
            auto_merge_when_green: false,
            harness_id: DEFAULT_HARNESS_ID.into(),
            node_id: NodeId::local(),
            node_group_id: None,
            pinned_work_root: None,
            status: RunStatus::Queued,
            current_stage: "discover".into(),
            intervention_reason: None,
            workspace: RequirementWorkspace {
                root: "/work/a".into(),
                repos: vec![],
                active_cwd: "/work/a".into(),
            },
            workspace_materialized: true,
            pr_set: vec![],
            archived_at_ms: None,
            parent_run_id: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            workflow_params: Default::default(),
            pinned_delivery_modes: Default::default(),
        };
        assert!(matches!(
            store.upsert_run(&bad_run),
            Err(StoreError::WorkspaceInvalid(WorkspaceError::EmptyRepos))
        ));
    }

    #[test]
    fn fts5_syncs_updates_deletes_and_checks_search_limits() {
        let store = FactoryStore::open_in_memory().expect("open store");
        demo::seed_demo(&store).expect("seed demo");

        assert!(
            !store
                .search_memory("timeouts", 5)
                .expect("find initial text")
                .is_empty()
        );

        // Update doc: new term appears AND old term disappears
        store
            .upsert_memory_doc(&MemoryDoc {
                id: "mem-global-standards".into(),
                layer: MemoryLayer::Global,
                source_kind: MemorySourceKind::FactoryRepo,
                scope_id: "global".into(),
                rel_path: "global/standards.md".into(),
                title: "Global Engineering Standards".into(),
                body: "Enforce deterministic_quantum_guard everywhere.".into(),
                content_sha256: "sha256-updated".into(),
                updated_at_ms: 1_760_000_999_000,
            })
            .expect("update doc");
        assert_eq!(
            store
                .search_memory("deterministic_quantum_guard", 5)
                .unwrap()
                .len(),
            1
        );
        assert!(store.search_memory("timeouts", 5).unwrap().is_empty());

        // Delete doc: term disappears from FTS5
        store
            .delete_memory_doc("mem-global-standards")
            .expect("delete doc");
        assert!(
            store
                .search_memory("deterministic_quantum_guard", 5)
                .unwrap()
                .is_empty()
        );

        // Checked limits: 0 returns empty, MAX succeeds, MAX+1 and usize::MAX fail cleanly
        assert!(store.search_memory("vendor", 0).unwrap().is_empty());
        assert!(
            !store
                .search_memory("vendor", MAX_MEMORY_SEARCH_LIMIT)
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            store.search_memory("vendor", MAX_MEMORY_SEARCH_LIMIT + 1),
            Err(StoreError::SearchLimitOutOfRange { .. })
        ));
        assert!(matches!(
            store.search_memory("vendor", usize::MAX),
            Err(StoreError::SearchLimitOutOfRange { .. })
        ));
    }

    #[test]
    fn concurrent_first_open_and_persistent_wal_reopen_succeed() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "aifragments-factory-store-concurrent-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).expect("create tmp dir");
        // Stress concurrent first-open across 5 fresh databases x 4 threads (WAL lock-upgrade retry)
        for round in 0..5 {
            let db_path = tmp_dir.join(format!("state-{round}.db"));
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
            let mut handles = Vec::new();
            for _ in 0..4 {
                let p = db_path.clone();
                let b = barrier.clone();
                handles.push(std::thread::spawn(move || {
                    b.wait();
                    FactoryStore::open(&p).expect("concurrent first open must succeed")
                }));
            }
            let stores: Vec<FactoryStore> =
                handles.into_iter().map(|h| h.join().unwrap()).collect();

            if round == 0 {
                let mode: String = stores[0]
                    .conn
                    .pragma_query_value(None, "journal_mode", |r| r.get(0))
                    .expect("query journal_mode");
                assert_eq!(mode.to_lowercase(), "wal");
                let fk: i64 = stores[0]
                    .conn
                    .pragma_query_value(None, "foreign_keys", |r| r.get(0))
                    .expect("query foreign_keys");
                assert_eq!(fk, 1);

                demo::seed_demo(&stores[0]).expect("seed demo on disk");
            }
            drop(stores);
        }

        let db_path = tmp_dir.join("state-0.db");

        let reopened = FactoryStore::open(&db_path).expect("reopen file store");
        let snap = reopened
            .load_snapshot(false)
            .expect("load reopened snapshot");
        assert_eq!(snap.projects.len(), 2);
        assert_eq!(snap.runs.len(), 7);
        assert!(
            !reopened
                .search_memory("vendor neutral", 5)
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            reopened.update_run_status("nonexistent", RunStatus::Paused, None, 1),
            Err(StoreError::NotFound { entity: "run", .. })
        ));

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn feedback_crud_and_markdown_export() {
        let store = FactoryStore::open_in_memory().expect("open store");
        demo::seed_demo(&store).expect("seed demo");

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
    fn rfc004_acceptance_check_1_m1a_upgrade_preserves_all_records_and_restores_fks() {
        let tmp_dir =
            std::env::temp_dir().join(format!("factory-rfc004-mig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let db_path = tmp_dir.join("legacy-m1a.db");

        // 1. Build a genuine populated M1a database using ONLY migrations 1..=3!
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.pragma_update(None, "foreign_keys", "ON").unwrap();
            conn.execute_batch(
                "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at_ms INTEGER NOT NULL);",
            )
            .unwrap();
            for spec in &MIGRATIONS[..3] {
                conn.execute_batch(spec.sql).unwrap();
                conn.execute(
                    "INSERT INTO schema_migrations (version, applied_at_ms) VALUES (?1, 1000)",
                    params![spec.version],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO nodes (id, label, transport_kind, mux_kind, ssh_host, work_root, health_json)
                 VALUES ('local', 'Local', 'local', 'rex', NULL, '/work', '{\"status\":\"online\",\"message\":null,\"git_available\":true,\"mux_available\":true,\"harness_available\":true,\"checked_at_ms\":1}')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO projects (id, slug, name, workflow_id, memory_root, trust_project_pi, strict_arch_blocking, created_at_ms)
                 VALUES ('proj-legacy', 'legacy', 'Legacy', 'default-sdlc-v1', '/mem', 0, 0, 1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO repositories (id, project_id, slug, local_path, default_branch, arch_role)
                 VALUES ('repo-legacy', 'proj-legacy', 'app', '/repos/app', 'main', 'core')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO requirements (id, project_id, slug, title, description, target_repos_json, status, created_at_ms)
                 VALUES ('req-leg', 'proj-legacy', 's', 'Legacy Req', 'desc', '[\"repo-legacy\"]', 'active', 1)",
                [],
            )
            .unwrap();
            let ws_json = serde_json::to_string(
                &RequirementWorkspace::new(
                    "/work/leg",
                    vec![RepoWorktree {
                        repo_id: "repo-legacy".into(),
                        slug: "app".into(),
                        path: "/work/leg/repos/app".into(),
                        branch: "feat/leg".into(),
                        base_ref: "main".into(),
                    }],
                )
                .unwrap(),
            )
            .unwrap();
            conn.execute(
                "INSERT INTO runs (id, requirement_id, workflow_id, workflow_yaml, status, current_stage, workspace_json, pr_set_json, created_at_ms, updated_at_ms)
                 VALUES ('run-leg', 'req-leg', 'default-sdlc-v1', ?1, 'waiting_for_human', 'plan', ?2, '[]', 1, 2)",
                params![DEFAULT_WORKFLOW_YAML, ws_json],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO stage_attempts (id, run_id, stage_id, attempt_no, parent_attempt_id, transition_reason, node_id, persona_id, mux_handle_json, last_event_offset, status, verdict, started_at_ms, ended_at_ms, consumed_at_ms)
                 VALUES ('att-leg-1', 'run-leg', 'plan', 1, NULL, 'init', 'local', 'deleted-legacy-persona', NULL, 4096, 'succeeded', 'pass', 10, 20, 25)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO artifacts (id, attempt_id, name, sha256, rel_path, mime_type, created_at_ms)
                 VALUES ('art-leg-1', 'att-leg-1', 'plan.md', '01ba4719c80b6fe911b091a7c05124b64eeece964e09c058ef8f9805daca546b', 'artifacts/plan.md', 'text/markdown', 15)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO gates (id, run_id, attempt_id, gate_type, status, request_json, response_json, created_at_ms, resolved_at_ms, delivered_at_ms, consumed_at_ms)
                 VALUES ('gate-leg-1', 'run-leg', 'att-leg-1', 'stage_approval', 'pending', '{\"type\":\"stage_approval\",\"stage_id\":\"plan\",\"artifact_ids\":[\"art-leg-1\"],\"memory_proposal_ids\":[]}', NULL, 25, NULL, NULL, NULL)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO telemetry_events (run_id, attempt_id, source_offset, event_index, event_kind, event_json, ts_ms)
                 VALUES ('run-leg', 'att-leg-1', 0, 0, 'agent_started', '{\"kind\":\"agent_started\",\"ts_ms\":11}', 11)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO memory_docs (id, layer, scope_id, rel_path, title, body, content_sha256, updated_at_ms)
                 VALUES ('mem-leg-run', 'run', 'run-leg', 'run/notes.md', 'Notes', 'legacy run note', '01ba4719c80b6fe911b091a7c05124b64eeece964e09c058ef8f9805daca546b', 12)",
                [],
            )
            .unwrap();
        }

        // 2. Open through real FactoryStore::open -> runs Migration 0004 safely!
        let upgraded = FactoryStore::open(&db_path).expect("Migration 0004 upgrade must succeed");
        let fk_on: i64 = upgraded
            .conn
            .pragma_query_value(None, "foreign_keys", |r| r.get(0))
            .unwrap();
        assert_eq!(fk_on, 1, "PRAGMA foreign_keys MUST be restored to ON");

        let attempts = upgraded.list_stage_attempts(Some("run-leg")).unwrap();
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].last_event_offset, 4096);
        assert_eq!(
            attempts[0].persona_id.as_deref(),
            Some("deleted-legacy-persona")
        );
        assert_eq!(attempts[0].board_column, SemanticBoardColumn::Plan);
        assert_eq!(upgraded.list_artifacts().unwrap().len(), 1);
        assert_eq!(upgraded.list_gates(true).unwrap().len(), 1);
        assert_eq!(upgraded.list_telemetry_events("run-leg").unwrap().len(), 1);
        let mem = upgraded.list_memory_docs().unwrap();
        assert_eq!(mem.len(), 1);
        assert_eq!(mem[0].layer, MemoryLayer::Task);
        assert_eq!(mem[0].source_kind, MemorySourceKind::FactoryRepo);

        // 3. Immediate post-commit reopen MUST be a clean idempotent no-op!
        drop(upgraded);
        let reopened =
            FactoryStore::open(&db_path).expect("reopen after Migration 0004 must be no-op");
        assert_eq!(reopened.list_artifacts().unwrap().len(), 1);
        assert_eq!(reopened.list_gates(true).unwrap().len(), 1);

        // 4. P2 #3: Complete Acceptance Check #1 by consuming the preserved M1a StageApproval gate
        //    and continuing the pinned versionless `default-sdlc-v1` workflow into `implement`!
        reopened
            .resolve_gate("gate-leg-1", &serde_json::json!({"approved": true}), 30)
            .unwrap();
        let next_impl = StageAttempt {
            id: "att-leg-impl-1".into(),
            run_id: "run-leg".into(),
            change_id: None,
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("implement".into()),
            attempt_no: 1,
            parent_attempt_id: Some("att-leg-1".into()),
            transition_reason: Some("gate_approved".into()),
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 31,
            ended_at_ms: None,
        };
        reopened
            .upsert_persona(&ResolvedPersona {
                id: "careful-implementer".into(),
                name: "Careful Implementer".into(),
                role: "Implement".into(),
                system_instructions: String::new(),
                models: vec![ModelSpec {
                    provider: "anthropic".into(),
                    id: "claude-sonnet-4-6".into(),
                    thinking: ThinkingLevel::High,
                }],
                max_transient_errors_before_failover: 2,
                stage_budget_cap_usd: None,
                skills: vec![],
                extensions: vec![],
                mcp_allowlist: McpAllowlist::default(),
            })
            .unwrap();
        reopened
            .consume_stage_gate_and_transition("run-leg", "gate-leg-1", Some(&next_impl), 31)
            .expect("preserved M1a StageApproval gate must advance workflow cleanly after Migration 0004");
        assert_eq!(
            reopened.list_stage_attempts(Some("run-leg")).unwrap().len(),
            2
        );
        assert!(reopened.list_gates(true).unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn pr_mergeability_survives_non_poll_updates_until_replaced_or_cleared() {
        use factory_domain::PrMergeableState::{Clean, Conflicting};
        let store = FactoryStore::open_in_memory().unwrap();
        demo::seed_demo(&store).unwrap();
        let original = store.list_change_repo_prs(None).unwrap().pop().unwrap();
        let stored_state = || {
            store
                .get_change_repo_pr(&original.id)
                .unwrap()
                .unwrap()
                .mergeable_state
        };
        assert_eq!(stored_state(), None);
        let mut poll = original.clone();
        poll.last_polled_at_ms = Some(1);
        poll.mergeable_state = Some(Conflicting);
        store.upsert_change_repo_pr(&poll).unwrap();
        store.upsert_change_repo_pr(&original).unwrap();
        assert_eq!(stored_state(), Some(Conflicting));
        poll.last_polled_at_ms = Some(2);
        poll.mergeable_state = Some(Clean);
        store.upsert_change_repo_pr(&poll).unwrap();
        assert_eq!(stored_state(), Some(Clean));
        poll.mergeable_state = None;
        store.upsert_change_repo_pr(&poll).unwrap();
        assert_eq!(stored_state(), None);
    }

    #[test]
    fn rfc004_acceptance_check_2_partial_indexes_and_composite_fk_invariants() {
        let store = FactoryStore::open_in_memory().unwrap();
        demo::seed_demo(&store).unwrap();

        let plan1 = Plan {
            id: "plan-atlas-v1".into(),
            run_id: "run-atlas-checkout".into(),
            version: 1,
            implicit: false,
            status: PlanStatus::Active,
            summary: "Two-change checkout plan".into(),
            plan_yaml: "plan_version: 1\nchanges: []\n".into(),
            delivery_override_json: None,
            created_at_ms: 100,
            approved_at_ms: Some(105),
        };
        store.upsert_plan(&plan1).unwrap();
        let dup_active = Plan {
            id: "plan-atlas-v2-dup".into(),
            version: 2,
            ..plan1.clone()
        };
        assert!(
            store.upsert_plan(&dup_active).is_err(),
            "at most ONE active plan per run"
        );

        let mk_ws = |root: &str, repo_id: &str, slug: &str| {
            RequirementWorkspace::new(
                root,
                vec![RepoWorktree {
                    repo_id: repo_id.into(),
                    slug: slug.into(),
                    path: format!("{root}/repos/{slug}"),
                    branch: format!("feat/{slug}"),
                    base_ref: "main".into(),
                }],
            )
            .unwrap()
        };
        let ch1 = Change {
            id: "ch-1".into(),
            run_id: "run-atlas-checkout".into(),
            plan_id: "plan-atlas-v1".into(),
            slug: "ch-01-schema".into(),
            title: "Schema".into(),
            target_repos: vec!["repo-atlas-api".into()],
            depends_on: vec![],
            acceptance_criteria: vec![],
            workspace: mk_ws("/work/ch1", "repo-atlas-api", "api"),
            branch_strategy: BranchStrategy::Stacked,
            status: ChangeStatus::Running,
            current_stage: Some("implement".into()),
            review_cycle_count: 0,
            created_at_ms: 110,
            updated_at_ms: 110,
            merged_at_ms: None,
        };
        let ch2 = Change {
            id: "ch-2".into(),
            slug: "ch-02-middleware".into(),
            title: "Middleware".into(),
            depends_on: vec!["ch-1".into()],
            workspace: mk_ws("/work/ch2", "repo-atlas-api", "api"),
            ..ch1.clone()
        };
        store.upsert_change(&ch1).unwrap();
        store.upsert_change(&ch2).unwrap();

        let att_c1 = StageAttempt {
            id: "att-ch1-impl-1".into(),
            run_id: "run-atlas-checkout".into(),
            change_id: Some("ch-1".into()),
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("Implement Schema".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Running,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 120,
            ended_at_ms: None,
        };
        let att_c2 = StageAttempt {
            id: "att-ch2-impl-1".into(),
            change_id: Some("ch-2".into()),
            ..att_c1.clone()
        };
        store.upsert_stage_attempt(&att_c1).unwrap();
        store.upsert_stage_attempt(&att_c2).unwrap();

        let dup_c1 = StageAttempt {
            id: "att-ch1-impl-1-dup".into(),
            ..att_c1.clone()
        };
        assert!(store.upsert_stage_attempt(&dup_c1).is_err());

        let human_att = StageAttempt {
            id: "att-plan-signoff-1".into(),
            run_id: "run-atlas-checkout".into(),
            change_id: None,
            stage_id: "plan_signoff".into(),
            stage_kind: StageKind::Human,
            board_column: SemanticBoardColumn::Plan,
            stage_label: Some("Plan Sign-Off".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: None,
            harness_id: None,
            persona_id: None,
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::WaitingForHuman,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 125,
            ended_at_ms: None,
        };
        store.upsert_stage_attempt(&human_att).unwrap();
        let bad_human = StageAttempt {
            id: "att-bad-human".into(),
            stage_id: "plan_signoff_2".into(),
            persona_id: Some("staff-architect".into()),
            ..human_att.clone()
        };
        assert!(store.upsert_stage_attempt(&bad_human).is_err());

        let cross_run_att = StageAttempt {
            id: "att-cross-run".into(),
            run_id: "run-m2-ssh".into(),
            change_id: Some("ch-1".into()),
            ..att_c1.clone()
        };
        assert!(store.upsert_stage_attempt(&cross_run_att).is_err());

        let pr1 = ChangeRepoPr {
            id: "crp-ch1-api".into(),
            run_id: "run-atlas-checkout".into(),
            plan_id: "plan-atlas-v1".into(),
            change_id: "ch-1".into(),
            repo_id: "repo-atlas-api".into(),
            repo_slug: "api".into(),
            branch: "feat/ch-1".into(),
            base_branch: "main".into(),
            merge_order: 0,
            pr_number: Some(101),
            pr_url: None,
            expected_head_sha: Some("sha1".into()),
            remote_head_sha: Some("sha1".into()),
            pre_push_remote_sha: None,
            pending_push_head_sha: None,
            parent_change_id: None,
            branch_point_sha: None,
            restack_state: RestackState::Idle,
            merge_commit_sha: None,
            state: ChangePrState::Open,
            cursor_json: "{}".into(),
            hidden_at_ms: None,
            updated_at_ms: 130,
            pr_title: None,
            checks_summary: None,
            mergeable_state: None,
            last_polled_at_ms: None,
            last_poll_error: None,
            delivery_mode: Default::default(),
        };
        store.upsert_change_repo_pr(&pr1).unwrap();
        let pr2_ok = ChangeRepoPr {
            id: "crp-ch2-api".into(),
            change_id: "ch-2".into(),
            branch: "feat/ch-2".into(),
            base_branch: "feat/ch-1".into(),
            parent_change_id: Some("ch-1".into()),
            branch_point_sha: Some("sha1".into()),
            ..pr1.clone()
        };
        store.upsert_change_repo_pr(&pr2_ok).unwrap();
        let pr2_bad_cross_repo = ChangeRepoPr {
            id: "crp-ch2-sdk-bad".into(),
            change_id: "ch-2".into(),
            repo_id: "repo-atlas-sdk".into(),
            repo_slug: "sdk".into(),
            parent_change_id: Some("ch-1".into()),
            ..pr1.clone()
        };
        assert!(
            store.upsert_change_repo_pr(&pr2_bad_cross_repo).is_err(),
            "cross-repository branch parent MUST be rejected by composite FK"
        );

        store
            .conn
            .execute(
                "INSERT INTO task_memory_entries (id, run_id, change_id, scope_kind, mem_key, revision, content, content_sha256, updated_at_ms)
                 VALUES ('tm-1', 'run-atlas-checkout', NULL, 'initiative', 'plan_spec', 1, 'v1', '01ba4719c80b6fe911b091a7c05124b64eeece964e09c058ef8f9805daca546b', 1)",
                [],
            )
            .unwrap();
        let dup_init = store.conn.execute(
            "INSERT INTO task_memory_entries (id, run_id, change_id, scope_kind, mem_key, revision, content, content_sha256, updated_at_ms)
             VALUES ('tm-2', 'run-atlas-checkout', NULL, 'initiative', 'plan_spec', 1, 'v2', '01ba4719c80b6fe911b091a7c05124b64eeece964e09c058ef8f9805daca546b', 2)",
            [],
        );
        assert!(
            dup_init.is_err(),
            "duplicate NULL-scoped initiative Task memory key MUST be rejected"
        );

        let ev_entry = ExternalEventLedgerEntry {
            id: "eel-1".into(),
            provider: "github".into(),
            repo_id: "repo-atlas-api".into(),
            pr_number: 101,
            external_event_id: "comment-999".into(),
            event_type: "pr_review_comment".into(),
            head_sha: Some("sha1".into()),
            payload_json: "{}".into(),
            observed_at_ms: 200,
            consumed_by_wait_id: None,
        };
        assert!(store.record_external_event_if_new(&ev_entry).unwrap());
        let ev_dup = ExternalEventLedgerEntry {
            id: "eel-2".into(),
            ..ev_entry
        };
        assert!(!store.record_external_event_if_new(&ev_dup).unwrap());

        // P1 #13: Concurrent Change attempts (`att-ch1-impl-1` started BEFORE `att-ch2-impl-1`):
        // completing `ch-1` MUST persist its status, verdict & outcome_transition even though `ch-2` is newer!
        let c1_done = HarnessEvent::StageCompleted {
            verdict: StageVerdict::Pass,
            transition: Some("custom_review".into()),
            summary: "ch-1 implemented".into(),
            ts_ms: 250,
        };
        store
            .ingest_stage_events_with_transition(
                "run-atlas-checkout",
                "att-ch1-impl-1",
                0,
                42,
                &[c1_done],
                Some(EventLifecycleTransition {
                    attempt_status: StageAttemptStatus::Succeeded,
                    verdict: Some(StageVerdict::Pass),
                    outcome_transition: Some("custom_review".into()),
                    intervention_reason: None,
                    ended_at_ms: Some(250),
                    run_status: RunStatus::Running,
                    updated_at_ms: 250,
                }),
            )
            .unwrap();
        let saved_c1 = store
            .list_stage_attempts(Some("run-atlas-checkout"))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-ch1-impl-1")
            .unwrap();
        assert_eq!(saved_c1.status, StageAttemptStatus::Succeeded);
        assert_eq!(saved_c1.verdict, Some(StageVerdict::Pass));
        assert_eq!(
            saved_c1.outcome_transition.as_deref(),
            Some("custom_review")
        );

        // P1 #13: BOTH concurrent completed Change attempts MUST independently pass consumption check!
        store
            .ingest_stage_events_with_transition(
                "run-atlas-checkout",
                "att-ch2-impl-1",
                0,
                42,
                &[HarnessEvent::StageCompleted {
                    verdict: StageVerdict::Pass,
                    transition: None,
                    summary: "ch-2 implemented".into(),
                    ts_ms: 252,
                }],
                Some(EventLifecycleTransition {
                    attempt_status: StageAttemptStatus::Succeeded,
                    verdict: Some(StageVerdict::Pass),
                    outcome_transition: Some("pass".into()),
                    intervention_reason: None,
                    ended_at_ms: Some(252),
                    run_status: RunStatus::Running,
                    updated_at_ms: 252,
                }),
            )
            .unwrap();
        store
            .check_attempt_consumable("run-atlas-checkout", "att-ch1-impl-1")
            .expect("earlier concurrent Change attempt MUST pass consumption validation");
        store
            .check_attempt_consumable("run-atlas-checkout", "att-ch2-impl-1")
            .expect("later concurrent Change attempt MUST pass consumption validation");

        // P0 #1 & P1 #1: Pending coordinator-only HumanStageDecision MUST NOT appear in
        // worker-facing `list_outstanding_gate_ids`, while a worker Ask gate DOES appear!
        store
            .register_gate_request(&GateRecord {
                id: "gate-hsd-1".into(),
                run_id: "run-atlas-checkout".into(),
                attempt_id: "att-plan-signoff-1".into(),
                gate_type: GateType::HumanStageDecision,
                status: GateStatus::Pending,
                request: GatePayload::HumanStageDecision {
                    stage_id: "plan_signoff".into(),
                    stage_label: Some("Plan Sign-Off".into()),
                    prompt: None,
                    artifact_ids: vec![],
                    transitions: vec!["approve".into(), "revise".into()],
                    allow_plan_edit: true,
                    concurrency_review_required: true,
                },
                response: None,
                created_at_ms: 260,
                resolved_at_ms: None,
            })
            .unwrap();
        store
            .register_gate_request(&GateRecord {
                id: "gate-worker-ask-1".into(),
                run_id: "run-atlas-checkout".into(),
                attempt_id: "att-ch1-impl-1".into(),
                gate_type: GateType::Ask,
                status: GateStatus::Pending,
                request: GatePayload::Ask {
                    questions: vec![AskQuestion {
                        id: "q1".into(),
                        question: "Use UUIDv7?".into(),
                        context: None,
                        multi_select: false,
                        options: vec![
                            AskOption {
                                label: "Yes".into(),
                                description: None,
                                recommended: true,
                                tradeoffs: vec![],
                            },
                            AskOption {
                                label: "No".into(),
                                description: None,
                                recommended: false,
                                tradeoffs: vec![],
                            },
                        ],
                    }],
                },
                response: None,
                created_at_ms: 261,
                resolved_at_ms: None,
            })
            .unwrap();
        let worker_outstanding = store
            .list_outstanding_gate_ids("run-atlas-checkout")
            .unwrap();
        assert!(worker_outstanding.contains(&"gate-worker-ask-1".to_string()));
        assert!(
            !worker_outstanding.contains(&"gate-hsd-1".to_string()),
            "pending HumanStageDecision MUST NOT contaminate worker pending counts"
        );
        assert!(
            !worker_outstanding.contains(&"gate-atlas-pr".to_string()),
            "pending StageApproval MUST NOT contaminate worker pending counts"
        );
        store
            .resolve_gate(
                "gate-hsd-1",
                &serde_json::json!({"transition": "approve"}),
                265,
            )
            .unwrap();
        assert!(matches!(
            store.mark_gate_delivered("gate-hsd-1", 266),
            Err(StoreError::GateConflict { .. })
        ));

        // P2 #2: Ownership collision on v2 upserts MUST return TransitionConflict!
        let colliding_plan = Plan {
            id: "plan-atlas-v1".into(),
            run_id: "run-m2-ssh".into(), // different owner!
            ..plan1
        };
        assert!(matches!(
            store.upsert_plan(&colliding_plan),
            Err(StoreError::TransitionConflict(_))
        ));
    }

    #[test]
    fn requirement_work_kind_roundtrips_patches_and_merges_cleanly() {
        let store = FactoryStore::open_in_memory().unwrap();
        store
            .upsert_project(&Project {
                id: "proj-wk".into(),
                slug: "wk".into(),
                name: "WorkKind Test".into(),
                workflow_id: "feature-sdlc-v2".into(),
                memory_templates: Vec::new(),
                memory_root: String::new(),
                trust_project_pi: false,
                trust_project_workflows: false,
                strict_arch_blocking: false,
                pr_auto_reply: true,
                default_harness_id: None,
                pr_plugin_id: None,
                created_at_ms: 1,
                tracker_link: None,
                workflow_param_defaults: Default::default(),
            })
            .unwrap();
        let req = Requirement {
            ephemeral: false,
            id: "req-wk-1".into(),
            project_id: "proj-wk".into(),
            slug: "wk-1".into(),
            title: "Refine search filter behavior".into(),
            description: "Neutral behavior refinement".into(),
            target_repo_ids: vec![],
            workflow_family: "bugfix-fast".into(),
            status: RequirementStatus::Queued,
            external_ref: Some(ExternalRequirementRef {
                source_plugin: "github".into(),
                external_id: "acme/api#42".into(),
                external_key: Some("acme/api#42".into()),
                external_url: Some("https://github.com/acme/api/issues/42".into()),
            }),
            work_kind: RequirementWorkKind::Improvement,
            priority: RequirementPriority::Normal,
            labels: vec!["enhancement".into()],
            preferred_workflow_id: Some("bugfix-fast-v2".into()),
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 100,
            preferred_workflow_params: Default::default(),
        };
        let (created, deduped, updated) = store
            .enqueue_or_upsert_requirement_atomic(&req, false)
            .unwrap();
        assert!(!deduped && !updated);
        assert_eq!(created.work_kind, RequirementWorkKind::Improvement);

        let loaded = store.get_requirement("req-wk-1").unwrap().unwrap();
        assert_eq!(loaded.work_kind, RequirementWorkKind::Improvement);

        // Patch work_kind to Feature while Queued
        let patched = store
            .patch_queued_requirement(
                "req-wk-1",
                &PatchRequirementRequest {
                    work_kind: Some(RequirementWorkKind::Feature),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(patched.work_kind, RequirementWorkKind::Feature);

        // External upsert with updated work_kind updates cleanly
        let incoming = Requirement {
            work_kind: RequirementWorkKind::Bug,
            ..req.clone()
        };
        let (merged, deduped2, updated2) = store
            .enqueue_or_upsert_requirement_with_kind_atomic(&incoming, true, false)
            .unwrap();
        assert!(deduped2 && updated2);
        assert_eq!(merged.work_kind, RequirementWorkKind::Bug);

        // Pass 1 P1 #6: Unlabeled tracker resync (`incoming_work_kind_present = false`, defaulted to Story)
        // MUST preserve the existing/patched `Bug` classification in BOTH live upsert & dry-run merge!
        let unlabeled_resync = Requirement {
            work_kind: RequirementWorkKind::Story,
            labels: vec!["backend".into()],
            ..req
        };
        let (dry_merged, dry_changed) =
            merge_requirement_for_upsert_with_kind(&merged, &unlabeled_resync, false, false);
        assert!(dry_changed); // labels changed, work_kind preserved!
        assert_eq!(dry_merged.work_kind, RequirementWorkKind::Bug);

        let (live_merged, deduped3, updated3) = store
            .enqueue_or_upsert_requirement_with_kind_atomic(&unlabeled_resync, false, false)
            .unwrap();
        assert!(deduped3 && updated3);
        assert_eq!(live_merged.work_kind, RequirementWorkKind::Bug);
    }

    #[test]
    fn ambiguous_spawn_is_reported_until_a_process_exit_is_confirmed() {
        let store = FactoryStore::open_in_memory().unwrap();
        demo::seed_demo(&store).unwrap();
        let project_id = store.list_projects().unwrap()[0].id.clone();
        let requirement = Requirement {
            ephemeral: false,
            id: "req-ambig-1".into(),
            project_id,
            slug: "ambig-1".into(),
            title: "Ambiguous spawn".into(),
            description: "desc".into(),
            target_repo_ids: vec![],
            workflow_family: "feature-sdlc".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            work_kind: Default::default(),
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 1,
            preferred_workflow_params: Default::default(),
        };
        store.upsert_requirement(&requirement).unwrap();
        let run = Run {
            ephemeral: false,
            id: "run-ambig-1".into(),
            requirement_id: requirement.id.clone(),
            workflow_id: "feature-sdlc-v2".into(),
            workflow_yaml: "id: wf\nversion: 2\nworkflow_family: test\nstages: []\n".into(),
            auto_merge_when_green: false,
            harness_id: DEFAULT_HARNESS_ID.into(),
            node_id: NodeId::local(),
            node_group_id: None,
            pinned_work_root: None,
            status: RunStatus::Running,
            current_stage: "implement".into(),
            intervention_reason: None,
            workspace: RequirementWorkspace::new(
                "/tmp/ws-ambig-1".to_string(),
                vec![RepoWorktree {
                    repo_id: "repo-x".into(),
                    slug: "repo-x".into(),
                    path: "/tmp/ws-ambig-1/repo-x".into(),
                    branch: "factory/ambig-1".into(),
                    base_ref: "main".into(),
                }],
            )
            .unwrap(),
            workspace_materialized: true,
            pr_set: vec![],
            archived_at_ms: None,
            parent_run_id: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            workflow_params: Default::default(),
            pinned_delivery_modes: Default::default(),
        };
        store.upsert_run(&run).unwrap();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: "att-ambig-1".into(),
                run_id: run.id.clone(),
                change_id: None,
                stage_id: "implement".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Implement,
                stage_label: None,
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: None,
                node_id: Some(NodeId::local()),
                harness_id: None,
                persona_id: Some(
                    store
                        .list_personas()
                        .unwrap()
                        .into_iter()
                        .next()
                        .unwrap()
                        .id,
                ),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Running,
                verdict: None,
                outcome_transition: None,
                intervention_reason: None,
                started_at_ms: 1,
                ended_at_ms: None,
            })
            .unwrap();
        // Simulate an in-flight spawn: reservation + spawn marker persisted, handle never written.
        store
            .conn
            .execute(
                "UPDATE stage_attempts SET admitted_at_ms = 10, spawn_started_at_ms = 11
                 WHERE id = 'att-ambig-1'",
                [],
            )
            .unwrap();

        assert_eq!(
            store.list_started_spawn_attempt_ids("run-ambig-1").unwrap(),
            vec!["att-ambig-1".to_string()]
        );
        store
            .close_run_and_archive_requirement_atomic(&requirement.id, Some(&run.id), 20)
            .unwrap();
        // Still reported on RETRY: closure alone does not prove the process stopped.
        assert_eq!(
            store.list_started_spawn_attempt_ids("run-ambig-1").unwrap(),
            vec!["att-ambig-1".to_string()]
        );
        // Once a process exit is confirmed (or a handle exists) it is no longer ambiguous.
        store
            .conn
            .execute(
                "UPDATE stage_attempts SET process_exited_at_ms = 30 WHERE id = 'att-ambig-1'",
                [],
            )
            .unwrap();
        assert!(
            store
                .list_started_spawn_attempt_ids("run-ambig-1")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn reopen_unconsumed_gate_only_reopens_unconsumed_coordinator_gates() {
        let store = FactoryStore::open_in_memory().unwrap();
        demo::seed_demo(&store).unwrap();
        let seed_gate = |id: &str, gate_type: GateType, request: GatePayload| {
            store
                .register_gate_request(&GateRecord {
                    id: id.into(),
                    run_id: "run-atlas-checkout".into(),
                    attempt_id: "att-atlas-rev-1".into(),
                    gate_type,
                    status: GateStatus::Pending,
                    request,
                    response: None,
                    created_at_ms: 10,
                    resolved_at_ms: None,
                })
                .unwrap();
        };

        // 1. Unconsumed HumanStageDecision -> reopens cleanly to Pending.
        seed_gate(
            "gate-hsd-1",
            GateType::HumanStageDecision,
            GatePayload::HumanStageDecision {
                stage_id: "enqueue".into(),
                stage_label: None,
                prompt: None,
                artifact_ids: vec![],
                transitions: vec!["start".into(), "cancel".into()],
                allow_plan_edit: false,
                concurrency_review_required: false,
            },
        );
        store
            .resolve_gate(
                "gate-hsd-1",
                &serde_json::json!({"transition": "start"}),
                20,
            )
            .unwrap();
        assert!(store.reopen_unconsumed_gate("gate-hsd-1").unwrap());
        let reopened = store
            .list_gates(false)
            .unwrap()
            .into_iter()
            .find(|g| g.id == "gate-hsd-1")
            .unwrap();
        assert_eq!(reopened.status, GateStatus::Pending);
        assert!(reopened.response.is_none());
        assert!(reopened.resolved_at_ms.is_none());

        // 2. Consumed StageApproval -> MUST NOT reopen!
        seed_gate(
            "gate-sa-1",
            GateType::StageApproval,
            GatePayload::StageApproval {
                stage_id: "plan".into(),
                artifact_ids: vec![],
                memory_proposal_ids: vec![],
            },
        );
        store
            .resolve_gate("gate-sa-1", &serde_json::json!({"approved": true}), 30)
            .unwrap();
        store
            .conn
            .execute(
                "UPDATE gates SET consumed_at_ms = 35 WHERE id = 'gate-sa-1'",
                [],
            )
            .unwrap();
        assert!(!store.reopen_unconsumed_gate("gate-sa-1").unwrap());
        let still_resolved = store
            .list_gates(false)
            .unwrap()
            .into_iter()
            .find(|g| g.id == "gate-sa-1")
            .unwrap();
        assert_eq!(still_resolved.status, GateStatus::Resolved);

        // 3. Worker-delivered Ask gate -> MUST NOT reopen!
        seed_gate(
            "gate-ask-1",
            GateType::Ask,
            GatePayload::Ask {
                questions: vec![AskQuestion {
                    id: "q1".into(),
                    question: "Proceed?".into(),
                    context: None,
                    multi_select: false,
                    options: vec![
                        AskOption {
                            label: "Yes".into(),
                            description: None,
                            recommended: true,
                            tradeoffs: vec![],
                        },
                        AskOption {
                            label: "No".into(),
                            description: None,
                            recommended: false,
                            tradeoffs: vec![],
                        },
                    ],
                }],
            },
        );
        store
            .resolve_gate("gate-ask-1", &serde_json::json!({"answers": {}}), 40)
            .unwrap();
        assert!(!store.reopen_unconsumed_gate("gate-ask-1").unwrap());
        let ask_resolved = store
            .list_gates(false)
            .unwrap()
            .into_iter()
            .find(|g| g.id == "gate-ask-1")
            .unwrap();
        assert_eq!(ask_resolved.status, GateStatus::Resolved);
    }

    #[test]
    fn migration_0012_backfills_project_default_harness_and_attempt_node_id() {
        let tmp = std::env::temp_dir().join(format!(
            "factory-store-mig12-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let db_path = tmp.join("state.db");

        // Build a real schema-v11 database (migrations 1..=11) populated with a non-default
        // project harness (`pi-gw`) and a non-local historical attempt (`ssh-worker-1`).
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS schema_migrations (
                    version INTEGER PRIMARY KEY,
                    applied_at_ms INTEGER NOT NULL
                );",
            )
            .unwrap();
            for spec in MIGRATIONS.iter().filter(|m| m.version <= 11) {
                conn.execute_batch(spec.sql).unwrap();
                conn.execute(
                    "INSERT INTO schema_migrations (version, applied_at_ms) VALUES (?1, 1)",
                    params![spec.version],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO projects (id, slug, name, workflow_id, memory_root, trust_project_pi, trust_project_workflows, strict_arch_blocking, default_harness_id, created_at_ms)
                 VALUES ('proj-1', 'proj-1', 'Proj 1', 'feature-sdlc-v2', '/tmp/mem', 0, 0, 0, 'pi-gw', 1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO requirements (id, project_id, slug, title, description, target_repos_json, status, created_at_ms)
                 VALUES ('req-1', 'proj-1', 'req-1', 'Legacy Req', 'desc', '[]', 'active', 1)",
                [],
            )
            .unwrap();
            let ws_json = serde_json::to_string(
                &RequirementWorkspace::new(
                    "/tmp/ws",
                    vec![RepoWorktree {
                        repo_id: "r1".into(),
                        slug: "app".into(),
                        path: "/tmp/ws/app".into(),
                        branch: "main".into(),
                        base_ref: "main".into(),
                    }],
                )
                .unwrap(),
            )
            .unwrap();
            conn.execute(
                "INSERT INTO runs (id, requirement_id, workflow_id, workflow_yaml, status, current_stage, workspace_json, pr_set_json, created_at_ms, updated_at_ms)
                 VALUES ('run-legacy', 'req-1', 'feature-sdlc-v2', 'id: feature-sdlc-v2', 'running', 'implement', ?1, '[]', 1, 2)",
                params![ws_json],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO nodes (id, label, transport_kind, mux_kind, work_root, health_json)
                 VALUES ('ssh-worker-1', 'Worker 1', 'ssh', 'rex', '/srv/work', '{}')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO stage_attempts (id, run_id, stage_id, attempt_no, node_id, persona_id, last_event_offset, status, started_at_ms)
                 VALUES ('att-legacy-1', 'run-legacy', 'implement', 1, 'ssh-worker-1', 'careful-implementer', 0, 'running', 10)",
                [],
            )
            .unwrap();
        }

        // Open with FactoryStore -> runs migration 12 and backfills harness_id & node_id!
        let store = FactoryStore::open(&db_path).unwrap();
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "run-legacy")
            .unwrap();
        assert_eq!(run.harness_id, "pi-gw");
        assert_eq!(run.node_id, NodeId("ssh-worker-1".into()));
        // Migration 0026 leaves existing projects unlinked.
        assert!(store.list_projects().unwrap()[0].tracker_link.is_none());
        // Migration 0025 must preserve populated legacy rows as permanent history.
        assert!(!run.ephemeral);
        assert!(
            !store
                .get_requirement(&run.requirement_id)
                .unwrap()
                .unwrap()
                .ephemeral
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
