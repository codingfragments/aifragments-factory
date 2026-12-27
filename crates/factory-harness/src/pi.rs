use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use factory_domain::{
    HarnessAgentDirMode, HarnessCommandEnvelope, HarnessKind, HarnessTier, McpAllowlist, ModelSpec,
    MuxHandle, SpawnSpec, StageLaunchConfig, ThinkingLevel, builtin_pi_plain_profile,
    resolve_effective_harness_capabilities,
};
use factory_mux::MultiplexerAdapter;
use factory_transport::NodeTransport;
use serde::Serialize;

use crate::catalog::expand_tilde_path;
use crate::{HarnessAdapter, HarnessError, HarnessResult, PreparedLaunch, validate_safe_rel_path};

/// Embedded canonical source of the bundled Pi Factory Bridge extension (`factory-bridge.ts`).
pub const PI_BRIDGE_SOURCE: &str =
    include_str!("../../../extensions/pi-factory-bridge/factory-bridge.ts");

/// Fallback token pricing (USD per 1M tokens) serialized into `stage.env.json`
/// so budget-capped stages can compute spend when a provider omits `usage.cost.total`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FallbackRateSpec {
    pub input_per_million: f64,
    pub output_per_million: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_per_million: Option<f64>,
}

/// Tier-1 `HarnessAdapter` driving Always-Interactive `pi.dev` inside Rex via `factory-bridge.ts`.
pub struct PiHarnessAdapter {
    binary: String,
    host_agent_dir: Option<PathBuf>,
    fallback_rates: BTreeMap<String, FallbackRateSpec>,
}

impl Default for PiHarnessAdapter {
    fn default() -> Self {
        Self::new()
    }
}

/// Default vendor-neutral USD per-million-token fallback rates used when providers (such as
/// corporate AI gateways) report `usage.cost.total == 0` alongside non-zero token counts (Phase D1 #26).
/// Operators can override or replace these via `PiHarnessAdapter::with_fallback_rates(...)`.
pub fn default_fallback_rates() -> BTreeMap<String, FallbackRateSpec> {
    let mut rates = BTreeMap::new();
    let entries: &[(&str, f64, f64, f64)] = &[
        ("claude-opus", 15.0, 75.0, 1.5),
        ("claude-sonnet", 3.0, 15.0, 0.3),
        ("claude-haiku", 0.8, 4.0, 0.08),
        ("gpt-6", 5.0, 20.0, 0.5),
        ("gpt-5", 2.5, 10.0, 0.25),
        ("o3", 2.0, 8.0, 0.5),
        ("gemini", 1.25, 10.0, 0.31),
        ("glm-5", 1.0, 3.2, 0.2),
        ("deepseek", 0.55, 2.19, 0.14),
    ];
    for &(key, input, output, cache) in entries {
        rates.insert(
            key.to_string(),
            FallbackRateSpec {
                input_per_million: input,
                output_per_million: output,
                cache_read_per_million: Some(cache),
            },
        );
    }
    rates
}

impl PiHarnessAdapter {
    pub fn new() -> Self {
        let host_agent_dir = std::env::var_os("PI_CODING_AGENT_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".pi").join("agent"))
            });
        Self {
            binary: "pi".to_string(),
            host_agent_dir,
            fallback_rates: default_fallback_rates(),
        }
    }

    pub fn with_binary(mut self, binary: impl Into<String>) -> Self {
        self.binary = binary.into();
        self
    }

    pub fn with_host_agent_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.host_agent_dir = dir;
        self
    }

    pub fn with_fallback_rates(mut self, rates: BTreeMap<String, FallbackRateSpec>) -> Self {
        self.fallback_rates = rates;
        self
    }

    pub fn fallback_rates(&self) -> &BTreeMap<String, FallbackRateSpec> {
        &self.fallback_rates
    }
}

#[derive(Debug, Serialize)]
struct StageEnvJson<'a> {
    stage_run_id: &'a str,
    models: &'a [ModelSpec],
    max_transient_errors_before_failover: u32,
    stage_budget_cap_usd: Option<f64>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    fallback_rates: &'a BTreeMap<String, FallbackRateSpec>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    stage_env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    allowed_transitions: Vec<String>,
}

#[derive(Debug, Serialize)]
struct PiMcpJson {
    #[serde(rename = "mcpServers")]
    mcp_servers: BTreeMap<String, PiMcpServerEntry>,
}

#[derive(Debug, Serialize)]
struct PiMcpServerEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    env: BTreeMap<String, String>,
}

fn build_pi_mcp_json(allowlist: &McpAllowlist) -> PiMcpJson {
    let mut mcp_servers = BTreeMap::new();
    for srv in &allowlist.servers {
        let mut env = BTreeMap::new();
        for var_name in &srv.env_passthrough {
            // Reference worker env via Pi's `${VAR}` placeholder — never materialize secret values.
            env.insert(var_name.clone(), format!("${{{var_name}}}"));
        }
        mcp_servers.insert(
            srv.name.clone(),
            PiMcpServerEntry {
                command: srv.command.clone(),
                args: srv.args.clone(),
                url: srv.url.clone(),
                env,
            },
        );
    }
    PiMcpJson { mcp_servers }
}

fn thinking_level_flag(level: ThinkingLevel) -> &'static str {
    match level {
        ThinkingLevel::Off => "off",
        ThinkingLevel::Minimal => "minimal",
        ThinkingLevel::Low => "low",
        ThinkingLevel::Medium => "medium",
        ThinkingLevel::High => "high",
        ThinkingLevel::Xhigh => "xhigh",
        ThinkingLevel::Max => "max",
    }
}

#[async_trait]
impl HarnessAdapter for PiHarnessAdapter {
    fn id(&self) -> &'static str {
        "pi"
    }

    fn tier(&self) -> HarnessTier {
        HarnessTier::Structured
    }

    async fn prepare_env(
        &self,
        transport: &dyn NodeTransport,
        cfg: &StageLaunchConfig,
        memory_slice_markdown: &str,
    ) -> HarnessResult<PreparedLaunch> {
        cfg.workspace.validate()?;
        if cfg.persona.models.is_empty() {
            return Err(HarnessError::NoModelsConfigured(cfg.persona.id.clone()));
        }

        let profile = cfg
            .harness_profile
            .clone()
            .unwrap_or_else(builtin_pi_plain_profile);
        if profile.kind != HarnessKind::Pi {
            return Err(HarnessError::UnsupportedHarnessKind {
                profile_id: profile.id.clone(),
                kind: format!("{:?}", profile.kind),
            });
        }

        let stage_dir = Path::new(&cfg.stage_dir);
        let agent_dir = stage_dir.join("pi-agent");
        let session_dir = stage_dir.join("session");
        let gates_dir = stage_dir.join("gates");
        let artifacts_dir = stage_dir.join("artifacts");

        // P0: Verify `<stage>/pi-agent` is NOT a pre-existing symlink before creating/enumerating
        // or deleting children — using the worker transport seam so symlinked targets are never touched!
        let symlink_check = transport
            .exec(
                &[
                    "test".into(),
                    "!".into(),
                    "-L".into(),
                    agent_dir.to_string_lossy().into_owned(),
                ],
                None,
                std::time::Duration::from_secs(5),
            )
            .await?;
        if symlink_check.exit_code != 0 {
            return Err(HarnessError::InvalidResourcePath(format!(
                "refusing to prepare symlinked stage agent directory `{}`",
                agent_dir.display()
            )));
        }

        transport.ensure_dir(&agent_dir).await?;
        transport.ensure_dir(&session_dir).await?;
        transport.ensure_dir(&gates_dir).await?;
        transport.ensure_dir(&artifacts_dir).await?;

        // P0 #3: Reconcile ALL previously prepared entries in `<stage>/pi-agent` through the
        // worker transport (failing closed on error) so switching profiles never leaves behind
        // stale host symlinks (`auth.json`, `plugin-oauth`, etc.) or generated settings/mcp files.
        for existing_entry in transport.list_dir(&agent_dir).await? {
            validate_safe_rel_path(&existing_entry)?;
            let target = agent_dir.join(&existing_entry);
            let rm_out = transport
                .exec(
                    &[
                        "rm".into(),
                        "-rf".into(),
                        "--".into(),
                        target.to_string_lossy().into_owned(),
                    ],
                    None,
                    std::time::Duration::from_secs(10),
                )
                .await?;
            if rm_out.exit_code != 0 {
                return Err(HarnessError::InvalidResourcePath(format!(
                    "failed to clean stale stage agent entry `{}`: {}",
                    target.display(),
                    rm_out.stderr.trim()
                )));
            }
        }

        match profile.agent_dir_mode {
            HarnessAgentDirMode::HostSymlink => {
                // Symlink configured host files (default: auth.json & models.json; never copy OAuth tokens!).
                if let Some(host_dir) = &self.host_agent_dir {
                    let links: Vec<&str> = if profile.host_symlinks.is_empty() {
                        vec!["auth.json", "models.json"]
                    } else {
                        profile.host_symlinks.iter().map(String::as_str).collect()
                    };
                    for rel in links {
                        validate_safe_rel_path(rel)?;
                        let host_file = host_dir.join(rel);
                        if transport.path_exists(&host_file).await? {
                            let target = agent_dir.join(rel);
                            if let Some(parent) = target.parent()
                                && parent != agent_dir
                            {
                                transport.ensure_dir(parent).await?;
                            }
                            transport.ensure_symlink(&host_file, &target).await?;
                        }
                    }
                }
            }
            HarnessAgentDirMode::FactoryManaged => {
                // Symlink managed models.json (and optional managed auth.json ONLY if not aliasing host auth.json).
                if let Some(ref managed_raw) = profile.managed_agent_dir {
                    let managed_dir = expand_tilde_path(managed_raw);
                    if !managed_dir.is_absolute() {
                        return Err(HarnessError::InvalidResourcePath(managed_raw.clone()));
                    }
                    let explicit_auth_opt_in =
                        profile.host_symlinks.iter().any(|s| s == "auth.json");
                    if let Some(host_dir) = &self.host_agent_dir
                        && !explicit_auth_opt_in
                        && let (Ok(c_managed), Ok(c_host)) = (
                            std::fs::canonicalize(&managed_dir),
                            std::fs::canonicalize(host_dir),
                        )
                        && c_managed == c_host
                    {
                        return Err(HarnessError::InvalidResourcePath(format!(
                            "managed_agent_dir `{}` must not alias host agent dir `{}`",
                            managed_dir.display(),
                            host_dir.display()
                        )));
                    }
                    for file in ["models.json", "auth.json"] {
                        let managed_file = managed_dir.join(file);
                        if transport.path_exists(&managed_file).await? {
                            if file == "auth.json"
                                && !explicit_auth_opt_in
                                && let Some(host_dir) = &self.host_agent_dir
                                && let (Ok(c_file), Ok(c_host_auth)) = (
                                    std::fs::canonicalize(&managed_file),
                                    std::fs::canonicalize(host_dir.join("auth.json")),
                                )
                                && c_file == c_host_auth
                            {
                                return Err(HarnessError::InvalidResourcePath(format!(
                                    "managed `{}` aliases host auth.json without explicit opt-in",
                                    managed_file.display()
                                )));
                            }
                            transport
                                .ensure_symlink(&managed_file, &agent_dir.join(file))
                                .await?;
                        }
                    }
                    // Create any declared writable subdirectories under the harness root (`<managed_dir>/..`).
                    let harness_root = managed_dir
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or(managed_dir);
                    for rel in &profile.writable_dirs {
                        validate_safe_rel_path(rel)?;
                        transport.ensure_dir(&harness_root.join(rel)).await?;
                    }
                }
                // Symlink ONLY explicit opt-in host subpaths (never silently inheriting host `auth.json`!).
                if let Some(host_dir) = &self.host_agent_dir {
                    for rel in &profile.host_symlinks {
                        validate_safe_rel_path(rel)?;
                        let host_entry = host_dir.join(rel);
                        if transport.path_exists(&host_entry).await? {
                            let target = agent_dir.join(rel);
                            if let Some(parent) = target.parent()
                                && parent != agent_dir
                            {
                                transport.ensure_dir(parent).await?;
                            }
                            transport.ensure_symlink(&host_entry, &target).await?;
                        }
                    }
                }
            }
        }

        // Optional sanitized stage settings.json (curated enabledModels allowlist only).
        if !profile.enabled_models.is_empty() {
            let settings = serde_json::json!({
                "enabledModels": profile.enabled_models,
            });
            transport
                .write_file_atomic(
                    &agent_dir.join("settings.json"),
                    &serde_json::to_vec_pretty(&settings)?,
                )
                .await?;
        }

        // Write isolated opt-in mcp.json strictly from HarnessType defaults (minus profile declines)
        // + HarnessProfile additions + Persona additions.
        let effective_caps = resolve_effective_harness_capabilities(
            cfg.harness_type_config.as_ref(),
            &profile,
            &cfg.persona,
        );
        let mcp_enabled = !effective_caps.mcp_allowlist.is_empty();
        if mcp_enabled {
            let mcp_json =
                serde_json::to_vec_pretty(&build_pi_mcp_json(&effective_caps.mcp_allowlist))?;
            transport
                .write_file_atomic(&agent_dir.join("mcp.json"), &mcp_json)
                .await?;
        }

        // Prefer the immutable bundle's published bridge; if absent (e.g. direct M0 smoke launch),
        // stage the embedded bridge inside `stage_dir/bridge/` — NEVER mutate `bundle_dir` (P2-15).
        let bundle_bridge_path = Path::new(&cfg.bundle_dir)
            .join("extensions")
            .join("factory-bridge.ts");
        let bridge_path = if transport.path_exists(&bundle_bridge_path).await? {
            bundle_bridge_path
        } else {
            let staged = stage_dir.join("bridge").join("factory-bridge.ts");
            transport
                .write_file_atomic(&staged, PI_BRIDGE_SOURCE.as_bytes())
                .await?;
            staged
        };

        // Write non-secret stage.env.json for factory-bridge.ts (including fallback_rates &
        // non-secret profile stage_env applied inside the worker process without relaxing Rex --env).
        let effective_budget = cfg.budget_cap_usd.or(cfg.persona.stage_budget_cap_usd);
        let mut expanded_stage_env = BTreeMap::new();
        for (k, v) in &profile.stage_env {
            if k.eq_ignore_ascii_case("FACTORY_STAGE_DIR") {
                continue;
            }
            let expanded_val = if v.starts_with("~/") {
                expand_tilde_path(v).to_string_lossy().into_owned()
            } else {
                v.clone()
            };
            expanded_stage_env.insert(k.clone(), expanded_val);
        }
        let stage_env = StageEnvJson {
            stage_run_id: &cfg.stage_run_id,
            models: &cfg.persona.models,
            max_transient_errors_before_failover: cfg.persona.max_transient_errors_before_failover,
            stage_budget_cap_usd: effective_budget,
            fallback_rates: &self.fallback_rates,
            stage_env: expanded_stage_env,
            allowed_transitions: cfg.allowed_transitions.clone(),
        };
        transport
            .write_file_atomic(
                &stage_dir.join("stage.env.json"),
                &serde_json::to_vec_pretty(&stage_env)?,
            )
            .await?;

        // Write initial stage prompt & combined Persona + Memory system prompt appendix.
        transport
            .write_file_atomic(
                &stage_dir.join("stage-prompt.md"),
                cfg.initial_prompt.as_bytes(),
            )
            .await?;

        let system_prompt_path = stage_dir.join("persona-memory.md");
        let mut combined = String::new();
        combined.push_str("# Persona Instructions\n\n");
        combined.push_str(&cfg.persona.system_instructions);
        combined.push_str("\n\n");
        if !memory_slice_markdown.trim().is_empty() {
            combined.push_str("# Factory Memory Slice\n\n");
            combined.push_str(memory_slice_markdown);
            combined.push('\n');
        }
        transport
            .write_file_atomic(&system_prompt_path, combined.as_bytes())
            .await?;

        // Materialize portable Memory-Injected Skills into ephemeral `<stage_dir>/memory-skills/<slug>/SKILL.md`
        // (Phase C) so Pi loads them natively via `--skill` without mixing portable knowledge into
        // machine-local harness installs.
        for mem_skill in &cfg.memory_skills {
            validate_safe_rel_path(&mem_skill.slug)?;
            let skill_dir = stage_dir.join("memory-skills").join(&mem_skill.slug);
            transport.ensure_dir(&skill_dir).await?;
            transport
                .write_file_atomic(&skill_dir.join("SKILL.md"), mem_skill.content.as_bytes())
                .await?;
        }

        Ok(PreparedLaunch {
            agent_dir: agent_dir.to_string_lossy().into_owned(),
            session_dir: session_dir.to_string_lossy().into_owned(),
            system_prompt_file: system_prompt_path.to_string_lossy().into_owned(),
            mcp_enabled,
            bridge_extension_path: bridge_path.to_string_lossy().into_owned(),
        })
    }

    fn build_spawn_spec(
        &self,
        cfg: &StageLaunchConfig,
        prepared: &PreparedLaunch,
        session_label: &str,
        window_label: &str,
    ) -> HarnessResult<SpawnSpec> {
        cfg.workspace.validate()?;
        let primary = cfg
            .persona
            .primary_model()
            .ok_or_else(|| HarnessError::NoModelsConfigured(cfg.persona.id.clone()))?;

        let profile = cfg
            .harness_profile
            .clone()
            .unwrap_or_else(builtin_pi_plain_profile);
        if profile.kind != HarnessKind::Pi {
            return Err(HarnessError::UnsupportedHarnessKind {
                profile_id: profile.id.clone(),
                kind: format!("{:?}", profile.kind),
            });
        }
        let binary = if profile.binary == "pi" {
            self.binary.clone()
        } else {
            profile.binary.clone()
        };

        let mut command = vec![
            binary,
            "--agent-dir".into(),
            prepared.agent_dir.clone(),
            "--session-dir".into(),
            prepared.session_dir.clone(),
            "--session-id".into(),
            cfg.session_id.clone(),
            "--model".into(),
            primary.qualified_id(),
            "--thinking".into(),
            thinking_level_flag(primary.thinking).into(),
            "--name".into(),
            format!("{session_label}/{window_label}"),
            "--no-extensions".into(),
            "-e".into(),
            prepared.bridge_extension_path.clone(),
        ];

        let effective_caps = resolve_effective_harness_capabilities(
            cfg.harness_type_config.as_ref(),
            &profile,
            &cfg.persona,
        );

        for ext in &effective_caps.extra_extensions {
            let expanded = expand_tilde_path(ext);
            command.push("-e".into());
            command.push(expanded.to_string_lossy().into_owned());
        }

        for ext in &cfg.persona.extensions {
            if ext == "factory-bridge.ts" {
                continue;
            }
            validate_safe_rel_path(ext)?;
            command.push("-e".into());
            command.push(
                Path::new(&cfg.bundle_dir)
                    .join("extensions")
                    .join(ext)
                    .to_string_lossy()
                    .into_owned(),
            );
        }

        command.push("--no-skills".into());
        for skill in &effective_caps.extra_skills {
            let expanded = expand_tilde_path(skill);
            command.push("--skill".into());
            command.push(expanded.to_string_lossy().into_owned());
        }
        for skill in &cfg.persona.skills {
            validate_safe_rel_path(skill)?;
            command.push("--skill".into());
            command.push(
                Path::new(&cfg.bundle_dir)
                    .join("skills")
                    .join(skill)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        for mem_skill in &cfg.memory_skills {
            validate_safe_rel_path(&mem_skill.slug)?;
            command.push("--skill".into());
            command.push(
                Path::new(&cfg.stage_dir)
                    .join("memory-skills")
                    .join(&mem_skill.slug)
                    .join("SKILL.md")
                    .to_string_lossy()
                    .into_owned(),
            );
        }

        if !prepared.mcp_enabled {
            command.push("--no-mcp".into());
        }

        command.push("--append-system-prompt".into());
        command.push(prepared.system_prompt_file.clone());

        if cfg.trust_project_pi {
            command.push("--approve".into());
        } else {
            command.push("--no-approve".into());
        }

        // Keep Rex `--env` strictly locked to `FACTORY_STAGE_DIR` only (AGENTS.md §1 + Rex allowlist);
        // non-secret profile `stage_env` is delivered via `stage.env.json` and applied by factory-bridge.ts.
        let mut env = BTreeMap::new();
        env.insert("FACTORY_STAGE_DIR".into(), cfg.stage_dir.clone());

        Ok(SpawnSpec {
            session_label: session_label.to_string(),
            window_label: window_label.to_string(),
            block_label: format!("pi-{}", cfg.persona.id),
            cwd: cfg.workspace.active_cwd.clone(),
            command,
            env,
            keep_open: true,
        })
    }

    async fn send_command(
        &self,
        transport: &dyn NodeTransport,
        _mux: &dyn MultiplexerAdapter,
        _handle: &MuxHandle,
        stage_dir: &Path,
        envelope: &HarnessCommandEnvelope,
    ) -> HarnessResult<()> {
        if !envelope.has_valid_seq() {
            return Err(HarnessError::InvalidCommandSeq { seq: envelope.seq });
        }
        let line = serde_json::to_string(envelope)?;
        transport
            .append_line(&stage_dir.join("inbox.jsonl"), &line)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use factory_domain::*;
    use factory_transport::LocalTransport;

    fn sample_config(dir: &Path, mcp_allowlist: McpAllowlist, trust: bool) -> StageLaunchConfig {
        let ws = RequirementWorkspace::new(
            dir.join("work/p1/req-1").to_string_lossy(),
            vec![RepoWorktree {
                repo_id: "r1".into(),
                slug: "factory".into(),
                path: dir
                    .join("work/p1/req-1/repos/factory")
                    .to_string_lossy()
                    .into(),
                branch: "factory/req-1".into(),
                base_ref: "main".into(),
            }],
        )
        .unwrap();

        StageLaunchConfig {
            stage_run_id: "stage-run-1".into(),
            workspace: ws,
            bundle_dir: dir.join("bundle").to_string_lossy().into(),
            stage_dir: dir.join("stage").to_string_lossy().into(),
            session_id: "sess-01".into(),
            persona: ResolvedPersona {
                id: "staff-architect".into(),
                name: "Staff Architect".into(),
                role: "Plan".into(),
                system_instructions: "Plan cleanly.".into(),
                models: vec![
                    ModelSpec {
                        provider: "anthropic".into(),
                        id: "claude-opus-4-6".into(),
                        thinking: ThinkingLevel::High,
                    },
                    ModelSpec {
                        provider: "openai".into(),
                        id: "gpt-6.3-astra".into(),
                        thinking: ThinkingLevel::High,
                    },
                ],
                max_transient_errors_before_failover: 2,
                stage_budget_cap_usd: Some(3.0),
                skills: vec!["grill-me".into()],
                extensions: vec!["factory-bridge.ts".into(), "extra-check.ts".into()],
                mcp_allowlist,
            },
            initial_prompt: "Draft the plan.".into(),
            budget_cap_usd: None,
            trust_project_pi: trust,
            harness_profile: None,
            harness_type_config: None,
            memory_skills: vec![],
            allowed_transitions: vec![],
        }
    }

    #[tokio::test]
    async fn pi_adapter_symlinks_auth_enforces_no_mcp_and_no_approve_by_default() {
        let tmp =
            std::env::temp_dir().join(format!("aifragments-harness-pi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let host_agent = tmp.join("host-pi-agent");
        std::fs::create_dir_all(&host_agent).unwrap();
        std::fs::write(
            host_agent.join("auth.json"),
            r#"{"openai":{"type":"oauth"}}"#,
        )
        .unwrap();

        let transport = LocalTransport::local();
        let mut rates = BTreeMap::new();
        rates.insert(
            "anthropic/claude-opus-4-6".into(),
            FallbackRateSpec {
                input_per_million: 15.0,
                output_per_million: 75.0,
                cache_read_per_million: Some(1.5),
            },
        );
        let adapter = PiHarnessAdapter::new()
            .with_host_agent_dir(Some(host_agent.clone()))
            .with_fallback_rates(rates);
        let cfg = sample_config(&tmp, McpAllowlist::default(), false);

        let prepared = adapter
            .prepare_env(&transport, &cfg, "## Layer 0\nStay vendor-neutral.")
            .await
            .expect("prepare env");

        // Verify fallback_rates serialized into stage.env.json and immutable bundle_dir untouched
        let stage_env_raw =
            std::fs::read_to_string(Path::new(&cfg.stage_dir).join("stage.env.json")).unwrap();
        assert!(stage_env_raw.contains("fallback_rates"));
        assert!(stage_env_raw.contains("15.0"));
        assert!(!Path::new(&cfg.bundle_dir).exists());

        // Verify auth.json is a real symlink, not a copy
        let linked_auth = Path::new(&prepared.agent_dir).join("auth.json");
        let meta = std::fs::symlink_metadata(&linked_auth).unwrap();
        assert!(meta.file_type().is_symlink());
        assert_eq!(
            std::fs::read_link(&linked_auth).unwrap(),
            host_agent.join("auth.json")
        );

        // Verify mcp.json was NOT created and --no-mcp + --no-approve are set
        assert!(!prepared.mcp_enabled);
        assert!(!Path::new(&prepared.agent_dir).join("mcp.json").exists());

        let spec = adapter
            .build_spawn_spec(&cfg, &prepared, "proj-req-1", "02-plan")
            .expect("build spawn spec");
        assert!(spec.command.contains(&"--no-mcp".to_string()));
        assert!(spec.command.contains(&"--no-approve".to_string()));
        assert!(spec.command.contains(&"--no-extensions".to_string()));
        assert!(spec.command.contains(&"--no-skills".to_string()));
        assert_eq!(
            spec.env.get("FACTORY_STAGE_DIR").map(String::as_str),
            Some(cfg.stage_dir.as_str())
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn pi_adapter_writes_opt_in_mcp_json_and_blocks_traversal_skill_paths() {
        let tmp =
            std::env::temp_dir().join(format!("aifragments-harness-pi-mcp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let allowlist = McpAllowlist {
            servers: vec![McpServerSpec {
                name: "docs".into(),
                command: Some("docs-mcp".into()),
                args: vec!["--stdio".into()],
                url: None,
                env_passthrough: vec!["DOCS_TOKEN".into()],
            }],
        };
        let transport = LocalTransport::local();
        let adapter = PiHarnessAdapter::new().with_host_agent_dir(None);
        let mut cfg = sample_config(&tmp, allowlist, true);

        let prepared = adapter.prepare_env(&transport, &cfg, "").await.unwrap();
        assert!(prepared.mcp_enabled);
        let mcp_raw =
            std::fs::read_to_string(Path::new(&prepared.agent_dir).join("mcp.json")).unwrap();
        assert!(mcp_raw.contains("${DOCS_TOKEN}"));

        // Verify send_command appends JSONL to inbox.jsonl and rejects seq=0
        let dummy_handle = MuxHandle {
            node_id: NodeId::local(),
            mux_kind: MuxKind::Rex,
            session_id: "s".into(),
            window_id: "w".into(),
            block_id: "b".into(),
            session_label: "l".into(),
        };
        let dummy_mux = factory_mux::RexAdapter::local();
        let bad_env = HarnessCommandEnvelope {
            seq: 0,
            cmd_id: "c0".into(),
            ts_ms: None,
            command: HarnessCommand::Shutdown,
        };
        assert!(matches!(
            adapter
                .send_command(
                    &transport,
                    &dummy_mux,
                    &dummy_handle,
                    Path::new(&cfg.stage_dir),
                    &bad_env
                )
                .await,
            Err(HarnessError::InvalidCommandSeq { seq: 0 })
        ));
        let good_env = HarnessCommandEnvelope {
            seq: 1,
            cmd_id: "c1".into(),
            ts_ms: Some(1_700_000_000_000),
            command: HarnessCommand::Steer {
                message: "Focus on tests.".into(),
            },
        };
        adapter
            .send_command(
                &transport,
                &dummy_mux,
                &dummy_handle,
                Path::new(&cfg.stage_dir),
                &good_env,
            )
            .await
            .unwrap();
        let inbox = std::fs::read_to_string(Path::new(&cfg.stage_dir).join("inbox.jsonl")).unwrap();
        assert!(inbox.contains("Focus on tests."));

        let spec = adapter
            .build_spawn_spec(&cfg, &prepared, "p", "plan")
            .unwrap();
        assert!(!spec.command.contains(&"--no-mcp".to_string()));
        assert!(spec.command.contains(&"--approve".to_string()));

        // Path traversal in skill name rejected
        cfg.persona.skills.push("../evil".into());
        assert!(matches!(
            adapter.build_spawn_spec(&cfg, &prepared, "p", "plan"),
            Err(HarnessError::InvalidResourcePath(_))
        ));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn decode_lf_harness_events_skips_partial_and_records_malformed_lines() {
        let good = serde_json::to_string(&HarnessEvent::AgentStarted { ts_ms: 42 }).unwrap();
        let raw = format!("{good}\nnot-json\n{{\"kind\":\"partial\"");
        let batch = crate::decode_lf_harness_events(raw.as_bytes());
        assert_eq!(batch.events.len(), 1);
        assert_eq!(batch.malformed_lines, vec!["not-json"]);
        assert_eq!(batch.consumed_bytes, good.len() + 1 + "not-json".len() + 1);
    }

    #[tokio::test]
    async fn pi_adapter_factory_managed_gateway_profile_excludes_host_auth_and_wires_extensions_env()
     {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp =
            std::env::temp_dir().join(format!("factory-pi-managed-{}-{nanos}", std::process::id()));
        let host_agent = tmp.join("host-agent");
        let managed_root = tmp.join("harnesses/pi-managed");
        let managed_agent = managed_root.join("agent");
        std::fs::create_dir_all(host_agent.join("plugin-oauth")).unwrap();
        std::fs::create_dir_all(&managed_agent).unwrap();
        std::fs::write(
            host_agent.join("auth.json"),
            r#"{"openai":{"key":"sk-host"}}"#,
        )
        .unwrap();
        std::fs::write(host_agent.join("plugin-oauth/state.json"), "{}").unwrap();
        std::fs::write(managed_agent.join("models.json"), r#"{"providers":{}}"#).unwrap();

        let transport = factory_transport::LocalTransport::local();
        let adapter = PiHarnessAdapter::new().with_host_agent_dir(Some(host_agent));
        let mut cfg = sample_config(&tmp, McpAllowlist::default(), false);
        cfg.harness_profile = Some(factory_domain::HarnessProfile {
            id: "pi-managed".into(),
            name: "Managed Gateway".into(),
            description: "Gateway only".into(),
            kind: HarnessKind::Pi,
            binary: "pi".into(),
            builtin: false,
            agent_dir_mode: HarnessAgentDirMode::FactoryManaged,
            managed_agent_dir: Some(managed_agent.to_string_lossy().into_owned()),
            host_symlinks: vec!["plugin-oauth".into()],
            extra_extensions: vec!["/opt/ext/web-search/index.ts".into()],
            extra_skills: vec![],
            declined_skills: vec![],
            declined_extensions: vec![],
            declined_mcp_servers: vec![],
            declined_personas: vec![],
            stage_env: BTreeMap::from([
                ("FEATURE_FLAG".into(), "1".into()),
                (
                    "LEDGER_DIR".into(),
                    managed_root.join("ledger").to_string_lossy().into_owned(),
                ),
            ]),
            env_passthrough: vec![],
            mcp_allowlist: McpAllowlist::default(),
            enabled_models: vec!["gw-a/model-1".into()],
            default_models: vec![],
            persona_models: Default::default(),
            writable_dirs: vec!["ledger".into()],
            catalog_refresh: None,
        });

        let prepared = adapter.prepare_env(&transport, &cfg, "").await.unwrap();
        let stage_agent = Path::new(&prepared.agent_dir);
        // Gateway-only isolation: host auth.json MUST NOT be symlinked!
        assert!(!stage_agent.join("auth.json").exists());
        // Managed models.json & opt-in host_symlinks MUST be linked!
        assert!(stage_agent.join("models.json").exists());
        assert!(stage_agent.join("plugin-oauth/state.json").exists());
        // Writable dir created and sanitized settings.json written!
        assert!(managed_root.join("ledger").is_dir());
        let settings = std::fs::read_to_string(stage_agent.join("settings.json")).unwrap();
        assert!(settings.contains("gw-a/model-1"));

        let spec = adapter
            .build_spawn_spec(&cfg, &prepared, "sess", "win")
            .unwrap();
        assert!(
            spec.command
                .contains(&"/opt/ext/web-search/index.ts".to_string())
        );

        // HarnessType defaults inheritance + explicit profile decline check!
        let mut type_cfg_test = cfg.clone();
        type_cfg_test.harness_type_config = Some(factory_domain::HarnessTypeConfig {
            kind: HarnessKind::Pi,
            skills: vec![
                "/opt/type-skill-a".into(),
                "/opt/type-skill-declined".into(),
            ],
            extensions: vec![
                "/opt/type-ext-keep.ts".into(),
                "/opt/type-ext-skip.ts".into(),
            ],
            mcp_allowlist: McpAllowlist::default(),
        });
        type_cfg_test
            .harness_profile
            .as_mut()
            .unwrap()
            .declined_extensions = vec!["/opt/type-ext-skip.ts".into()];
        type_cfg_test
            .harness_profile
            .as_mut()
            .unwrap()
            .declined_skills = vec!["/opt/type-skill-declined".into()];
        let type_spec = adapter
            .build_spawn_spec(&type_cfg_test, &prepared, "sess", "win")
            .unwrap();
        assert!(
            type_spec
                .command
                .contains(&"/opt/type-ext-keep.ts".to_string())
        );
        assert!(
            !type_spec
                .command
                .contains(&"/opt/type-ext-skip.ts".to_string())
        );
        assert!(type_spec.command.contains(&"/opt/type-skill-a".to_string()));
        assert!(
            !type_spec
                .command
                .contains(&"/opt/type-skill-declined".to_string())
        );
        // P0 #2 regression: Rex `--env` MUST remain strictly `FACTORY_STAGE_DIR` only, while
        // `stage.env.json` delivers non-secret `stage_env` to `factory-bridge.ts`!
        assert!(factory_mux::rex::validate_non_secret_env(&spec.env).is_ok());
        assert_eq!(spec.env.len(), 1);
        let stage_env_json: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(Path::new(&cfg.stage_dir).join("stage.env.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(stage_env_json["stage_env"]["FEATURE_FLAG"], "1");

        // P0 #3 regression A: Re-preparing the same stage across profiles MUST remove ALL stale
        // entries — both host `auth.json` AND previously opted-in arbitrary symlinks (`plugin-oauth`)!
        let mut plain_cfg = cfg.clone();
        plain_cfg.harness_profile = None;
        let _ = adapter
            .prepare_env(&transport, &plain_cfg, "")
            .await
            .unwrap();
        assert!(stage_agent.join("auth.json").exists());
        assert!(
            !stage_agent.join("plugin-oauth").exists(),
            "stale opted-in plugin-oauth symlink MUST be removed when switching to a profile without it"
        );
        let _ = adapter.prepare_env(&transport, &cfg, "").await.unwrap();
        assert!(
            !stage_agent.join("auth.json").exists(),
            "stale host auth.json MUST be removed when switching to FactoryManaged"
        );
        assert!(stage_agent.join("plugin-oauth/state.json").exists());
        let mut no_links_cfg = cfg.clone();
        no_links_cfg
            .harness_profile
            .as_mut()
            .unwrap()
            .host_symlinks
            .clear();
        let _ = adapter
            .prepare_env(&transport, &no_links_cfg, "")
            .await
            .unwrap();
        assert!(
            !stage_agent.join("plugin-oauth").exists(),
            "switching to a managed profile with no host_symlinks MUST remove prior plugin-oauth link"
        );

        // P0 #3 regression B: Managed dir aliasing host_agent_dir MUST be rejected!
        let mut alias_cfg = cfg.clone();
        alias_cfg
            .harness_profile
            .as_mut()
            .unwrap()
            .managed_agent_dir = Some(tmp.join("host-agent").to_string_lossy().into_owned());
        assert!(
            adapter
                .prepare_env(&transport, &alias_cfg, "")
                .await
                .is_err(),
            "managed_agent_dir aliasing host agent dir MUST be rejected"
        );

        // P0 regression C: A pre-existing symlinked `pi-agent` directory MUST be rejected
        // BEFORE enumerating/deleting children so the symlink target's files stay untouched!
        #[cfg(unix)]
        {
            let outside_dir = tmp.join("outside-target");
            std::fs::create_dir_all(&outside_dir).unwrap();
            let sentinel = outside_dir.join("sentinel.txt");
            std::fs::write(&sentinel, "do-not-delete").unwrap();

            let mut sym_cfg = cfg.clone();
            let sym_stage = tmp.join("stage-symlinked");
            std::fs::create_dir_all(&sym_stage).unwrap();
            std::os::unix::fs::symlink(&outside_dir, sym_stage.join("pi-agent")).unwrap();
            sym_cfg.stage_dir = sym_stage.to_string_lossy().into_owned();

            assert!(
                adapter.prepare_env(&transport, &sym_cfg, "").await.is_err(),
                "pre-existing symlinked pi-agent dir MUST be rejected"
            );
            assert_eq!(
                std::fs::read_to_string(&sentinel).unwrap(),
                "do-not-delete",
                "sentinel file inside symlink target MUST remain untouched"
            );
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
