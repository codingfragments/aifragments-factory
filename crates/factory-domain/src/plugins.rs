use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::PluginStatus;

fn default_true() -> bool {
    true
}

fn empty_config() -> serde_json::Value {
    serde_json::json!({})
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectTrackerLink {
    pub plugin_id: String,
    #[serde(default = "empty_config")]
    pub config: serde_json::Value,
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub target_repo_ids: Vec<String>,
    #[serde(default)]
    pub preferred_workflow_id: Option<String>,
    /// Include in bulk sync. Explicit single-project sync remains available.
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TrackerDiscoverRequest {
    #[serde(default = "empty_config")]
    pub config: serde_json::Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TrackerFilterFieldKind {
    SingleSelect,
    MultiSelect,
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TrackerFilterOption {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TrackerFilterFieldSpec {
    pub key: String,
    pub label: String,
    pub kind: TrackerFilterFieldKind,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub options: Vec<TrackerFilterOption>,
    #[serde(default)]
    pub allow_custom: bool,
    pub placeholder: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TrackerDiscoverResponse {
    pub supported: bool,
    #[serde(default)]
    pub fields: Vec<TrackerFilterFieldSpec>,
    pub message: Option<String>,
}

/// Match credential keys regardless of case, separators or plugin-specific prefixes.
pub fn is_tracker_secret_key(key: &str) -> bool {
    let canonical = key
        .bytes()
        .filter(u8::is_ascii_alphanumeric)
        .map(|b| b.to_ascii_lowercase() as char)
        .collect::<String>();
    [
        "apikey",
        "token",
        "secret",
        "password",
        "passwd",
        "authorization",
        "bearer",
        "cookie",
        "credential",
        "privatekey",
    ]
    .iter()
    .any(|needle| canonical.contains(needle))
}

pub fn validate_tracker_config(config: &serde_json::Value) -> Result<(), String> {
    use serde_json::Value;
    fn visit(value: &Value, depth: usize) -> Result<(), String> {
        if depth > 8 {
            return Err("tracker config exceeds depth 8".into());
        }
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    if is_tracker_secret_key(key) {
                        return Err(
                            "tracker credentials must be configured in the plugin environment"
                                .into(),
                        );
                    }
                    visit(child, depth + 1)?;
                }
            }
            Value::Array(items) => {
                for child in items {
                    visit(child, depth + 1)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    if !config.is_object() {
        return Err("tracker config must be a JSON object".into());
    }
    visit(config, 0)?;
    if config.to_string().len() > 16 * 1024 {
        return Err("tracker config exceeds 16 KiB".into());
    }
    Ok(())
}

pub fn validate_project_tracker_link(link: &ProjectTrackerLink) -> Result<(), String> {
    crate::validate_safe_domain_id(&link.plugin_id, "tracker plugin ID")?;
    if link.limit.is_some_and(|n| !(1..=500).contains(&n)) {
        return Err("tracker limit must be between 1 and 500".into());
    }
    validate_tracker_config(&link.config)
}

/// Logical category of an out-of-process JSON-RPC 2.0 plugin profile (Phase D6).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PluginKind {
    #[default]
    PrSensor,
    Tracker,
}

/// Origin of a loaded plugin profile (`config_dir` YAML, legacy CLI `--pr-plugin` flag, or env var).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PluginProfileSource {
    #[default]
    ConfigDir,
    CliFlag,
    EnvVar,
}

/// Classification of an environment variable spec in a local plugin profile YAML.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PluginEnvValueKind {
    Literal,
    EnvPassthrough,
    Command,
}

/// Declarative local plugin profile loaded from `<config_dir>/plugins/*.yaml` (Phase D6).
///
/// Security invariants:
/// - Lives strictly in local operator-owned coordinator config (NEVER persisted to SQLite,
///   NEVER included in portable exports, NEVER returned raw over HTTP `/api/state`).
/// - `!command` and `env:VAR` values are resolved lazily at plugin spawn time and injected
///   strictly into the child process environment (never CLI argv).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginProfileConfig {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub kind: PluginKind,
    pub program: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Optional glob patterns matching normalized repository remotes/slugs
    /// (e.g. `github.com/org/*`, `org/*`, `todoapp`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub match_repos: Vec<String>,
    /// Environment variables injected strictly into the plugin child process:
    /// - `"!<shell command>"` -> lazy `!command` secret resolver (TTL cached, 5s timeout, 8 KiB cap)
    /// - `"env:<VAR_NAME>"` -> read from Coordinator process environment
    /// - plain text -> literal non-secret env value
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Optional per-request timeout in milliseconds (clamped to 1_000..=120_000 ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Marks this profile as the explicit global default for its `kind` when no
    /// Repository -> Project -> `match_repos` rule applies.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default: bool,
}

/// Secret-safe redacted description of a configured plugin env variable (returned in API / Hub UI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RedactedPluginEnvEntry {
    pub key: String,
    pub kind: PluginEnvValueKind,
    /// Redacted human-readable display string (never exposes secrets or `!command` arguments).
    pub display: String,
}

/// Secret-free summary of a configured plugin profile exposed in `FactorySnapshot` & `factory plugin list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PluginProfileSummary {
    pub id: String,
    pub name: String,
    pub kind: PluginKind,
    #[serde(default)]
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub timeout_ms: Option<u64>,
    pub enabled: bool,
    /// True if this profile is the effective global default (explicit OR sole enabled fallback).
    pub is_default: bool,
    /// True strictly when `default: true` is explicitly configured in the profile YAML (Phase D6 P1 #9).
    #[serde(default)]
    pub configured_default: bool,
    pub source: PluginProfileSource,
    #[serde(default)]
    pub match_repos: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub env_keys: Vec<RedactedPluginEnvEntry>,
    pub status: PluginStatus,
    #[serde(default)]
    pub message: Option<String>,
}

/// Secret-safe env entry update item sent by Hub UI (`POST /api/plugins`, `PUT /api/plugins/{id}`).
///
/// Setting `keep_existing: true` preserves the existing on-disk value (e.g. a `!command` secret
/// resolver) verbatim without ever sending raw secrets to the browser!
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PluginEnvEntryPatch {
    pub key: String,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub keep_existing: bool,
}

/// Create or update request for a declarative `<config_dir>/plugins/<id>.yaml` profile (Phase D6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpsertPluginProfileRequest {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub kind: PluginKind,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub match_repos: Vec<String>,
    #[serde(default)]
    pub env: Vec<PluginEnvEntryPatch>,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PluginProfileActionResponse {
    pub ok: bool,
    pub profile: PluginProfileSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DeletePluginProfileResponse {
    pub ok: bool,
    pub deleted_id: String,
}

/// Response from `POST /api/plugins/{id}/test` (`factory plugin test <id>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PluginHealthTestResponse {
    pub ok: bool,
    pub plugin_id: String,
    pub status: PluginStatus,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub identity: Option<String>,
    #[ts(type = "number")]
    pub latency_ms: u64,
    pub message: String,
}

/// A single vendor-neutral remote repository candidate returned by a PR plugin's
/// optional `pr.list_repos` RPC for project creation autocomplete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RemoteRepoCandidate {
    /// Canonical repository identifier (e.g. `org/repo`).
    pub full_name: String,
    /// Short repository slug (e.g. `repo`).
    pub slug: String,
    /// Default integration branch (e.g. `main`).
    pub default_branch: String,
    /// Credential-free HTTPS clone URL (if available).
    #[serde(default)]
    pub clone_url: Option<String>,
    /// Credential-free SSH clone URL (if available).
    #[serde(default)]
    pub ssh_url: Option<String>,
    #[serde(default)]
    pub private: bool,
    #[serde(default)]
    pub description: Option<String>,
}

/// Response from `GET /api/plugins/{id}/repos` (vendor-neutral remote repo autocomplete).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PluginReposListResponse {
    pub plugin_id: String,
    pub supported: bool,
    #[serde(default)]
    pub repos: Vec<RemoteRepoCandidate>,
    #[serde(default)]
    pub message: Option<String>,
}

/// Forbidden dynamic-linker / shell-injection env var names and prefixes that a plugin YAML may never set.
pub const FORBIDDEN_PLUGIN_ENV_KEYS: &[&str] = &[
    "IFS",
    "BASH_ENV",
    "ENV",
    "ZDOTDIR",
    "NODE_OPTIONS",
    "PYTHONSTARTUP",
    "PYTHONPATH",
    "PERL5OPT",
    "RUBYOPT",
    "GCONV_PATH",
];

pub const FORBIDDEN_PLUGIN_ENV_PREFIXES: &[&str] = &["LD_", "DYLD_"];

pub fn is_valid_plugin_env_key(key: &str) -> bool {
    if key.is_empty() || key.len() > 128 {
        return false;
    }
    let bytes = key.as_bytes();
    if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return false;
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        return false;
    }
    let upper = key.to_ascii_uppercase();
    if FORBIDDEN_PLUGIN_ENV_KEYS.contains(&upper.as_str()) {
        return false;
    }
    !FORBIDDEN_PLUGIN_ENV_PREFIXES
        .iter()
        .any(|prefix| upper.starts_with(prefix))
}

pub fn is_sensitive_env_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "token",
        "secret",
        "key",
        "password",
        "passwd",
        "auth",
        "credential",
        "cookie",
        "private",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

pub fn classify_plugin_env_value(raw: &str) -> PluginEnvValueKind {
    if raw.starts_with('!') {
        PluginEnvValueKind::Command
    } else if raw.starts_with("env:") {
        PluginEnvValueKind::EnvPassthrough
    } else {
        PluginEnvValueKind::Literal
    }
}

/// Produce a strictly secret-free redacted summary for an env map.
pub fn redact_plugin_env_entries(env: &BTreeMap<String, String>) -> Vec<RedactedPluginEnvEntry> {
    env.iter()
        .map(|(k, v)| {
            let kind = classify_plugin_env_value(v);
            let display = match kind {
                PluginEnvValueKind::Command => "!command (redacted)".to_string(),
                PluginEnvValueKind::EnvPassthrough => {
                    let var_name = v.strip_prefix("env:").unwrap_or("").trim();
                    if var_name.is_empty() {
                        "env:<invalid>".to_string()
                    } else {
                        format!("env:{var_name}")
                    }
                }
                PluginEnvValueKind::Literal => {
                    if is_sensitive_env_key(k) {
                        "<redacted>".to_string()
                    } else if v.chars().count() > 64 {
                        let prefix: String = v.chars().take(64).collect();
                        format!("{prefix}…")
                    } else {
                        v.clone()
                    }
                }
            };
            RedactedPluginEnvEntry {
                key: k.clone(),
                kind,
                display,
            }
        })
        .collect()
}

/// Validate a declarative `PluginProfileConfig` loaded from local config YAML.
pub fn validate_plugin_profile_config(cfg: &PluginProfileConfig) -> Result<(), String> {
    let id = cfg.id.as_str();
    if id != id.trim()
        || id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        || id.starts_with('-')
    {
        return Err(format!(
            "invalid plugin profile id `{}` (expected 1..=64 canonical lowercase ASCII letters/digits/`-`/`_` with no whitespace and not starting with `-`)",
            cfg.id
        ));
    }
    if cfg.program.trim().is_empty() {
        return Err(format!(
            "plugin profile `{id}` must specify a non-empty `program`"
        ));
    }
    if cfg.program.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(format!(
            "plugin profile `{id}` `program` must not contain control characters"
        ));
    }
    for (i, arg) in cfg.args.iter().enumerate() {
        if arg.bytes().any(|b| b == 0) {
            return Err(format!(
                "plugin profile `{id}` args[{i}] must not contain NUL bytes"
            ));
        }
    }
    for pat in &cfg.match_repos {
        let p = pat.trim();
        if p.is_empty() || p.len() > 256 || p.bytes().any(|b| b < 0x20 || b == 0x7f) {
            return Err(format!(
                "plugin profile `{id}` has invalid match_repos pattern `{pat}`"
            ));
        }
    }
    for (k, v) in &cfg.env {
        if !is_valid_plugin_env_key(k) {
            return Err(format!(
                "plugin profile `{id}` has invalid or forbidden env key `{k}`"
            ));
        }
        if v.bytes().any(|b| b == 0) {
            return Err(format!(
                "plugin profile `{id}` env `{k}` must not contain NUL bytes"
            ));
        }
        match classify_plugin_env_value(v) {
            PluginEnvValueKind::Command => {
                if v[1..].trim().is_empty() {
                    return Err(format!(
                        "plugin profile `{id}` env `{k}` has empty `!command` resolver"
                    ));
                }
            }
            PluginEnvValueKind::EnvPassthrough => {
                let target_var = v.strip_prefix("env:").unwrap_or("").trim();
                if !is_valid_plugin_env_key(target_var) {
                    return Err(format!(
                        "plugin profile `{id}` env `{k}` references invalid env passthrough variable `{target_var}`"
                    ));
                }
            }
            PluginEnvValueKind::Literal => {}
        }
    }
    if let Some(ms) = cfg.timeout_ms
        && !(1_000..=120_000).contains(&ms)
    {
        return Err(format!(
            "plugin profile `{id}` timeout_ms ({ms}) must be between 1000 and 120000"
        ));
    }
    Ok(())
}

/// Extract normalized lowercase match candidates from a repository's remote URL and slug:
/// - `git@github.com:org/todoapp.git` -> `["github.com/org/todoapp", "org/todoapp", "<slug>"]`
/// - `https://github.com/org/repo.git` -> `["github.com/org/repo", "org/repo", "<slug>"]`
/// - `ssh://git@github.enterprise.local/org/repo.git` -> `["github.enterprise.local/org/repo", "org/repo", "<slug>"]`
pub fn normalize_repo_match_candidates(remote_url: Option<&str>, slug: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |val: String| {
        let norm = val.trim().to_ascii_lowercase();
        if !norm.is_empty() && !out.contains(&norm) {
            out.push(norm);
        }
    };

    if let Some(raw) = remote_url.map(str::trim).filter(|s| !s.is_empty()) {
        // 1. SCP-style SSH: `[user@]host:path[.git]`
        if !raw.contains("://")
            && let Some((left, right)) = raw.split_once(':')
        {
            let host = left.rsplit('@').next().unwrap_or(left).trim();
            let path = right
                .trim()
                .trim_start_matches('/')
                .trim_end_matches('/')
                .trim_end_matches(".git");
            if !host.is_empty() && !path.is_empty() {
                push_unique(format!("{host}/{path}"));
                push_unique(path.to_string());
            }
        } else if let Some((_, after_scheme)) = raw.split_once("://") {
            let after_auth = after_scheme.split_once('/').map(|(auth, path)| {
                let host = auth.rsplit('@').next().unwrap_or(auth);
                let host_no_port = host.split(':').next().unwrap_or(host);
                (host_no_port, path)
            });
            if let Some((host, raw_path)) = after_auth {
                let path = raw_path
                    .split(['?', '#'])
                    .next()
                    .unwrap_or(raw_path)
                    .trim_start_matches('/')
                    .trim_end_matches('/')
                    .trim_end_matches(".git");
                if !host.is_empty() && !path.is_empty() {
                    push_unique(format!("{host}/{path}"));
                    push_unique(path.to_string());
                }
            }
        }
    }

    push_unique(slug.to_string());
    out
}

/// Case-insensitive glob matcher supporting `*` (0..N chars) and `?` (1 char) without regex DoS.
pub fn match_repo_glob(pattern: &str, candidate: &str) -> bool {
    let p: Vec<char> = pattern.trim().to_ascii_lowercase().chars().collect();
    let c: Vec<char> = candidate.trim().to_ascii_lowercase().chars().collect();
    let (mut pi, mut ci) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ci = 0usize;

    while ci < c.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == c[ci]) {
            pi += 1;
            ci += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ci = ci;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ci += 1;
            ci = star_ci;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Returns true if any `match_repos` pattern matches any normalized candidate for the repository.
pub fn matches_any_repo_pattern(patterns: &[String], candidates: &[String]) -> bool {
    patterns
        .iter()
        .any(|pat| candidates.iter().any(|cand| match_repo_glob(pat, cand)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_config_enforces_recursive_keys_and_inclusive_bounds() {
        use serde_json::json;
        validate_tracker_config(
            &json!({"project_key":"X", "states":["Todo"], "labels":[], "assignee":"me"}),
        )
        .unwrap();
        for key in [
            "API_Key",
            "client-secret",
            "Access.Token",
            "password",
            "passwd",
            "Authorization",
            "bearer",
            "cookie",
            "credentials",
            "privateKey",
        ] {
            let error =
                validate_tracker_config(&json!({"filters":[{key:"sensitive"}]})).unwrap_err();
            assert!(!error.contains("sensitive"));
        }
        for bad in [json!(null), json!([]), json!(1), json!("{}")] {
            assert!(validate_tracker_config(&bad).is_err());
        }
        let mut nested = json!(true);
        for _ in 0..8 {
            nested = json!({"child":nested});
        }
        validate_tracker_config(&nested).unwrap();
        assert!(validate_tracker_config(&json!({"child":nested})).is_err());
        let at_limit = "é".repeat((16384 - 8) / 2);
        validate_tracker_config(&json!({"x":at_limit})).unwrap();
        assert!(validate_tracker_config(&json!({"x":at_limit + "a"})).is_err());
    }

    #[test]
    fn tracker_link_defaults_and_patch_semantics() {
        use crate::{PreviewProjectTrackerRequest, SyncTrackerRequest, UpdateProjectRequest};
        use serde_json::{from_value, json};
        let mut link: ProjectTrackerLink = from_value(json!({"plugin_id":"tracker"})).unwrap();
        assert!(link.enabled);
        assert_eq!(link.config, json!({}));
        validate_project_tracker_link(&link).unwrap();
        let patch = |v| from_value::<UpdateProjectRequest>(v).unwrap().tracker_link;
        assert_eq!(patch(json!({})), None);
        assert_eq!(patch(json!({"tracker_link":null})), Some(None));
        assert_eq!(
            patch(json!({"tracker_link":link})),
            Some(Some(link.clone()))
        );
        assert!(
            from_value::<PreviewProjectTrackerRequest>(json!({}))
                .unwrap()
                .reset_cursor
        );
        assert!(
            from_value::<SyncTrackerRequest>(json!({"project_id":"demo"}))
                .unwrap()
                .plugin_id
                .is_none()
        );
        for n in [0, 1, 500, 501] {
            link.limit = Some(n);
            assert_eq!(
                validate_project_tracker_link(&link).is_ok(),
                (1..=500).contains(&n)
            );
        }
        link.limit = None;
        link.plugin_id.clear();
        assert!(validate_project_tracker_link(&link).is_err());
    }

    #[test]
    fn normalizes_ssh_and_https_remotes_and_matches_globs() {
        let ssh_cands =
            normalize_repo_match_candidates(Some("git@github.com:org/sample-app.git"), "todoapp");
        assert_eq!(
            ssh_cands,
            vec!["github.com/org/sample-app", "org/sample-app", "todoapp"]
        );
        assert!(matches_any_repo_pattern(
            &["github.com/org/*".into()],
            &ssh_cands
        ));
        assert!(matches_any_repo_pattern(&["org/*".into()], &ssh_cands));
        assert!(!matches_any_repo_pattern(
            &["github.com/OtherOrg/*".into()],
            &ssh_cands
        ));

        let https_cands = normalize_repo_match_candidates(
            Some("https://github.com/OtherOrg/my-service.git"),
            "my-service",
        );
        assert!(matches_any_repo_pattern(
            &["github.com/otherorg/*".into()],
            &https_cands
        ));
    }

    #[test]
    fn redacts_command_and_sensitive_literal_env_entries() {
        let mut env = BTreeMap::new();
        env.insert(
            "GH_TOKEN".into(),
            "!gh auth token --user example-user".into(),
        );
        env.insert("GITHUB_HOST".into(), "github.com".into());
        env.insert("API_SECRET".into(), "super-secret-value".into());
        env.insert("WORK_TOKEN".into(), "env:WORK_GH_TOKEN".into());

        let redacted = redact_plugin_env_entries(&env);
        let map: BTreeMap<_, _> = redacted.into_iter().map(|e| (e.key.clone(), e)).collect();
        assert_eq!(map["GH_TOKEN"].kind, PluginEnvValueKind::Command);
        assert_eq!(map["GH_TOKEN"].display, "!command (redacted)");
        assert!(!map["GH_TOKEN"].display.contains("example-user"));
        assert_eq!(map["GITHUB_HOST"].display, "github.com");
        assert_eq!(map["API_SECRET"].display, "<redacted>");
        assert_eq!(map["WORK_TOKEN"].display, "env:WORK_GH_TOKEN");
    }

    #[test]
    fn rejects_forbidden_loader_env_keys_noncanonical_ids_and_truncates_utf8_safely() {
        // 1. Any DYLD_* or LD_* prefix must be rejected case-insensitively!
        for forbidden in [
            "LD_PRELOAD",
            "ld_debug",
            "DYLD_SHARED_REGION",
            "dyld_root_path",
        ] {
            let cfg = PluginProfileConfig {
                id: "bad-plugin".into(),
                name: None,
                kind: PluginKind::PrSensor,
                program: "node".into(),
                args: vec!["plugin.mjs".into()],
                enabled: true,
                match_repos: vec![],
                env: BTreeMap::from([(forbidden.into(), "/tmp/evil".into())]),
                timeout_ms: None,
                default: false,
            };
            assert!(
                validate_plugin_profile_config(&cfg).is_err(),
                "expected `{forbidden}` to be rejected"
            );
        }

        // 2. Whitespace-padded and mixed-case IDs must be rejected so validation/dedup/lookup agree!
        for bad_id in [" personal ", "LinearWork", "-bad"] {
            let bad = PluginProfileConfig {
                id: bad_id.into(),
                name: None,
                kind: PluginKind::PrSensor,
                program: "node".into(),
                args: vec![],
                enabled: true,
                match_repos: vec![],
                env: BTreeMap::new(),
                timeout_ms: None,
                default: false,
            };
            assert!(
                validate_plugin_profile_config(&bad).is_err(),
                "expected id `{bad_id}` to be rejected"
            );
        }

        // 3. Literal truncation across a multibyte UTF-8 boundary (63 ASCII + 'é' + 'x') must not panic!
        let tricky = format!("{}éx", "a".repeat(63));
        let red = redact_plugin_env_entries(&BTreeMap::from([("DISPLAY_LABEL".into(), tricky)]));
        assert_eq!(red[0].display, format!("{}é…", "a".repeat(63)));
    }
}
