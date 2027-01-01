use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::gates::GateType;
use crate::ids::{MAX_SAFE_JS_INT, MuxKind, NodeId};
use crate::memory::MemoryLayer;
use crate::persona::{
    McpAllowlist, ModelSpec, ResolvedPersona, ThinkingLevel, validate_and_normalize_mcp_allowlist,
    validate_and_normalize_model_chain, validate_safe_domain_id,
};
use crate::workflow::StageVerdict;
use crate::workspace::RequirementWorkspace;

/// Canonical built-in default harness profile ID.
pub const DEFAULT_HARNESS_ID: &str = "pi-plain";

/// Supported coding-agent harness adapter families.
/// `Pi` is live Tier-1 today; `Codex`, `ClaudeCode`, and `CustomPty` model multi-harness M3 slots.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum HarnessKind {
    #[default]
    Pi,
    Codex,
    ClaudeCode,
    CustomPty,
}

impl HarnessKind {
    pub const ALL: [Self; 4] = [Self::Pi, Self::Codex, Self::ClaudeCode, Self::CustomPty];

    pub fn slug(self) -> &'static str {
        match self {
            Self::Pi => "pi",
            Self::Codex => "codex",
            Self::ClaudeCode => "claude_code",
            Self::CustomPty => "custom_pty",
        }
    }

    pub fn parse_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pi" => Some(Self::Pi),
            "codex" => Some(Self::Codex),
            "claude_code" | "claude-code" => Some(Self::ClaudeCode),
            "custom_pty" | "custom-pty" => Some(Self::CustomPty),
            _ => None,
        }
    }
}

/// Shared capability defaults for a Harness Type (`pi`, `codex`, `claude_code`, `custom_pty`).
///
/// Every `HarnessProfile` of this `kind` automatically inherits these `skills`, `extensions`, and
/// `mcp_allowlist` servers unless it explicitly declines specific items in its `declined_*` lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HarnessTypeConfig {
    pub kind: HarnessKind,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub mcp_allowlist: McpAllowlist,
}

impl HarnessTypeConfig {
    pub fn empty(kind: HarnessKind) -> Self {
        Self {
            kind,
            skills: Vec::new(),
            extensions: Vec::new(),
            mcp_allowlist: McpAllowlist::default(),
        }
    }
}

pub fn default_harness_type_configs() -> Vec<HarnessTypeConfig> {
    HarnessKind::ALL
        .into_iter()
        .map(HarnessTypeConfig::empty)
        .collect()
}

pub fn validate_and_normalize_harness_type_config(
    mut cfg: HarnessTypeConfig,
) -> Result<HarnessTypeConfig, String> {
    for (field, list) in [
        ("harness_type.skills", &mut cfg.skills),
        ("harness_type.extensions", &mut cfg.extensions),
    ] {
        let mut deduped = Vec::with_capacity(list.len());
        for raw in list.iter() {
            let s = raw.trim();
            if s.is_empty()
                || s.len() > 400
                || s.chars().any(|c| c.is_control())
                || s.split(['/', '\\']).any(|seg| seg == "..")
            {
                return Err(format!(
                    "{field} entry `{s}` must be a valid non-empty path without `..`"
                ));
            }
            if !deduped.iter().any(|e| e == s) {
                deduped.push(s.to_string());
            }
        }
        *list = deduped;
    }
    validate_and_normalize_mcp_allowlist(&mut cfg.mcp_allowlist, "harness_type.mcp_allowlist")?;
    Ok(cfg)
}

/// How a `Pi` harness profile constructs its isolated stage `pi-agent/` directory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum HarnessAgentDirMode {
    /// Symlink `auth.json` and `models.json` from the host agent dir (`$PI_CODING_AGENT_DIR` or `~/.pi/agent`).
    #[default]
    HostSymlink,
    /// Use a Factory-managed agent directory (`<config_dir>/harnesses/<id>/agent/`) with its own
    /// `models.json`, optional curated `enabled_models`, and only explicit opt-in `host_symlinks`.
    FactoryManaged,
}

/// Generic command specification for refreshing a harness profile's managed model catalog.
/// Executed with `PI_CODING_AGENT_DIR` pointed at the profile's managed agent directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HarnessCatalogRefreshSpec {
    /// Executable and fixed leading arguments (e.g. `["node", "/path/to/refresh-models.mjs"]`).
    pub command: Vec<String>,
    /// Default trailing arguments appended when none are supplied interactively (e.g. `["--json"]`).
    #[serde(default)]
    pub default_args: Vec<String>,
    /// Optional named presets offered in the interactive refresh dialog (purely user-defined strings).
    #[serde(default)]
    pub presets: Vec<String>,
    /// Bounded execution timeout in seconds (5..=300; defaults to 45).
    #[serde(default = "default_refresh_timeout_secs")]
    pub timeout_secs: u32,
}

fn default_refresh_timeout_secs() -> u32 {
    45
}

/// Vendor-neutral declarative Harness Profile managed in Factory config (`<config_dir>/harnesses/<id>.yaml`)
/// and SQLite. Lets operators define multiple target harnesses (e.g. `pi-plain`, `pi-custom`, `codex`)
/// and advertise which ones each Node provides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HarnessProfile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub kind: HarnessKind,
    /// Executable name or absolute path (e.g. `pi`, `codex`, `claude`).
    pub binary: String,
    /// True for the built-in `pi-plain` profile (cannot be deleted).
    #[serde(default)]
    pub builtin: bool,
    #[serde(default)]
    pub agent_dir_mode: HarnessAgentDirMode,
    /// Optional explicit path for a `FactoryManaged` agent directory; defaults to
    /// `<config_dir>/harnesses/<id>/agent` when `None`.
    #[serde(default)]
    pub managed_agent_dir: Option<String>,
    /// Relative filenames/subdirectories under host `~/.pi/agent` to symlink into each stage
    /// `pi-agent/` (e.g. `["auth.json", "models.json"]` for `HostSymlink`, or `["plugin-oauth"]` for
    /// gateway-only plugin OAuth state without copying secrets).
    #[serde(default)]
    pub host_symlinks: Vec<String>,
    /// Extra extension entrypoints (`-e <path>`) loaded alongside `factory-bridge.ts`.
    #[serde(default)]
    pub extra_extensions: Vec<String>,
    /// Extra skill directories/files (`--skill <path>`) loaded in addition to persona skills.
    #[serde(default)]
    pub extra_skills: Vec<String>,
    /// Inherited `HarnessTypeConfig.skills` entries explicitly declined by this profile.
    #[serde(default)]
    pub declined_skills: Vec<String>,
    /// Inherited `HarnessTypeConfig.extensions` entries explicitly declined by this profile.
    #[serde(default)]
    pub declined_extensions: Vec<String>,
    /// Inherited `HarnessTypeConfig.mcp_allowlist` server names explicitly declined by this profile.
    #[serde(default)]
    pub declined_mcp_servers: Vec<String>,
    /// Persona IDs explicitly declined by this harness profile (empty = supports every persona).
    #[serde(default)]
    pub declined_personas: Vec<String>,
    /// Strictly non-secret environment variables injected into launched stage processes
    /// (e.g. non-secret feature/endpoint tuning). Secret-looking keys/values are rejected.
    #[serde(default)]
    pub stage_env: BTreeMap<String, String>,
    /// Names of host environment variables forwarded to the worker (never raw secret values).
    #[serde(default)]
    pub env_passthrough: Vec<String>,
    /// Profile-level opt-in MCP servers merged ahead of Project and Persona layers.
    #[serde(default)]
    pub mcp_allowlist: McpAllowlist,
    /// Optional curated model allowlist (`provider/id`) written into stage `settings.json#enabledModels`.
    #[serde(default)]
    pub enabled_models: Vec<String>,
    /// Default ordered model fallback chain for any Persona without an explicit entry in `persona_models`.
    #[serde(default)]
    pub default_models: Vec<ModelSpec>,
    /// Canonical per-Persona ordered model chains owned by this Harness Profile (`persona_id -> ModelSpec[]`).
    #[serde(default)]
    pub persona_models: BTreeMap<String, Vec<ModelSpec>>,
    /// Relative subdirectories created under `<config_dir>/harnesses/<id>/` before launch
    /// (e.g. `["research-web/web-usage"]` for writable extension ledgers).
    #[serde(default)]
    pub writable_dirs: Vec<String>,
    /// Optional generic command for interactive model-catalog refresh.
    #[serde(default)]
    pub catalog_refresh: Option<HarnessCatalogRefreshSpec>,
}

/// Effective resolved capabilities for a stage launch (HarnessType defaults minus Profile declines
/// plus Profile additions and Persona additions).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EffectiveHarnessCapabilities {
    pub extra_extensions: Vec<String>,
    pub extra_skills: Vec<String>,
    pub mcp_allowlist: McpAllowlist,
}

/// Pure capability resolver combining `HarnessTypeConfig`, `HarnessProfile` (declines + additions),
/// and `ResolvedPersona` MCP additions.
pub fn resolve_effective_harness_capabilities(
    type_cfg: Option<&HarnessTypeConfig>,
    profile: &HarnessProfile,
    persona: &ResolvedPersona,
) -> EffectiveHarnessCapabilities {
    let mut extra_extensions = Vec::new();
    let mut extra_skills = Vec::new();
    let mut type_mcp_filtered = McpAllowlist::default();

    if let Some(tc) = type_cfg {
        for ext in &tc.extensions {
            if !profile.declined_extensions.iter().any(|d| d == ext)
                && !extra_extensions.iter().any(|e| e == ext)
            {
                extra_extensions.push(ext.clone());
            }
        }
        for skill in &tc.skills {
            if !profile.declined_skills.iter().any(|d| d == skill)
                && !extra_skills.iter().any(|s| s == skill)
            {
                extra_skills.push(skill.clone());
            }
        }
        for srv in &tc.mcp_allowlist.servers {
            if !profile.declined_mcp_servers.iter().any(|d| d == &srv.name) {
                type_mcp_filtered.servers.push(srv.clone());
            }
        }
    }

    for ext in &profile.extra_extensions {
        if !extra_extensions.iter().any(|e| e == ext) {
            extra_extensions.push(ext.clone());
        }
    }
    for skill in &profile.extra_skills {
        if !extra_skills.iter().any(|s| s == skill) {
            extra_skills.push(skill.clone());
        }
    }

    let mcp_allowlist = crate::persona::resolve_mcp_allowlist(
        &type_mcp_filtered,
        &profile.mcp_allowlist,
        &persona.mcp_allowlist,
    );

    EffectiveHarnessCapabilities {
        extra_extensions,
        extra_skills,
        mcp_allowlist,
    }
}

impl HarnessProfile {
    /// Resolve the effective ordered model chain for `persona` when executing on this Harness:
    /// 1. Explicit `self.persona_models[persona.id]` (when non-empty)
    /// 2. Harness `self.default_models` (when non-empty)
    /// 3. Backward-compatible fallback to `persona.models`
    pub fn effective_models_for_persona<'a>(
        &'a self,
        persona: &'a ResolvedPersona,
    ) -> &'a [ModelSpec] {
        if let Some(chain) = self.persona_models.get(&persona.id)
            && !chain.is_empty()
        {
            return chain.as_slice();
        }
        if !self.default_models.is_empty() {
            return self.default_models.as_slice();
        }
        persona.models.as_slice()
    }

    /// Returns `true` when this harness profile supports `persona_id` (opt-out via `declined_personas`).
    pub fn supports_persona(&self, persona_id: &str) -> bool {
        !self.declined_personas.iter().any(|p| p == persona_id)
    }
}

/// Built-in `pi-plain` profile matching Factory's default isolated Pi setup 1:1.
pub fn builtin_pi_plain_profile() -> HarnessProfile {
    let sonnet = |thinking: ThinkingLevel| ModelSpec {
        provider: "anthropic".to_string(),
        id: "claude-sonnet-4-6".to_string(),
        thinking,
    };
    let astra = |thinking: ThinkingLevel| ModelSpec {
        provider: "openai".to_string(),
        id: "gpt-6.3-astra".to_string(),
        thinking,
    };
    let persona_models = BTreeMap::from([
        (
            "staff-explorer".to_string(),
            vec![sonnet(ThinkingLevel::Medium), astra(ThinkingLevel::Medium)],
        ),
        (
            "spec-analyst".to_string(),
            vec![sonnet(ThinkingLevel::Medium), astra(ThinkingLevel::Medium)],
        ),
        (
            "staff-architect".to_string(),
            vec![sonnet(ThinkingLevel::High), astra(ThinkingLevel::High)],
        ),
        (
            "careful-implementer".to_string(),
            vec![sonnet(ThinkingLevel::Medium), astra(ThinkingLevel::Medium)],
        ),
        (
            "adversarial-reviewer".to_string(),
            vec![astra(ThinkingLevel::High), astra(ThinkingLevel::Medium)],
        ),
        (
            "test-verifier".to_string(),
            vec![sonnet(ThinkingLevel::Medium), astra(ThinkingLevel::Medium)],
        ),
        (
            "merge-verifier".to_string(),
            vec![astra(ThinkingLevel::High), astra(ThinkingLevel::Medium)],
        ),
        (
            "release-operator".to_string(),
            vec![sonnet(ThinkingLevel::Low), astra(ThinkingLevel::Low)],
        ),
        (
            "docs-curator".to_string(),
            vec![sonnet(ThinkingLevel::Low), astra(ThinkingLevel::Low)],
        ),
        (
            "factory-controller".to_string(),
            vec![sonnet(ThinkingLevel::High), astra(ThinkingLevel::High)],
        ),
    ]);
    HarnessProfile {
        id: DEFAULT_HARNESS_ID.to_string(),
        name: "Pi (Plain Isolated)".to_string(),
        description: "Default isolated Pi harness symlinking host auth.json & models.json with only factory-bridge.ts and no inherited personal extensions, skills, or MCP.".to_string(),
        kind: HarnessKind::Pi,
        binary: "pi".to_string(),
        builtin: true,
        agent_dir_mode: HarnessAgentDirMode::HostSymlink,
        managed_agent_dir: None,
        host_symlinks: vec!["auth.json".to_string(), "models.json".to_string()],
        extra_extensions: Vec::new(),
        extra_skills: Vec::new(),
        declined_skills: Vec::new(),
        declined_extensions: Vec::new(),
        declined_mcp_servers: Vec::new(),
        declined_personas: Vec::new(),
        stage_env: BTreeMap::new(),
        env_passthrough: Vec::new(),
        mcp_allowlist: McpAllowlist::default(),
        enabled_models: Vec::new(),
        default_models: vec![sonnet(ThinkingLevel::Medium), astra(ThinkingLevel::Medium)],
        persona_models,
        writable_dirs: Vec::new(),
        catalog_refresh: None,
    }
}

/// Origin of a discovered model entry in a harness profile's catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum HarnessModelSource {
    /// Defined explicitly in `models.json` (custom provider / API gateway / Ollama).
    Custom,
    /// Built-in provider catalog cached in `models-store.json` (direct vendor API).
    Builtin,
}

/// Normalized model metadata discovered from a harness profile's local catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HarnessModelInfo {
    pub provider: String,
    pub id: String,
    pub qualified_id: String,
    pub name: String,
    pub source: HarnessModelSource,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub context_window: Option<u64>,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub max_tokens: Option<u64>,
    #[serde(default)]
    pub cost_input_per_m: Option<f64>,
    #[serde(default)]
    pub cost_output_per_m: Option<f64>,
    #[serde(default)]
    pub base_url_host: Option<String>,
    /// True when listed in `profile.enabled_models` (or when no curated filter is set).
    #[serde(default)]
    pub curated: bool,
}

/// Live discovered model catalog for one `HarnessProfile`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HarnessCatalogSnapshot {
    pub harness_id: String,
    pub agent_dir: String,
    pub models_json_exists: bool,
    pub models_store_exists: bool,
    #[ts(type = "number | null")]
    pub last_modified_ms: Option<i64>,
    pub models: Vec<HarnessModelInfo>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

fn is_safe_relative_subpath(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 240
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.chars().any(|c| c.is_control() || c == '\0')
    {
        return false;
    }
    trimmed
        .split(['/', '\\'])
        .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

fn looks_like_secret_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    [
        "TOKEN",
        "SECRET",
        "API_KEY",
        "APIKEY",
        "PASSWORD",
        "PASSWD",
        "COOKIE",
        "PRIVATE_KEY",
        "CREDENTIAL",
        "BEARER",
        "AUTHORIZATION",
    ]
    .iter()
    .any(|needle| upper.contains(needle))
}

/// Pure heuristic rejecting obvious secret/token literals in non-secret config fields & CLI args.
pub fn looks_like_secret_value(val: &str) -> bool {
    let trimmed = val.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("bearer ")
        || lower.starts_with("-----begin ")
        || trimmed.starts_with("sk-")
        || trimmed.starts_with("ghp_")
        || trimmed.starts_with("github_pat_")
        || trimmed.starts_with("xoxb-")
        || trimmed.starts_with("xoxp-")
        || lower.contains("api_key=")
        || lower.contains("apikey=")
        || lower.contains("token=")
        || lower.contains("password=")
        || lower.contains("secret=")
}

fn looks_like_secret_arg(token: &str) -> bool {
    let lower = token.trim().to_ascii_lowercase();
    looks_like_secret_value(token)
        || lower.starts_with("--api-key")
        || lower.starts_with("--token")
        || lower.starts_with("--secret")
        || lower.starts_with("--password")
}

/// Pure validator & normalizer for `HarnessProfile` shared across HTTP CRUD, YAML loaders, and CLI.
pub fn validate_and_normalize_harness_profile(
    mut profile: HarnessProfile,
) -> Result<HarnessProfile, String> {
    profile.id = profile.id.trim().to_string();
    validate_safe_domain_id(&profile.id, "harness.id")?;

    profile.name = profile.name.trim().to_string();
    if profile.name.is_empty() || profile.name.len() > 120 {
        return Err("harness.name must be 1..=120 non-empty characters".into());
    }

    profile.description = profile.description.trim().to_string();
    if profile.description.len() > 1_000 {
        return Err("harness.description exceeds 1000 characters".into());
    }

    profile.binary = profile.binary.trim().to_string();
    if profile.binary.is_empty()
        || profile.binary.len() > 240
        || profile
            .binary
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("harness.binary must be a non-empty command or path without whitespace".into());
    }

    profile.managed_agent_dir = profile
        .managed_agent_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(ref dir) = profile.managed_agent_dir {
        if dir.len() > 400
            || dir.chars().any(|c| c.is_control())
            || dir.split(['/', '\\']).any(|seg| seg == "..")
        {
            return Err("harness.managed_agent_dir contains invalid or traversal segments".into());
        }
        if !dir.starts_with('/') && !dir.starts_with("~/") {
            return Err(
                "harness.managed_agent_dir must be an absolute path (or start with `~/`)".into(),
            );
        }
    }

    let mut norm_symlinks = Vec::with_capacity(profile.host_symlinks.len());
    for raw in &profile.host_symlinks {
        let s = raw.trim();
        if !is_safe_relative_subpath(s) {
            return Err(format!(
                "harness.host_symlinks entry `{s}` must be a safe relative subpath without `..`"
            ));
        }
        if !norm_symlinks.iter().any(|e| e == s) {
            norm_symlinks.push(s.to_string());
        }
    }
    profile.host_symlinks = norm_symlinks;

    let mut norm_writable = Vec::with_capacity(profile.writable_dirs.len());
    for raw in &profile.writable_dirs {
        let s = raw.trim();
        if !is_safe_relative_subpath(s) {
            return Err(format!(
                "harness.writable_dirs entry `{s}` must be a safe relative subpath without `..`"
            ));
        }
        if !norm_writable.iter().any(|e| e == s) {
            norm_writable.push(s.to_string());
        }
    }
    profile.writable_dirs = norm_writable;

    for (field, list) in [
        ("harness.extra_extensions", &mut profile.extra_extensions),
        ("harness.extra_skills", &mut profile.extra_skills),
        (
            "harness.declined_extensions",
            &mut profile.declined_extensions,
        ),
        ("harness.declined_skills", &mut profile.declined_skills),
        (
            "harness.declined_mcp_servers",
            &mut profile.declined_mcp_servers,
        ),
    ] {
        let mut deduped = Vec::with_capacity(list.len());
        for raw in list.iter() {
            let s = raw.trim();
            if s.is_empty()
                || s.len() > 400
                || s.chars().any(|c| c.is_control())
                || s.split(['/', '\\']).any(|seg| seg == "..")
            {
                return Err(format!(
                    "{field} entry `{s}` must be a valid non-empty path without `..`"
                ));
            }
            if !deduped.iter().any(|e| e == s) {
                deduped.push(s.to_string());
            }
        }
        *list = deduped;
    }

    let mut norm_declined_personas = Vec::with_capacity(profile.declined_personas.len());
    for raw in &profile.declined_personas {
        let pid = raw.trim();
        if pid.is_empty() {
            continue;
        }
        validate_safe_domain_id(pid, "harness.declined_personas[]")?;
        if !norm_declined_personas.iter().any(|e| e == pid) {
            norm_declined_personas.push(pid.to_string());
        }
    }
    profile.declined_personas = norm_declined_personas;

    if !profile.default_models.is_empty() {
        validate_and_normalize_model_chain(&mut profile.default_models, "harness.default_models")?;
    }
    let mut normalized_pm = BTreeMap::new();
    for (raw_pid, mut chain) in profile.persona_models {
        let pid = raw_pid.trim().to_string();
        validate_safe_domain_id(&pid, "harness.persona_models key")?;
        if chain.is_empty() {
            return Err(format!(
                "harness.persona_models[{pid}] must include at least one model"
            ));
        }
        validate_and_normalize_model_chain(&mut chain, &format!("harness.persona_models[{pid}]"))?;
        normalized_pm.insert(pid, chain);
    }
    profile.persona_models = normalized_pm;

    let mut norm_env = BTreeMap::new();
    for (raw_k, raw_v) in profile.stage_env {
        let k = raw_k.trim().to_string();
        let v = raw_v.trim().to_string();
        if k.is_empty()
            || k.len() > 120
            || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(format!(
                "harness.stage_env key `{k}` must be an ASCII alphanumeric/_ identifier"
            ));
        }
        if k.eq_ignore_ascii_case("FACTORY_STAGE_DIR") {
            return Err("harness.stage_env cannot override reserved `FACTORY_STAGE_DIR`".into());
        }
        if looks_like_secret_env_key(&k) || looks_like_secret_value(&v) {
            return Err(format!(
                "harness.stage_env `{k}` appears to contain a secret; secrets must never be stored in harness profiles"
            ));
        }
        if v.len() > 512 || v.chars().any(|c| c.is_control()) {
            return Err(format!(
                "harness.stage_env `{k}` value is too long or contains control characters"
            ));
        }
        norm_env.insert(k, v);
    }
    profile.stage_env = norm_env;

    if !profile.env_passthrough.is_empty() {
        return Err(
            "harness.env_passthrough is not yet supported (local nodes already inherit host environment; leave empty)"
                .into(),
        );
    }

    validate_and_normalize_mcp_allowlist(&mut profile.mcp_allowlist, "harness.mcp_allowlist")?;

    let mut norm_enabled = Vec::with_capacity(profile.enabled_models.len());
    for raw in &profile.enabled_models {
        let m = raw.trim();
        if m.is_empty() || m.len() > 200 || m.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(format!(
                "harness.enabled_models entry `{m}` must be a non-empty model id without whitespace"
            ));
        }
        if !norm_enabled.iter().any(|e| e == m) {
            norm_enabled.push(m.to_string());
        }
    }
    profile.enabled_models = norm_enabled;

    if let Some(ref mut refresh) = profile.catalog_refresh {
        refresh.command = refresh
            .command
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if refresh.command.is_empty() {
            return Err(
                "harness.catalog_refresh.command must contain at least an executable".into(),
            );
        }
        for token in refresh
            .command
            .iter()
            .chain(refresh.default_args.iter())
            .chain(refresh.presets.iter())
        {
            if token.len() > 400 || token.chars().any(|c| c.is_control()) {
                return Err("harness.catalog_refresh contains an invalid argument".into());
            }
            if looks_like_secret_arg(token) {
                return Err(
                    "harness.catalog_refresh must not contain secret or credential arguments"
                        .into(),
                );
            }
        }
        if refresh.timeout_secs < 5 || refresh.timeout_secs > 300 {
            return Err("harness.catalog_refresh.timeout_secs must be between 5 and 300".into());
        }
    }

    if profile.id == DEFAULT_HARNESS_ID {
        profile.builtin = true;
    }

    Ok(profile)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ModelSwitchKind {
    AutomaticFailover,
    ManualOverride,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MuxHandle {
    pub node_id: NodeId,
    pub mux_kind: MuxKind,
    pub session_id: String,
    pub window_id: String,
    pub block_id: String,
    pub session_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SpawnSpec {
    pub session_label: String,
    pub window_label: String,
    pub block_label: String,
    pub cwd: String,
    pub command: Vec<String>,
    /// Strictly non-secret environment variables (Rex persists `--env` metadata).
    pub env: BTreeMap<String, String>,
    pub keep_open: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MuxClientInfo {
    pub id: String,
    pub label: Option<String>,
    pub platform: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "outcome", rename_all = "snake_case")]
#[ts(export)]
pub enum FocusOutcome {
    Focused { client_id: String },
    ManualHint { reason: String, cli_command: String },
    AttachCommand { cli_command: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StageLaunchConfig {
    pub stage_run_id: String,
    pub workspace: RequirementWorkspace,
    pub bundle_dir: String,
    pub stage_dir: String,
    pub session_id: String,
    pub persona: ResolvedPersona,
    pub initial_prompt: String,
    pub budget_cap_usd: Option<f64>,
    /// Defaults to `false` (`--no-approve`) for repo trust safety.
    #[serde(default)]
    pub trust_project_pi: bool,
    /// Optional resolved target `HarnessProfile` (defaults to `pi-plain` when `None`).
    #[serde(default)]
    pub harness_profile: Option<HarnessProfile>,
    /// Optional `HarnessTypeConfig` providing shared type-level skills/extensions/MCP defaults.
    #[serde(default)]
    pub harness_type_config: Option<HarnessTypeConfig>,
    /// Optional portable skill playbooks compiled from Factory Memory for this stage launch (Phase C).
    #[serde(default)]
    pub memory_skills: Vec<MemoryInjectedSkill>,
    /// Declared outgoing transition keys for this stage (used by `factory-bridge.ts` to validate
    /// `factory_complete_stage(transition=...)` fail-fast so agents self-correct in-turn — Item #8).
    #[serde(default)]
    pub allowed_transitions: Vec<String>,
}

/// Portable Markdown skill playbook compiled from Git-backed Factory Memory and materialized
/// into an ephemeral per-stage skill directory at launch (Phase C).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryInjectedSkill {
    pub slug: String,
    pub doc_id: String,
    pub layer: MemoryLayer,
    pub content: String,
}

fn default_rule_enabled() -> bool {
    true
}

/// Declarative Persona -> Harness automatic fallback rule evaluated ahead of the `HarnessSelection`
/// human gate when a stage's active harness cannot execute the required Persona (Phase C).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HarnessFallbackRule {
    pub id: String,
    /// Lower priority numbers are evaluated first (tie-broken by `id` ascending).
    #[serde(default = "default_fallback_rule_priority")]
    pub priority: i32,
    /// Target persona ID, or `"*"` to match every persona.
    pub persona_id: String,
    /// Optional blocked source harness ID (`None` matches any blocked harness).
    #[serde(default)]
    pub from_harness_id: Option<String>,
    /// Ordered candidate replacement harness profile IDs (first compatible Pi harness on the pinned Node wins).
    #[serde(default)]
    pub target_harness_ids: Vec<String>,
    #[serde(default = "default_rule_enabled")]
    pub enabled: bool,
}

fn default_fallback_rule_priority() -> i32 {
    100
}

pub fn validate_and_normalize_harness_fallback_rule(
    mut rule: HarnessFallbackRule,
) -> Result<HarnessFallbackRule, String> {
    rule.id = rule.id.trim().to_string();
    validate_safe_domain_id(&rule.id, "harness_fallback_rule.id")?;
    rule.persona_id = rule.persona_id.trim().to_string();
    if rule.persona_id != "*" {
        validate_safe_domain_id(&rule.persona_id, "harness_fallback_rule.persona_id")?;
    }
    rule.from_harness_id = rule
        .from_harness_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(ref from_h) = rule.from_harness_id {
        validate_safe_domain_id(from_h, "harness_fallback_rule.from_harness_id")?;
    }
    let mut norm_targets = Vec::with_capacity(rule.target_harness_ids.len());
    for raw in rule.target_harness_ids {
        let t = raw.trim().to_string();
        if t.is_empty() {
            continue;
        }
        validate_safe_domain_id(&t, "harness_fallback_rule.target_harness_ids[]")?;
        if rule.from_harness_id.as_deref() == Some(t.as_str()) {
            continue;
        }
        if !norm_targets.iter().any(|e| e == &t) {
            norm_targets.push(t);
        }
    }
    if norm_targets.is_empty() {
        return Err(
            "harness_fallback_rule.target_harness_ids must contain at least one target harness"
                .into(),
        );
    }
    rule.target_harness_ids = norm_targets;
    Ok(rule)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum HarnessEvent {
    SessionStarted {
        harness: String,
        session_id: String,
        model: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    AgentStarted {
        #[ts(type = "number")]
        ts_ms: i64,
    },
    TurnEnded {
        turn_index: u32,
        model: String,
        #[ts(type = "number")]
        input_tokens: u64,
        #[ts(type = "number")]
        output_tokens: u64,
        #[ts(type = "number")]
        cache_read_tokens: u64,
        cost_usd: Option<f64>,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    ToolStarted {
        tool_name: String,
        call_id: String,
        summary: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    ToolEnded {
        tool_name: String,
        call_id: String,
        is_error: bool,
        #[ts(type = "number")]
        duration_ms: u64,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    ModelSwitched {
        from_model: String,
        to_model: String,
        switch_kind: ModelSwitchKind,
        reason: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    HumanPromptOpened {
        source: String,
        title: Option<String>,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    HumanPromptClosed {
        source: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    HumanTakeoverStarted {
        trigger: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    HumanTakeoverReleased {
        note: Option<String>,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    GateRequested {
        gate_id: String,
        gate_type: GateType,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    GateResolved {
        gate_id: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    ArtifactEmitted {
        name: String,
        rel_path: String,
        sha256: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    AgentSettled {
        aborted: bool,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    StageCompleted {
        verdict: StageVerdict,
        /// Optional explicit v2 transition key (e.g. "pass", "re_discover", "plan_broken", "conflict", "fail").
        /// When omitted (legacy v1 bridge), mapped deterministically from `verdict` (RFC-004 §4.1).
        #[serde(default)]
        transition: Option<String>,
        summary: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    SessionEnded {
        #[ts(type = "number")]
        ts_ms: i64,
    },
    Error {
        code: String,
        message: String,
        retryable: bool,
        #[ts(type = "number")]
        ts_ms: i64,
    },
}

impl HarnessEvent {
    /// Resolve the durable v2 transition key for a `StageCompleted` verdict + optional explicit key.
    /// Explicitly supplied blank keys (`Some("   ")`) are REJECTED rather than silently falling back (RFC-004 §4.1).
    pub fn resolve_stage_transition(
        verdict: StageVerdict,
        explicit: Option<&str>,
    ) -> Result<String, &'static str> {
        if let Some(raw) = explicit {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err("explicit stage transition key must not be blank");
            }
            return Ok(trimmed.to_string());
        }
        Ok(match verdict {
            StageVerdict::Pass => "pass".to_string(),
            StageVerdict::BacktrackImplement => "backtrack_implement".to_string(),
            StageVerdict::BacktrackPlan => "backtrack_plan".to_string(),
            StageVerdict::NeedsHuman => "$needs_intervention".to_string(),
        })
    }

    pub fn ts_ms(&self) -> i64 {
        match self {
            Self::SessionStarted { ts_ms, .. }
            | Self::AgentStarted { ts_ms }
            | Self::TurnEnded { ts_ms, .. }
            | Self::ToolStarted { ts_ms, .. }
            | Self::ToolEnded { ts_ms, .. }
            | Self::ModelSwitched { ts_ms, .. }
            | Self::HumanPromptOpened { ts_ms, .. }
            | Self::HumanPromptClosed { ts_ms, .. }
            | Self::HumanTakeoverStarted { ts_ms, .. }
            | Self::HumanTakeoverReleased { ts_ms, .. }
            | Self::GateRequested { ts_ms, .. }
            | Self::GateResolved { ts_ms, .. }
            | Self::ArtifactEmitted { ts_ms, .. }
            | Self::AgentSettled { ts_ms, .. }
            | Self::StageCompleted { ts_ms, .. }
            | Self::SessionEnded { ts_ms }
            | Self::Error { ts_ms, .. } => *ts_ms,
        }
    }
}

/// Command appended to `<stage_dir>/inbox.jsonl` with monotonic `seq` and unique `cmd_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HarnessCommandEnvelope {
    #[ts(type = "number")]
    pub seq: u64,
    pub cmd_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | undefined", optional)]
    pub ts_ms: Option<i64>,
    #[serde(flatten)]
    pub command: HarnessCommand,
}

impl HarnessCommandEnvelope {
    /// Returns true if `seq` is positive and fits losslessly in a JS/TS `number` (`<= 2^53 - 1`).
    pub fn has_valid_seq(&self) -> bool {
        self.seq >= 1 && self.seq <= MAX_SAFE_JS_INT
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum HarnessCommand {
    Steer {
        message: String,
    },
    FollowUp {
        message: String,
    },
    SetModel {
        provider: String,
        model_id: String,
        reason: String,
    },
    Abort {
        reason: String,
        /// `true` = permanent Run closure (the harness must stay closed and never send another
        /// automated prompt, surviving restarts). `false` = cancel the current turn only.
        #[serde(default)]
        close_run: bool,
    },
    ResumeTakeover {
        note: Option<String>,
    },
    Shutdown,
}

/// Extract all complete LF-terminated (`0x0A`) lines from a raw byte buffer,
/// returning `(lines_without_trailing_crlf, bytes_consumed)`.
///
/// Invariant (RFC-001): `last_event_offset` MUST advance strictly by `bytes_consumed`
/// so partial/torn trailing JSONL writes are never dropped or corrupted.
pub fn extract_complete_lf_lines(buf: &[u8]) -> (Vec<&[u8]>, usize) {
    let mut lines = Vec::new();
    let mut start = 0usize;

    for (idx, &byte) in buf.iter().enumerate() {
        if byte == b'\n' {
            let mut end = idx;
            if end > start && buf[end - 1] == b'\r' {
                end -= 1;
            }
            lines.push(&buf[start..end]);
            start = idx + 1;
        }
    }

    (lines, start)
}
