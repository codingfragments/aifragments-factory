//! Full & partial SQLite export/import engine (RFC-006 §4.2 & §4.3):
//! - `--format sqlite`: Private online backup via SQLite `rusqlite::backup::Backup` (atomic temp+rename, `0600`).
//! - `--format bundle`: Sanitized, secret-free `ExportBundleV1` with FK closure (`--with-deps`),
//!   comprehensive `--redact-paths`, inert historical imported Runs, and `--mode merge|skip-existing|replace-project`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use factory_domain::*;
use rusqlite::{Connection, backup::Backup, params};
use uuid::Uuid;

use crate::FactoryStore;
use crate::error::{StoreError, StoreResult};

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
    /// Optional explicit Node ID remapping (`old_node_id -> new_node_id`).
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
        if looks_like_local_machine_path(skill) {
            *skill = REDACTED_LOCAL_PATH_PLACEHOLDER.to_string();
            warnings.push(format!(
                "redacted local path in persona `{}` skills",
                persona.id
            ));
        }
    }
    for ext in &mut persona.extensions {
        if looks_like_local_machine_path(ext) {
            *ext = REDACTED_LOCAL_PATH_PLACEHOLDER.to_string();
            warnings.push(format!(
                "redacted local path in persona `{}` extensions",
                persona.id
            ));
        }
    }
    for srv in &mut persona.mcp_allowlist.servers {
        if let Some(ref mut cmd) = srv.command
            && looks_like_local_machine_path(cmd)
        {
            *cmd = REDACTED_LOCAL_PATH_PLACEHOLDER.to_string();
            warnings.push(format!(
                "redacted local command path in persona `{}` MCP server `{}`",
                persona.id, srv.name
            ));
        }
        for arg in &mut srv.args {
            if looks_like_local_machine_path(arg) {
                *arg = REDACTED_LOCAL_PATH_PLACEHOLDER.to_string();
                warnings.push(format!(
                    "redacted local arg path in persona `{}` MCP server `{}`",
                    persona.id, srv.name
                ));
            }
        }
    }
}

impl FactoryStore {
    /// Consistent online SQLite backup via `sqlite3_backup` API (RFC-006 §4.2).
    /// Writes to a sibling exclusive temp file, sets owner-only `0600` on Unix, and atomically
    /// renames into `dest`. Never includes `auth.db` (which lives in a separate database).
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
            let _ = std::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    /// Export full or partial SQLite configuration/history as a sanitized, secret-free `ExportBundleV1`
    /// with full foreign-key closure (RFC-006 §4.3).
    pub fn export_bundle(&self, opts: &ExportBundleOptions) -> StoreResult<ExportBundleV1> {
        let all_projects = self.list_projects()?;
        let all_repos = self.list_repositories()?;
        let all_nodes = self.list_nodes()?;
        let all_node_proj_roots = self.list_node_project_roots()?;
        let all_node_repo_overrides = self.list_node_repo_overrides()?;
        let all_personas = self.list_personas()?;
        let all_reqs = self.list_requirements()?;
        let all_runs = self.list_runs()?;
        let all_plans = self.list_plans(None)?;
        let all_changes = self.list_changes(None, None)?;
        let all_prs = self.list_change_repo_prs(None)?;
        let all_attempts = self.list_stage_attempts(None)?;
        let all_artifacts = self.list_artifacts()?;
        let all_gates = self.list_gates(false)?;
        let all_task_mem = self.list_all_task_memory_entries()?;

        // Determine selected project IDs (all projects when `--project` is omitted).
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

        // Determine requested entity set.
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
            d
        } else {
            opts.entities
                .iter()
                .flat_map(|s| s.split(','))
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        };
        if opts.include_runs {
            requested_entities.insert("runs".into());
        }

        let want_runs = requested_entities.contains("runs");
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
        // Validate every exported git_url is strictly credential-free!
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
        let exported_req_ids: BTreeSet<String> =
            data.requirements.iter().map(|r| r.id.clone()).collect();

        let mut referenced_node_ids: BTreeSet<String> = BTreeSet::new();
        let mut referenced_persona_ids: BTreeSet<String> = BTreeSet::new();

        if want_runs {
            data.runs = all_runs
                .into_iter()
                .filter(|r| exported_req_ids.contains(&r.requirement_id))
                .collect();
            let exported_run_ids: BTreeSet<String> =
                data.runs.iter().map(|r| r.id.clone()).collect();
            data.plans = all_plans
                .into_iter()
                .filter(|p| exported_run_ids.contains(&p.run_id))
                .collect();
            data.changes = all_changes
                .into_iter()
                .filter(|c| exported_run_ids.contains(&c.run_id))
                .collect();
            data.change_repo_prs = all_prs
                .into_iter()
                .filter(|p| exported_run_ids.contains(&p.run_id))
                .collect();
            data.stage_attempts = all_attempts
                .into_iter()
                .filter(|a| exported_run_ids.contains(&a.run_id))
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
                .filter(|g| exported_run_ids.contains(&g.run_id))
                .collect();
            data.task_memory_entries = all_task_mem
                .into_iter()
                .filter(|t| exported_run_ids.contains(&t.run_id))
                .collect();
        }

        if want_personas {
            if requested_entities.contains("personas") || requested_entities.contains("mcp") {
                data.personas = all_personas;
            } else {
                // FK closure only: export personas referenced by exported attempts.
                data.personas = all_personas
                    .into_iter()
                    .filter(|p| referenced_persona_ids.contains(&p.id))
                    .collect();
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

        // Comprehensive `--redact-paths` redaction (RFC-006 §4.3).
        if opts.redact_paths {
            for p in &mut data.projects {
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
                include_telemetry: opts.include_telemetry,
            },
            data,
            warnings,
        })
    }

    /// Preview (`dry_run: true`) or transactionally import a sanitized `ExportBundleV1` (RFC-006 §4.3).
    /// - Validates schema version, credential-free `git_url`s, and portable `rel_path`s BEFORE mutating.
    /// - Normalizes any active imported Runs/StageAttempts/Gates into inert archived history so
    ///   `factoryd` never re-attaches dead remote Rex panes or resumes imported mid-flight worktrees.
    /// - Supports `--mode merge`, `--mode skip-existing`, `--mode replace-project`, and `--remap-node`.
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
        // Pre-validate every repository's portable fields BEFORE mutating anything!
        for repo in &bundle.data.repositories {
            if let Some(ref url) = repo.git_url {
                validate_credential_free_git_url(url)?;
            }
            if let Some(ref rel) = repo.rel_path {
                validate_portable_rel_path(rel)?;
            }
        }

        let mut report = ImportReport {
            dry_run: opts.dry_run,
            mode: opts.mode,
            ..Default::default()
        };

        // Flag any redacted local-path placeholders for operator review!
        for persona in &bundle.data.personas {
            let has_redacted = persona
                .skills
                .iter()
                .any(|s| s == REDACTED_LOCAL_PATH_PLACEHOLDER)
                || persona
                    .extensions
                    .iter()
                    .any(|e| e == REDACTED_LOCAL_PATH_PLACEHOLDER)
                || persona.mcp_allowlist.servers.iter().any(|srv| {
                    srv.command.as_deref() == Some(REDACTED_LOCAL_PATH_PLACEHOLDER)
                        || srv
                            .args
                            .iter()
                            .any(|a| a == REDACTED_LOCAL_PATH_PLACEHOLDER)
                });
            if has_redacted {
                report.warnings.push(format!(
                    "persona `{}` contains `{REDACTED_LOCAL_PATH_PLACEHOLDER}` placeholders requiring operator remapping",
                    persona.id
                ));
            }
        }

        let existing_project_ids: BTreeSet<String> =
            self.list_projects()?.into_iter().map(|p| p.id).collect();
        let existing_repo_ids: BTreeSet<String> = self
            .list_repositories()?
            .into_iter()
            .map(|r| r.id)
            .collect();
        let existing_node_ids: BTreeSet<String> =
            self.list_nodes()?.into_iter().map(|n| n.id.0).collect();
        let existing_persona_ids: BTreeSet<String> =
            self.list_personas()?.into_iter().map(|p| p.id).collect();
        let existing_req_ids: BTreeSet<String> = self
            .list_requirements()?
            .into_iter()
            .map(|r| r.id)
            .collect();
        let existing_run_ids: BTreeSet<String> =
            self.list_runs()?.into_iter().map(|r| r.id).collect();
        let existing_plan_ids: BTreeSet<String> =
            self.list_plans(None)?.into_iter().map(|p| p.id).collect();
        let existing_change_ids: BTreeSet<String> = self
            .list_changes(None, None)?
            .into_iter()
            .map(|c| c.id)
            .collect();
        let existing_attempt_ids: BTreeSet<String> = self
            .list_stage_attempts(None)?
            .into_iter()
            .map(|a| a.id)
            .collect();
        let existing_gate_ids: BTreeSet<String> =
            self.list_gates(false)?.into_iter().map(|g| g.id).collect();

        let remap_node = |id: &str| -> String {
            opts.remap_nodes
                .get(id)
                .cloned()
                .unwrap_or_else(|| id.to_string())
        };

        // Compute nodes to ensure exist (explicitly bundled nodes + stub `Offline` nodes for any
        // remapped or referenced attempt `node_id` missing from both store and bundle).
        let mut nodes_to_apply: Vec<Node> = Vec::new();
        let mut planned_node_ids: BTreeSet<String> = existing_node_ids.clone();
        for n in &bundle.data.nodes {
            let mapped = remap_node(n.id.as_str());
            let mut node = n.clone();
            node.id = NodeId(mapped.clone());
            // Imported nodes default to Offline until probed locally.
            node.health.status = NodeStatus::Offline;
            if existing_node_ids.contains(&mapped) {
                if opts.mode == ImportMode::SkipExisting {
                    report.nodes.skipped += 1;
                } else {
                    report.nodes.updated += 1;
                    nodes_to_apply.push(node);
                }
            } else {
                report.nodes.added += 1;
                planned_node_ids.insert(mapped);
                nodes_to_apply.push(node);
            }
        }
        for att in &bundle.data.stage_attempts {
            if let Some(ref nid) = att.node_id {
                let mapped = remap_node(nid.as_str());
                if !planned_node_ids.contains(&mapped) {
                    report.nodes.added += 1;
                    planned_node_ids.insert(mapped.clone());
                    nodes_to_apply.push(Node {
                        id: NodeId(mapped.clone()),
                        label: format!("Imported historical node ({mapped})"),
                        transport_kind: TransportKind::Ssh,
                        mux_kind: MuxKind::Rex,
                        ssh_host: None,
                        work_root: REDACTED_LOCAL_PATH_PLACEHOLDER.to_string(),
                        projects_root: None,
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

        // Count & prepare projects, repos, personas, requirements, and inert historical runs.
        let mut projects_to_apply = Vec::new();
        for p in &bundle.data.projects {
            if existing_project_ids.contains(&p.id) {
                if opts.mode == ImportMode::SkipExisting {
                    report.projects.skipped += 1;
                } else {
                    report.projects.updated += 1;
                    projects_to_apply.push(p.clone());
                }
            } else {
                report.projects.added += 1;
                projects_to_apply.push(p.clone());
            }
        }

        let mut repos_to_apply = Vec::new();
        for r in &bundle.data.repositories {
            if existing_repo_ids.contains(&r.id) {
                if opts.mode == ImportMode::SkipExisting {
                    report.repositories.skipped += 1;
                } else {
                    report.repositories.updated += 1;
                    repos_to_apply.push(r.clone());
                }
            } else {
                report.repositories.added += 1;
                repos_to_apply.push(r.clone());
            }
        }

        let mut personas_to_apply = Vec::new();
        for p in &bundle.data.personas {
            if existing_persona_ids.contains(&p.id) {
                if opts.mode == ImportMode::SkipExisting {
                    report.personas.skipped += 1;
                } else {
                    report.personas.updated += 1;
                    personas_to_apply.push(p.clone());
                }
            } else {
                report.personas.added += 1;
                personas_to_apply.push(p.clone());
            }
        }

        let mut reqs_to_apply = Vec::new();
        for r in &bundle.data.requirements {
            if existing_req_ids.contains(&r.id) {
                if opts.mode == ImportMode::SkipExisting {
                    report.requirements.skipped += 1;
                } else {
                    report.requirements.updated += 1;
                    reqs_to_apply.push(r.clone());
                }
            } else {
                report.requirements.added += 1;
                reqs_to_apply.push(r.clone());
            }
        }

        // Normalize imported Runs, StageAttempts, and Gates into strictly INERT archived audit history!
        let mut runs_to_apply = Vec::new();
        for run in &bundle.data.runs {
            let mut r = run.clone();
            r.workspace_materialized = false;
            if !matches!(
                r.status,
                RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled
            ) {
                r.status = RunStatus::Cancelled;
            }
            if existing_run_ids.contains(&r.id) {
                if opts.mode == ImportMode::SkipExisting {
                    report.runs.skipped += 1;
                } else {
                    report.runs.updated += 1;
                    runs_to_apply.push(r);
                }
            } else {
                report.runs.added += 1;
                runs_to_apply.push(r);
            }
        }

        let mut plans_to_apply = Vec::new();
        for p in &bundle.data.plans {
            if existing_plan_ids.contains(&p.id) {
                if opts.mode == ImportMode::SkipExisting {
                    report.plans.skipped += 1;
                } else {
                    report.plans.updated += 1;
                    plans_to_apply.push(p.clone());
                }
            } else {
                report.plans.added += 1;
                plans_to_apply.push(p.clone());
            }
        }

        let mut changes_to_apply = Vec::new();
        for c in &bundle.data.changes {
            let mut ch = c.clone();
            if !matches!(
                ch.status,
                ChangeStatus::Merged | ChangeStatus::Superseded | ChangeStatus::Cancelled
            ) {
                ch.status = ChangeStatus::Superseded;
            }
            if existing_change_ids.contains(&ch.id) {
                if opts.mode == ImportMode::SkipExisting {
                    report.changes.skipped += 1;
                } else {
                    report.changes.updated += 1;
                    changes_to_apply.push(ch);
                }
            } else {
                report.changes.added += 1;
                changes_to_apply.push(ch);
            }
        }

        let mut attempts_to_apply = Vec::new();
        for a in &bundle.data.stage_attempts {
            let mut att = a.clone();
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
            if existing_attempt_ids.contains(&att.id) {
                if opts.mode == ImportMode::SkipExisting {
                    report.stage_attempts.skipped += 1;
                } else {
                    report.stage_attempts.updated += 1;
                    attempts_to_apply.push(att);
                }
            } else {
                report.stage_attempts.added += 1;
                attempts_to_apply.push(att);
            }
        }

        let mut gates_to_apply = Vec::new();
        for g in &bundle.data.gates {
            let mut gate = g.clone();
            if gate.status == GateStatus::Pending {
                gate.status = GateStatus::Cancelled;
                gate.response = None;
                gate.resolved_at_ms = Some(gate.created_at_ms);
            }
            if existing_gate_ids.contains(&gate.id) {
                if opts.mode == ImportMode::SkipExisting {
                    report.gates.skipped += 1;
                } else {
                    report.gates.updated += 1;
                    gates_to_apply.push(gate);
                }
            } else {
                report.gates.added += 1;
                gates_to_apply.push(gate);
            }
        }

        if opts.dry_run {
            return Ok(report);
        }

        self.with_write_tx(|tx| {
            if opts.mode == ImportMode::ReplaceProject {
                if bundle.data.projects.len() != 1 {
                    return Err(StoreError::CorruptRecord(format!(
                        "`--mode replace-project` requires a bundle containing exactly 1 project (got {})",
                        bundle.data.projects.len()
                    )));
                }
                let target_pid = &bundle.data.projects[0].id;
                tx.execute("DELETE FROM projects WHERE id = ?1", params![target_pid])?;
            }

            for n in &nodes_to_apply {
                self.upsert_node(n)?;
            }
            for p in &projects_to_apply {
                self.upsert_project(p)?;
            }
            for r in &repos_to_apply {
                self.upsert_repository(r)?;
            }
            for m in &bundle.data.node_project_roots {
                let mut mapped = m.clone();
                mapped.node_id = NodeId(remap_node(m.node_id.as_str()));
                self.upsert_node_project_root(&mapped)?;
            }
            for m in &bundle.data.node_repo_overrides {
                let mut mapped = m.clone();
                mapped.node_id = NodeId(remap_node(m.node_id.as_str()));
                self.upsert_node_repo_override(&mapped)?;
            }
            for p in &personas_to_apply {
                self.upsert_persona(p)?;
            }
            for r in &reqs_to_apply {
                self.upsert_requirement(r)?;
            }
            for run in &runs_to_apply {
                self.upsert_run(run)?;
            }
            for plan in &plans_to_apply {
                self.upsert_plan(plan)?;
            }
            for ch in &changes_to_apply {
                self.upsert_change(ch)?;
            }
            for pr in &bundle.data.change_repo_prs {
                self.upsert_change_repo_pr(pr)?;
            }
            // Insert parentless attempts before child attempts to satisfy `(run_id, parent_attempt_id)` FK!
            let mut remaining = attempts_to_apply.clone();
            let mut inserted_ids: BTreeSet<String> = existing_attempt_ids.clone();
            if opts.mode == ImportMode::ReplaceProject {
                inserted_ids.clear();
            }
            while !remaining.is_empty() {
                let mut next_round = Vec::new();
                let mut progressed = false;
                for att in remaining {
                    let parent_ready = att
                        .parent_attempt_id
                        .as_ref()
                        .is_none_or(|pid| inserted_ids.contains(pid));
                    if parent_ready {
                        self.upsert_stage_attempt(&att)?;
                        inserted_ids.insert(att.id.clone());
                        progressed = true;
                    } else {
                        next_round.push(att);
                    }
                }
                if !progressed {
                    // Break any residual cycle safely by stripping dangling parent pointers only if missing.
                    for mut att in next_round {
                        att.parent_attempt_id = None;
                        self.upsert_stage_attempt(&att)?;
                        inserted_ids.insert(att.id.clone());
                    }
                    break;
                }
                remaining = next_round;
            }
            for art in &bundle.data.artifacts {
                self.upsert_artifact(art)?;
            }
            for g in &gates_to_apply {
                let gate_type_s = crate::encode_enum(&g.gate_type)?;
                let status_s = crate::encode_enum(&g.status)?;
                let request_json = serde_json::to_string(&g.request)?;
                let response_json = g
                    .response
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?;
                let archived_ts = g.resolved_at_ms.unwrap_or(g.created_at_ms);
                // Mark imported gates delivered & consumed so watcher never dispatches historical gates!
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
                        g.id,
                        g.run_id,
                        g.attempt_id,
                        gate_type_s,
                        status_s,
                        request_json,
                        response_json,
                        g.created_at_ms,
                        g.resolved_at_ms,
                        archived_ts,
                    ],
                )?;
            }
            for tm in &bundle.data.task_memory_entries {
                self.upsert_task_memory_entry(tm)?;
            }
            Ok(())
        })?;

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
}
