//! Vendor-neutral model catalog discovery for Pi-compatible agent directories.
//!
//! Reads `<agent_dir>/models.json` (custom providers / gateways / local servers) and, when
//! appropriate (`include_builtin_store = true`), `<agent_dir>/models-store.json` (direct-vendor
//! cached built-in catalog) — NEVER reading or returning `apiKey` or secret `headers`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use factory_domain::{
    HarnessAgentDirMode, HarnessCatalogSnapshot, HarnessModelInfo, HarnessModelSource,
    HarnessProfile,
};

/// Expand a leading `~/` against `$HOME` on local hosts.
pub fn expand_tilde_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(trimmed)
}

/// Resolve the default host Pi agent directory (`$PI_CODING_AGENT_DIR` or `~/.pi/agent`).
pub fn resolve_host_pi_agent_dir() -> Option<PathBuf> {
    std::env::var_os("PI_CODING_AGENT_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".pi").join("agent")))
}

/// Resolve the canonical agent directory for a `HarnessProfile` given `config_dir` (e.g. `~/.aifragments-factory`).
pub fn resolve_profile_agent_dir(profile: &HarnessProfile, config_dir: &Path) -> PathBuf {
    match profile.agent_dir_mode {
        HarnessAgentDirMode::HostSymlink => {
            resolve_host_pi_agent_dir().unwrap_or_else(|| config_dir.join("host-agent"))
        }
        HarnessAgentDirMode::FactoryManaged => profile
            .managed_agent_dir
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(expand_tilde_path)
            .unwrap_or_else(|| config_dir.join("harnesses").join(&profile.id).join("agent")),
    }
}

/// Resolve the harness-scoped root directory (`<config_dir>/harnesses/<id>`) used for `writable_dirs`.
pub fn resolve_profile_root_dir(profile: &HarnessProfile, config_dir: &Path) -> PathBuf {
    config_dir.join("harnesses").join(&profile.id)
}

fn extract_url_host(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;
    // Stop authority strictly at first `/`, `?`, or `#` so query/fragment credentials never leak.
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    if host_port.is_empty() {
        None
    } else {
        Some(host_port.to_string())
    }
}

fn file_mtime_ms(path: &Path) -> Option<i64> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dur = modified.duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(dur.as_millis()).ok()
}

/// Discover models available for a `HarnessProfile` by inspecting its agent directory.
///
/// - `models.json` entries are classified as `HarnessModelSource::Custom`.
/// - `models-store.json` entries are classified as `HarnessModelSource::Builtin` and included ONLY
///   when `include_builtin_store` is true (typically `HostSymlink` profiles or `FactoryManaged`
///   profiles that explicitly opt into `auth.json` — keeping gateway-only profiles strictly free
///   of accidental direct-vendor key models!).
pub fn read_pi_model_catalog(profile: &HarnessProfile, agent_dir: &Path) -> HarnessCatalogSnapshot {
    let models_json_path = agent_dir.join("models.json");
    let models_store_path = agent_dir.join("models-store.json");
    let models_json_exists = models_json_path.is_file();
    let models_store_exists = models_store_path.is_file();

    let include_builtin_store = matches!(profile.agent_dir_mode, HarnessAgentDirMode::HostSymlink)
        || profile.host_symlinks.iter().any(|s| s == "auth.json")
        || agent_dir.join("auth.json").is_file();

    let curated_set: BTreeSet<&str> = profile.enabled_models.iter().map(String::as_str).collect();
    let is_curated = |qualified: &str, id: &str| {
        curated_set.is_empty() || curated_set.contains(qualified) || curated_set.contains(id)
    };

    let mut warnings = Vec::new();
    let mut models = Vec::new();
    let mut seen_qualified = BTreeSet::new();

    if models_json_exists {
        match std::fs::read_to_string(&models_json_path) {
            Ok(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
                Ok(val) => {
                    if let Some(providers) = val.get("providers").and_then(|v| v.as_object()) {
                        for (prov_name, prov_val) in providers {
                            let base_host = prov_val
                                .get("baseUrl")
                                .and_then(|v| v.as_str())
                                .and_then(extract_url_host);
                            if let Some(arr) = prov_val.get("models").and_then(|v| v.as_array()) {
                                for m in arr {
                                    let Some(id) = m.get("id").and_then(|v| v.as_str()) else {
                                        continue;
                                    };
                                    let qualified = format!("{prov_name}/{id}");
                                    if !seen_qualified.insert(qualified.clone()) {
                                        continue;
                                    }
                                    let name = m
                                        .get("name")
                                        .and_then(|v| v.as_str())
                                        .filter(|s| !s.trim().is_empty())
                                        .unwrap_or(id)
                                        .to_string();
                                    let reasoning = m
                                        .get("reasoning")
                                        .and_then(|v| v.as_bool())
                                        .unwrap_or(false);
                                    let context_window =
                                        m.get("contextWindow").and_then(|v| v.as_u64());
                                    let max_tokens = m.get("maxTokens").and_then(|v| v.as_u64());
                                    let cost_input_per_m = m
                                        .get("cost")
                                        .and_then(|c| c.get("input"))
                                        .and_then(|v| v.as_f64());
                                    let cost_output_per_m = m
                                        .get("cost")
                                        .and_then(|c| c.get("output"))
                                        .and_then(|v| v.as_f64());
                                    models.push(HarnessModelInfo {
                                        provider: prov_name.clone(),
                                        id: id.to_string(),
                                        curated: is_curated(&qualified, id),
                                        qualified_id: qualified,
                                        name,
                                        source: HarnessModelSource::Custom,
                                        reasoning,
                                        context_window,
                                        max_tokens,
                                        cost_input_per_m,
                                        cost_output_per_m,
                                        base_url_host: base_host.clone(),
                                    });
                                }
                            }
                        }
                    } else {
                        warnings.push("models.json does not contain a `providers` object".into());
                    }
                }
                Err(err) => warnings.push(format!("failed to parse models.json: {err}")),
            },
            Err(err) => warnings.push(format!("failed to read models.json: {err}")),
        }
    } else if matches!(profile.agent_dir_mode, HarnessAgentDirMode::FactoryManaged) {
        warnings.push(
            "Managed models.json does not exist yet; use Refresh Catalog or Copy Host Catalog."
                .into(),
        );
    }

    if include_builtin_store && models_store_exists {
        match std::fs::read_to_string(&models_store_path) {
            Ok(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
                Ok(val) => {
                    if let Some(root) = val.as_object() {
                        for (prov_name, prov_val) in root {
                            if let Some(arr) = prov_val.get("models").and_then(|v| v.as_array()) {
                                for m in arr {
                                    let Some(id) = m.get("id").and_then(|v| v.as_str()) else {
                                        continue;
                                    };
                                    let qualified = format!("{prov_name}/{id}");
                                    if !seen_qualified.insert(qualified.clone()) {
                                        continue;
                                    }
                                    let name = m
                                        .get("name")
                                        .and_then(|v| v.as_str())
                                        .filter(|s| !s.trim().is_empty())
                                        .unwrap_or(id)
                                        .to_string();
                                    let reasoning = m
                                        .get("reasoning")
                                        .and_then(|v| v.as_bool())
                                        .unwrap_or(false);
                                    let context_window =
                                        m.get("contextWindow").and_then(|v| v.as_u64());
                                    let max_tokens = m.get("maxTokens").and_then(|v| v.as_u64());
                                    let cost_input_per_m = m
                                        .get("cost")
                                        .and_then(|c| c.get("input"))
                                        .and_then(|v| v.as_f64());
                                    let cost_output_per_m = m
                                        .get("cost")
                                        .and_then(|c| c.get("output"))
                                        .and_then(|v| v.as_f64());
                                    let base_url_host = m
                                        .get("baseUrl")
                                        .and_then(|v| v.as_str())
                                        .and_then(extract_url_host);
                                    models.push(HarnessModelInfo {
                                        provider: prov_name.clone(),
                                        id: id.to_string(),
                                        curated: is_curated(&qualified, id),
                                        qualified_id: qualified,
                                        name,
                                        source: HarnessModelSource::Builtin,
                                        reasoning,
                                        context_window,
                                        max_tokens,
                                        cost_input_per_m,
                                        cost_output_per_m,
                                        base_url_host,
                                    });
                                }
                            }
                        }
                    }
                }
                Err(err) => warnings.push(format!("failed to parse models-store.json: {err}")),
            },
            Err(err) => warnings.push(format!("failed to read models-store.json: {err}")),
        }
    }

    // Deterministic order: Custom providers first, curated first, then provider + id.
    models.sort_by(|a, b| {
        let src_ord = |s: HarnessModelSource| match s {
            HarnessModelSource::Custom => 0u8,
            HarnessModelSource::Builtin => 1u8,
        };
        src_ord(a.source)
            .cmp(&src_ord(b.source))
            .then_with(|| b.curated.cmp(&a.curated))
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| a.id.cmp(&b.id))
    });

    let last_modified_ms = match (
        file_mtime_ms(&models_json_path),
        file_mtime_ms(&models_store_path),
    ) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };

    HarnessCatalogSnapshot {
        harness_id: profile.id.clone(),
        agent_dir: agent_dir.to_string_lossy().into_owned(),
        models_json_exists,
        models_store_exists,
        last_modified_ms,
        models,
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use factory_domain::{HarnessKind, McpAllowlist, builtin_pi_plain_profile};

    #[test]
    fn catalog_reader_parses_custom_and_hides_builtin_for_gateway_only_managed_profile() {
        let nanos = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!(
            "factory-catalog-test-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp).unwrap();

        std::fs::write(
            tmp.join("models.json"),
            serde_json::json!({
                "providers": {
                    "gw-alpha": {
                        "baseUrl": "https://gateway.example.invalid/v1",
                        "apiKey": "SECRET-MUST-NEVER-BE-EXPOSED",
                        "models": [
                            {
                                "id": "vendor/model-a",
                                "name": "Model A",
                                "reasoning": true,
                                "contextWindow": 200000,
                                "maxTokens": 32000,
                                "cost": { "input": 3.0, "output": 15.0 }
                            }
                        ]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            tmp.join("models-store.json"),
            serde_json::json!({
                "openai": {
                    "models": [
                        {
                            "id": "gpt-direct",
                            "name": "Direct GPT",
                            "baseUrl": "https://api.openai.com/v1"
                        }
                    ]
                }
            })
            .to_string(),
        )
        .unwrap();

        // 1. HostSymlink profile (`pi-plain`) sees BOTH custom and builtin models.
        let plain = builtin_pi_plain_profile();
        let snap_plain = read_pi_model_catalog(&plain, &tmp);
        assert_eq!(snap_plain.models.len(), 2);
        assert_eq!(snap_plain.models[0].source, HarnessModelSource::Custom);
        assert_eq!(snap_plain.models[0].qualified_id, "gw-alpha/vendor/model-a");
        assert_eq!(
            snap_plain.models[0].base_url_host.as_deref(),
            Some("gateway.example.invalid")
        );
        assert_eq!(snap_plain.models[1].source, HarnessModelSource::Builtin);

        // 2. FactoryManaged gateway-only profile (no `auth.json` symlink) hides builtin direct-key models!
        let managed = HarnessProfile {
            id: "pi-gateway".into(),
            name: "Gateway Only".into(),
            description: String::new(),
            kind: HarnessKind::Pi,
            binary: "pi".into(),
            builtin: false,
            agent_dir_mode: HarnessAgentDirMode::FactoryManaged,
            managed_agent_dir: Some(tmp.to_string_lossy().into_owned()),
            host_symlinks: vec![],
            extra_extensions: vec![],
            extra_skills: vec![],
            declined_skills: vec![],
            declined_extensions: vec![],
            declined_mcp_servers: vec![],
            declined_personas: vec![],
            stage_env: Default::default(),
            env_passthrough: vec![],
            mcp_allowlist: McpAllowlist::default(),
            enabled_models: vec!["gw-alpha/vendor/model-a".into()],
            default_models: vec![],
            persona_models: Default::default(),
            writable_dirs: vec![],
            catalog_refresh: None,
        };
        let snap_managed = read_pi_model_catalog(&managed, &tmp);
        assert_eq!(snap_managed.models.len(), 1);
        assert_eq!(snap_managed.models[0].source, HarnessModelSource::Custom);
        assert!(snap_managed.models[0].curated);

        // P1 #10 regression: extract_url_host strips userinfo, query strings, fragments, and preserves IPv6.
        assert_eq!(
            extract_url_host("https://user:secret@gw.example.invalid:8443?api_key=leak#frag")
                .as_deref(),
            Some("gw.example.invalid:8443")
        );
        assert_eq!(
            extract_url_host("http://[::1]:11434/v1?token=abc").as_deref(),
            Some("[::1]:11434")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
