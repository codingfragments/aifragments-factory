use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use factory_domain::{
    PluginHealthTestResponse, PluginKind, PluginProfileSource, PluginProfileSummary, PluginRecord,
    PluginReposListResponse, PluginStatus, Project, Repository, matches_any_repo_pattern,
    normalize_repo_match_candidates, redact_plugin_env_entries,
};

use crate::{PluginError, PluginResult, PrSensorPlugin};

/// A registered PR sensor/operations plugin profile inside `PrPluginRegistry` (Phase D6).
#[derive(Clone)]
pub struct RegisteredPrPlugin {
    pub id: String,
    pub name: String,
    pub program: String,
    pub args: Vec<String>,
    pub timeout_ms: Option<u64>,
    pub enabled: bool,
    /// Configured default intent (`true` when `default: true` in YAML or registered as legacy CLI/env fallback).
    pub is_default: bool,
    pub source: PluginProfileSource,
    pub match_repos: Vec<String>,
    pub env_specs: BTreeMap<String, String>,
    pub plugin: Arc<dyn PrSensorPlugin>,
}

impl std::fmt::Debug for RegisteredPrPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisteredPrPlugin")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("enabled", &self.enabled)
            .field("is_default", &self.is_default)
            .field("source", &self.source)
            .field("match_repos", &self.match_repos)
            .field("env_key_count", &self.env_specs.len())
            .finish()
    }
}

/// Multi-profile PR sensor/operations plugin registry supporting 3-layer per-repo binding:
/// 1. `Repository.pr_plugin_id` (explicit override — fail-closed if missing/disabled)
/// 2. `Project.pr_plugin_id` (project default — fail-closed if missing/disabled)
/// 3. First enabled profile (sorted by `id`) whose `match_repos` matches the repository's remote/slug
/// 4. Explicit global default (`default: true`), OR the single enabled profile when only one exists.
#[derive(Debug, Default, Clone)]
pub struct PrPluginRegistry {
    /// Immutable non-`ConfigDir` registrations (`CliFlag` / `EnvVar`), preserved separately so
    /// shadowing an `EnvVar` profile with a same-ID YAML profile and later deleting that YAML
    /// profile cleanly restores the `EnvVar` fallback without restarting (Phase D6 P1)!
    base_profiles: BTreeMap<String, RegisteredPrPlugin>,
    /// Current `ConfigDir` YAML registrations.
    config_profiles: BTreeMap<String, RegisteredPrPlugin>,
    /// Effective merged lookup table rebuilt deterministically from `base_profiles` + `config_profiles`.
    profiles: BTreeMap<String, RegisteredPrPlugin>,
}

impl PrPluginRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    fn rebuild_effective(&mut self) {
        let mut merged = self.base_profiles.clone();
        for (id, entry) in &self.config_profiles {
            if merged
                .get(id)
                .is_some_and(|existing| existing.source == PluginProfileSource::CliFlag)
            {
                continue;
            }
            merged.insert(id.clone(), entry.clone());
        }
        self.profiles = merged;
    }

    /// Register or replace a profile by its `id`.
    pub fn register(&mut self, entry: RegisteredPrPlugin) {
        if entry.source == PluginProfileSource::ConfigDir {
            self.config_profiles.insert(entry.id.clone(), entry);
        } else {
            self.base_profiles.insert(entry.id.clone(), entry);
        }
        self.rebuild_effective();
    }

    /// Replace all profiles originating from `PluginProfileSource::ConfigDir` while keeping
    /// explicit CLI flag / env var overrides intact. Effective default selection and `EnvVar`
    /// fallback restoration are computed purely from current state (Phase D6 P1)!
    pub fn replace_config_dir_profiles(&mut self, entries: Vec<RegisteredPrPlugin>) {
        self.config_profiles.clear();
        for entry in entries {
            self.config_profiles.insert(entry.id.clone(), entry);
        }
        self.rebuild_effective();
    }

    /// True if `id` is registered as an immutable non-`ConfigDir` (`CliFlag` / `EnvVar`) PR profile.
    pub fn has_non_config_dir_id(&self, id: &str) -> bool {
        self.base_profiles.contains_key(id)
    }

    /// True only when resolving `(project, repo)` actually needs an origin remote URL probe:
    /// no explicit repo/project binding, `repo.git_url` is unset, AND at least one enabled profile
    /// defines non-empty `match_repos` rules!
    pub fn needs_remote_probe(&self, project: Option<&Project>, repo: Option<&Repository>) -> bool {
        let Some(r) = repo else {
            return false;
        };
        if r.pr_plugin_id
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
        {
            return false;
        }
        if let Some(p) = project
            && p.pr_plugin_id
                .as_deref()
                .map(str::trim)
                .is_some_and(|s| !s.is_empty())
        {
            return false;
        }
        if r.git_url
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
        {
            return false;
        }
        self.profiles
            .values()
            .any(|e| e.enabled && !e.match_repos.is_empty())
    }

    /// Convenience helper for legacy single-plugin tests and `--pr-plugin` flags.
    pub fn register_single_default(
        &mut self,
        plugin: Arc<dyn PrSensorPlugin>,
        source: PluginProfileSource,
    ) {
        let id = plugin.plugin_id().to_string();
        let has_existing_default = self
            .profiles
            .values()
            .any(|p| p.enabled && p.is_default && p.id != id);
        let entry = RegisteredPrPlugin {
            name: format!("External PR Sensor ({id})"),
            program: plugin.program_display().unwrap_or_default(),
            args: Vec::new(),
            timeout_ms: None,
            id,
            enabled: true,
            is_default: !has_existing_default,
            source,
            match_repos: Vec::new(),
            env_specs: BTreeMap::new(),
            plugin,
        };
        self.register(entry);
    }

    pub fn is_empty(&self) -> bool {
        self.profiles.is_empty()
    }

    pub fn has_any_enabled(&self) -> bool {
        self.profiles.values().any(|p| p.enabled)
    }

    pub fn get(&self, id: &str) -> Option<&RegisteredPrPlugin> {
        self.profiles.get(id)
    }

    /// Compute the effective global default profile ID purely from current state (history-free):
    /// 1. Explicit enabled `ConfigDir` profile with `default: true` (YAML default overrides legacy env/CLI default)
    /// 2. Explicit enabled non-`ConfigDir` profile with `is_default: true` (restored automatically if YAML default is cleared!)
    /// 3. Sole enabled profile when only one enabled profile exists.
    fn effective_default_profile_id(&self) -> Option<&str> {
        if let Some(p) = self
            .profiles
            .values()
            .find(|p| p.enabled && p.source == PluginProfileSource::ConfigDir && p.is_default)
        {
            return Some(p.id.as_str());
        }
        if let Some(p) = self.profiles.values().find(|p| p.enabled && p.is_default) {
            return Some(p.id.as_str());
        }
        let enabled: Vec<&RegisteredPrPlugin> =
            self.profiles.values().filter(|p| p.enabled).collect();
        if enabled.len() == 1 {
            return Some(enabled[0].id.as_str());
        }
        None
    }

    /// Return the default enabled plugin (pure function of current profile state).
    pub fn default_enabled_plugin(&self) -> Option<Arc<dyn PrSensorPlugin>> {
        let id = self.effective_default_profile_id()?;
        self.profiles.get(id).map(|p| Arc::clone(&p.plugin))
    }

    /// Resolve the PR plugin for `(project, repo)` strictly enforcing 3-layer precedence and
    /// fail-closed semantics on explicit missing/disabled bindings!
    pub fn resolve_for_repo(
        &self,
        project: Option<&Project>,
        repo: Option<&Repository>,
        probed_remote_url: Option<&str>,
    ) -> PluginResult<Option<Arc<dyn PrSensorPlugin>>> {
        // Layer 1: Repository explicit binding (fail-closed!)
        if let Some(r) = repo
            && let Some(bound_id) = r
                .pr_plugin_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            return self.resolve_explicit_id(bound_id, &format!("repository `{}`", r.slug));
        }

        // Layer 2: Project explicit binding (fail-closed!)
        if let Some(p) = project
            && let Some(bound_id) = p
                .pr_plugin_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            return self.resolve_explicit_id(bound_id, &format!("project `{}`", p.slug));
        }

        // Layer 3: Declarative `match_repos` rules (sorted deterministically by profile `id`)
        if let Some(r) = repo {
            let remote = r.git_url.as_deref().or(probed_remote_url);
            let candidates = normalize_repo_match_candidates(remote, &r.slug);
            for entry in self.profiles.values() {
                if entry.enabled
                    && !entry.match_repos.is_empty()
                    && matches_any_repo_pattern(&entry.match_repos, &candidates)
                {
                    return Ok(Some(Arc::clone(&entry.plugin)));
                }
            }
        }

        // Layer 4: Explicit global `default: true`, or sole enabled plugin
        Ok(self.default_enabled_plugin())
    }

    fn resolve_explicit_id(
        &self,
        bound_id: &str,
        owner_label: &str,
    ) -> PluginResult<Option<Arc<dyn PrSensorPlugin>>> {
        match self.profiles.get(bound_id) {
            Some(entry) if entry.enabled => Ok(Some(Arc::clone(&entry.plugin))),
            Some(_) => Err(PluginError::Protocol {
                plugin_id: bound_id.to_string(),
                reason: format!(
                    "{owner_label} is bound to PR plugin `{bound_id}`, which is disabled"
                ),
            }),
            None => Err(PluginError::Protocol {
                plugin_id: bound_id.to_string(),
                reason: format!(
                    "{owner_label} is bound to unknown PR plugin `{bound_id}` (not loaded in plugins/*.yaml or --pr-plugin)"
                ),
            }),
        }
    }

    /// Enabled `PluginRecord` entries merged into `FactorySnapshot.plugins`.
    pub fn list_plugin_records(&self) -> Vec<PluginRecord> {
        self.profiles
            .values()
            .map(|entry| {
                let msg = match entry.plugin.program_display() {
                    Some(cmd) => format!(
                        "{} JSON-RPC stdio PR plugin (`{cmd}`)",
                        if entry.enabled { "Active" } else { "Disabled" }
                    ),
                    None => format!(
                        "{} JSON-RPC stdio PR plugin",
                        if entry.enabled { "Active" } else { "Disabled" }
                    ),
                };
                PluginRecord {
                    id: entry.id.clone(),
                    name: entry.name.clone(),
                    version: "json-rpc-2.0".into(),
                    builtin: false,
                    capabilities: vec![
                        "pr.poll".into(),
                        "pr.retarget_base".into(),
                        "pr.merge".into(),
                        "pr.comment".into(),
                    ],
                    status: if entry.enabled {
                        PluginStatus::Active
                    } else {
                        PluginStatus::Disabled
                    },
                    message: Some(msg),
                }
            })
            .collect()
    }

    /// Secret-free `PluginProfileSummary` entries exposed in `FactorySnapshot.plugin_profiles`.
    pub fn list_profile_summaries(&self) -> Vec<PluginProfileSummary> {
        let eff_default_id = self.effective_default_profile_id().map(str::to_string);

        self.profiles
            .values()
            .map(|entry| {
                let is_default = eff_default_id.as_deref() == Some(entry.id.as_str());
                let msg = entry
                    .plugin
                    .program_display()
                    .map(|cmd| format!("JSON-RPC stdio (`{cmd}`)"));
                PluginProfileSummary {
                    id: entry.id.clone(),
                    name: entry.name.clone(),
                    kind: PluginKind::PrSensor,
                    program: entry.program.clone(),
                    args: entry.args.clone(),
                    timeout_ms: entry.timeout_ms,
                    enabled: entry.enabled,
                    is_default,
                    configured_default: entry.source == PluginProfileSource::ConfigDir
                        && entry.is_default,
                    source: entry.source,
                    match_repos: entry.match_repos.clone(),
                    capabilities: vec![
                        "pr.poll".into(),
                        "pr.retarget_base".into(),
                        "pr.merge".into(),
                        "pr.comment".into(),
                    ],
                    env_keys: redact_plugin_env_entries(&entry.env_specs),
                    status: if entry.enabled {
                        PluginStatus::Active
                    } else {
                        PluginStatus::Disabled
                    },
                    message: msg,
                }
            })
            .collect()
    }

    /// Run an on-demand read-only health & authentication probe for profile `id` (forcing fresh
    /// `!command` env evaluation so operators immediately catch broken tokens/commands).
    pub async fn test_plugin(&self, id: &str) -> PluginResult<PluginHealthTestResponse> {
        let entry = self.profiles.get(id).ok_or_else(|| PluginError::Protocol {
            plugin_id: id.to_string(),
            reason: format!("plugin profile `{id}` is not registered"),
        })?;
        let started = Instant::now();
        if !entry.enabled {
            return Ok(PluginHealthTestResponse {
                ok: false,
                plugin_id: entry.id.clone(),
                status: PluginStatus::Disabled,
                capabilities: vec![],
                identity: None,
                latency_ms: started.elapsed().as_millis() as u64,
                message: format!("Plugin `{id}` is currently disabled in configuration."),
            });
        }

        match entry.plugin.health_check(true).await {
            Ok(check) => Ok(PluginHealthTestResponse {
                ok: check.ok,
                plugin_id: entry.id.clone(),
                status: if check.ok {
                    PluginStatus::Active
                } else {
                    PluginStatus::Degraded
                },
                capabilities: if check.capabilities.is_empty() {
                    vec![
                        "pr.poll".into(),
                        "pr.retarget_base".into(),
                        "pr.merge".into(),
                        "pr.comment".into(),
                    ]
                } else {
                    check.capabilities
                },
                identity: check.identity,
                latency_ms: started.elapsed().as_millis() as u64,
                message: check.message,
            }),
            Err(err) => Ok(PluginHealthTestResponse {
                ok: false,
                plugin_id: entry.id.clone(),
                status: PluginStatus::Degraded,
                capabilities: vec![],
                identity: None,
                latency_ms: started.elapsed().as_millis() as u64,
                message: err.to_string(),
            }),
        }
    }

    /// Query optional read-only remote repositories (`pr.list_repos`) for profile `id`.
    pub async fn list_repos_for_plugin(
        &self,
        id: &str,
        query: Option<&str>,
        limit: u32,
    ) -> PluginResult<PluginReposListResponse> {
        let entry = self.profiles.get(id).ok_or_else(|| PluginError::Protocol {
            plugin_id: id.to_string(),
            reason: format!("plugin profile `{id}` is not registered"),
        })?;
        if !entry.enabled {
            return Ok(PluginReposListResponse {
                plugin_id: entry.id.clone(),
                supported: false,
                repos: vec![],
                message: Some(format!(
                    "Plugin `{id}` is currently disabled in configuration."
                )),
            });
        }
        let result = entry.plugin.list_repos(query, limit).await?;
        Ok(PluginReposListResponse {
            plugin_id: entry.id.clone(),
            supported: result.supported,
            repos: result.repos,
            message: result.message,
        })
    }
}
