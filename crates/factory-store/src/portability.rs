//! Full & partial SQLite export/import engine (RFC-006 §4.2 & §4.3):
//! - `--format sqlite`: Private online backup via SQLite `rusqlite::backup::Backup` (atomic temp+rename, `0600`).
//! - `--format bundle`: Sanitized, secret-free `ExportBundleV1` read from ONE consistent SQLite snapshot
//!   with validated entity names, full FK closure (`--with-deps`), real `telemetry_events` support,
//!   deep local-path redaction (including `--flag=/abs/path` options), shared Persona validation,
//!   non-destructive `--remap-node`, config-only `replace-project` preserving operational history,
//!   strictly inert imported Runs/Attempts/Gates (`consumed_at_ms` set), strict `skip-existing`
//!   idempotency across all tables, topological parent-first FK ordering, and rollback-verified `--dry-run`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use factory_domain::*;
use rusqlite::{Connection, TransactionBehavior, backup::Backup, params};
use uuid::Uuid;

use crate::FactoryStore;
use crate::error::{StoreError, StoreResult};

const VALID_EXPORT_ENTITIES: &[&str] = &[
    "projects",
    "repositories",
    "nodes",
    "personas",
    "mcp",
    "requirements",
    "runs",
    "telemetry",
];

#[derive(Debug, Clone)]
pub struct ExportBundleOptions {
    pub projects: Vec<String>,
    pub entities: Vec<String>,
    pub with_deps: bool,
    pub include_runs: bool,
    pub include_telemetry: bool,
    pub redact_paths: bool,
    pub factory_version: String,
    pub now_ms: i64,
}

impl Default for ExportBundleOptions {
    fn default() -> Self {
        Self {
            projects: vec![],
            entities: vec![],
            with_deps: true,
            include_runs: false,
            include_telemetry: false,
            redact_paths: false,
            factory_version: env!("CARGO_PKG_VERSION").to_string(),
            now_ms: chrono::Utc::now().timestamp_millis(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ImportBundleOptions {
    pub dry_run: bool,
    pub mode: ImportMode,
    /// Optional explicit Node ID remapping (`old_node_id -> new_node_id`, non-destructive reference translation).
    pub remap_nodes: BTreeMap<String, String>,
}

fn looks_like_local_machine_path(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() {
        return false;
    }
    if t.starts_with('/') || t.starts_with("~/") || t.starts_with("\\\\") {
        return true;
    }
    let bytes = t.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

/// Redact standalone local paths AND key/flag-embedded paths (`--config=/Users/...`, `KEY=C:\...`).
fn redact_path_or_flag_value(raw: &str) -> Option<String> {
    if looks_like_local_machine_path(raw) {
        return Some(REDACTED_LOCAL_PATH_PLACEHOLDER.to_string());
    }
    if let Some((prefix, val)) = raw.split_once('=')
        && looks_like_local_machine_path(val)
    {
        return Some(format!("{prefix}={REDACTED_LOCAL_PATH_PLACEHOLDER}"));
    }
    None
}

fn redact_tracker_paths(value: &mut serde_json::Value) {
    use serde_json::Value;
    match value {
        Value::String(s) => {
            if let Some(redacted) = redact_path_or_flag_value(s) {
                *s = redacted;
            }
        }
        Value::Object(map) => map.values_mut().for_each(redact_tracker_paths),
        Value::Array(items) => items.iter_mut().for_each(redact_tracker_paths),
        _ => {}
    }
}

fn redact_workspace(
    ws: &RequirementWorkspace,
    scope_tag: &str,
) -> StoreResult<RequirementWorkspace> {
    let root = format!("/redacted/{scope_tag}");
    let repos: Vec<RepoWorktree> = ws
        .repos
        .iter()
        .map(|r| RepoWorktree {
            repo_id: r.repo_id.clone(),
            slug: r.slug.clone(),
            path: format!("{root}/repos/{}", r.slug),
            branch: r.branch.clone(),
            base_ref: r.base_ref.clone(),
        })
        .collect();
    Ok(RequirementWorkspace::new(root, repos)?)
}

fn redact_persona_local_paths(persona: &mut ResolvedPersona, warnings: &mut Vec<String>) {
    for skill in &mut persona.skills {
        if let Some(redacted) = redact_path_or_flag_value(skill) {
            *skill = redacted;
            warnings.push(format!(
                "redacted local path in persona `{}` skills",
                persona.id
            ));
        }
    }
    for ext in &mut persona.extensions {
        if let Some(redacted) = redact_path_or_flag_value(ext) {
            *ext = redacted;
            warnings.push(format!(
                "redacted local path in persona `{}` extensions",
                persona.id
            ));
        }
    }
    for srv in &mut persona.mcp_allowlist.servers {
        if let Some(ref mut cmd) = srv.command
            && let Some(redacted) = redact_path_or_flag_value(cmd)
        {
            *cmd = redacted;
            warnings.push(format!(
                "redacted local command path in persona `{}` MCP server `{}`",
                persona.id, srv.name
            ));
        }
        for arg in &mut srv.args {
            if let Some(redacted) = redact_path_or_flag_value(arg) {
                *arg = redacted;
                warnings.push(format!(
                    "redacted local arg path in persona `{}` MCP server `{}`",
                    persona.id, srv.name
                ));
            }
        }
    }
}

fn is_non_terminal_run_status(status: RunStatus) -> bool {
    !matches!(
        status,
        RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled
    )
}

impl FactoryStore {
    /// Consistent online SQLite backup via `sqlite3_backup` API (RFC-006 §4.2).
    /// Writes to a sibling exclusive temp file (`0600` on Unix) and atomically renames into `dest`.
    pub fn export_sqlite_online_backup(&self, dest: &Path) -> StoreResult<()> {
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| {
                StoreError::CorruptRecord(format!(
                    "failed to create backup directory {}: {e}",
                    parent.display()
                ))
            })?;
        }
        let fname = dest
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("factory-backup.db");
        let tmp = dest.with_file_name(format!(
            ".{fname}.bak.{}.{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));

        let backup_res = (|| -> StoreResult<()> {
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                std::fs::OpenOptions::new()
                    .create_new(true)
                    .read(true)
                    .write(true)
                    .mode(0o600)
                    .open(&tmp)
                    .map_err(|e| {
                        StoreError::CorruptRecord(format!(
                            "failed to create backup temp file {}: {e}",
                            tmp.display()
                        ))
                    })?;
            }
            let mut dest_conn = Connection::open(&tmp)?;
            {
                let backup = Backup::new(&self.conn, &mut dest_conn)?;
                backup.run_to_completion(200, Duration::from_millis(5), None)?;
            }
            dest_conn.close().map_err(|(_, e)| StoreError::Sqlite(e))?;
            Ok(())
        })();

        if let Err(err) = backup_res {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }

        if let Err(err) = std::fs::rename(&tmp, dest) {
            let _ = std::fs::remove_file(&tmp);
            return Err(StoreError::CorruptRecord(format!(
                "failed to publish SQLite backup {} -> {}: {err}",
                tmp.display(),
                dest.display()
            )));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o600)).map_err(
                |e| {
                    StoreError::CorruptRecord(format!(
                        "failed to set 0600 permissions on backup {}: {e}",
                        dest.display()
                    ))
                },
            )?;
        }
        Ok(())
    }

    /// Export full or partial SQLite configuration/history from ONE consistent SQLite read snapshot
    /// (`BEGIN DEFERRED` transaction) as a sanitized, secret-free `ExportBundleV1` (RFC-006 §4.3).
    pub fn export_bundle(&self, opts: &ExportBundleOptions) -> StoreResult<ExportBundleV1> {
        // Validate entity names strictly up front (P1 #14).
        let mut requested_entities: BTreeSet<String> = if opts.entities.is_empty() {
            let mut d: BTreeSet<String> = [
                "projects",
                "repositories",
                "nodes",
                "personas",
                "requirements",
            ]
            .into_iter()
            .map(ToOwned::to_owned)
            .collect();
            if opts.include_runs {
                d.insert("runs".into());
            }
            if opts.include_telemetry {
                d.insert("telemetry".into());
            }
            d
        } else {
            let parsed: BTreeSet<String> = opts
                .entities
                .iter()
                .flat_map(|s| s.split(','))
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            for ent in &parsed {
                if !VALID_EXPORT_ENTITIES.contains(&ent.as_str()) {
                    return Err(StoreError::CorruptRecord(format!(
                        "unknown export entity `{ent}` (valid entities: {})",
                        VALID_EXPORT_ENTITIES.join(", ")
                    )));
                }
            }
            parsed
        };
        if opts.include_runs {
            requested_entities.insert("runs".into());
        }
        if opts.include_telemetry {
            requested_entities.insert("telemetry".into());
        }

        let want_telemetry = requested_entities.contains("telemetry");
        let want_runs = requested_entities.contains("runs") || (want_telemetry && opts.with_deps);
        let want_reqs =
            requested_entities.contains("requirements") || (want_runs && opts.with_deps);
        let want_repos =
            requested_entities.contains("repositories") || (want_reqs && opts.with_deps);
        let want_projects = requested_entities.contains("projects")
            || ((want_repos || want_reqs) && opts.with_deps);
        let want_personas = requested_entities.contains("personas")
            || requested_entities.contains("mcp")
            || (want_runs && opts.with_deps);
        let want_nodes = requested_entities.contains("nodes") || (want_runs && opts.with_deps);

        // P1 #10 & P2 #11: Take ONE consistent SQLite read snapshot AND load historical tables lazily
        // only when requested!
        let read_tx = if self.conn.is_autocommit() {
            Some(self.begin_tx(TransactionBehavior::Deferred)?)
        } else {
            None
        };

        let all_projects = self.list_projects()?;
        let all_repos = if want_repos {
            self.list_repositories()?
        } else {
            Vec::new()
        };
        let all_nodes = if want_nodes {
            self.list_nodes()?
        } else {
            Vec::new()
        };
        let all_node_proj_roots = if want_nodes {
            self.list_node_project_roots()?
        } else {
            Vec::new()
        };
        let all_node_repo_overrides = if want_nodes {
            self.list_node_repo_overrides()?
        } else {
            Vec::new()
        };
        let all_personas = if want_personas {
            self.list_personas()?
        } else {
            Vec::new()
        };
        let all_reqs = if want_reqs || want_runs || want_telemetry {
            self.list_requirements()?
        } else {
            Vec::new()
        };
        let all_runs = if want_runs || want_telemetry {
            self.list_runs()?
        } else {
            Vec::new()
        };
        let all_plans = if want_runs {
            self.list_plans(None)?
        } else {
            Vec::new()
        };
        let all_changes = if want_runs {
            self.list_changes(None, None)?
        } else {
            Vec::new()
        };
        let all_prs = if want_runs {
            self.list_change_repo_prs(None)?
        } else {
            Vec::new()
        };
        let all_attempts = if want_runs {
            self.list_stage_attempts(None)?
        } else {
            Vec::new()
        };
        let all_artifacts = if want_runs {
            self.list_artifacts()?
        } else {
            Vec::new()
        };
        let all_gates = if want_runs {
            self.list_gates(false)?
        } else {
            Vec::new()
        };
        let all_task_mem = if want_runs {
            self.list_all_task_memory_entries()?
        } else {
            Vec::new()
        };
        let all_telemetry = if want_telemetry {
            self.list_all_telemetry_events()?
        } else {
            Vec::new()
        };

        if let Some(tx) = read_tx {
            let _ = tx.commit();
        }

        let selected_project_ids: BTreeSet<String> = if opts.projects.is_empty() {
            all_projects.iter().map(|p| p.id.clone()).collect()
        } else {
            let mut ids = BTreeSet::new();
            for sel in &opts.projects {
                let trimmed = sel.trim();
                let found = all_projects
                    .iter()
                    .find(|p| p.id == trimmed || p.slug == trimmed)
                    .ok_or_else(|| StoreError::NotFound {
                        entity: "project",
                        id: trimmed.to_string(),
                    })?;
                ids.insert(found.id.clone());
            }
            ids
        };

        // Decouple selection of project-scoped requirement IDs from whether `requirements` itself is exported (P1 #14)!
        let matching_req_ids: BTreeSet<String> = all_reqs
            .iter()
            .filter(|r| selected_project_ids.contains(&r.project_id))
            .map(|r| r.id.clone())
            .collect();
        let matching_run_ids: BTreeSet<String> = all_runs
            .iter()
            .filter(|r| matching_req_ids.contains(&r.requirement_id))
            .map(|r| r.id.clone())
            .collect();

        let mut data = ExportBundleData::default();
        let mut warnings = Vec::new();

        if want_projects {
            data.projects = all_projects
                .into_iter()
                .filter(|p| selected_project_ids.contains(&p.id))
                .collect();
        }
        let exported_project_ids: BTreeSet<String> =
            data.projects.iter().map(|p| p.id.clone()).collect();

        if want_repos {
            data.repositories = all_repos
                .into_iter()
                .filter(|r| selected_project_ids.contains(&r.project_id))
                .collect();
        }
        for repo in &data.repositories {
            if let Some(ref url) = repo.git_url {
                validate_credential_free_git_url(url)?;
            }
            if let Some(ref rel) = repo.rel_path {
                validate_portable_rel_path(rel)?;
            }
        }
        let exported_repo_ids: BTreeSet<String> =
            data.repositories.iter().map(|r| r.id.clone()).collect();

        if want_reqs {
            data.requirements = all_reqs
                .into_iter()
                .filter(|r| selected_project_ids.contains(&r.project_id))
                .collect();
        }

        let mut referenced_node_ids: BTreeSet<String> = BTreeSet::new();
        let mut referenced_persona_ids: BTreeSet<String> = BTreeSet::new();

        if want_runs {
            data.runs = all_runs
                .into_iter()
                .filter(|r| matching_run_ids.contains(&r.id))
                .collect();
            data.plans = all_plans
                .into_iter()
                .filter(|p| matching_run_ids.contains(&p.run_id))
                .collect();
            data.changes = all_changes
                .into_iter()
                .filter(|c| matching_run_ids.contains(&c.run_id))
                .collect();
            data.change_repo_prs = all_prs
                .into_iter()
                .filter(|p| matching_run_ids.contains(&p.run_id))
                .collect();
            data.stage_attempts = all_attempts
                .into_iter()
                .filter(|a| matching_run_ids.contains(&a.run_id))
                .collect();
            let exported_attempt_ids: BTreeSet<String> =
                data.stage_attempts.iter().map(|a| a.id.clone()).collect();
            for att in &data.stage_attempts {
                if let Some(ref nid) = att.node_id {
                    referenced_node_ids.insert(nid.0.clone());
                }
                if let Some(ref pid) = att.persona_id {
                    referenced_persona_ids.insert(pid.clone());
                }
            }
            data.artifacts = all_artifacts
                .into_iter()
                .filter(|a| exported_attempt_ids.contains(&a.attempt_id))
                .collect();
            data.gates = all_gates
                .into_iter()
                .filter(|g| matching_run_ids.contains(&g.run_id))
                .collect();
            data.task_memory_entries = all_task_mem
                .into_iter()
                .filter(|t| matching_run_ids.contains(&t.run_id))
                .collect();
        }

        if want_telemetry {
            data.telemetry_events = all_telemetry
                .into_iter()
                .filter(|t| matching_run_ids.contains(&t.run_id))
                .collect();
        }

        if want_personas {
            if requested_entities.contains("personas") || requested_entities.contains("mcp") {
                data.personas = all_personas;
            } else {
                data.personas = all_personas
                    .into_iter()
                    .filter(|p| referenced_persona_ids.contains(&p.id))
                    .collect();
            }
            // Validate every exported persona's MCP URLs are credential-free!
            for persona in &data.personas {
                for srv in &persona.mcp_allowlist.servers {
                    if let Some(ref url) = srv.url
                        && !is_valid_credential_free_http_url(url)
                    {
                        return Err(StoreError::CorruptRecord(format!(
                            "persona `{}` MCP server `{}` contains an invalid or credential-bearing URL",
                            persona.id, srv.name
                        )));
                    }
                }
            }
        }

        if want_nodes {
            if requested_entities.contains("nodes") {
                data.nodes = all_nodes;
            } else {
                data.nodes = all_nodes
                    .into_iter()
                    .filter(|n| referenced_node_ids.contains(n.id.as_str()))
                    .collect();
            }
            let exported_node_ids: BTreeSet<String> =
                data.nodes.iter().map(|n| n.id.0.clone()).collect();
            data.node_project_roots = all_node_proj_roots
                .into_iter()
                .filter(|m| {
                    exported_node_ids.contains(m.node_id.as_str())
                        && exported_project_ids.contains(&m.project_id)
                })
                .collect();
            data.node_repo_overrides = all_node_repo_overrides
                .into_iter()
                .filter(|m| {
                    exported_node_ids.contains(m.node_id.as_str())
                        && exported_repo_ids.contains(&m.repo_id)
                })
                .collect();
        }

        for project in &data.projects {
            if let Some(link) = &project.tracker_link {
                validate_project_tracker_link(link).map_err(StoreError::CorruptRecord)?;
            }
        }

        // Comprehensive `--redact-paths` redaction (RFC-006 §4.3, P1 #12).
        if opts.redact_paths {
            for p in &mut data.projects {
                if let Some(link) = &mut p.tracker_link {
                    redact_tracker_paths(&mut link.config);
                    validate_project_tracker_link(link).map_err(StoreError::CorruptRecord)?;
                }
                if looks_like_local_machine_path(&p.memory_root) {
                    p.memory_root = String::new();
                }
            }
            for r in &mut data.repositories {
                r.local_path = String::new();
            }
            for n in &mut data.nodes {
                n.work_root = REDACTED_LOCAL_PATH_PLACEHOLDER.to_string();
                n.projects_root = None;
                n.ssh_host = None;
            }
            data.node_project_roots.clear();
            data.node_repo_overrides.clear();
            for run in &mut data.runs {
                run.workspace = redact_workspace(&run.workspace, &run.id)?;
            }
            for ch in &mut data.changes {
                ch.workspace = redact_workspace(&ch.workspace, &ch.id)?;
            }
            for persona in &mut data.personas {
                redact_persona_local_paths(persona, &mut warnings);
            }
        }

        let scope_projects = data.projects.iter().map(|p| p.slug.clone()).collect();
        Ok(ExportBundleV1 {
            schema_version: EXPORT_BUNDLE_SCHEMA_VERSION,
            exported_at_ms: opts.now_ms,
            factory_version: opts.factory_version.clone(),
            scope: ExportBundleScope {
                projects: scope_projects,
                entities: requested_entities.into_iter().collect(),
                redacted_paths: opts.redact_paths,
                include_runs: want_runs,
                include_telemetry: want_telemetry,
            },
            data,
            warnings,
        })
    }

    /// Preview (`dry_run: true`) or apply a sanitized `ExportBundleV1` inside ONE `BEGIN IMMEDIATE`
    /// transaction (rolling back cleanly on `dry_run: true` so preview executes the EXACT same
    /// validation, slug/ID matching, FK topological ordering, and constraint checks without mutating!).
    pub fn import_bundle(
        &self,
        bundle: &ExportBundleV1,
        opts: &ImportBundleOptions,
    ) -> StoreResult<ImportReport> {
        if bundle.schema_version != EXPORT_BUNDLE_SCHEMA_VERSION {
            return Err(StoreError::CorruptRecord(format!(
                "unsupported export bundle schema_version `{}` (expected `{EXPORT_BUNDLE_SCHEMA_VERSION}`)",
                bundle.schema_version
            )));
        }

        // Validate unique incoming entity IDs up front so planning and execution can never disagree on duplicates!
        let mut seen_proj_ids = BTreeSet::new();
        let mut seen_proj_slugs = BTreeSet::new();
        for p in &bundle.data.projects {
            if let Some(link) = &p.tracker_link {
                validate_project_tracker_link(link).map_err(StoreError::CorruptRecord)?;
            }
            if !seen_proj_ids.insert(p.id.as_str()) {
                return Err(StoreError::CorruptRecord(format!(
                    "export bundle contains duplicate project id `{}`",
                    p.id
                )));
            }
            if !seen_proj_slugs.insert(p.slug.as_str()) {
                return Err(StoreError::CorruptRecord(format!(
                    "export bundle contains duplicate project slug `{}`",
                    p.slug
                )));
            }
        }
        let mut seen_repo_ids = BTreeSet::new();
        for r in &bundle.data.repositories {
            if !seen_repo_ids.insert(r.id.as_str()) {
                return Err(StoreError::CorruptRecord(format!(
                    "export bundle contains duplicate repository id `{}`",
                    r.id
                )));
            }
        }
        let mut seen_req_ids = BTreeSet::new();
        for req in &bundle.data.requirements {
            if !seen_req_ids.insert(req.id.as_str()) {
                return Err(StoreError::CorruptRecord(format!(
                    "export bundle contains duplicate requirement id `{}`",
                    req.id
                )));
            }
        }
        let mut seen_run_ids = BTreeSet::new();
        for run in &bundle.data.runs {
            if !seen_run_ids.insert(run.id.as_str()) {
                return Err(StoreError::CorruptRecord(format!(
                    "export bundle contains duplicate run id `{}`",
                    run.id
                )));
            }
        }

        // Validate every repository & persona up front (shared strict contract — P1 #12)!
        for repo in &bundle.data.repositories {
            if let Some(ref url) = repo.git_url {
                validate_credential_free_git_url(url)?;
            }
            if let Some(ref rel) = repo.rel_path {
                validate_portable_rel_path(rel)?;
            }
        }
        let mut validated_personas = Vec::with_capacity(bundle.data.personas.len());
        for p in &bundle.data.personas {
            let valid = validate_and_normalize_persona_domain(p.clone(), true).map_err(|e| {
                StoreError::CorruptRecord(format!("invalid persona `{}`: {e}", p.id))
            })?;
            validated_personas.push(valid);
        }

        // Validate `replace-project` ownership up front (both dry-run & real run — P0 #2 & P1 #9)!
        if opts.mode == ImportMode::ReplaceProject {
            if bundle.data.projects.len() != 1 {
                return Err(StoreError::CorruptRecord(format!(
                    "`--mode replace-project` requires a bundle containing exactly 1 project (got {})",
                    bundle.data.projects.len()
                )));
            }
            let target_pid = &bundle.data.projects[0].id;
            for r in &bundle.data.repositories {
                if &r.project_id != target_pid {
                    return Err(StoreError::CorruptRecord(format!(
                        "`replace-project` bundle contains repository `{}` belonging to foreign project `{}`",
                        r.id, r.project_id
                    )));
                }
            }
            for req in &bundle.data.requirements {
                if &req.project_id != target_pid {
                    return Err(StoreError::CorruptRecord(format!(
                        "`replace-project` bundle contains requirement `{}` belonging to foreign project `{}`",
                        req.id, req.project_id
                    )));
                }
            }
            for m in &bundle.data.node_project_roots {
                if &m.project_id != target_pid {
                    return Err(StoreError::CorruptRecord(format!(
                        "`replace-project` bundle contains node_project_root for foreign project `{}`",
                        m.project_id
                    )));
                }
            }
        }

        // P1 #10: Acquire ONE `BEGIN IMMEDIATE` write transaction for planning + execution.
        // When `opts.dry_run` is true, we roll back the transaction before returning `Ok(report)`
        // so preview validates every constraint identically without persisting a single byte!
        let tx = self.begin_tx(TransactionBehavior::Immediate)?;
        let res = self.execute_import_inside_tx(&tx, bundle, &validated_personas, opts);
        match res {
            Ok(report) => {
                if opts.dry_run {
                    tx.rollback()?;
                } else {
                    tx.commit()?;
                }
                Ok(report)
            }
            Err(err) => {
                let _ = tx.rollback();
                Err(err)
            }
        }
    }

    fn execute_import_inside_tx(
        &self,
        tx: &rusqlite::Connection,
        bundle: &ExportBundleV1,
        validated_personas: &[ResolvedPersona],
        opts: &ImportBundleOptions,
    ) -> StoreResult<ImportReport> {
        let mut report = ImportReport {
            dry_run: opts.dry_run,
            mode: opts.mode,
            ..Default::default()
        };

        for persona in validated_personas {
            let has_redacted = persona
                .skills
                .iter()
                .any(|s| s.contains(REDACTED_LOCAL_PATH_PLACEHOLDER))
                || persona
                    .extensions
                    .iter()
                    .any(|e| e.contains(REDACTED_LOCAL_PATH_PLACEHOLDER))
                || persona.mcp_allowlist.servers.iter().any(|srv| {
                    srv.command
                        .as_deref()
                        .is_some_and(|c| c.contains(REDACTED_LOCAL_PATH_PLACEHOLDER))
                        || srv
                            .args
                            .iter()
                            .any(|a| a.contains(REDACTED_LOCAL_PATH_PLACEHOLDER))
                });
            if has_redacted {
                report.warnings.push(format!(
                    "persona `{}` contains `{REDACTED_LOCAL_PATH_PLACEHOLDER}` placeholders requiring operator remapping",
                    persona.id
                ));
            }
        }

        let existing_projects = self.list_projects()?;
        let existing_projects_by_id: BTreeMap<String, Project> = existing_projects
            .iter()
            .map(|p| (p.id.clone(), p.clone()))
            .collect();
        let existing_projects_by_slug: BTreeMap<String, Project> = existing_projects
            .iter()
            .map(|p| (p.slug.clone(), p.clone()))
            .collect();

        let existing_repos = self.list_repositories()?;
        let existing_repos_by_id: BTreeMap<String, Repository> = existing_repos
            .iter()
            .map(|r| (r.id.clone(), r.clone()))
            .collect();
        let existing_repos_by_key: BTreeMap<(String, String), Repository> = existing_repos
            .iter()
            .map(|r| ((r.project_id.clone(), r.slug.clone()), r.clone()))
            .collect();

        let existing_node_ids: BTreeSet<String> =
            self.list_nodes()?.into_iter().map(|n| n.id.0).collect();
        let existing_node_proj_roots: BTreeSet<(String, String)> = self
            .list_node_project_roots()?
            .into_iter()
            .map(|m| (m.node_id.0, m.project_id))
            .collect();
        let existing_node_repo_overrides: BTreeSet<(String, String)> = self
            .list_node_repo_overrides()?
            .into_iter()
            .map(|m| (m.node_id.0, m.repo_id))
            .collect();
        let existing_persona_ids: BTreeSet<String> =
            self.list_personas()?.into_iter().map(|p| p.id).collect();
        let existing_reqs = self.list_requirements()?;
        let existing_req_ids: BTreeSet<String> =
            existing_reqs.iter().map(|r| r.id.clone()).collect();
        let existing_reqs_by_slug: BTreeMap<(String, String), String> = existing_reqs
            .iter()
            .map(|r| ((r.project_id.clone(), r.slug.clone()), r.id.clone()))
            .collect();
        let existing_runs: BTreeMap<String, Run> = self
            .list_runs()?
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();
        let existing_plan_ids: BTreeSet<String> =
            self.list_plans(None)?.into_iter().map(|p| p.id).collect();
        let existing_change_ids: BTreeSet<String> = self
            .list_changes(None, None)?
            .into_iter()
            .map(|c| c.id)
            .collect();
        let existing_pr_ids: BTreeSet<String> = self
            .list_change_repo_prs(None)?
            .into_iter()
            .map(|p| p.id)
            .collect();
        let existing_attempts: BTreeMap<String, StageAttempt> = self
            .list_stage_attempts(None)?
            .into_iter()
            .map(|a| (a.id.clone(), a))
            .collect();
        let existing_artifacts: BTreeMap<String, ArtifactRecord> = self
            .list_artifacts()?
            .into_iter()
            .map(|a| (a.id.clone(), a))
            .collect();
        let existing_artifact_ids: BTreeSet<String> = existing_artifacts.keys().cloned().collect();
        let existing_gates: BTreeMap<String, GateRecord> = self
            .list_gates(false)?
            .into_iter()
            .map(|g| (g.id.clone(), g))
            .collect();
        let existing_task_mem_keys: BTreeSet<(String, Option<String>, String)> =
            if bundle.data.task_memory_entries.is_empty() {
                BTreeSet::new()
            } else {
                self.list_all_task_memory_entries()?
                    .into_iter()
                    .map(|t| (t.run_id, t.change_id, t.mem_key))
                    .collect()
            };
        // P2 #11: Key-only query when telemetry events are present (zero JSON payload loading)!
        let existing_telemetry_keys: BTreeSet<(String, i64, i64)> =
            if bundle.data.telemetry_events.is_empty() {
                BTreeSet::new()
            } else {
                self.list_telemetry_event_keys()?
            };

        // P0 #1: Resolve target project & verify destination ownership of EVERY repository, requirement,
        // and node_repo_override BEFORE writing anything!
        let replace_target_pid: Option<String> = if opts.mode == ImportMode::ReplaceProject {
            let incoming_proj = &bundle.data.projects[0];
            let target_pid = existing_projects_by_id
                .get(&incoming_proj.id)
                .or_else(|| existing_projects_by_slug.get(&incoming_proj.slug))
                .map(|p| p.id.clone())
                .unwrap_or_else(|| incoming_proj.id.clone());
            let proj_req_ids: BTreeSet<&str> = existing_reqs
                .iter()
                .filter(|r| r.project_id == target_pid)
                .map(|r| r.id.as_str())
                .collect();
            for run in existing_runs.values() {
                if proj_req_ids.contains(run.requirement_id.as_str())
                    && is_non_terminal_run_status(run.status)
                {
                    return Err(StoreError::TransitionConflict(format!(
                        "cannot `--mode replace-project` on project `{}` while run `{}` is active (`{:?}`)",
                        incoming_proj.slug, run.id, run.status
                    )));
                }
            }
            Some(target_pid)
        } else {
            None
        };

        // Reject any ambiguous/non-injective destination project/repo/requirement resolution up front
        // (e.g. incoming `(A, "renamed-atlas")` matching existing `A` by ID AND `(B, "atlas")` matching
        // `A` by slug — RFC-006 §4.3 clean conflict reporting before mutation)!
        let mut seen_resolved_proj_ids = BTreeSet::new();
        for p in &bundle.data.projects {
            let by_id = existing_projects_by_id.get(&p.id);
            let by_slug = existing_projects_by_slug.get(&p.slug);
            if let (Some(pid_row), Some(slug_row)) = (by_id, by_slug)
                && pid_row.id != slug_row.id
            {
                return Err(StoreError::TransitionConflict(format!(
                    "incoming project `{}` (slug `{}`) conflicts with two distinct destination projects (`{}` and `{}`)",
                    p.id, p.slug, pid_row.id, slug_row.id
                )));
            }
            let resolved_id = by_id
                .or(by_slug)
                .map(|row| row.id.clone())
                .unwrap_or_else(|| p.id.clone());
            if !seen_resolved_proj_ids.insert(resolved_id.clone()) {
                return Err(StoreError::TransitionConflict(format!(
                    "multiple incoming projects resolve to the same destination project `{resolved_id}`"
                )));
            }
        }
        let preview_proj_id = |incoming_pid: &str| -> String {
            if let Some(p) = bundle.data.projects.iter().find(|p| p.id == incoming_pid)
                && let Some(existing) = existing_projects_by_id
                    .get(&p.id)
                    .or_else(|| existing_projects_by_slug.get(&p.slug))
            {
                return existing.id.clone();
            }
            incoming_pid.to_string()
        };
        let mut seen_resolved_repo_ids = BTreeSet::new();
        let mut owned_target_repo_ids: BTreeSet<String> = BTreeSet::new();
        for r in &bundle.data.repositories {
            let expected_pid = preview_proj_id(&r.project_id);
            if let Some(existing_r) = existing_repos_by_id.get(&r.id)
                && existing_r.project_id != expected_pid
            {
                return Err(StoreError::TransitionConflict(format!(
                    "repository id `{}` already belongs to destination project `{}` (cannot reassign to `{expected_pid}`)",
                    r.id, existing_r.project_id
                )));
            }
            let by_id = existing_repos_by_id.get(&r.id);
            let by_slug = existing_repos_by_key.get(&(expected_pid.clone(), r.slug.clone()));
            if let (Some(id_row), Some(slug_row)) = (by_id, by_slug)
                && id_row.id != slug_row.id
            {
                return Err(StoreError::TransitionConflict(format!(
                    "incoming repository `{}` (slug `{}`) conflicts with two distinct destination repositories (`{}` and `{}`)",
                    r.id, r.slug, id_row.id, slug_row.id
                )));
            }
            let resolved_repo_id = by_id
                .or(by_slug)
                .map(|row| row.id.clone())
                .unwrap_or_else(|| r.id.clone());
            if !seen_resolved_repo_ids.insert(resolved_repo_id.clone()) {
                return Err(StoreError::TransitionConflict(format!(
                    "multiple incoming repositories resolve to the same destination repository `{resolved_repo_id}`"
                )));
            }
            owned_target_repo_ids.insert(r.id.clone());
            owned_target_repo_ids.insert(resolved_repo_id);
        }
        let mut seen_resolved_req_ids = BTreeSet::new();
        for req in &bundle.data.requirements {
            let expected_pid = preview_proj_id(&req.project_id);
            if let Some(existing_req) = existing_reqs.iter().find(|e| e.id == req.id)
                && existing_req.project_id != expected_pid
            {
                return Err(StoreError::TransitionConflict(format!(
                    "requirement id `{}` already belongs to destination project `{}` (cannot reassign to `{expected_pid}`)",
                    req.id, existing_req.project_id
                )));
            }
            let by_id = existing_req_ids
                .contains(&req.id)
                .then_some(req.id.as_str());
            let by_slug = existing_reqs_by_slug
                .get(&(expected_pid, req.slug.clone()))
                .map(String::as_str);
            if let (Some(id_match), Some(slug_match)) = (by_id, by_slug)
                && id_match != slug_match
            {
                return Err(StoreError::TransitionConflict(format!(
                    "incoming requirement `{}` (slug `{}`) conflicts with two distinct destination requirements (`{id_match}` and `{slug_match}`)",
                    req.id, req.slug
                )));
            }
            let resolved_req_id = by_id
                .or(by_slug)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| req.id.clone());
            // A merge import must never turn existing permanent history into
            // something the operator can hard-delete (or vice versa).
            if existing_reqs
                .iter()
                .any(|e| e.id == resolved_req_id && e.ephemeral != req.ephemeral)
            {
                return Err(StoreError::TransitionConflict(format!(
                    "cannot change ephemeral flag of requirement `{resolved_req_id}`"
                )));
            }
            if !seen_resolved_req_ids.insert(resolved_req_id.clone()) {
                return Err(StoreError::TransitionConflict(format!(
                    "multiple incoming requirements resolve to the same destination requirement `{resolved_req_id}`"
                )));
            }
        }
        if let Some(ref target_pid) = replace_target_pid {
            for r in &existing_repos {
                if &r.project_id == target_pid {
                    owned_target_repo_ids.insert(r.id.clone());
                }
            }
            for ov in &bundle.data.node_repo_overrides {
                if !owned_target_repo_ids.contains(&ov.repo_id) {
                    return Err(StoreError::TransitionConflict(format!(
                        "`replace-project` bundle contains node_repo_override for repository `{}` outside target project `{target_pid}`",
                        ov.repo_id
                    )));
                }
            }
        }

        // P0 #1 & P0 #2 (Pass 3): Collect ALL referenced Run & Attempt IDs across EVERY imported
        // table (including `parent_attempt_id`), enforce immutable ownership on conflicting artifact/
        // attempt/gate IDs, resolve referenced attempts to their destination `run_id`s, and reject
        // ANY direct or indirect reference to non-terminal destination work!
        let mut referenced_run_ids: BTreeSet<String> = BTreeSet::new();
        let mut referenced_attempt_ids: BTreeSet<String> = BTreeSet::new();
        for r in &bundle.data.runs {
            if existing_runs
                .get(&r.id)
                .is_some_and(|e| e.ephemeral != r.ephemeral)
            {
                return Err(StoreError::TransitionConflict(format!(
                    "cannot change ephemeral flag of run `{}`",
                    r.id
                )));
            }
            referenced_run_ids.insert(r.id.clone());
            if let Some(ref pid) = r.parent_run_id {
                referenced_run_ids.insert(pid.clone());
            }
        }
        for p in &bundle.data.plans {
            referenced_run_ids.insert(p.run_id.clone());
        }
        for c in &bundle.data.changes {
            referenced_run_ids.insert(c.run_id.clone());
        }
        for pr in &bundle.data.change_repo_prs {
            referenced_run_ids.insert(pr.run_id.clone());
        }
        for a in &bundle.data.stage_attempts {
            if let Some(existing_a) = existing_attempts.get(&a.id)
                && existing_a.run_id != a.run_id
            {
                return Err(StoreError::TransitionConflict(format!(
                    "stage_attempt `{}` already belongs to destination run `{}` (cannot reassign to `{}`)",
                    a.id, existing_a.run_id, a.run_id
                )));
            }
            referenced_run_ids.insert(a.run_id.clone());
            referenced_attempt_ids.insert(a.id.clone());
            if let Some(ref parent_aid) = a.parent_attempt_id {
                referenced_attempt_ids.insert(parent_aid.clone());
            }
        }
        for art in &bundle.data.artifacts {
            if let Some(existing_art) = existing_artifacts.get(&art.id) {
                if existing_art.attempt_id != art.attempt_id {
                    return Err(StoreError::TransitionConflict(format!(
                        "artifact `{}` already belongs to destination attempt `{}` (cannot reassign to `{}`)",
                        art.id, existing_art.attempt_id, art.attempt_id
                    )));
                }
                referenced_attempt_ids.insert(existing_art.attempt_id.clone());
            }
            referenced_attempt_ids.insert(art.attempt_id.clone());
        }
        for g in &bundle.data.gates {
            if let Some(existing_g) = existing_gates.get(&g.id)
                && (existing_g.run_id != g.run_id || existing_g.attempt_id != g.attempt_id)
            {
                return Err(StoreError::TransitionConflict(format!(
                    "gate `{}` already belongs to destination ({}, {}) (cannot reassign)",
                    g.id, existing_g.run_id, existing_g.attempt_id
                )));
            }
            referenced_run_ids.insert(g.run_id.clone());
            referenced_attempt_ids.insert(g.attempt_id.clone());
        }
        for tm in &bundle.data.task_memory_entries {
            referenced_run_ids.insert(tm.run_id.clone());
        }
        for ev in &bundle.data.telemetry_events {
            referenced_run_ids.insert(ev.run_id.clone());
            referenced_attempt_ids.insert(ev.attempt_id.clone());
        }

        // Resolve EVERY referenced attempt ID to its destination `run_id` so even an artifact-only
        // import pointing to a completed attempt owned by a still-Running Run is caught!
        for aid in &referenced_attempt_ids {
            if let Some(dest_att) = existing_attempts.get(aid) {
                referenced_run_ids.insert(dest_att.run_id.clone());
            }
        }

        for rid in &referenced_run_ids {
            if let Some(live) = existing_runs.get(rid)
                && is_non_terminal_run_status(live.status)
            {
                return Err(StoreError::TransitionConflict(format!(
                    "refusing to import historical records referencing live local run `{rid}` (status `{:?}`)",
                    live.status
                )));
            }
        }
        for aid in &referenced_attempt_ids {
            if let Some(live) = existing_attempts.get(aid)
                && !matches!(
                    live.status,
                    StageAttemptStatus::Succeeded
                        | StageAttemptStatus::Failed
                        | StageAttemptStatus::Aborted
                )
            {
                return Err(StoreError::TransitionConflict(format!(
                    "refusing to import historical records referencing active local attempt `{aid}` (status `{:?}`)",
                    live.status
                )));
            }
        }
        for g in &bundle.data.gates {
            if let Some(live) = existing_gates.get(&g.id)
                && live.status == GateStatus::Pending
            {
                return Err(StoreError::TransitionConflict(format!(
                    "refusing to import historical gate `{}` over live Pending gate",
                    g.id
                )));
            }
        }

        // P1 #2 (Pass 3 & 4): Verify immutable destination Run->Project ownership (never masking a
        // foreign destination Run with an incoming Run carrying the same ID!), AND in `ReplaceProject`
        // verify EVERY imported Run and referenced destination Run belongs strictly to `target_pid`!
        let mut req_to_proj: BTreeMap<String, String> = existing_reqs
            .iter()
            .map(|r| (r.id.clone(), r.project_id.clone()))
            .collect();
        for r in &bundle.data.requirements {
            req_to_proj
                .entry(r.id.clone())
                .or_insert_with(|| preview_proj_id(&r.project_id));
        }
        let mut dest_run_to_proj: BTreeMap<String, String> = BTreeMap::new();
        for run in existing_runs.values() {
            if let Some(pid) = req_to_proj.get(&run.requirement_id) {
                dest_run_to_proj.insert(run.id.clone(), pid.clone());
            }
        }
        for run in &bundle.data.runs {
            if let Some(dest_pid) = dest_run_to_proj.get(&run.id) {
                let incoming_pid = req_to_proj.get(&run.requirement_id).ok_or_else(|| {
                    StoreError::TransitionConflict(format!(
                        "run `{}` collides with destination project `{dest_pid}` run but references unknown requirement `{}`",
                        run.id, run.requirement_id
                    ))
                })?;
                if dest_pid != incoming_pid {
                    return Err(StoreError::TransitionConflict(format!(
                        "run `{}` already belongs to destination project `{dest_pid}` (cannot reassign to `{incoming_pid}`)",
                        run.id
                    )));
                }
                if let Some(ref target_pid) = replace_target_pid
                    && dest_pid != target_pid
                {
                    return Err(StoreError::TransitionConflict(format!(
                        "`replace-project` run `{}` collides with destination run belonging to foreign project `{dest_pid}`",
                        run.id
                    )));
                }
            }
        }
        let mut all_run_to_proj = dest_run_to_proj.clone();
        for run in &bundle.data.runs {
            if let Some(owner_pid) = req_to_proj.get(&run.requirement_id) {
                all_run_to_proj
                    .entry(run.id.clone())
                    .or_insert_with(|| owner_pid.clone());
            }
        }
        // PR 3 P0 & P1: Enforce `parent_run_id` invariants in preflight (rollback & dry-run parity!):
        //   - No self-links or blank parent IDs
        //   - Same-project ownership (after remapping) whenever the parent exists in bundle or DB
        //   - Immutability: Merge mode cannot overwrite an already-established distinct `parent_run_id`
        //   - Acyclicity: resulting destination + incoming lineage graph has zero cycles
        let mut resulting_parents: BTreeMap<String, String> = BTreeMap::new();
        for run in existing_runs.values() {
            if let Some(ref pid) = run.parent_run_id {
                resulting_parents.insert(run.id.clone(), pid.clone());
            }
        }
        let mut incoming_run_ids_set: BTreeSet<String> = BTreeSet::new();
        for run in &bundle.data.runs {
            incoming_run_ids_set.insert(run.id.clone());
        }
        for run in &bundle.data.runs {
            let Some(ref raw_pid) = run.parent_run_id else {
                continue;
            };
            let pid = raw_pid.trim();
            if pid.is_empty() || raw_pid != pid {
                return Err(StoreError::TransitionConflict(format!(
                    "run `{}` has blank or noncanonical whitespace-padded `parent_run_id` `{raw_pid}`",
                    run.id
                )));
            }
            if pid == run.id {
                return Err(StoreError::TransitionConflict(format!(
                    "run `{}` cannot reference itself as `parent_run_id`",
                    run.id
                )));
            }
            if let Some(existing) = existing_runs.get(&run.id)
                && opts.mode == ImportMode::Merge
                && let Some(ref existing_pid) = existing.parent_run_id
                && existing_pid != pid
            {
                return Err(StoreError::TransitionConflict(format!(
                    "run `{}` already has immutable `parent_run_id` `{existing_pid}` (cannot overwrite with `{pid}`)",
                    run.id
                )));
            }
            let parent_exists =
                existing_runs.contains_key(pid) || incoming_run_ids_set.contains(pid);
            if parent_exists {
                if let (Some(child_proj), Some(parent_proj)) =
                    (all_run_to_proj.get(&run.id), all_run_to_proj.get(pid))
                    && child_proj != parent_proj
                {
                    return Err(StoreError::TransitionConflict(format!(
                        "run `{}` (project `{child_proj}`) cannot reference `parent_run_id` `{pid}` belonging to foreign project `{parent_proj}`",
                        run.id
                    )));
                }
                let will_write_link = match existing_runs.get(&run.id) {
                    Some(existing) => {
                        opts.mode == ImportMode::Merge && existing.parent_run_id.is_none()
                    }
                    None => true,
                };
                if will_write_link {
                    resulting_parents.insert(run.id.clone(), pid.to_string());
                }
            }
        }
        // Acyclicity check across the complete combined lineage graph!
        for start in resulting_parents.keys() {
            let mut visited: BTreeSet<&str> = BTreeSet::new();
            let mut cur = start.as_str();
            while let Some(next) = resulting_parents.get(cur) {
                if !visited.insert(cur) {
                    return Err(StoreError::TransitionConflict(format!(
                        "import would introduce a cycle in `runs.parent_run_id` involving `{cur}`"
                    )));
                }
                cur = next.as_str();
            }
        }

        if let Some(ref target_pid) = replace_target_pid {
            let mut run_to_proj = dest_run_to_proj;
            for run in &bundle.data.runs {
                let owner_pid = req_to_proj.get(&run.requirement_id).ok_or_else(|| {
                    StoreError::TransitionConflict(format!(
                        "`replace-project` run `{}` references unknown requirement `{}`",
                        run.id, run.requirement_id
                    ))
                })?;
                if owner_pid != target_pid {
                    return Err(StoreError::TransitionConflict(format!(
                        "`replace-project` run `{}` references requirement `{}` belonging to foreign project `{owner_pid}`",
                        run.id, run.requirement_id
                    )));
                }
                run_to_proj
                    .entry(run.id.clone())
                    .or_insert_with(|| owner_pid.clone());
            }
            for rid in &referenced_run_ids {
                if let Some(owner_pid) = run_to_proj.get(rid)
                    && owner_pid != target_pid
                {
                    return Err(StoreError::TransitionConflict(format!(
                        "`replace-project` bundle references run `{rid}` belonging to foreign project `{owner_pid}`"
                    )));
                }
            }
        }

        let remap_node = |id: &str| -> String {
            opts.remap_nodes
                .get(id)
                .cloned()
                .unwrap_or_else(|| id.to_string())
        };

        // P1 #13: Non-destructive node planning! Existing destination nodes are NEVER overwritten
        // by remapped or historical stub nodes; deduplicate mapped IDs cleanly.
        let mut ensured_node_ids: BTreeSet<String> = existing_node_ids.clone();
        let mut nodes_to_insert: Vec<Node> = Vec::new();
        for n in &bundle.data.nodes {
            let mapped = remap_node(n.id.as_str());
            if ensured_node_ids.contains(&mapped) {
                report.nodes.skipped += 1;
                continue;
            }
            if opts.mode == ImportMode::ReplaceProject {
                // `replace-project` does not add unrelated global nodes unless referenced by attempts.
                report.nodes.skipped += 1;
                continue;
            }
            let mut node = n.clone();
            node.id = NodeId(mapped.clone());
            node.health.status = NodeStatus::Offline;
            ensured_node_ids.insert(mapped);
            report.nodes.added += 1;
            nodes_to_insert.push(node);
        }
        for att in &bundle.data.stage_attempts {
            if let Some(ref nid) = att.node_id {
                let mapped = remap_node(nid.as_str());
                if !ensured_node_ids.contains(&mapped) {
                    ensured_node_ids.insert(mapped.clone());
                    report.nodes.added += 1;
                    nodes_to_insert.push(Node {
                        id: NodeId(mapped.clone()),
                        label: format!("Imported historical node ({mapped})"),
                        transport_kind: TransportKind::Ssh,
                        mux_kind: MuxKind::Rex,
                        ssh_host: None,
                        work_root: REDACTED_LOCAL_PATH_PLACEHOLDER.to_string(),
                        projects_root: None,
                        max_concurrent_stages: None,
                        provided_harnesses: vec![],
                        health: NodeHealth {
                            status: NodeStatus::Offline,
                            message: Some("Historical stub node created on bundle import".into()),
                            git_available: false,
                            mux_available: false,
                            harness_available: false,
                            checked_at_ms: 0,
                        },
                    });
                }
            }
        }
        for n in &nodes_to_insert {
            self.upsert_node(n)?;
        }

        // P1 #9: Project slug/ID matching + operator trust preservation on Merge!
        let mut project_id_remap: BTreeMap<String, String> = BTreeMap::new();
        for p in &bundle.data.projects {
            let matched = existing_projects_by_id
                .get(&p.id)
                .or_else(|| existing_projects_by_slug.get(&p.slug));
            if let Some(existing) = matched {
                project_id_remap.insert(p.id.clone(), existing.id.clone());
                if opts.mode == ImportMode::SkipExisting {
                    report.projects.skipped += 1;
                } else {
                    let mut merged = p.clone();
                    merged.id = existing.id.clone();
                    // Preserve existing operator-approved trust flags unless explicitly kept equal (P1 #12).
                    merged.trust_project_pi = existing.trust_project_pi;
                    merged.trust_project_workflows = existing.trust_project_workflows;
                    self.upsert_project(&merged)?;
                    report.projects.updated += 1;
                }
            } else {
                // New imported project defaults trust flags safely to false unless already false.
                let mut safe_proj = p.clone();
                safe_proj.trust_project_pi = false;
                safe_proj.trust_project_workflows = false;
                project_id_remap.insert(p.id.clone(), p.id.clone());
                self.upsert_project(&safe_proj)?;
                report.projects.added += 1;
            }
        }
        let map_project_id = |pid: &str| -> String {
            project_id_remap
                .get(pid)
                .cloned()
                .unwrap_or_else(|| pid.to_string())
        };

        // Repositories (with `(project_id, slug)` & `id` matching + remapping!)
        let mut repo_id_remap: BTreeMap<String, String> = BTreeMap::new();
        for r in &bundle.data.repositories {
            let mapped_pid = map_project_id(&r.project_id);
            let matched = existing_repos_by_id
                .get(&r.id)
                .or_else(|| existing_repos_by_key.get(&(mapped_pid.clone(), r.slug.clone())));
            if let Some(existing) = matched {
                repo_id_remap.insert(r.id.clone(), existing.id.clone());
                if opts.mode == ImportMode::SkipExisting {
                    report.repositories.skipped += 1;
                } else {
                    let mut merged = r.clone();
                    merged.id = existing.id.clone();
                    merged.project_id = mapped_pid;
                    self.upsert_repository(&merged)?;
                    report.repositories.updated += 1;
                }
            } else {
                let mut inserted = r.clone();
                inserted.project_id = mapped_pid;
                repo_id_remap.insert(r.id.clone(), r.id.clone());
                self.upsert_repository(&inserted)?;
                report.repositories.added += 1;
            }
        }
        let map_repo_id = |rid: &str| -> String {
            repo_id_remap
                .get(rid)
                .cloned()
                .unwrap_or_else(|| rid.to_string())
        };

        // Node project roots & repo overrides (P1 #9: preserve destination mappings when remapping onto
        // an existing destination node; strict SkipExisting!)
        for m in &bundle.data.node_project_roots {
            let was_remapped = opts.remap_nodes.contains_key(m.node_id.as_str());
            let nid = remap_node(m.node_id.as_str());
            let pid = map_project_id(&m.project_id);
            if !ensured_node_ids.contains(&nid) {
                report.node_project_roots.skipped += 1;
                continue;
            }
            let exists = existing_node_proj_roots.contains(&(nid.clone(), pid.clone()));
            if (was_remapped && existing_node_ids.contains(&nid))
                || (exists && opts.mode == ImportMode::SkipExisting)
            {
                report.node_project_roots.skipped += 1;
                continue;
            }
            self.upsert_node_project_root(&NodeProjectRoot {
                node_id: NodeId(nid),
                project_id: pid,
                root_path: m.root_path.clone(),
            })?;
            if exists {
                report.node_project_roots.updated += 1;
            } else {
                report.node_project_roots.added += 1;
            }
        }
        for m in &bundle.data.node_repo_overrides {
            let was_remapped = opts.remap_nodes.contains_key(m.node_id.as_str());
            let nid = remap_node(m.node_id.as_str());
            let rid = map_repo_id(&m.repo_id);
            if !ensured_node_ids.contains(&nid) {
                report.node_repo_overrides.skipped += 1;
                continue;
            }
            let exists = existing_node_repo_overrides.contains(&(nid.clone(), rid.clone()));
            if (was_remapped && existing_node_ids.contains(&nid))
                || (exists && opts.mode == ImportMode::SkipExisting)
            {
                report.node_repo_overrides.skipped += 1;
                continue;
            }
            self.upsert_node_repo_override(&NodeRepoOverride {
                node_id: NodeId(nid),
                repo_id: rid,
                repo_path: m.repo_path.clone(),
            })?;
            if exists {
                report.node_repo_overrides.updated += 1;
            } else {
                report.node_repo_overrides.added += 1;
            }
        }

        // Personas (`replace-project` does NOT overwrite unrelated global personas — P0 #2!)
        for p in validated_personas {
            if existing_persona_ids.contains(&p.id) {
                if opts.mode == ImportMode::SkipExisting || opts.mode == ImportMode::ReplaceProject
                {
                    report.personas.skipped += 1;
                } else {
                    self.upsert_persona(p)?;
                    report.personas.updated += 1;
                }
            } else if opts.mode == ImportMode::ReplaceProject {
                // Only insert missing personas if referenced by imported attempts
                let referenced = bundle
                    .data
                    .stage_attempts
                    .iter()
                    .any(|a| a.persona_id.as_deref() == Some(p.id.as_str()));
                if referenced {
                    self.upsert_persona(p)?;
                    report.personas.added += 1;
                } else {
                    report.personas.skipped += 1;
                }
            } else {
                self.upsert_persona(p)?;
                report.personas.added += 1;
            }
        }

        // Requirements (preserving existing operational history on `replace-project`!)
        let mut req_id_remap: BTreeMap<String, String> = BTreeMap::new();
        for r in &bundle.data.requirements {
            let mapped_pid = map_project_id(&r.project_id);
            let mapped_repos: Vec<String> =
                r.target_repo_ids.iter().map(|id| map_repo_id(id)).collect();
            let existing_match_id = if existing_req_ids.contains(&r.id) {
                Some(r.id.clone())
            } else {
                existing_reqs_by_slug
                    .get(&(mapped_pid.clone(), r.slug.clone()))
                    .cloned()
            };
            if let Some(eid) = existing_match_id {
                req_id_remap.insert(r.id.clone(), eid.clone());
                if opts.mode == ImportMode::SkipExisting || opts.mode == ImportMode::ReplaceProject
                {
                    report.requirements.skipped += 1;
                } else {
                    let mut merged = r.clone();
                    merged.id = eid;
                    merged.project_id = mapped_pid;
                    merged.target_repo_ids = mapped_repos;
                    self.upsert_requirement(&merged)?;
                    report.requirements.updated += 1;
                }
            } else {
                let mut inserted = r.clone();
                inserted.project_id = mapped_pid;
                inserted.target_repo_ids = mapped_repos;
                req_id_remap.insert(r.id.clone(), r.id.clone());
                self.upsert_requirement(&inserted)?;
                report.requirements.added += 1;
            }
        }
        let map_req_id = |id: &str| -> String {
            req_id_remap
                .get(id)
                .cloned()
                .unwrap_or_else(|| id.to_string())
        };

        // Runs (strictly inert historical audit records; P1 #8: remap nested workspace & pr_set repo_ids!
        // PR 3: Two-pass `parent_run_id` restoration so child runs exported before their parent
        // never violate the `runs.parent_run_id` FK and dangling external parent refs clear safely.)
        let mut deferred_parent_links: Vec<(String, String)> = Vec::new();
        let mut imported_or_existing_run_ids: BTreeSet<String> =
            existing_runs.keys().cloned().collect();
        for run in &bundle.data.runs {
            let mut r = run.clone();
            r.requirement_id = map_req_id(&r.requirement_id);
            for wt in &mut r.workspace.repos {
                wt.repo_id = map_repo_id(&wt.repo_id);
            }
            for pr_entry in &mut r.pr_set {
                pr_entry.repo_id = map_repo_id(&pr_entry.repo_id);
            }
            r.workspace_materialized = false;
            if is_non_terminal_run_status(r.status) {
                r.status = RunStatus::Cancelled;
                r.intervention_reason = None;
            }
            let saved_parent = r.parent_run_id.take();
            if existing_runs.contains_key(&r.id) {
                if opts.mode == ImportMode::SkipExisting || opts.mode == ImportMode::ReplaceProject
                {
                    report.runs.skipped += 1;
                } else {
                    self.upsert_run(&r)?;
                    report.runs.updated += 1;
                    if let Some(pid) = saved_parent {
                        deferred_parent_links.push((r.id.clone(), pid));
                    }
                }
            } else {
                self.upsert_run(&r)?;
                imported_or_existing_run_ids.insert(r.id.clone());
                report.runs.added += 1;
                if let Some(pid) = saved_parent {
                    deferred_parent_links.push((r.id.clone(), pid));
                }
            }
        }
        for (child_id, parent_id) in deferred_parent_links {
            if child_id != parent_id && imported_or_existing_run_ids.contains(&parent_id) {
                self.conn.execute(
                    "UPDATE runs SET parent_run_id = ?1 WHERE id = ?2 AND parent_run_id IS NULL",
                    params![parent_id, child_id],
                )?;
            }
        }

        for p in &bundle.data.plans {
            if existing_plan_ids.contains(&p.id) {
                if opts.mode == ImportMode::SkipExisting || opts.mode == ImportMode::ReplaceProject
                {
                    report.plans.skipped += 1;
                } else {
                    self.upsert_plan(p)?;
                    report.plans.updated += 1;
                }
            } else {
                self.upsert_plan(p)?;
                report.plans.added += 1;
            }
        }

        for c in &bundle.data.changes {
            let mut ch = c.clone();
            ch.target_repos = ch.target_repos.iter().map(|id| map_repo_id(id)).collect();
            for wt in &mut ch.workspace.repos {
                wt.repo_id = map_repo_id(&wt.repo_id);
            }
            if !matches!(
                ch.status,
                ChangeStatus::Merged | ChangeStatus::Superseded | ChangeStatus::Cancelled
            ) {
                ch.status = ChangeStatus::Superseded;
            }
            if existing_change_ids.contains(&ch.id) {
                if opts.mode == ImportMode::SkipExisting || opts.mode == ImportMode::ReplaceProject
                {
                    report.changes.skipped += 1;
                } else {
                    self.upsert_change(&ch)?;
                    report.changes.updated += 1;
                }
            } else {
                self.upsert_change(&ch)?;
                report.changes.added += 1;
            }
        }

        // P1 #11: Topologically insert stacked `change_repo_prs` so parent PRs ALWAYS precede children!
        let mut pr_remaining: Vec<ChangeRepoPr> = bundle.data.change_repo_prs.clone();
        let mut inserted_pr_keys: BTreeSet<(String, String, String)> = self
            .list_change_repo_prs(None)?
            .into_iter()
            .map(|p| (p.run_id, p.change_id, p.repo_id))
            .collect();
        while !pr_remaining.is_empty() {
            let mut next_round = Vec::new();
            let mut progressed = false;
            for mut pr in pr_remaining {
                pr.repo_id = map_repo_id(&pr.repo_id);
                let parent_ready = pr.parent_change_id.as_ref().is_none_or(|parent_cid| {
                    inserted_pr_keys.contains(&(
                        pr.run_id.clone(),
                        parent_cid.clone(),
                        pr.repo_id.clone(),
                    ))
                });
                if parent_ready {
                    let exists = existing_pr_ids.contains(&pr.id);
                    if exists
                        && (opts.mode == ImportMode::SkipExisting
                            || opts.mode == ImportMode::ReplaceProject)
                    {
                        report.change_repo_prs.skipped += 1;
                    } else {
                        self.upsert_change_repo_pr(&pr)?;
                        if exists {
                            report.change_repo_prs.updated += 1;
                        } else {
                            report.change_repo_prs.added += 1;
                        }
                    }
                    inserted_pr_keys.insert((pr.run_id, pr.change_id, pr.repo_id));
                    progressed = true;
                } else {
                    next_round.push(pr);
                }
            }
            if !progressed {
                let ids: Vec<String> = next_round.iter().map(|p| p.id.clone()).collect();
                return Err(StoreError::CorruptRecord(format!(
                    "stacked change_repo_prs contain a missing parent or cycle: {}",
                    ids.join(", ")
                )));
            }
            pr_remaining = next_round;
        }

        // P0 #3 & P1 #11: Topologically insert `stage_attempts` (failing on cycle/missing parent!)
        // AND atomically mark `consumed_at_ms` so imported attempts NEVER re-enter daemon recovery!
        let mut att_remaining: Vec<StageAttempt> = bundle.data.stage_attempts.clone();
        let mut inserted_att_ids: BTreeSet<String> = existing_attempts.keys().cloned().collect();
        while !att_remaining.is_empty() {
            let mut next_round = Vec::new();
            let mut progressed = false;
            for mut att in att_remaining {
                let parent_ready = att
                    .parent_attempt_id
                    .as_ref()
                    .is_none_or(|pid| inserted_att_ids.contains(pid));
                if !parent_ready {
                    next_round.push(att);
                    continue;
                }
                att.mux_handle = None;
                if let Some(ref nid) = att.node_id {
                    att.node_id = Some(NodeId(remap_node(nid.as_str())));
                }
                if !matches!(
                    att.status,
                    StageAttemptStatus::Succeeded
                        | StageAttemptStatus::Failed
                        | StageAttemptStatus::Aborted
                ) {
                    att.status = StageAttemptStatus::Aborted;
                    if att.ended_at_ms.is_none() {
                        att.ended_at_ms = Some(att.started_at_ms);
                    }
                }
                let exists = existing_attempts.contains_key(&att.id);
                if exists
                    && (opts.mode == ImportMode::SkipExisting
                        || opts.mode == ImportMode::ReplaceProject)
                {
                    report.stage_attempts.skipped += 1;
                } else {
                    self.upsert_stage_attempt(&att)?;
                    // P0 #3: Mark imported historical attempt consumed so recovery watcher NEVER re-processes it!
                    let consumed_ts = att.ended_at_ms.unwrap_or(att.started_at_ms);
                    tx.execute(
                        "UPDATE stage_attempts SET consumed_at_ms = ?1 WHERE id = ?2",
                        params![consumed_ts, att.id],
                    )?;
                    if exists {
                        report.stage_attempts.updated += 1;
                    } else {
                        report.stage_attempts.added += 1;
                    }
                }
                inserted_att_ids.insert(att.id);
                progressed = true;
            }
            if !progressed {
                let ids: Vec<String> = next_round.iter().map(|a| a.id.clone()).collect();
                return Err(StoreError::CorruptRecord(format!(
                    "stage_attempts contain a missing parent_attempt_id or cycle: {}",
                    ids.join(", ")
                )));
            }
            att_remaining = next_round;
        }

        for art in &bundle.data.artifacts {
            let exists = existing_artifact_ids.contains(&art.id);
            if exists
                && (opts.mode == ImportMode::SkipExisting
                    || opts.mode == ImportMode::ReplaceProject)
            {
                report.artifacts.skipped += 1;
                continue;
            }
            self.upsert_artifact(art)?;
            if exists {
                report.artifacts.updated += 1;
            } else {
                report.artifacts.added += 1;
            }
        }

        for g in &bundle.data.gates {
            let mut gate = g.clone();
            if gate.status == GateStatus::Pending {
                gate.status = GateStatus::Cancelled;
                gate.response = None;
                gate.resolved_at_ms = Some(gate.created_at_ms);
            }
            let exists = existing_gates.contains_key(&gate.id);
            if exists
                && (opts.mode == ImportMode::SkipExisting
                    || opts.mode == ImportMode::ReplaceProject)
            {
                report.gates.skipped += 1;
                continue;
            }
            let gate_type_s = crate::encode_enum(&gate.gate_type)?;
            let status_s = crate::encode_enum(&gate.status)?;
            let request_json = serde_json::to_string(&gate.request)?;
            let response_json = gate
                .response
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;
            let archived_ts = gate.resolved_at_ms.unwrap_or(gate.created_at_ms);
            tx.execute(
                "INSERT INTO gates (id, run_id, attempt_id, gate_type, status, request_json, response_json, created_at_ms, resolved_at_ms, delivered_at_ms, consumed_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)
                 ON CONFLICT(id) DO UPDATE SET
                   status = excluded.status,
                   request_json = excluded.request_json,
                   response_json = excluded.response_json,
                   resolved_at_ms = excluded.resolved_at_ms,
                   delivered_at_ms = excluded.delivered_at_ms,
                   consumed_at_ms = excluded.consumed_at_ms",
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
                    archived_ts,
                ],
            )?;
            if exists {
                report.gates.updated += 1;
            } else {
                report.gates.added += 1;
            }
        }

        // P1 #8: Strict `SkipExisting` on composite key `(run_id, change_id, mem_key)` so task memory revisions never bump!
        for tm in &bundle.data.task_memory_entries {
            let key = (tm.run_id.clone(), tm.change_id.clone(), tm.mem_key.clone());
            let exists = existing_task_mem_keys.contains(&key);
            if exists
                && (opts.mode == ImportMode::SkipExisting
                    || opts.mode == ImportMode::ReplaceProject)
            {
                report.task_memory_entries.skipped += 1;
                continue;
            }
            self.upsert_task_memory_entry(tm)?;
            if exists {
                report.task_memory_entries.updated += 1;
            } else {
                report.task_memory_entries.added += 1;
            }
        }

        for ev in &bundle.data.telemetry_events {
            let key = (ev.attempt_id.clone(), ev.source_offset, ev.event_index);
            let exists = existing_telemetry_keys.contains(&key);
            if exists
                && (opts.mode == ImportMode::SkipExisting
                    || opts.mode == ImportMode::ReplaceProject)
            {
                report.telemetry_events.skipped += 1;
                continue;
            }
            tx.execute(
                "INSERT INTO telemetry_events (run_id, attempt_id, source_offset, event_index, event_kind, event_json, ts_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(attempt_id, source_offset, event_index) DO UPDATE SET
                   event_kind = excluded.event_kind,
                   event_json = excluded.event_json,
                   ts_ms = excluded.ts_ms",
                params![
                    ev.run_id,
                    ev.attempt_id,
                    ev.source_offset,
                    ev.event_index,
                    ev.event_kind,
                    ev.event_json,
                    ev.ts_ms,
                ],
            )?;
            if exists {
                report.telemetry_events.updated += 1;
            } else {
                report.telemetry_events.added += 1;
            }
        }

        Ok(report)
    }

    fn list_all_task_memory_entries(&self) -> StoreResult<Vec<TaskMemoryEntry>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, run_id, change_id, scope_kind, mem_key, revision, content, content_sha256, updated_at_ms
             FROM task_memory_entries ORDER BY updated_at_ms ASC, id ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let scope_s: String = row.get(3)?;
            out.push(TaskMemoryEntry {
                id: row.get(0)?,
                run_id: row.get(1)?,
                change_id: row.get(2)?,
                scope_kind: serde_json::from_str(&format!("\"{scope_s}\""))?,
                mem_key: row.get(4)?,
                revision: row.get(5)?,
                content: row.get(6)?,
                content_sha256: row.get(7)?,
                updated_at_ms: row.get(8)?,
            });
        }
        Ok(out)
    }

    fn list_telemetry_event_keys(&self) -> StoreResult<BTreeSet<(String, i64, i64)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT attempt_id, source_offset, event_index FROM telemetry_events")?;
        let mut rows = stmt.query([])?;
        let mut out = BTreeSet::new();
        while let Some(row) = rows.next()? {
            out.insert((row.get(0)?, row.get(1)?, row.get(2)?));
        }
        Ok(out)
    }

    fn list_all_telemetry_events(&self) -> StoreResult<Vec<ExportTelemetryEvent>> {
        let mut stmt = self.conn.prepare(
            "SELECT run_id, attempt_id, source_offset, event_index, event_kind, event_json, ts_ms
             FROM telemetry_events ORDER BY ts_ms ASC, id ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(ExportTelemetryEvent {
                run_id: row.get(0)?,
                attempt_id: row.get(1)?,
                source_offset: row.get(2)?,
                event_index: row.get(3)?,
                event_kind: row.get(4)?,
                event_json: row.get(5)?,
                ts_ms: row.get(6)?,
            });
        }
        Ok(out)
    }
}
