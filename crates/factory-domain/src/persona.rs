use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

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
}

impl ResolvedPersona {
    pub fn primary_model(&self) -> Option<&ModelSpec> {
        self.models.first()
    }
}
