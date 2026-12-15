use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use factory_domain::*;
use factory_harness::PiHarnessAdapter;
use factory_mux::MultiplexerAdapter;
use factory_store::FactoryStore;
use factory_transport::NodeTransport;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::error::{ApiError, ApiResult};

/// Normalized SSE event pushed over `GET /api/events`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event_type", rename_all = "snake_case")]
pub enum DaemonSseEvent {
    HarnessEvent {
        run_id: String,
        attempt_id: String,
        event: HarnessEvent,
    },
    GatePending {
        run_id: String,
        attempt_id: String,
        gate_id: String,
        gate_type: GateType,
    },
    GateResolved {
        run_id: String,
        gate_id: String,
    },
    StateUpdated {
        reason: String,
        ts_ms: i64,
    },
}

pub struct AppState {
    pub store: Arc<Mutex<FactoryStore>>,
    pub transport: Arc<dyn NodeTransport>,
    pub mux: Arc<dyn MultiplexerAdapter>,
    pub harness: Arc<PiHarnessAdapter>,
    pub events_tx: broadcast::Sender<DaemonSseEvent>,
    pub work_root: PathBuf,
    pub demo_mode: bool,
    inbox_seqs: Mutex<BTreeMap<String, u64>>,
}

impl AppState {
    pub fn new(
        store: FactoryStore,
        transport: Arc<dyn NodeTransport>,
        mux: Arc<dyn MultiplexerAdapter>,
        harness: Arc<PiHarnessAdapter>,
        work_root: PathBuf,
        demo_mode: bool,
    ) -> Arc<Self> {
        let (events_tx, _) = broadcast::channel(512);
        Arc::new(Self {
            store: Arc::new(Mutex::new(store)),
            transport,
            mux,
            harness,
            events_tx,
            work_root,
            demo_mode,
            inbox_seqs: Mutex::new(BTreeMap::new()),
        })
    }

    pub fn stages_root(&self) -> PathBuf {
        self.work_root.join("stages")
    }

    pub fn stage_dir(&self, attempt_id: &str) -> ApiResult<PathBuf> {
        validate_safe_id(attempt_id, "attempt_id")?;
        Ok(self.stages_root().join(attempt_id))
    }

    pub fn gate_response_path(&self, attempt_id: &str, gate_id: &str) -> ApiResult<PathBuf> {
        validate_safe_id(attempt_id, "attempt_id")?;
        validate_safe_id(gate_id, "gate_id")?;
        Ok(self
            .stages_root()
            .join(attempt_id)
            .join("gates")
            .join(format!("{gate_id}.res.json")))
    }

    pub fn broadcast(&self, evt: DaemonSseEvent) {
        let _ = self.events_tx.send(evt);
    }

    /// Allocate the next monotonic `inbox.jsonl` sequence number for `attempt_id`,
    /// recovering from existing `inbox.jsonl` on first command after daemon restart.
    pub async fn next_inbox_seq(&self, attempt_id: &str, stage_dir: &Path) -> ApiResult<u64> {
        validate_safe_id(attempt_id, "attempt_id")?;
        {
            let mut map = self
                .inbox_seqs
                .lock()
                .map_err(|_| ApiError::Internal("inbox_seqs mutex poisoned".into()))?;
            if let Some(current) = map.get_mut(attempt_id) {
                let next = current.saturating_add(1);
                if next > MAX_SAFE_JS_INT {
                    return Err(ApiError::BadRequest("inbox sequence limit reached".into()));
                }
                *current = next;
                return Ok(next);
            }
        }

        // Cold cache after daemon restart: scan existing inbox.jsonl for highest seq.
        let inbox_path = stage_dir.join("inbox.jsonl");
        let mut max_seq = 0u64;
        if let Ok((_, raw)) = self.transport.read_from_offset(&inbox_path, 0).await {
            let (lines, _) = extract_complete_lf_lines(&raw);
            for line in lines {
                if let Ok(val) = serde_json::from_slice::<serde_json::Value>(line)
                    && let Some(seq) = val.get("seq").and_then(|v| v.as_u64())
                {
                    max_seq = max_seq.max(seq);
                }
            }
        }

        let mut map = self
            .inbox_seqs
            .lock()
            .map_err(|_| ApiError::Internal("inbox_seqs mutex poisoned".into()))?;
        let entry = map.entry(attempt_id.to_string()).or_insert(max_seq);
        if *entry < max_seq {
            *entry = max_seq;
        }
        let next = entry.saturating_add(1);
        if next > MAX_SAFE_JS_INT {
            return Err(ApiError::BadRequest("inbox sequence limit reached".into()));
        }
        *entry = next;
        Ok(next)
    }

    /// Ensure minimum live-mode records exist (local node, built-in plugins, default persona)
    /// when starting with a brand-new persistent DB.
    pub fn ensure_live_defaults(&self) -> ApiResult<()> {
        if self.demo_mode {
            return Ok(());
        }
        let store = self
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;

        if store.list_nodes()?.is_empty() {
            store.upsert_node(&Node {
                id: NodeId::local(),
                label: "Local Node (M0 Single-Node)".into(),
                transport_kind: TransportKind::Local,
                mux_kind: MuxKind::Rex,
                ssh_host: None,
                work_root: self.work_root.to_string_lossy().into_owned(),
                health: NodeHealth {
                    status: NodeStatus::Online,
                    message: Some("Local coordinator node".into()),
                    git_available: true,
                    mux_available: true,
                    harness_available: true,
                    checked_at_ms: chrono::Utc::now().timestamp_millis(),
                },
            })?;
        }

        if store.list_plugins()?.is_empty() {
            for plugin in default_builtin_plugins() {
                store.upsert_plugin(&plugin)?;
            }
        }

        if store.list_personas()?.is_empty() {
            store.upsert_persona(&default_live_persona())?;
        }

        Ok(())
    }
}

/// Strict path-segment identifier validation (`[A-Za-z0-9_-]{1,128}`).
pub fn validate_safe_id(id: &str, field: &'static str) -> ApiResult<()> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(ApiError::BadRequest(format!(
            "invalid {field} `{id}`: must match [A-Za-z0-9_-]{{1,128}}"
        )));
    }
    Ok(())
}

fn default_builtin_plugins() -> Vec<PluginRecord> {
    vec![
        PluginRecord {
            id: "core-transport-local".into(),
            name: "Local Transport".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            builtin: true,
            capabilities: vec!["compute.local".into(), "watch.notify".into()],
            status: PluginStatus::Active,
            message: Some("Built-in local transport".into()),
        },
        PluginRecord {
            id: "core-mux-rex".into(),
            name: "Rex Multiplexer Adapter".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            builtin: true,
            capabilities: vec![
                "mux.spawn".into(),
                "mux.capture".into(),
                "mux.focus_client".into(),
            ],
            status: PluginStatus::Active,
            message: Some("Primary multiplexer with live client focus switching".into()),
        },
        PluginRecord {
            id: "core-harness-pi".into(),
            name: "pi.dev Harness Adapter".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            builtin: true,
            capabilities: vec![
                "harness.structured_bridge".into(),
                "harness.takeover_lease".into(),
                "harness.model_failover".into(),
            ],
            status: PluginStatus::Active,
            message: Some("Always-interactive Pi inside Rex + factory-bridge.ts".into()),
        },
        PluginRecord {
            id: "core-telemetry-sqlite".into(),
            name: "SQLite Local Ledger".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            builtin: true,
            capabilities: vec!["telemetry.events".into(), "cost.summary".into()],
            status: PluginStatus::Active,
            message: Some("Local WAL + FTS5 persistence".into()),
        },
    ]
}

fn default_live_persona() -> ResolvedPersona {
    ResolvedPersona {
        id: "staff-engineer".into(),
        name: "Staff Engineer".into(),
        role: "General-purpose single-stage walking skeleton persona".into(),
        system_instructions: "Inspect the repository carefully, propose or execute the requested change cleanly, and call `factory_complete_stage` when done.".into(),
        models: vec![
            ModelSpec {
                provider: "anthropic".into(),
                id: "claude-sonnet-4-6".into(),
                thinking: ThinkingLevel::Medium,
            },
            ModelSpec {
                provider: "openai".into(),
                id: "gpt-6.3-astra".into(),
                thinking: ThinkingLevel::Medium,
            },
        ],
        max_transient_errors_before_failover: 2,
        stage_budget_cap_usd: None,
        skills: vec![],
        extensions: vec!["factory-bridge.ts".into()],
        mcp_allowlist: McpAllowlist::default(),
    }
}
