use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use factory_domain::*;
use factory_engine::FactoryEngine;
use factory_harness::{HarnessAdapter, PiHarnessAdapter};
use factory_memory::MemoryRepository;
use factory_mux::MultiplexerAdapter;
use factory_store::FactoryStore;
use factory_transport::NodeTransport;
use tokio::sync::{Mutex as AsyncMutex, broadcast, watch};
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};

pub struct AppState {
    pub store: Arc<Mutex<FactoryStore>>,
    pub transport: Arc<dyn NodeTransport>,
    pub mux: Arc<dyn MultiplexerAdapter>,
    pub harness: Arc<PiHarnessAdapter>,
    pub engine: Arc<FactoryEngine>,
    pub events_tx: broadcast::Sender<DaemonSseEvent>,
    pub shutdown_tx: watch::Sender<bool>,
    pub work_root: PathBuf,
    pub demo_mode: bool,
    inbox_seqs: Mutex<BTreeMap<String, u64>>,
    attempt_locks: Mutex<BTreeMap<String, Arc<AsyncMutex<()>>>>,
    run_locks: Mutex<BTreeMap<String, Arc<AsyncMutex<()>>>>,
    proposal_locks: Mutex<BTreeMap<String, Arc<AsyncMutex<()>>>>,
    memory_target_locks: Mutex<BTreeMap<String, Arc<AsyncMutex<()>>>>,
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
        let (shutdown_tx, _) = watch::channel(false);
        let engine = Arc::new(FactoryEngine::new(
            transport.clone(),
            mux.clone(),
            harness.clone(),
            work_root.clone(),
            None,
        ));
        Arc::new(Self {
            store: Arc::new(Mutex::new(store)),
            transport,
            mux,
            harness,
            engine,
            events_tx,
            shutdown_tx,
            work_root,
            demo_mode,
            inbox_seqs: Mutex::new(BTreeMap::new()),
            attempt_locks: Mutex::new(BTreeMap::new()),
            run_locks: Mutex::new(BTreeMap::new()),
            proposal_locks: Mutex::new(BTreeMap::new()),
            memory_target_locks: Mutex::new(BTreeMap::new()),
        })
    }

    /// Per-proposal async lock serializing concurrent Accept vs. Reject decisions (P0 #4).
    pub fn proposal_lock(&self, proposal_id: &str) -> ApiResult<Arc<AsyncMutex<()>>> {
        let mut locks = self
            .proposal_locks
            .lock()
            .map_err(|_| ApiError::Internal("proposal_locks mutex poisoned".into()))?;
        Ok(locks
            .entry(proposal_id.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone())
    }

    /// Per-target-file async lock preventing out-of-order SQLite FTS5 doc publication across
    /// concurrent accepted promotions targeting the same file (P0 #4).
    pub fn memory_target_lock(&self, target_key: &str) -> ApiResult<Arc<AsyncMutex<()>>> {
        let mut locks = self
            .memory_target_locks
            .lock()
            .map_err(|_| ApiError::Internal("memory_target_locks mutex poisoned".into()))?;
        Ok(locks
            .entry(target_key.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone())
    }

    /// Per-run async lock serializing DAG advancement & gate progression for `run_id`.
    pub fn run_lock(&self, run_id: &str) -> ApiResult<Arc<AsyncMutex<()>>> {
        let mut locks = self
            .run_locks
            .lock()
            .map_err(|_| ApiError::Internal("run_locks mutex poisoned".into()))?;
        Ok(locks
            .entry(run_id.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone())
    }

    /// Scan the canonical memory root AND all distinct configured project memory roots,
    /// reconciling additions/updates AND pruning deleted files from SQLite FTS5 (P1 #9).
    pub fn sync_all_memory_roots(&self) -> ApiResult<usize> {
        let mut roots = std::collections::BTreeSet::new();
        roots.insert(self.work_root.join("memory"));
        {
            let store = self
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            for proj in store.list_projects()? {
                let p = PathBuf::from(&proj.memory_root);
                if p.is_absolute() {
                    roots.insert(p);
                }
            }
        }

        let mut all_docs: BTreeMap<String, MemoryDoc> = BTreeMap::new();
        for root in roots {
            if !root.exists() {
                continue;
            }
            let repo = MemoryRepository::open(&root)?;
            let canonical_root_s = repo.root().to_string_lossy().into_owned();
            for mut doc in repo.scan_all()? {
                // Namespace doc ID by canonical root when multiple custom roots exist so
                // distinct roots with identical rel_path never overwrite each other (P1 #9).
                let scoped_seed = format!("{canonical_root_s}:{:?}:{}", doc.layer, doc.rel_path);
                doc.id = format!(
                    "mem-{}",
                    &factory_memory::sha256_hex(scoped_seed.as_bytes())[..16]
                );
                all_docs.insert(doc.id.clone(), doc);
            }
        }

        let docs_vec: Vec<MemoryDoc> = all_docs.into_values().collect();
        let count = docs_vec.len();
        let store = self
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.replace_synced_memory_docs(&docs_vec)?;
        Ok(count)
    }

    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    pub fn trigger_shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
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

    fn attempt_lock(&self, attempt_id: &str) -> ApiResult<Arc<AsyncMutex<()>>> {
        let mut locks = self
            .attempt_locks
            .lock()
            .map_err(|_| ApiError::Internal("attempt_locks mutex poisoned".into()))?;
        Ok(locks
            .entry(attempt_id.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone())
    }

    /// Strictly serialized, crash-safe per-attempt mailbox dispatch (P0-1 & P0-2).
    ///
    /// Holds a per-attempt async mutex across:
    /// 1. Fail-closed cold-cache `inbox.jsonl` recovery (propagates I/O errors; rejects torn trailing lines).
    /// 2. Monotonic sequence allocation (`<= MAX_SAFE_JS_INT`).
    /// 3. Physical `harness.send_command().await` delivery.
    /// 4. Committing the allocated sequence only after delivery succeeds.
    pub async fn dispatch_inbox_command(
        &self,
        attempt_id: &str,
        handle: &MuxHandle,
        command: HarnessCommand,
    ) -> ApiResult<u64> {
        validate_safe_id(attempt_id, "attempt_id")?;
        let stage_dir = self.stage_dir(attempt_id)?;
        let lock = self.attempt_lock(attempt_id)?;
        let _guard = lock.lock().await;

        let current_seq = {
            let cached = {
                let map = self
                    .inbox_seqs
                    .lock()
                    .map_err(|_| ApiError::Internal("inbox_seqs mutex poisoned".into()))?;
                map.get(attempt_id).copied()
            };
            match cached {
                Some(seq) => seq,
                None => self.recover_inbox_seq_fail_closed(&stage_dir).await?,
            }
        };

        let next_seq = current_seq
            .checked_add(1)
            .filter(|&s| s <= MAX_SAFE_JS_INT)
            .ok_or_else(|| ApiError::BadRequest("inbox sequence limit reached".into()))?;

        let envelope = HarnessCommandEnvelope {
            seq: next_seq,
            cmd_id: Uuid::new_v4().to_string(),
            command,
        };

        // P0-1: Invalidate cached sequence BEFORE delivery so any ambiguous failure
        // (e.g. written to disk then flush error) forces disk recovery on the next dispatch.
        {
            let mut map = self
                .inbox_seqs
                .lock()
                .map_err(|_| ApiError::Internal("inbox_seqs mutex poisoned".into()))?;
            map.remove(attempt_id);
        }

        self.harness
            .send_command(
                self.transport.as_ref(),
                self.mux.as_ref(),
                handle,
                &stage_dir,
                &envelope,
            )
            .await?;

        {
            let mut map = self
                .inbox_seqs
                .lock()
                .map_err(|_| ApiError::Internal("inbox_seqs mutex poisoned".into()))?;
            map.insert(attempt_id.to_string(), next_seq);
        }

        Ok(next_seq)
    }

    async fn recover_inbox_seq_fail_closed(&self, stage_dir: &std::path::Path) -> ApiResult<u64> {
        let inbox_path = stage_dir.join("inbox.jsonl");
        // LocalTransport already returns Ok((0, vec![])) for NotFound; propagate real I/O errors.
        let (_, raw) = self.transport.read_from_offset(&inbox_path, 0).await?;
        if raw.is_empty() {
            return Ok(0);
        }
        let (lines, consumed) = extract_complete_lf_lines(&raw);
        if consumed != raw.len() {
            return Err(ApiError::Conflict(
                "inbox.jsonl ends with an incomplete trailing record; refusing to append over torn mailbox"
                    .into(),
            ));
        }

        let mut max_seq = 0u64;
        for line in lines {
            if line.iter().all(|b| b.is_ascii_whitespace()) {
                continue;
            }
            let val: serde_json::Value = serde_json::from_slice(line).map_err(|e| {
                ApiError::Conflict(format!("corrupt JSON record in inbox.jsonl: {e}"))
            })?;
            let seq = val.get("seq").and_then(|v| v.as_u64()).ok_or_else(|| {
                ApiError::Conflict("inbox.jsonl record missing integer `seq`".into())
            })?;
            if seq == 0 || seq > MAX_SAFE_JS_INT {
                return Err(ApiError::Conflict(format!(
                    "inbox.jsonl contains out-of-range seq `{seq}`"
                )));
            }
            max_seq = max_seq.max(seq);
        }
        Ok(max_seq)
    }

    /// Persist measured local node health into SQLite so Hub & Snapshot reflect real status (P2-17).
    pub fn update_local_node_health(&self, health: NodeHealth) -> ApiResult<()> {
        if self.demo_mode {
            return Ok(());
        }
        let store = self
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let existing = store
            .list_nodes()?
            .into_iter()
            .find(|n| n.id == NodeId::local());
        let mut node = existing.unwrap_or_else(|| Node {
            id: NodeId::local(),
            label: "Local Node (M0 Single-Node)".into(),
            transport_kind: TransportKind::Local,
            mux_kind: MuxKind::Rex,
            ssh_host: None,
            work_root: self.work_root.to_string_lossy().into_owned(),
            health: health.clone(),
        });
        node.health = health;
        store.upsert_node(&node)?;
        Ok(())
    }

    /// Ensure minimum live-mode records exist on first boot with honest unmeasured initial health.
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
                    status: NodeStatus::Offline,
                    message: Some("Unmeasured — awaiting initial health probe".into()),
                    git_available: false,
                    mux_available: false,
                    harness_available: false,
                    checked_at_ms: 0,
                },
            })?;
        }

        if store.list_plugins()?.is_empty() {
            for plugin in default_builtin_plugins() {
                store.upsert_plugin(&plugin)?;
            }
        }

        // P1 #7: Insert each missing built-in workflow persona individually so existing M0 databases
        // receive all 6 required workflow personas without overwriting user-customized records!
        let existing_persona_ids: std::collections::BTreeSet<String> =
            store.list_personas()?.into_iter().map(|p| p.id).collect();
        for persona in default_live_personas() {
            if !existing_persona_ids.contains(&persona.id) {
                store.upsert_persona(&persona)?;
            }
        }

        drop(store);
        let _ = self.sync_all_memory_roots();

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

pub fn is_terminal_attempt_status(status: StageAttemptStatus) -> bool {
    matches!(
        status,
        StageAttemptStatus::Succeeded | StageAttemptStatus::Failed | StageAttemptStatus::Aborted
    )
}

/// Returns true when the stage attempt can no longer accept automated steering —
/// including `StageVerdict::NeedsHuman` where `stageCompleted` is already latched in `factory-bridge.ts` (P1-5).
pub fn is_attempt_completed_or_terminal(attempt: &StageAttempt) -> bool {
    is_terminal_attempt_status(attempt.status) || attempt.verdict.is_some()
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

fn default_live_personas() -> Vec<ResolvedPersona> {
    let make = |id: &str,
                name: &str,
                role: &str,
                instructions: &str,
                primary: (&str, &str, ThinkingLevel)| {
        ResolvedPersona {
            id: id.into(),
            name: name.into(),
            role: role.into(),
            system_instructions: instructions.into(),
            models: vec![
                ModelSpec {
                    provider: primary.0.into(),
                    id: primary.1.into(),
                    thinking: primary.2,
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
    };
    vec![
        make(
            "staff-explorer",
            "Staff Explorer",
            "Discover affected code paths, ADRs, and constraints",
            "Inspect affected repositories, ask clarifying questions via factory_ask, emit discovery.md, and call factory_complete_stage.",
            ("anthropic", "claude-sonnet-4-6", ThinkingLevel::Medium),
        ),
        make(
            "staff-architect",
            "Staff Architect",
            "Draft minimal, boundary-safe implementation plans and interactive briefings",
            "Produce plan.md, stress-test ambiguities via factory_brief/factory_grill, and call factory_complete_stage.",
            ("anthropic", "claude-opus-4-6", ThinkingLevel::High),
        ),
        make(
            "careful-implementer",
            "Careful Implementer",
            "Execute approved plans cleanly with targeted tests",
            "Implement the approved plan in the isolated worktree, verify builds/tests, and call factory_complete_stage.",
            ("anthropic", "claude-sonnet-4-6", ThinkingLevel::High),
        ),
        make(
            "test-verifier",
            "Test Verifier",
            "Run unit and integration tests and emit test-report.json",
            "Run repository test suites, emit test-report.json, and call factory_complete_stage with pass or backtrack_implement.",
            ("anthropic", "claude-sonnet-4-6", ThinkingLevel::Medium),
        ),
        make(
            "adversarial-reviewer",
            "Adversarial Reviewer",
            "Code review, Cross-Architecture check, and Living-Docs sync",
            "Review diffs, emit review.md / arch-check.json / docs-diff.md / memory-proposals.json, and call factory_complete_stage.",
            ("openai", "gpt-6.3-astra", ThinkingLevel::High),
        ),
        make(
            "release-operator",
            "Release Operator",
            "Prepare clean PRs in topological merge order",
            "Verify git status/commits, prepare PR metadata in pr-result.json, and call factory_complete_stage.",
            ("anthropic", "claude-sonnet-4-6", ThinkingLevel::Medium),
        ),
    ]
}
