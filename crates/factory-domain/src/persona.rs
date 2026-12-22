use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::harness::DEFAULT_HARNESS_ID;

fn default_persona_harness_id() -> String {
    DEFAULT_HARNESS_ID.to_string()
}

/// Canonical built-in personas required by built-in workflows and recreated by live defaults.
/// These cannot be deleted via the Persona CRUD API.
pub const BUILTIN_PERSONA_IDS: &[&str] = &[
    "staff-explorer",
    "staff-architect",
    "careful-implementer",
    "adversarial-reviewer",
    "test-verifier",
    "release-operator",
    "merge-verifier",
    "docs-curator",
];

pub fn is_builtin_persona_id(id: &str) -> bool {
    BUILTIN_PERSONA_IDS.contains(&id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ThinkingLevel {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelSpec {
    pub provider: String,
    pub id: String,
    pub thinking: ThinkingLevel,
}

impl ModelSpec {
    pub fn qualified_id(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct McpServerSpec {
    pub name: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    /// Names of environment variables to pass through on the worker (never raw secret values).
    pub env_passthrough: Vec<String>,
}

/// Explicit opt-in MCP allowlist resolved strictly from central factory config.
/// Personal `~/.pi/agent/mcp.json` is never inherited silently.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct McpAllowlist {
    pub servers: Vec<McpServerSpec>,
}

impl McpAllowlist {
    pub fn is_empty(&self) -> bool {
        self.servers.is_empty()
    }
}

/// Deterministically merge the 3 opt-in MCP layers:
/// Global Factory Allowlist -> Project Additions -> Persona Additions.
/// Later layers override earlier entries with the same server `name`.
pub fn resolve_mcp_allowlist(
    global: &McpAllowlist,
    project: &McpAllowlist,
    persona: &McpAllowlist,
) -> McpAllowlist {
    let mut merged: BTreeMap<String, McpServerSpec> = BTreeMap::new();
    for layer in [global, project, persona] {
        for server in &layer.servers {
            merged.insert(server.name.clone(), server.clone());
        }
    }
    McpAllowlist {
        servers: merged.into_values().collect(),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ResolvedPersona {
    pub id: String,
    pub name: String,
    pub role: String,
    pub system_instructions: String,
    /// Ordered model chain: index 0 is the primary model; subsequent entries are failovers.
    pub models: Vec<ModelSpec>,
    pub max_transient_errors_before_failover: u32,
    pub stage_budget_cap_usd: Option<f64>,
    pub skills: Vec<String>,
    pub extensions: Vec<String>,
    pub mcp_allowlist: McpAllowlist,
    /// Preferred target harness profile ID (e.g. `pi-plain`, `pi-dd`, `codex`).
    #[serde(default = "default_persona_harness_id")]
    pub default_harness_id: String,
    /// Ordered fallback harness profile IDs used when a Node does not provide `default_harness_id`.
    #[serde(default)]
    pub harness_priority: Vec<String>,
    /// Optional per-harness model chains overriding `models` when running on a specific harness profile.
    #[serde(default)]
    pub harness_model_overrides: BTreeMap<String, Vec<ModelSpec>>,
}

/// Pure safe identifier validator (`[A-Za-z0-9_-]{1,128}`) shared across domain, store, daemon, and CLI.
pub fn validate_safe_domain_id(id: &str, field: &str) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(format!(
            "invalid {field} `{id}`: must match [A-Za-z0-9_-]{{1,128}}"
        ));
    }
    Ok(())
}

/// Pure HTTP(S) URL validator (rejects embedded credentials/userinfo, query/fragment tokens, whitespace, and control chars).
pub fn is_valid_credential_free_http_url(raw: &str) -> bool {
    if raw.len() > 400 || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let rest = if let Some(r) = raw.strip_prefix("https://") {
        r
    } else if let Some(r) = raw.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    // P0 #4: Forbid query strings and fragments so secret tokens like `?token=...` can never pass into bundles!
    if rest.contains('?') || rest.contains('#') {
        return false;
    }
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let port_opt = if let Some(bracketed) = authority.strip_prefix('[') {
        let Some(end) = bracketed.find(']') else {
            return false;
        };
        let ipv6_host = &bracketed[..end];
        if ipv6_host.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        let after = &bracketed[end + 1..];
        if after.is_empty() {
            None
        } else if let Some(p) = after.strip_prefix(':') {
            Some(p)
        } else {
            return false;
        }
    } else {
        let (host, port) = if let Some((h, p)) = authority.rsplit_once(':') {
            (h, Some(p))
        } else {
            (authority, None)
        };
        if host.is_empty()
            || host.contains(':')
            || !host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
            || host.starts_with('.')
            || host.ends_with('.')
            || host.contains("..")
            || host
                .split('.')
                .any(|label| label.is_empty() || label.starts_with('-') || label.ends_with('-'))
        {
            return false;
        }
        port
    };
    if let Some(p) = port_opt
        && (p.is_empty()
            || !p.bytes().all(|b| b.is_ascii_digit())
            || p.parse::<u16>().ok().filter(|&n| n > 0).is_none())
    {
        return false;
    }
    true
}

/// Canonical pure persona validation & normalization shared across HTTP CRUD, YAML loaders,
/// and `factory import` (RFC-006 §4.3 — zero I/O).
pub fn validate_and_normalize_persona_domain(
    mut persona: ResolvedPersona,
    allow_redacted_placeholders: bool,
) -> Result<ResolvedPersona, String> {
    persona.id = persona.id.trim().to_string();
    validate_safe_domain_id(&persona.id, "persona.id")?;

    persona.name = persona.name.trim().to_string();
    if persona.name.is_empty() || persona.name.len() > 120 {
        return Err("persona.name must be 1..=120 non-empty characters".into());
    }

    persona.role = persona.role.trim().to_string();
    if persona.role.is_empty() || persona.role.len() > 400 {
        return Err("persona.role must be 1..=400 non-empty characters".into());
    }

    persona.system_instructions = persona.system_instructions.trim().to_string();
    if persona.system_instructions.len() > 16_000 {
        return Err("persona.system_instructions exceeds 16000 characters".into());
    }

    if persona.models.is_empty() {
        return Err("persona.models must include at least one primary model".into());
    }
    validate_and_normalize_model_chain(&mut persona.models, "persona.models")?;

    persona.default_harness_id = persona.default_harness_id.trim().to_string();
    if persona.default_harness_id.is_empty() {
        persona.default_harness_id = DEFAULT_HARNESS_ID.to_string();
    }
    validate_safe_domain_id(&persona.default_harness_id, "persona.default_harness_id")?;

    let mut normalized_priority = Vec::with_capacity(persona.harness_priority.len());
    for raw in &persona.harness_priority {
        let h = raw.trim();
        if h.is_empty() || h == persona.default_harness_id {
            continue;
        }
        validate_safe_domain_id(h, "persona.harness_priority")?;
        if !normalized_priority.iter().any(|existing| existing == h) {
            normalized_priority.push(h.to_string());
        }
    }
    persona.harness_priority = normalized_priority;

    let mut normalized_overrides = BTreeMap::new();
    for (raw_hid, mut chain) in persona.harness_model_overrides {
        let hid = raw_hid.trim().to_string();
        validate_safe_domain_id(&hid, "persona.harness_model_overrides key")?;
        if chain.is_empty() {
            return Err(format!(
                "persona.harness_model_overrides[{hid}] must include at least one model"
            ));
        }
        validate_and_normalize_model_chain(
            &mut chain,
            &format!("persona.harness_model_overrides[{hid}]"),
        )?;
        normalized_overrides.insert(hid, chain);
    }
    persona.harness_model_overrides = normalized_overrides;

    if persona.max_transient_errors_before_failover == 0
        || persona.max_transient_errors_before_failover > 20
    {
        return Err("persona.max_transient_errors_before_failover must be between 1 and 20".into());
    }

    if let Some(cap) = persona.stage_budget_cap_usd
        && (!cap.is_finite() || cap < 0.0)
    {
        return Err("persona.stage_budget_cap_usd must be a finite non-negative number".into());
    }

    let validate_token_list = |items: &mut Vec<String>,
                               field: &str,
                               forbid_paths: bool|
     -> Result<(), String> {
        let mut normalized = Vec::with_capacity(items.len());
        for raw in items.iter() {
            let v = raw.trim();
            if v.is_empty() || v.len() > 120 || v.chars().any(|c| c.is_control()) {
                return Err(format!(
                    "{field} entries must be 1..=120 non-control characters"
                ));
            }
            if allow_redacted_placeholders
                && v == crate::portability::REDACTED_LOCAL_PATH_PLACEHOLDER
            {
                if !normalized.iter().any(|existing| existing == v) {
                    normalized.push(v.to_string());
                }
                continue;
            }
            if forbid_paths
                && (v == "."
                    || v.contains('/')
                    || v.contains('\\')
                    || v.contains("..")
                    || v.contains(','))
            {
                return Err(format!(
                    "{field} entry `{v}` must not be `.` or contain `,`, path separators, or `..`"
                ));
            }
            if !normalized.iter().any(|existing| existing == v) {
                normalized.push(v.to_string());
            }
        }
        *items = normalized;
        Ok(())
    };

    validate_token_list(&mut persona.skills, "persona.skills", true)?;
    validate_token_list(&mut persona.extensions, "persona.extensions", true)?;
    validate_and_normalize_mcp_allowlist(&mut persona.mcp_allowlist, "persona.mcp_allowlist")?;

    Ok(persona)
}

/// Pure validator for an ordered model fallback chain.
pub fn validate_and_normalize_model_chain(
    models: &mut [ModelSpec],
    field: &str,
) -> Result<(), String> {
    for (idx, model) in models.iter_mut().enumerate() {
        model.provider = model.provider.trim().to_string();
        model.id = model.id.trim().to_string();
        if model.provider.is_empty()
            || model.provider.len() > 80
            || model
                .provider
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || c == '/')
        {
            return Err(format!(
                "{field}[{idx}].provider must be a non-empty identifier without whitespace or `/`"
            ));
        }
        if model.id.is_empty()
            || model.id.len() > 120
            || model
                .id
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(format!(
                "{field}[{idx}].id must be a non-empty identifier without whitespace"
            ));
        }
    }
    Ok(())
}

/// Pure validator & normalizer for an opt-in `McpAllowlist` shared across Personas and Harness Profiles.
pub fn validate_and_normalize_mcp_allowlist(
    allowlist: &mut McpAllowlist,
    owner_label: &str,
) -> Result<(), String> {
    let mut seen_servers = std::collections::BTreeSet::new();
    for (idx, srv) in allowlist.servers.iter_mut().enumerate() {
        srv.name = srv.name.trim().to_string();
        if srv.name.is_empty()
            || srv.name.len() > 80
            || srv
                .name
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(format!(
                "{owner_label}.servers[{idx}].name must be a non-empty identifier without whitespace"
            ));
        }
        if !seen_servers.insert(srv.name.clone()) {
            return Err(format!(
                "duplicate MCP server name `{}` in {owner_label}.servers",
                srv.name
            ));
        }
        srv.command = srv
            .command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        srv.url = srv
            .url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        match (&srv.command, &srv.url) {
            (None, None) => {
                return Err(format!(
                    "MCP server `{}` must specify either `command` or `url`",
                    srv.name
                ));
            }
            (Some(_), Some(_)) => {
                return Err(format!(
                    "MCP server `{}` cannot specify both `command` and `url`",
                    srv.name
                ));
            }
            (Some(cmd), None) => {
                if cmd.len() > 240 || cmd.chars().any(|c| c.is_control()) {
                    return Err(format!("MCP server `{}` command is invalid", srv.name));
                }
            }
            (None, Some(url)) => {
                if !is_valid_credential_free_http_url(url) {
                    return Err(format!(
                        "MCP server `{}` url must be a valid credential-free http:// or https:// URL",
                        srv.name
                    ));
                }
                if !srv.args.is_empty() {
                    return Err(format!(
                        "MCP server `{}` cannot include command `args` when using `url` transport",
                        srv.name
                    ));
                }
            }
        }
        for arg in &mut srv.args {
            if arg.len() > 400 || arg.chars().any(|c| c.is_control()) {
                return Err(format!("MCP server `{}` contains an invalid arg", srv.name));
            }
        }
        let mut normalized_env = Vec::with_capacity(srv.env_passthrough.len());
        for raw in &srv.env_passthrough {
            let env_name = raw.trim();
            if env_name.is_empty()
                || env_name.len() > 120
                || !env_name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                return Err(format!(
                    "MCP server `{}` env_passthrough `{env_name}` must be an env var name (ASCII alphanumeric/_)",
                    srv.name
                ));
            }
            if !normalized_env.iter().any(|e| e == env_name) {
                normalized_env.push(env_name.to_string());
            }
        }
        srv.env_passthrough = normalized_env;
    }
    Ok(())
}

impl ResolvedPersona {
    pub fn primary_model(&self) -> Option<&ModelSpec> {
        self.models.first()
    }

    /// Return the ordered list of preferred harness profile IDs for this Persona
    /// (`default_harness_id` first, followed by `harness_priority` without duplicates).
    pub fn ordered_harness_preferences(&self) -> Vec<&str> {
        let mut out = Vec::with_capacity(1 + self.harness_priority.len());
        let def = self.default_harness_id.trim();
        if !def.is_empty() {
            out.push(def);
        } else {
            out.push(DEFAULT_HARNESS_ID);
        }
        for h in &self.harness_priority {
            let trimmed = h.trim();
            if !trimmed.is_empty() && !out.contains(&trimmed) {
                out.push(trimmed);
            }
        }
        out
    }

    /// Resolve the effective model chain for `harness_id`, falling back to `self.models`.
    pub fn effective_models_for_harness(&self, harness_id: &str) -> &[ModelSpec] {
        self.harness_model_overrides
            .get(harness_id)
            .filter(|v| !v.is_empty())
            .map(Vec::as_slice)
            .unwrap_or(&self.models)
    }
}
