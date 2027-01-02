use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use factory_domain::*;
use factory_engine::FactoryEngine;
use factory_harness::{HarnessAdapter, PiHarnessAdapter};
use factory_memory::{
    MemoryRepository, RepoOwnerHint, RevertOutcome, execute_awareness_write_and_commit,
    execute_or_recover_awareness_revert, prepare_awareness_promotion, prepare_awareness_revert,
    scan_in_repo_memory_paths_at_default_branch_strict,
};
use factory_mux::MultiplexerAdapter;
use factory_plugins::{
    JsonRpcStdioPrPlugin, JsonRpcStdioTrackerPlugin, PluginEnvResolver, PrSensorPlugin,
    RegisteredPrPlugin, TrackerPlugin,
};
use factory_store::FactoryStore;
use factory_store::auth::AuthStore;
use factory_transport::NodeTransport;
use tokio::sync::{Mutex as AsyncMutex, RwLock as AsyncRwLock, broadcast, watch};
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};

/// Canonical collision-free MemoryDoc ID shared by full scans AND promotions (RFC-004 §8.2).
pub fn canonical_memory_doc_id(
    canonical_root: &Path,
    scope_owner_id: &str,
    layer: MemoryLayer,
    rel_path: &str,
) -> String {
    factory_memory::canonical_memory_doc_id(
        MemorySourceKind::FactoryRepo,
        canonical_root,
        scope_owner_id,
        layer,
        rel_path,
    )
}

/// Normalize a canonical promotion target lock key across equivalent path aliases (P1 #5).
pub fn canonical_memory_target_key(
    canonical_root: &Path,
    layer: MemoryLayer,
    target_slug: &str,
    target_path: &str,
) -> String {
    let norm_path = target_path
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string();
    format!(
        "{}:{:?}:{}:{}",
        canonical_root.to_string_lossy(),
        layer,
        target_slug,
        norm_path
    )
}

#[derive(Debug)]
pub enum VerifiedArtifactError {
    UnsafePath(String),
    NotFound(String),
    Truncated {
        artifact_id: String,
        max_bytes: usize,
    },
    DigestMismatch {
        artifact_id: String,
        expected: String,
        actual: String,
    },
    Transport(String),
}

impl std::fmt::Display for VerifiedArtifactError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsafePath(msg) => write!(f, "{msg}"),
            Self::NotFound(msg) => write!(f, "artifact file not found: {msg}"),
            Self::Truncated {
                artifact_id,
                max_bytes,
            } => write!(
                f,
                "artifact `{artifact_id}` exceeded complete-read bound ({max_bytes} bytes)"
            ),
            Self::DigestMismatch {
                artifact_id,
                expected,
                actual,
            } => write!(
                f,
                "artifact `{artifact_id}` content digest `{actual}` does not match recorded `{expected}`"
            ),
            Self::Transport(msg) => write!(f, "artifact transport error: {msg}"),
        }
    }
}

/// Per-gate exponential backoff state for background coordinator-gate reconciliation,
/// preventing tight 2-second retry loops on deterministic failures (e.g. invalid git branch).
#[derive(Debug, Clone)]
struct GateReconcileBackoff {
    consecutive_failures: u32,
    next_retry_at: Instant,
}

type YamlTrackerClientMap = BTreeMap<String, (bool, Arc<dyn TrackerPlugin>)>;
type PluginReposCacheMap = BTreeMap<(String, String, u32), (u64, Instant, PluginReposListResponse)>;

const PLUGIN_REPOS_CACHE_TTL: Duration = Duration::from_secs(30);
const PLUGIN_REPOS_CACHE_MAX_ENTRIES: usize = 64;

/// Captured health-test target resolved atomically under `plugin_publish_lock` (Phase D6 P1).
pub enum PluginHealthTarget {
    Pr(factory_plugins::PrPluginRegistry),
    Tracker {
        enabled: bool,
        tracker: Arc<dyn TrackerPlugin>,
    },
}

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
    /// Resolved live data/config root served by this daemon (both initialized AND legacy live modes).
    live_data_root: Mutex<Option<PathBuf>>,
    /// Active initialized local config directory (`config.yaml` present), if any.
    config_dir: Mutex<Option<PathBuf>>,
    /// Workflows loaded strictly from `<config_dir>/workflows/*.yaml` when `config_dir` is set.
    loaded_workflows: Mutex<Option<Vec<(WorkflowSpecV2, String)>>>,
    /// Separate local-only bearer token store (`~/.aifragments-factory/auth.db`, mode `0600`),
    /// never persisted inside `state.db` (RFC-006 §2.3).
    pub auth_store: Mutex<Option<AuthStore>>,
    /// When true (always enabled by real TCP servers in `cli::run_foreground`), requests lacking
    /// `ConnectInfo<SocketAddr>` fail closed with 401 instead of assuming loopback.
    pub require_peer_connect_info: AtomicBool,
    /// Serializes Persona CRUD mutations across SQLite and `<config_dir>/personas/*.yaml` write-through.
    pub persona_crud_lock: Mutex<()>,
    /// Serializes Harness Profile CRUD mutations across SQLite and `<config_dir>/harnesses/*.yaml`.
    pub harness_crud_lock: Mutex<()>,
    /// Serializes declarative Plugin Profile CRUD mutations in `<config_dir>/plugins/*.yaml` (Phase D6).
    pub plugin_crud_lock: Mutex<()>,
    /// Fast in-memory lock synchronizing atomic cross-registry publication (`pr_sensor` + `tracker`)
    /// with `/api/state`, `/api/plugins`, and `test_any_plugin` lookups so a live kind change can
    /// NEVER expose duplicate profile IDs across registries (Phase D6 P1).
    plugin_publish_lock: Mutex<()>,
    inbox_seqs: Mutex<BTreeMap<String, u64>>,
    attempt_locks: Mutex<BTreeMap<String, Arc<AsyncMutex<()>>>>,
    run_locks: Mutex<BTreeMap<String, Arc<AsyncMutex<()>>>>,
    requirement_locks: Mutex<BTreeMap<String, Arc<AsyncMutex<()>>>>,
    proposal_locks: Mutex<BTreeMap<String, Arc<AsyncMutex<()>>>>,
    memory_target_locks: Mutex<BTreeMap<String, Arc<AsyncMutex<()>>>>,
    /// Shared lazy TTL-cached `!command` / `env:VAR` resolver for local plugin profiles (Phase D6).
    plugin_env_resolver: Arc<PluginEnvResolver>,
    /// Short-TTL in-memory cache for `GET /api/plugins/{id}/repos` autocomplete queries.
    plugin_repos_cache: Mutex<PluginReposCacheMap>,
    /// Monotonic generation incremented on every plugin registry publication or invalidation so
    /// slow in-flight `pr.list_repos` RPCs can NEVER repopulate an invalidated cache (P1).
    plugin_registry_gen: std::sync::atomic::AtomicU64,
    /// Redacted summaries of declarative `kind: tracker` profiles loaded from `<config_dir>/plugins/*.yaml`.
    yaml_tracker_profiles: Mutex<Vec<PluginProfileSummary>>,
    /// Live `kind: tracker` clients loaded from `<config_dir>/plugins/*.yaml` (keyed by profile ID).
    yaml_tracker_clients: Mutex<YamlTrackerClientMap>,
    /// Immutable baseline of host-discovered external issue tracker plugins (kept separate from
    /// YAML-loaded trackers so deleting/disabling a YAML profile always restores discovered ones!).
    base_discovered_trackers: Mutex<BTreeMap<String, Arc<dyn TrackerPlugin>>>,
    /// Effective external issue tracker plugins (`base_discovered_trackers` + enabled YAML + explicit).
    tracker_plugins: Mutex<BTreeMap<String, Arc<dyn TrackerPlugin>>>,
    /// Explicit programmatically registered tracker plugins (take priority across config reloads).
    explicit_tracker_plugins: Mutex<BTreeMap<String, Arc<dyn TrackerPlugin>>>,
    /// Per-`(project_id, plugin_id, scope_key)` locks serializing cursor read -> poll -> upsert -> cursor write (P1 #4).
    tracker_sync_locks: Mutex<BTreeMap<String, Arc<AsyncMutex<()>>>>,
    /// Per-`(plugin_id, external_id, pr_url)` locks serializing read-marker + post-comment (P1 #5).
    tracker_comment_locks: Mutex<BTreeMap<String, Arc<AsyncMutex<()>>>>,
    /// Per-`(scope, gate_id)` exponential backoff for failed background gate reconciliations.
    gate_reconcile_backoff: Mutex<BTreeMap<(&'static str, String), GateReconcileBackoff>>,
    /// Ephemeral interactive harness test sessions launched from Web Hub (never creates Runs/Requirements).
    harness_tests: Mutex<BTreeMap<String, HarnessTestSession>>,
    /// Per-`test_id` async locks serializing stop/cleanup mutations.
    harness_test_locks: Mutex<BTreeMap<String, Arc<AsyncMutex<()>>>>,
    pub memory_sync_lock: Arc<AsyncRwLock<()>>,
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
        let default_plugin = if demo_mode {
            None
        } else {
            discover_configured_pr_plugin()
        };
        Self::new_with_pr_plugin_source(
            store,
            transport,
            mux,
            harness,
            work_root,
            demo_mode,
            default_plugin,
            PluginProfileSource::EnvVar,
        )
    }

    pub fn new_with_pr_plugin(
        store: FactoryStore,
        transport: Arc<dyn NodeTransport>,
        mux: Arc<dyn MultiplexerAdapter>,
        harness: Arc<PiHarnessAdapter>,
        work_root: PathBuf,
        demo_mode: bool,
        pr_plugin: Option<Arc<dyn PrSensorPlugin>>,
    ) -> Arc<Self> {
        Self::new_with_pr_plugin_source(
            store,
            transport,
            mux,
            harness,
            work_root,
            demo_mode,
            pr_plugin,
            PluginProfileSource::CliFlag,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_pr_plugin_source(
        store: FactoryStore,
        transport: Arc<dyn NodeTransport>,
        mux: Arc<dyn MultiplexerAdapter>,
        harness: Arc<PiHarnessAdapter>,
        work_root: PathBuf,
        demo_mode: bool,
        pr_plugin: Option<Arc<dyn PrSensorPlugin>>,
        pr_plugin_source: PluginProfileSource,
    ) -> Arc<Self> {
        let (events_tx, _) = broadcast::channel(512);
        let (shutdown_tx, _) = watch::channel(false);
        let mut engine = FactoryEngine::new(
            transport.clone(),
            mux.clone(),
            harness.clone(),
            work_root.clone(),
            None,
        );
        if let Some(plugin) = pr_plugin {
            engine = engine.with_pr_plugin_with_source(plugin, pr_plugin_source);
        }
        let engine = Arc::new(engine);
        let discovered_trackers = if demo_mode {
            BTreeMap::new()
        } else {
            discover_configured_tracker_plugins(None)
        };
        let recovered_harness_tests = if demo_mode {
            BTreeMap::new()
        } else {
            load_harness_tests_registry(&work_root)
        };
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
            live_data_root: Mutex::new(None),
            config_dir: Mutex::new(None),
            loaded_workflows: Mutex::new(None),
            auth_store: Mutex::new(None),
            require_peer_connect_info: AtomicBool::new(false),
            persona_crud_lock: Mutex::new(()),
            harness_crud_lock: Mutex::new(()),
            plugin_crud_lock: Mutex::new(()),
            plugin_publish_lock: Mutex::new(()),
            inbox_seqs: Mutex::new(BTreeMap::new()),
            attempt_locks: Mutex::new(BTreeMap::new()),
            run_locks: Mutex::new(BTreeMap::new()),
            requirement_locks: Mutex::new(BTreeMap::new()),
            proposal_locks: Mutex::new(BTreeMap::new()),
            memory_target_locks: Mutex::new(BTreeMap::new()),
            plugin_env_resolver: Arc::new(PluginEnvResolver::new()),
            plugin_repos_cache: Mutex::new(BTreeMap::new()),
            plugin_registry_gen: std::sync::atomic::AtomicU64::new(1),
            yaml_tracker_profiles: Mutex::new(Vec::new()),
            yaml_tracker_clients: Mutex::new(BTreeMap::new()),
            base_discovered_trackers: Mutex::new(discovered_trackers.clone()),
            tracker_plugins: Mutex::new(discovered_trackers),
            explicit_tracker_plugins: Mutex::new(BTreeMap::new()),
            tracker_sync_locks: Mutex::new(BTreeMap::new()),
            tracker_comment_locks: Mutex::new(BTreeMap::new()),
            gate_reconcile_backoff: Mutex::new(BTreeMap::new()),
            harness_tests: Mutex::new(recovered_harness_tests),
            harness_test_locks: Mutex::new(BTreeMap::new()),
            memory_sync_lock: Arc::new(AsyncRwLock::new(())),
        })
    }

    pub fn gate_reconcile_due(&self, scope: &'static str, gate_id: &str, now: Instant) -> bool {
        let Ok(guard) = self.gate_reconcile_backoff.lock() else {
            return true;
        };
        guard
            .get(&(scope, gate_id.to_string()))
            .is_none_or(|b| now >= b.next_retry_at)
    }

    pub fn record_gate_reconcile_failure(
        &self,
        scope: &'static str,
        gate_id: &str,
        now: Instant,
    ) -> Duration {
        let Ok(mut guard) = self.gate_reconcile_backoff.lock() else {
            return Duration::from_secs(4);
        };
        let entry = guard
            .entry((scope, gate_id.to_string()))
            .or_insert(GateReconcileBackoff {
                consecutive_failures: 0,
                next_retry_at: now,
            });
        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        let shift = entry.consecutive_failures.saturating_sub(1).min(4);
        let secs = (4u64 << shift).min(60);
        let delay = Duration::from_secs(secs);
        entry.next_retry_at = now + delay;
        delay
    }

    pub fn clear_gate_reconcile_backoff(&self, scope: &'static str, gate_id: &str) {
        if let Ok(mut guard) = self.gate_reconcile_backoff.lock() {
            guard.remove(&(scope, gate_id.to_string()));
        }
    }

    pub fn prune_gate_reconcile_backoff(
        &self,
        scope: &'static str,
        active_gate_ids: &BTreeSet<String>,
    ) {
        if let Ok(mut guard) = self.gate_reconcile_backoff.lock() {
            guard.retain(|(s, gid), _| *s != scope || active_gate_ids.contains(gid));
        }
    }

    /// Shared verified bounded artifact read used by BOTH HTTP `/api/artifacts/{id}/content`
    /// and watcher DAG completion reads (P0 #3 & #5).
    pub async fn read_verified_artifact(
        &self,
        artifact: &ArtifactRecord,
        max_bytes: usize,
        reject_truncated: bool,
    ) -> Result<(Vec<u8>, bool), VerifiedArtifactError> {
        let rel_within = artifact
            .rel_path
            .strip_prefix("artifacts/")
            .ok_or_else(|| {
                VerifiedArtifactError::UnsafePath(format!(
                    "artifact `{}` has unsafe relative path `{}`",
                    artifact.id, artifact.rel_path
                ))
            })?;
        let artifacts_root = self
            .stage_dir(&artifact.attempt_id)
            .map_err(|e| VerifiedArtifactError::UnsafePath(e.to_string()))?
            .join("artifacts");

        let Some((bytes, truncated)) = self
            .transport
            .read_bounded_contained_file(&artifacts_root, rel_within, max_bytes)
            .await
            .map_err(|e| VerifiedArtifactError::Transport(e.to_string()))?
        else {
            return Err(VerifiedArtifactError::NotFound(artifact.rel_path.clone()));
        };

        if truncated && reject_truncated {
            return Err(VerifiedArtifactError::Truncated {
                artifact_id: artifact.id.clone(),
                max_bytes,
            });
        }

        if !truncated {
            let actual = factory_memory::sha256_hex(&bytes);
            if actual != artifact.sha256 {
                return Err(VerifiedArtifactError::DigestMismatch {
                    artifact_id: artifact.id.clone(),
                    expected: artifact.sha256.clone(),
                    actual,
                });
            }
        }

        Ok((bytes, truncated))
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

    /// Strictly open, validate (rejecting symlinks, regular files, and invalid parents like
    /// `<regular-file>/memory`), and scan a memory root with explicit ownership hints (RFC-004 §8.2).
    pub fn validate_and_scan_memory_root_strict(
        root: &Path,
        owners: &[RepoOwnerHint],
    ) -> ApiResult<Vec<MemoryDoc>> {
        let repo = MemoryRepository::open(root)?;
        Ok(repo.scan_all_with_owners(owners)?)
    }

    /// Project creation and full sync must index shared packs from the same root only.
    pub(crate) fn scan_indexable_memory_root(
        &self,
        root: &Path,
        owners: &[RepoOwnerHint],
    ) -> ApiResult<Vec<MemoryDoc>> {
        let mut docs = Self::validate_and_scan_memory_root_strict(root, owners)?;
        let shared = self.work_root.join("memory");
        if root != shared
            && !matches!((root.canonicalize(), shared.canonicalize()), (Ok(a), Ok(b)) if a == b)
        {
            docs.retain(|doc| doc.layer != MemoryLayer::ProjectTemplate);
        }
        Ok(docs)
    }

    /// Scan one memory root if present and produce canonical owner-scoped `MemoryDoc`s.
    pub fn scan_memory_root_scoped(
        root: &Path,
        owners: &[RepoOwnerHint],
    ) -> ApiResult<Vec<MemoryDoc>> {
        if !root.exists() {
            return Ok(Vec::new());
        }
        Self::validate_and_scan_memory_root_strict(root, owners)
    }

    /// Collect stable `(project_id, project_slug, repo_id, repo_slug)` ownership hints for a memory root.
    pub fn collect_owner_hints_for_root(
        projects: &[Project],
        repositories: &[Repository],
        root: &Path,
    ) -> Vec<RepoOwnerHint> {
        let canonical_target = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let mut hints = Vec::new();
        for proj in projects {
            let proj_root = PathBuf::from(&proj.memory_root);
            let canonical_proj = std::fs::canonicalize(&proj_root).unwrap_or(proj_root);
            if canonical_proj != canonical_target {
                continue;
            }
            let proj_repos: Vec<&Repository> = repositories
                .iter()
                .filter(|r| r.project_id == proj.id)
                .collect();
            if proj_repos.is_empty() {
                hints.push(RepoOwnerHint {
                    project_id: proj.id.clone(),
                    project_slug: proj.slug.clone(),
                    repo_id: String::new(),
                    repo_slug: String::new(),
                });
            } else {
                for r in proj_repos {
                    hints.push(RepoOwnerHint {
                        project_id: proj.id.clone(),
                        project_slug: proj.slug.clone(),
                        repo_id: r.id.clone(),
                        repo_slug: r.slug.clone(),
                    });
                }
            }
        }
        hints
    }

    /// Scan the canonical memory root AND all distinct configured project memory roots under the
    /// exclusive memory sync write lock, reconciling additions/updates AND pruning deleted files
    /// without racing concurrent accepted promotions (P1 #4, #5, #9 & RFC-004 §8.2).
    pub async fn sync_all_memory_roots_locked(&self) -> ApiResult<usize> {
        let _write_guard = self.memory_sync_lock.write().await;
        self.sync_all_memory_roots_inner()
    }

    /// Synchronous startup/test helper (acquires blocking write lock when no promotions are active).
    pub fn sync_all_memory_roots(&self) -> ApiResult<usize> {
        let _write_guard = self
            .memory_sync_lock
            .try_write()
            .map_err(|_| ApiError::Conflict("memory synchronization already in progress".into()))?;
        self.sync_all_memory_roots_inner()
    }

    /// Resolve symlinks on the deepest existing ancestor so disjointness checks catch nested
    /// paths even before directories exist (and across macOS `/var` -> `/private/var` aliases).
    fn normalize_path_for_overlap_check(p: &Path) -> PathBuf {
        let mut suffix: Vec<std::ffi::OsString> = Vec::new();
        let mut cur = p.to_path_buf();
        loop {
            if let Ok(canon) = std::fs::canonicalize(&cur) {
                let mut out = canon;
                for part in suffix.into_iter().rev() {
                    out.push(part);
                }
                return out;
            }
            let Some(name) = cur.file_name().map(ToOwned::to_owned) else {
                return p.to_path_buf();
            };
            suffix.push(name);
            if !cur.pop() {
                return p.to_path_buf();
            }
        }
    }

    /// Verify that ALL distinct indexed memory roots (`work_root/memory`, every project's
    /// configured `memory_root`, plus any `extra_roots` such as a project's prior unshared custom
    /// root) are pairwise disjoint directories BEFORE opening or creating any directory on disk!
    pub fn validate_memory_roots_disjoint(
        &self,
        projects: &[Project],
        extra_roots: &[PathBuf],
    ) -> ApiResult<()> {
        let mut roots = std::collections::BTreeSet::new();
        roots.insert(self.work_root.join("memory"));
        for proj in projects {
            let p = PathBuf::from(&proj.memory_root);
            if p.is_absolute() {
                roots.insert(p);
            }
        }
        for extra in extra_roots {
            if extra.is_absolute() {
                roots.insert(extra.clone());
            }
        }

        for root in &roots {
            if root
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
            {
                return Err(ApiError::BadRequest(format!(
                    "memory root `{}` must not contain `..` traversal components",
                    root.display()
                )));
            }
        }

        let normalized_roots: Vec<(PathBuf, PathBuf)> = roots
            .iter()
            .map(|r| (r.clone(), Self::normalize_path_for_overlap_check(r)))
            .collect();
        for i in 0..normalized_roots.len() {
            for j in (i + 1)..normalized_roots.len() {
                let (raw_a, norm_a) = &normalized_roots[i];
                let (raw_b, norm_b) = &normalized_roots[j];
                if norm_a != norm_b && (norm_a.starts_with(norm_b) || norm_b.starts_with(norm_a)) {
                    return Err(ApiError::BadRequest(format!(
                        "memory root `{}` overlaps indexed memory root `{}`; configured memory roots must be disjoint directories",
                        raw_a.display(),
                        raw_b.display()
                    )));
                }
            }
        }
        Ok(())
    }

    /// Scan and strictly validate the COMPLETE prospective memory state (`work_root/memory`, every
    /// project's configured `memory_root`, AND every repository's `in_repo_memory_paths`) BEFORE
    /// committing settings or updating FTS5.
    pub fn scan_prospective_memory_docs(
        &self,
        projects: &[Project],
        repositories: &[Repository],
    ) -> ApiResult<Vec<MemoryDoc>> {
        self.scan_prospective_memory_docs_with_extra_disjoint(projects, repositories, &[])
    }

    /// Same as [`Self::scan_prospective_memory_docs`], additionally checking disjointness against
    /// `extra_disjoint_roots` (such as a sole project's previous custom root) BEFORE touching disk.
    pub fn scan_prospective_memory_docs_with_extra_disjoint(
        &self,
        projects: &[Project],
        repositories: &[Repository],
        extra_disjoint_roots: &[PathBuf],
    ) -> ApiResult<Vec<MemoryDoc>> {
        self.validate_memory_roots_disjoint(projects, extra_disjoint_roots)?;

        let mut roots = std::collections::BTreeSet::new();
        roots.insert(self.work_root.join("memory"));
        for proj in projects {
            let p = PathBuf::from(&proj.memory_root);
            if p.is_absolute() {
                roots.insert(p);
            }
        }

        let mut all_docs: BTreeMap<String, MemoryDoc> = BTreeMap::new();
        for root in roots {
            let owners = Self::collect_owner_hints_for_root(projects, repositories, &root);
            for doc in self
                .scan_indexable_memory_root(&root, &owners)
                .map_err(|e| {
                    ApiError::BadRequest(format!(
                        "memory root `{}` failed strict ownership/content validation: {e}",
                        root.display()
                    ))
                })?
            {
                all_docs.insert(doc.id.clone(), doc);
            }
        }

        // Index optional `in_repo_memory_paths` strictly from each repository's configured
        // `default_branch` Git tree (never reading unmerged feature-branch edits — P1 #12).
        // Uses strict ref resolution so a missing branch ref or non-Git directory fails preflight
        // instead of silently erasing previously indexed repository docs!
        for repo in repositories {
            if repo.in_repo_memory_paths.is_empty() || repo.local_path.trim().is_empty() {
                continue;
            }
            let repo_path = Path::new(&repo.local_path);
            if !repo_path.is_dir() {
                return Err(ApiError::BadRequest(format!(
                    "repository `{}` local checkout `{}` does not exist or is not a directory",
                    repo.slug, repo.local_path
                )));
            }
            for doc in scan_in_repo_memory_paths_at_default_branch_strict(
                repo_path,
                &repo.id,
                &repo.default_branch,
                &repo.in_repo_memory_paths,
            )
            .map_err(|e| {
                ApiError::BadRequest(format!(
                    "invalid in_repo_memory_paths for repository `{}` on branch `{}`: {e}",
                    repo.slug, repo.default_branch
                ))
            })? {
                all_docs.insert(doc.id.clone(), doc);
            }
        }

        Ok(all_docs.into_values().collect())
    }

    fn sync_all_memory_roots_inner(&self) -> ApiResult<usize> {
        let (projects, repositories) = {
            let store = self
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            (store.list_projects()?, store.list_repositories()?)
        };

        let docs_vec = self.scan_prospective_memory_docs(&projects, &repositories)?;
        let count = docs_vec.len();
        let store = self
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.replace_synced_memory_docs(&docs_vec)?;
        Ok(count)
    }

    /// Resolve `(memory_root, target_slug, scope_owner_id)` for a durable promotion or awareness event
    /// strictly scoped to its originating project (P1 #4 & P1 #10).
    /// Resolve the authoritative `(memory_root, target_slug, scope_owner_id, effective_target_path)`
    /// for a memory proposal / awareness event.
    ///
    /// For single-repo projects where `project.slug == repo.slug`, an unambiguous legacy path
    /// `repos/<repo_slug>/<rel>` (whose `<rel>` does not collide with another repo under `orig_proj`
    /// or another project's namespace) is cleanly upgraded to canonical project-qualified
    /// `repos/<project_slug>/<repo_slug>/<rel>` so `scan_memory_root` never sees an ambiguous
    /// direct file under `repos/<project_slug>/`. Cross-project collisions still fail closed (409).
    pub fn resolve_memory_target_context(
        &self,
        run_id: &str,
        target_layer: MemoryLayer,
        scope_id: &str,
        target_path: &str,
    ) -> ApiResult<(String, String, String, String)> {
        let store = self
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let runs = store.list_runs()?;
        let reqs = store.list_requirements()?;
        let projects = store.list_projects()?;
        let repos = store.list_repositories()?;

        let project = runs
            .iter()
            .find(|r| r.id == run_id)
            .and_then(|r| reqs.iter().find(|req| req.id == r.requirement_id))
            .and_then(|req| projects.iter().find(|p| p.id == req.project_id))
            .cloned();

        // Shared packs are indexed only from the coordinator's memory root.
        if target_layer == MemoryLayer::ProjectTemplate {
            validate_safe_id(scope_id, "scope_id")?;
        }
        let mem_root = project
            .as_ref()
            .filter(|_| target_layer != MemoryLayer::ProjectTemplate)
            .map(|p| p.memory_root.clone())
            .unwrap_or_else(|| self.work_root.join("memory").to_string_lossy().into_owned());

        let (slug, owner_id, effective_target_path) = match target_layer {
            MemoryLayer::Global => (
                "global".to_string(),
                "global".to_string(),
                target_path.to_string(),
            ),
            MemoryLayer::Project => {
                // P1 #10: Strictly require originating project and refuse foreign project IDs/slugs!
                let Some(ref orig_proj) = project else {
                    return Err(ApiError::BadRequest(format!(
                        "cannot resolve originating project for run `{run_id}`"
                    )));
                };
                if orig_proj.id != scope_id && orig_proj.slug != scope_id {
                    return Err(ApiError::BadRequest(format!(
                        "project memory target `{scope_id}` does not match originating project `{}`",
                        orig_proj.id
                    )));
                }
                (
                    orig_proj.slug.clone(),
                    orig_proj.id.clone(),
                    target_path.to_string(),
                )
            }
            MemoryLayer::Repository => {
                // P1 #10: Require originating project and resolve Repository EXCLUSIVELY within it!
                let Some(ref orig_proj) = project else {
                    return Err(ApiError::BadRequest(format!(
                        "cannot resolve originating project for run `{run_id}`"
                    )));
                };
                let matched_repo = repos.iter().find(|r| {
                    r.project_id == orig_proj.id && (r.id == scope_id || r.slug == scope_id)
                });
                let Some(repo) = matched_repo else {
                    return Err(ApiError::BadRequest(format!(
                        "repository `{scope_id}` does not belong to originating project `{}`",
                        orig_proj.id
                    )));
                };
                let norm_path = target_path.replace('\\', "/");
                let qualified_prefix = format!("repos/{}/{}/", orig_proj.slug, repo.slug);
                if norm_path.starts_with(&qualified_prefix) {
                    (
                        format!("{}/{}", orig_proj.slug, repo.slug),
                        repo.id.clone(),
                        norm_path,
                    )
                } else {
                    let owners_on_root =
                        Self::collect_owner_hints_for_root(&projects, &repos, Path::new(&mem_root));
                    let legacy_prefix = format!("repos/{}/", repo.slug);
                    let foreign_proj_collision = owners_on_root.iter().any(|h| {
                        !h.project_slug.is_empty()
                            && h.project_id != orig_proj.id
                            && h.project_slug == repo.slug
                    });
                    // Auto-canonicalize legacy `repos/<slug>/<file>` when `orig_proj.slug == repo.slug`
                    // (the common single-repo case!) provided `<file>`'s first segment is not another
                    // repo slug under `orig_proj` and no foreign project shares that slug.
                    if orig_proj.slug == repo.slug
                        && !foreign_proj_collision
                        && let Some(rest) = norm_path.strip_prefix(&legacy_prefix)
                        && !rest.is_empty()
                    {
                        let first_rest_seg = rest.split('/').next().unwrap_or("");
                        let rest_matches_sibling_repo = repos.iter().any(|r| {
                            r.project_id == orig_proj.id
                                && r.id != repo.id
                                && r.slug == first_rest_seg
                        });
                        if !rest_matches_sibling_repo {
                            return Ok((
                                mem_root,
                                format!("{}/{}", orig_proj.slug, repo.slug),
                                repo.id.clone(),
                                format!("repos/{}/{}/{rest}", orig_proj.slug, repo.slug),
                            ));
                        }
                    }

                    let same_slug_count = owners_on_root
                        .iter()
                        .filter(|h| h.repo_slug == repo.slug)
                        .count();
                    // P1 #1: Reject legacy `repos/<repo_slug>/...` whenever `<repo_slug>` ALSO
                    // collides with ANY project slug on the same memory root (prevents writing into
                    // another project's qualified namespace `repos/<other_project>/<other_repo>/...`)!
                    let collides_with_project_slug = owners_on_root
                        .iter()
                        .any(|h| !h.project_slug.is_empty() && h.project_slug == repo.slug);
                    if same_slug_count != 1 || collides_with_project_slug {
                        return Err(ApiError::Conflict(format!(
                            "legacy repository memory path `{target_path}` is ambiguous or collides with a project namespace under `{mem_root}`; use project-qualified `repos/{}/{}/...`",
                            orig_proj.slug, repo.slug
                        )));
                    }
                    (repo.slug.clone(), repo.id.clone(), norm_path)
                }
            }
            MemoryLayer::ProjectTemplate | MemoryLayer::WorkflowType | MemoryLayer::Persona => (
                scope_id.to_string(),
                scope_id.to_string(),
                target_path.to_string(),
            ),
            MemoryLayer::Task => {
                return Err(ApiError::BadRequest(
                    "Ephemeral Task memory cannot be promoted directly as a durable target layer"
                        .into(),
                ));
            }
        };

        Ok((mem_root, slug, owner_id, effective_target_path))
    }

    /// Resolve `(memory_root, target_slug, scope_owner_id, canonical_rel_path)` for manual
    /// Factory Memory note creation/editing (`POST /api/memory/docs`), auto-prefixing shorthand
    /// filenames like `invariants.md` into the canonical layer/scope namespace while strictly
    /// rejecting cross-layer prefix mismatches and unknown projects/repos.
    pub fn resolve_manual_memory_doc_target(
        &self,
        req: &UpsertMemoryDocRequest,
    ) -> ApiResult<(String, String, String, String)> {
        if !req.layer.is_durable() {
            return Err(ApiError::BadRequest(
                "Ephemeral Task memory cannot be created or edited as a durable Factory Memory note"
                    .into(),
            ));
        }

        // P0 #2 & P1 #2: When `doc_id` is supplied (even if blank — fail closed!), resolve the
        // EXACT indexed `MemoryDoc` and its hash-matched canonical `memory_root` + `target_slug`!
        if let Some(raw_doc_id) = req.doc_id.as_deref() {
            let raw_doc_id = raw_doc_id.trim();
            validate_safe_id(raw_doc_id, "doc_id")?;
            if !req.overwrite {
                return Err(ApiError::BadRequest(
                    "editing an existing memory note by doc_id requires overwrite=true".into(),
                ));
            }
            let existing = {
                let store = self
                    .store
                    .lock()
                    .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                store
                    .list_memory_docs()?
                    .into_iter()
                    .find(|d| d.id == raw_doc_id)
                    .ok_or_else(|| ApiError::NotFound(format!("memory_doc `{raw_doc_id}`")))?
            };
            let norm_req_rel = req.rel_path.trim().replace('\\', "/");
            let norm_existing_rel = existing.rel_path.replace('\\', "/");
            if existing.layer != req.layer
                || existing.scope_id != req.scope_id.trim()
                || norm_existing_rel != norm_req_rel
            {
                return Err(ApiError::BadRequest(format!(
                    "edit request (layer={:?}, scope={}, rel_path={}) does not match indexed memory_doc `{raw_doc_id}`",
                    req.layer,
                    req.scope_id.trim(),
                    norm_req_rel
                )));
            }
            let (mem_root, target_slug) = self.resolve_existing_memory_doc_location(&existing)?;
            return Ok((mem_root, target_slug, existing.scope_id, norm_existing_rel));
        }

        let raw_rel = req.rel_path.trim().replace('\\', "/");
        if raw_rel.is_empty() || raw_rel.starts_with('/') {
            return Err(ApiError::BadRequest(
                "rel_path must be a non-empty relative path (e.g. `invariants.md`)".into(),
            ));
        }
        let (projects, repos) = {
            let store = self
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            (store.list_projects()?, store.list_repositories()?)
        };

        let explicit_project = match req
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(pid) => Some(
                projects
                    .iter()
                    .find(|p| p.id == pid || p.slug == pid)
                    .ok_or_else(|| ApiError::BadRequest(format!("unknown project_id `{pid}`")))?,
            ),
            None => None,
        };
        let default_mem_root = explicit_project
            .map(|p| p.memory_root.clone())
            .unwrap_or_else(|| self.work_root.join("memory").to_string_lossy().into_owned());

        let scope = req.scope_id.trim();
        let (mem_root, target_slug, scope_owner_id, expected_prefix) = match req.layer {
            MemoryLayer::Global => {
                if scope != "global" {
                    return Err(ApiError::BadRequest(
                        "global memory notes must use scope_id `global`".into(),
                    ));
                }
                (
                    default_mem_root,
                    "global".to_string(),
                    "global".to_string(),
                    "global/".to_string(),
                )
            }
            MemoryLayer::Project => {
                let proj = projects
                    .iter()
                    .find(|p| p.id == scope || p.slug == scope)
                    .ok_or_else(|| {
                        ApiError::BadRequest(format!("unknown project scope `{scope}`"))
                    })?;
                (
                    proj.memory_root.clone(),
                    proj.slug.clone(),
                    proj.id.clone(),
                    format!("projects/{}/", proj.slug),
                )
            }
            MemoryLayer::Repository => {
                let matched_repos: Vec<&Repository> = repos
                    .iter()
                    .filter(|r| {
                        let scope_ok = r.id == scope || r.slug == scope;
                        let proj_ok = explicit_project.is_none_or(|p| r.project_id == p.id);
                        scope_ok && proj_ok
                    })
                    .collect();
                if matched_repos.is_empty() {
                    return Err(ApiError::BadRequest(format!(
                        "unknown repository scope `{scope}`"
                    )));
                }
                if matched_repos.len() > 1 {
                    return Err(ApiError::BadRequest(format!(
                        "repository slug `{scope}` matches multiple projects — pass repository ID or project_id"
                    )));
                }
                let repo = matched_repos[0];
                let proj = projects
                    .iter()
                    .find(|p| p.id == repo.project_id)
                    .ok_or_else(|| {
                        ApiError::BadRequest(format!(
                            "owning project `{}` for repository `{}` not found",
                            repo.project_id, repo.id
                        ))
                    })?;
                let qualified_slug = format!("{}/{}", proj.slug, repo.slug);
                (
                    proj.memory_root.clone(),
                    qualified_slug.clone(),
                    repo.id.clone(),
                    format!("repos/{qualified_slug}/"),
                )
            }
            MemoryLayer::ProjectTemplate => {
                validate_safe_id(scope, "scope_id")?;
                (
                    self.work_root.join("memory").to_string_lossy().into_owned(),
                    scope.to_owned(),
                    scope.to_owned(),
                    format!("templates/projects/{scope}/"),
                )
            }
            MemoryLayer::WorkflowType => {
                validate_safe_id(scope, "scope_id")?;
                (
                    default_mem_root,
                    scope.to_string(),
                    scope.to_string(),
                    format!("workflows/{scope}/"),
                )
            }
            MemoryLayer::Persona => {
                validate_safe_id(scope, "scope_id")?;
                (
                    default_mem_root,
                    scope.to_string(),
                    scope.to_string(),
                    format!("personas/{scope}/"),
                )
            }
            MemoryLayer::Task => unreachable!(),
        };

        const KNOWN_LAYER_PREFIXES: &[&str] = &[
            "global/",
            "projects/",
            "templates/",
            "repos/",
            "workflows/",
            "personas/",
        ];
        let canonical_rel_path = if raw_rel.starts_with(&expected_prefix) {
            raw_rel
        } else if KNOWN_LAYER_PREFIXES.iter().any(|p| raw_rel.starts_with(p)) {
            return Err(ApiError::BadRequest(format!(
                "rel_path `{raw_rel}` does not match expected prefix `{expected_prefix}` for layer `{:?}`",
                req.layer
            )));
        } else {
            format!("{expected_prefix}{raw_rel}")
        };

        Ok((mem_root, target_slug, scope_owner_id, canonical_rel_path))
    }

    /// Resolve the exact `(memory_root, target_slug)` on disk for an existing indexed
    /// `MemorySourceKind::FactoryRepo` document so `DELETE /api/memory/docs/{id}` targets the
    /// exact root whose canonical hash produced `doc.id`.
    pub fn resolve_existing_memory_doc_location(
        &self,
        doc: &MemoryDoc,
    ) -> ApiResult<(String, String)> {
        if doc.source_kind != MemorySourceKind::FactoryRepo {
            return Err(ApiError::BadRequest(
                "only Factory Memory repo documents can be deleted (in-repo docs are read-only)"
                    .into(),
            ));
        }
        if !doc.layer.is_durable() {
            return Err(ApiError::BadRequest(
                "ephemeral Task memory documents cannot be deleted via this endpoint".into(),
            ));
        }

        let (projects, repos) = {
            let store = self
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            (store.list_projects()?, store.list_repositories()?)
        };

        let target_slug = match doc.layer {
            MemoryLayer::Global => "global".to_string(),
            MemoryLayer::Project => {
                let proj = projects
                    .iter()
                    .find(|p| p.id == doc.scope_id || p.slug == doc.scope_id)
                    .ok_or_else(|| {
                        ApiError::NotFound(format!("project scope `{}`", doc.scope_id))
                    })?;
                proj.slug.clone()
            }
            MemoryLayer::Repository => {
                let repo = repos
                    .iter()
                    .find(|r| r.id == doc.scope_id || r.slug == doc.scope_id)
                    .ok_or_else(|| {
                        ApiError::NotFound(format!("repository scope `{}`", doc.scope_id))
                    })?;
                let norm = doc.rel_path.replace('\\', "/");
                if let Some(proj) = projects.iter().find(|p| p.id == repo.project_id) {
                    let qualified_prefix = format!("repos/{}/{}/", proj.slug, repo.slug);
                    if norm.starts_with(&qualified_prefix) {
                        format!("{}/{}", proj.slug, repo.slug)
                    } else {
                        repo.slug.clone()
                    }
                } else {
                    repo.slug.clone()
                }
            }
            MemoryLayer::ProjectTemplate => {
                validate_safe_id(&doc.scope_id, "scope_id")?;
                doc.scope_id.clone()
            }
            MemoryLayer::WorkflowType | MemoryLayer::Persona => doc.scope_id.clone(),
            MemoryLayer::Task => unreachable!(),
        };

        // Collect all candidate roots (`default work_root/memory` + every project's `memory_root`)
        // and select the exact canonical root matching `doc.id`.
        let mut candidate_roots: Vec<String> = Vec::new();
        let default_root = self.work_root.join("memory").to_string_lossy().into_owned();
        candidate_roots.push(default_root.clone());
        for p in &projects {
            if doc.layer != MemoryLayer::ProjectTemplate
                && !candidate_roots.contains(&p.memory_root)
            {
                candidate_roots.push(p.memory_root.clone());
            }
        }
        for root_str in &candidate_roots {
            // Strictly probe ALREADY-EXISTING non-symlink directories (never call
            // `MemoryRepository::open`, which creates missing directories via `create_dir_all`!).
            let Ok(meta) = std::fs::symlink_metadata(root_str) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_dir() {
                continue;
            }
            let Ok(canon_root) = std::fs::canonicalize(root_str) else {
                continue;
            };
            let expected_id =
                canonical_memory_doc_id(&canon_root, &doc.scope_id, doc.layer, &doc.rel_path);
            if expected_id == doc.id {
                return Ok((root_str.clone(), target_slug));
            }
        }

        // P0 #1: NEVER fall back to another memory root when no canonical root matches `doc.id`
        // (prevents deleting or overwriting an unrelated same-path document in another root!).
        Err(ApiError::Conflict(format!(
            "cannot locate canonical memory root matching indexed memory_doc `{}` (`{}`); refusing to modify another memory root",
            doc.id, doc.rel_path
        )))
    }

    /// Execute a full durable `auto_with_awareness` promotion:
    /// 1. Hold `memory_sync_lock.read()` + canonical `memory_target_lock`.
    /// 2. Prepare & persist `PendingWrite` journal row BEFORE touching disk.
    /// 3. Write delimited block & isolate Git commit (`Factory-Op`).
    /// 4. Atomically finalize `Indexed` + upsert FTS5 `MemoryDoc` (P1 #4).
    pub async fn apply_awareness_promotion_durable(
        &self,
        proposal: &MemoryProposal,
        persona_id: Option<String>,
        change_id: Option<String>,
        effective_policy: MemoryGovernancePolicy,
    ) -> ApiResult<MemoryAwarenessEvent> {
        // Acquire shared memory_sync_lock BEFORE resolving project memory_root so a concurrent
        // settings change cannot shift the target root between resolution and write!
        let _sync_read = self.memory_sync_lock.read().await;
        let (mem_root, target_slug, scope_owner_id, effective_target_path) = self
            .resolve_memory_target_context(
                &proposal.run_id,
                proposal.target_layer,
                &proposal.scope_id,
                &proposal.target_path,
            )?;
        let mut canonical_proposal = proposal.clone();
        canonical_proposal.target_path = effective_target_path.clone();
        let mem_repo = MemoryRepository::open(&mem_root)?;
        let canonical_root = mem_repo.root().to_path_buf();
        let target_key = canonical_memory_target_key(
            &canonical_root,
            canonical_proposal.target_layer,
            &target_slug,
            &effective_target_path,
        );
        let target_lock = self.memory_target_lock(&target_key)?;
        let _target_guard = target_lock.lock().await;

        let op_id = format!("op-{}", Uuid::new_v4().simple());
        let prepared = prepare_awareness_promotion(
            &mem_repo,
            &canonical_proposal,
            &target_slug,
            &scope_owner_id,
            op_id.clone(),
            effective_policy,
        )?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut ev = MemoryAwarenessEvent {
            id: format!("aw-{}", Uuid::new_v4().simple()),
            operation_id: op_id,
            revert_operation_id: None,
            proposal_id: canonical_proposal.id.clone(),
            run_id: canonical_proposal.run_id.clone(),
            change_id,
            persona_id,
            target_layer: canonical_proposal.target_layer,
            scope_id: scope_owner_id.clone(),
            rel_path: effective_target_path,
            before_file_sha256: prepared.before_file_sha256.clone(),
            after_file_sha256: None,
            revert_expected_file_sha256: None,
            promoted_block_sha256: prepared.promoted_block_sha256.clone(),
            edited_block_sha256: None,
            commit_sha: None,
            revert_commit_sha: None,
            diff_markdown: proposal.diff_markdown.clone(),
            status: MemoryAwarenessStatus::PendingWrite,
            created_at_ms: now_ms,
            acknowledged_at_ms: None,
            reverted_at_ms: None,
        };
        {
            let store = self
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            store.upsert_memory_awareness_event(&ev)?;
        }

        let applied = execute_awareness_write_and_commit(&mem_repo, &prepared)?;
        {
            let store = self
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            store.finalize_awareness_promotion_and_upsert_doc(
                &ev.id,
                &applied.commit_sha,
                &applied.after_file_sha256,
                &applied.doc,
            )?;
        }
        ev.status = MemoryAwarenessStatus::Indexed;
        ev.commit_sha = Some(applied.commit_sha);
        ev.after_file_sha256 = Some(applied.after_file_sha256);
        Ok(ev)
    }

    /// Execute a durable, conflict-safe, crash-idempotent 1-click Awareness Revert holding
    /// `memory_sync_lock.read()` + canonical `memory_target_lock` across prepare, persist, and execute (P1 #4 & #6).
    pub async fn revert_awareness_event_durable(
        &self,
        event_id: &str,
    ) -> ApiResult<MemoryAwarenessEvent> {
        let initial_ev = {
            let store = self
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            store
                .list_memory_awareness_events()?
                .into_iter()
                .find(|e| e.id == event_id)
                .ok_or_else(|| ApiError::NotFound(format!("memory_awareness_event `{event_id}`")))?
        };
        if initial_ev.status == MemoryAwarenessStatus::Reverted {
            return Ok(initial_ev);
        }

        // Acquire shared memory_sync_lock BEFORE resolving project memory_root so a concurrent
        // settings change cannot shift the target root between resolution and revert!
        let _sync_read = self.memory_sync_lock.read().await;
        let (mem_root, target_slug, scope_owner_id, effective_rel_path) = self
            .resolve_memory_target_context(
                &initial_ev.run_id,
                initial_ev.target_layer,
                &initial_ev.scope_id,
                &initial_ev.rel_path,
            )?;
        let mem_repo = MemoryRepository::open(&mem_root)?;
        let canonical_root = mem_repo.root().to_path_buf();
        let target_key = canonical_memory_target_key(
            &canonical_root,
            initial_ev.target_layer,
            &target_slug,
            &effective_rel_path,
        );
        let target_lock = self.memory_target_lock(&target_key)?;
        let _target_guard = target_lock.lock().await;

        // P1 #4: Reload freshly AFTER acquiring target lock so concurrent Reverts return idempotent Reverted!
        let mut ev = {
            let store = self
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            store
                .list_memory_awareness_events()?
                .into_iter()
                .find(|e| e.id == event_id)
                .ok_or_else(|| ApiError::NotFound(format!("memory_awareness_event `{event_id}`")))?
        };
        if ev.status == MemoryAwarenessStatus::Reverted {
            return Ok(ev);
        }
        // Keep reloaded event's `rel_path` aligned with the canonicalized effective path so a
        // pre-existing legacy journal row can always revert cleanly against `target_slug` (P1)!
        ev.rel_path = effective_rel_path.clone();

        if ev.status != MemoryAwarenessStatus::Reverting || ev.revert_operation_id.is_none() {
            let rev_op_id = ev
                .revert_operation_id
                .clone()
                .unwrap_or_else(|| format!("revop-{}", Uuid::new_v4().simple()));
            match prepare_awareness_revert(&mem_repo, &ev, &target_slug, rev_op_id)? {
                Ok(prep) => {
                    {
                        let store = self
                            .store
                            .lock()
                            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                        store.mark_awareness_reverting(
                            &ev.id,
                            &prep.revert_operation_id,
                            &prep.revert_expected_file_sha256,
                        )?;
                    }
                    ev.status = MemoryAwarenessStatus::Reverting;
                    ev.revert_operation_id = Some(prep.revert_operation_id);
                    ev.revert_expected_file_sha256 = Some(prep.revert_expected_file_sha256);
                }
                Err(_) => {
                    let store = self
                        .store
                        .lock()
                        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                    let changed = store.mark_awareness_revert_conflict(&ev.id)?;
                    if changed {
                        ev.status = MemoryAwarenessStatus::RevertConflict;
                    } else if let Some(fresh) = store
                        .list_memory_awareness_events()?
                        .into_iter()
                        .find(|e| e.id == event_id)
                    {
                        return Ok(fresh);
                    }
                    return Ok(ev);
                }
            }
        }

        let outcome =
            execute_or_recover_awareness_revert(&mem_repo, &ev, &target_slug, &scope_owner_id)?;
        let outcome = match outcome {
            RevertOutcome::NeedsReprepare {
                updated_expected_file_sha256,
            } => {
                let rev_op = ev.revert_operation_id.clone().unwrap_or_default();
                {
                    let store = self
                        .store
                        .lock()
                        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                    store.mark_awareness_reverting(
                        &ev.id,
                        &rev_op,
                        &updated_expected_file_sha256,
                    )?;
                }
                ev.revert_expected_file_sha256 = Some(updated_expected_file_sha256);
                execute_or_recover_awareness_revert(&mem_repo, &ev, &target_slug, &scope_owner_id)?
            }
            other => other,
        };

        let now_ms = chrono::Utc::now().timestamp_millis();
        match outcome {
            RevertOutcome::AlreadyReverted { commit_sha } => {
                ev.status = MemoryAwarenessStatus::Reverted;
                ev.revert_commit_sha = commit_sha;
                Ok(ev)
            }
            RevertOutcome::Reverted {
                doc,
                revert_commit_sha,
            } => {
                let store = self
                    .store
                    .lock()
                    .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                store.finalize_awareness_revert_and_upsert_doc(
                    &ev.id,
                    &revert_commit_sha,
                    now_ms,
                    &doc,
                )?;
                ev.status = MemoryAwarenessStatus::Reverted;
                ev.revert_commit_sha = Some(revert_commit_sha);
                ev.reverted_at_ms = Some(now_ms);
                Ok(ev)
            }
            RevertOutcome::Conflict { .. } | RevertOutcome::NeedsReprepare { .. } => {
                let store = self
                    .store
                    .lock()
                    .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                store.mark_awareness_revert_conflict(&ev.id)?;
                ev.status = MemoryAwarenessStatus::RevertConflict;
                Ok(ev)
            }
        }
    }

    /// Startup recovery for any `PendingWrite` or `Reverting` awareness journal rows left behind by
    /// a daemon crash between Git commit / atomic write and SQLite finalization (P1 #4 & RFC-004 §8.3).
    pub async fn reconcile_pending_awareness_events(&self) -> ApiResult<usize> {
        if self.demo_mode {
            return Ok(0);
        }
        let pending = {
            let store = self
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            store.list_pending_awareness_recovery_events()?
        };
        let mut recovered = 0usize;
        for ev in pending {
            match ev.status {
                MemoryAwarenessStatus::PendingWrite => {
                    let proposal = {
                        let store = self
                            .store
                            .lock()
                            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                        store
                            .list_memory_proposals()?
                            .into_iter()
                            .find(|p| p.id == ev.proposal_id)
                    };
                    let Some(proposal) = proposal else {
                        tracing::warn!(
                            operation_id = %ev.operation_id,
                            event_id = %ev.id,
                            proposal_id = %ev.proposal_id,
                            "awareness recovery failed permanently: source proposal missing"
                        );
                        self.mark_awareness_failed_strict(&ev.id)?;
                        continue;
                    };
                    // Acquire shared memory_sync_lock BEFORE resolving project memory_root so a
                    // concurrent settings update cannot race recovery target resolution!
                    let _sync_read = self.memory_sync_lock.read().await;
                    let (mem_root, target_slug, scope_owner_id, effective_rel_path) = match self
                        .resolve_memory_target_context(
                            &ev.run_id,
                            ev.target_layer,
                            &ev.scope_id,
                            &ev.rel_path,
                        ) {
                        Ok(ctx) => ctx,
                        Err(err) => {
                            let permanent = is_permanent_api_error(&err);
                            tracing::warn!(
                                operation_id = %ev.operation_id,
                                event_id = %ev.id,
                                permanent,
                                error = %err,
                                "awareness recovery target resolution error"
                            );
                            if permanent {
                                self.mark_awareness_failed_strict(&ev.id)?;
                            }
                            continue;
                        }
                    };
                    let mem_repo = match MemoryRepository::open(&mem_root) {
                        Ok(r) => r,
                        Err(err) => {
                            let permanent = is_permanent_memory_error(&err);
                            tracing::warn!(
                                operation_id = %ev.operation_id,
                                event_id = %ev.id,
                                memory_root = %mem_root,
                                permanent,
                                error = %err,
                                "awareness recovery failed opening memory root"
                            );
                            if permanent {
                                self.mark_awareness_failed_strict(&ev.id)?;
                            }
                            continue;
                        }
                    };
                    let canonical_root = mem_repo.root().to_path_buf();
                    let mut canonical_proposal = proposal.clone();
                    canonical_proposal.target_path = effective_rel_path.clone();
                    let target_key = canonical_memory_target_key(
                        &canonical_root,
                        ev.target_layer,
                        &target_slug,
                        &effective_rel_path,
                    );
                    let target_lock = self.memory_target_lock(&target_key)?;
                    let _target_guard = target_lock.lock().await;
                    let prepared = match prepare_awareness_promotion(
                        &mem_repo,
                        &canonical_proposal,
                        &target_slug,
                        &scope_owner_id,
                        ev.operation_id.clone(),
                        MemoryGovernancePolicy::AutoWithAwareness,
                    ) {
                        Ok(p) => p,
                        Err(err) => {
                            // P1 #3: Separate deterministic validation/governance errors from retryable I/O!
                            let permanent = is_permanent_memory_error(&err);
                            tracing::warn!(
                                operation_id = %ev.operation_id,
                                event_id = %ev.id,
                                permanent,
                                error = %err,
                                "awareness recovery preparation error"
                            );
                            if permanent {
                                self.mark_awareness_failed_strict(&ev.id)?;
                            }
                            continue;
                        }
                    };
                    match execute_awareness_write_and_commit(&mem_repo, &prepared) {
                        Ok(applied) => {
                            let store = self
                                .store
                                .lock()
                                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                            store.finalize_awareness_promotion_and_upsert_doc(
                                &ev.id,
                                &applied.commit_sha,
                                &applied.after_file_sha256,
                                &applied.doc,
                            )?;
                            recovered += 1;
                        }
                        Err(err) => {
                            let permanent = is_permanent_memory_error(&err);
                            tracing::warn!(
                                operation_id = %ev.operation_id,
                                event_id = %ev.id,
                                permanent,
                                error = %err,
                                "awareness recovery execute error"
                            );
                            if permanent {
                                self.mark_awareness_failed_strict(&ev.id)?;
                            }
                        }
                    }
                }
                MemoryAwarenessStatus::Reverting => {
                    match self.revert_awareness_event_durable(&ev.id).await {
                        Ok(_) => recovered += 1,
                        Err(err) => {
                            let permanent = is_permanent_api_error(&err);
                            tracing::warn!(
                                operation_id = ?ev.revert_operation_id,
                                event_id = %ev.id,
                                permanent,
                                error = %err,
                                "awareness revert recovery failed"
                            );
                            if permanent {
                                self.mark_awareness_failed_strict(&ev.id)?;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(recovered)
    }

    fn mark_awareness_failed_strict(&self, event_id: &str) -> ApiResult<()> {
        let store = self
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.mark_awareness_failed(event_id)?;
        Ok(())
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
        if let Ok(store) = self.store.lock()
            && let Ok(attempts) = store.list_stage_attempts(None)
            && let Some(att) = attempts.into_iter().find(|a| a.id == attempt_id)
            && let Ok(runs) = store.list_runs()
            && let Some(run) = runs.into_iter().find(|r| r.id == att.run_id)
            && let Some(pinned) = run
                .pinned_work_root
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            return Ok(PathBuf::from(pinned).join("stages").join(attempt_id));
        }
        Ok(self.stages_root().join(attempt_id))
    }

    pub fn harness_tests_root(&self) -> PathBuf {
        self.work_root.join("harness-tests")
    }

    pub fn harness_tests_registry_path(&self) -> PathBuf {
        self.harness_tests_root().join("registry.json")
    }

    pub fn harness_test_dir(&self, test_id: &str) -> ApiResult<PathBuf> {
        validate_safe_id(test_id, "test_id")?;
        Ok(self.harness_tests_root().join(test_id))
    }

    pub fn harness_test_lock(&self, test_id: &str) -> ApiResult<Arc<AsyncMutex<()>>> {
        let mut locks = self
            .harness_test_locks
            .lock()
            .map_err(|_| ApiError::Internal("harness_test_locks mutex poisoned".into()))?;
        Ok(locks
            .entry(test_id.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone())
    }

    fn persist_harness_tests_locked(
        &self,
        map: &BTreeMap<String, HarnessTestSession>,
    ) -> ApiResult<()> {
        if self.demo_mode {
            return Ok(());
        }
        save_harness_tests_registry(&self.work_root, map).map_err(|err| {
            ApiError::Internal(format!("failed to persist harness tests registry: {err}"))
        })
    }

    pub fn insert_harness_test(&self, session: HarnessTestSession) -> ApiResult<()> {
        let mut guard = self
            .harness_tests
            .lock()
            .map_err(|_| ApiError::Internal("harness_tests mutex poisoned".into()))?;
        let mut candidate = guard.clone();
        candidate.insert(session.id.clone(), session);
        // Keep bounded memory by pruning oldest Stopped sessions when exceeding 50 entries.
        const MAX_TRACKED_HARNESS_TESTS: usize = 50;
        if candidate.len() > MAX_TRACKED_HARNESS_TESTS {
            let mut stopped: Vec<(i64, String)> = candidate
                .values()
                .filter(|s| s.status == HarnessTestStatus::Stopped)
                .map(|s| (s.started_at_ms, s.id.clone()))
                .collect();
            stopped.sort_by_key(|(ts, _)| *ts);
            let excess = candidate.len().saturating_sub(MAX_TRACKED_HARNESS_TESTS);
            for (_, id) in stopped.into_iter().take(excess) {
                candidate.remove(&id);
            }
        }
        self.persist_harness_tests_locked(&candidate)?;
        *guard = candidate;
        Ok(())
    }

    pub fn get_harness_test(&self, id: &str) -> ApiResult<Option<HarnessTestSession>> {
        let guard = self
            .harness_tests
            .lock()
            .map_err(|_| ApiError::Internal("harness_tests mutex poisoned".into()))?;
        Ok(guard.get(id).cloned())
    }

    pub fn list_harness_tests(&self) -> ApiResult<Vec<HarnessTestSession>> {
        let guard = self
            .harness_tests
            .lock()
            .map_err(|_| ApiError::Internal("harness_tests mutex poisoned".into()))?;
        let mut sessions: Vec<HarnessTestSession> = guard.values().cloned().collect();
        sessions.sort_by(|a, b| {
            b.started_at_ms
                .cmp(&a.started_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(sessions)
    }

    pub fn update_harness_test_status(
        &self,
        id: &str,
        status: HarnessTestStatus,
        exit_code: Option<i32>,
        ended_at_ms: Option<i64>,
    ) -> ApiResult<Option<HarnessTestSession>> {
        let mut guard = self
            .harness_tests
            .lock()
            .map_err(|_| ApiError::Internal("harness_tests mutex poisoned".into()))?;
        if !guard.contains_key(id) {
            return Ok(None);
        }
        let mut candidate = guard.clone();
        let entry = candidate.get_mut(id).expect("checked contains_key");
        entry.status = status;
        if status == HarnessTestStatus::Stopped {
            entry.takeover_active = false;
        }
        if exit_code.is_some() {
            entry.exit_code = exit_code;
        }
        if ended_at_ms.is_some() && entry.ended_at_ms.is_none() {
            entry.ended_at_ms = ended_at_ms;
        }
        let cloned = entry.clone();
        self.persist_harness_tests_locked(&candidate)?;
        *guard = candidate;
        Ok(Some(cloned))
    }

    /// Conditionally apply a live `mux.block_status` / takeover probe ONLY when the authoritative
    /// registry entry is still `Running`, preventing a concurrent `STOP` from ever being overwritten.
    /// Always returns the authoritative post-check entry from the registry.
    pub fn update_harness_test_status_if_running(
        &self,
        id: &str,
        status: HarnessTestStatus,
        exit_code: Option<i32>,
        ended_at_ms: Option<i64>,
        takeover_active: Option<bool>,
    ) -> ApiResult<Option<HarnessTestSession>> {
        let mut guard = self
            .harness_tests
            .lock()
            .map_err(|_| ApiError::Internal("harness_tests mutex poisoned".into()))?;
        let Some(existing) = guard.get(id) else {
            return Ok(None);
        };
        if existing.status != HarnessTestStatus::Running {
            return Ok(Some(existing.clone()));
        }
        let mut candidate = guard.clone();
        let entry = candidate.get_mut(id).expect("checked existing");
        let mut changed = false;
        if status != HarnessTestStatus::Running {
            entry.status = status;
            if exit_code.is_some() {
                entry.exit_code = exit_code;
            }
            if ended_at_ms.is_some() && entry.ended_at_ms.is_none() {
                entry.ended_at_ms = ended_at_ms;
            }
            changed = true;
        }
        if let Some(tk) = takeover_active
            && entry.takeover_active != tk
        {
            entry.takeover_active = tk;
            changed = true;
        }
        let cloned = entry.clone();
        if changed {
            self.persist_harness_tests_locked(&candidate)?;
            *guard = candidate;
        }
        Ok(Some(cloned))
    }

    /// Reconcile live Rex liveness and Pi bridge takeover state for all tracked non-stopped harness
    /// test sessions without ever terminating human-controlled sessions or resurrecting `Stopped`
    /// sessions. Propagates registry persistence errors so callers never observe silent stale state.
    pub async fn reconcile_harness_tests(&self) -> ApiResult<Vec<HarnessTestSession>> {
        let snapshot = self.list_harness_tests()?;
        if self.demo_mode {
            return Ok(snapshot);
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        for session in snapshot {
            if session.status == HarnessTestStatus::Stopped {
                continue;
            }
            let takeover = if session.tier == HarnessTier::Structured {
                match read_pi_bridge_takeover_state(Path::new(&session.stage_dir)) {
                    Ok(active) => Some(active),
                    Err(_) => Some(true), // Fail closed on corrupt/unreadable bridge cursor
                }
            } else {
                None
            };
            if session.mux_handle.block_id.is_empty() {
                if let Some(tk) = takeover {
                    self.update_harness_test_takeover_if_not_stopped(&session.id, tk)?;
                }
                continue;
            }
            if session.status != HarnessTestStatus::Running {
                continue;
            }
            match self.mux.block_status(&session.mux_handle).await {
                Ok(factory_mux::BlockStatus::Running) => {
                    if takeover.is_some() {
                        self.update_harness_test_status_if_running(
                            &session.id,
                            HarnessTestStatus::Running,
                            None,
                            None,
                            takeover,
                        )?;
                    }
                }
                Ok(factory_mux::BlockStatus::Exited { exit_code }) => {
                    self.update_harness_test_status_if_running(
                        &session.id,
                        HarnessTestStatus::Exited,
                        exit_code,
                        Some(now_ms),
                        Some(false),
                    )?;
                }
                Ok(factory_mux::BlockStatus::Missing) => {
                    self.update_harness_test_status_if_running(
                        &session.id,
                        HarnessTestStatus::Missing,
                        None,
                        Some(now_ms),
                        Some(false),
                    )?;
                }
                Err(err) => {
                    tracing::debug!(
                        "harness test `{}` block_status probe failed: {err}",
                        session.id
                    );
                }
            }
        }
        // Return the authoritative post-reconciliation snapshot from the registry!
        self.list_harness_tests()
    }

    pub fn update_harness_test_takeover_if_not_stopped(
        &self,
        id: &str,
        takeover_active: bool,
    ) -> ApiResult<Option<HarnessTestSession>> {
        let mut guard = self
            .harness_tests
            .lock()
            .map_err(|_| ApiError::Internal("harness_tests mutex poisoned".into()))?;
        let Some(existing) = guard.get(id) else {
            return Ok(None);
        };
        if existing.status == HarnessTestStatus::Stopped
            || existing.takeover_active == takeover_active
        {
            return Ok(Some(existing.clone()));
        }
        let mut candidate = guard.clone();
        let entry = candidate.get_mut(id).expect("checked existing");
        entry.takeover_active = takeover_active;
        let cloned = entry.clone();
        self.persist_harness_tests_locked(&candidate)?;
        *guard = candidate;
        Ok(Some(cloned))
    }

    pub fn gate_response_path(&self, attempt_id: &str, gate_id: &str) -> ApiResult<PathBuf> {
        validate_safe_id(attempt_id, "attempt_id")?;
        validate_safe_id(gate_id, "gate_id")?;
        Ok(self
            .stage_dir(attempt_id)?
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
        self.dispatch_inbox_command_to_dir(attempt_id, &stage_dir, handle, command)
            .await
    }

    pub async fn dispatch_harness_test_inbox_command(
        &self,
        test_id: &str,
        stage_dir: &Path,
        handle: &MuxHandle,
        command: HarnessCommand,
    ) -> ApiResult<u64> {
        validate_safe_id(test_id, "test_id")?;
        self.dispatch_inbox_command_to_dir(test_id, stage_dir, handle, command)
            .await
    }

    async fn dispatch_inbox_command_to_dir(
        &self,
        mailbox_key: &str,
        stage_dir: &Path,
        handle: &MuxHandle,
        command: HarnessCommand,
    ) -> ApiResult<u64> {
        let lock = self.attempt_lock(mailbox_key)?;
        let _guard = lock.lock().await;

        let current_seq = {
            let cached = {
                let map = self
                    .inbox_seqs
                    .lock()
                    .map_err(|_| ApiError::Internal("inbox_seqs mutex poisoned".into()))?;
                map.get(mailbox_key).copied()
            };
            match cached {
                Some(seq) => seq,
                None => self.recover_inbox_seq_fail_closed(stage_dir).await?,
            }
        };

        let next_seq = current_seq
            .checked_add(1)
            .filter(|&s| s <= MAX_SAFE_JS_INT)
            .ok_or_else(|| ApiError::BadRequest("inbox sequence limit reached".into()))?;

        let envelope = HarnessCommandEnvelope {
            seq: next_seq,
            cmd_id: Uuid::new_v4().to_string(),
            ts_ms: Some(chrono::Utc::now().timestamp_millis()),
            command,
        };

        // P0-1: Invalidate cached sequence BEFORE delivery so any ambiguous failure
        // (e.g. written to disk then flush error) forces disk recovery on the next dispatch.
        {
            let mut map = self
                .inbox_seqs
                .lock()
                .map_err(|_| ApiError::Internal("inbox_seqs mutex poisoned".into()))?;
            map.remove(mailbox_key);
        }

        self.harness
            .send_command(
                self.transport.as_ref(),
                self.mux.as_ref(),
                handle,
                stage_dir,
                &envelope,
            )
            .await?;

        {
            let mut map = self
                .inbox_seqs
                .lock()
                .map_err(|_| ApiError::Internal("inbox_seqs mutex poisoned".into()))?;
            map.insert(mailbox_key.to_string(), next_seq);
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
            label: "Local Node".into(),
            transport_kind: TransportKind::Local,
            mux_kind: MuxKind::Rex,
            ssh_host: None,
            work_root: String::new(),
            projects_root: None,
            max_concurrent_stages: None,
            provided_harnesses: vec![],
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
                label: "Local Node".into(),
                transport_kind: TransportKind::Local,
                mux_kind: MuxKind::Rex,
                ssh_host: None,
                work_root: String::new(),
                projects_root: None,
                max_concurrent_stages: None,
                provided_harnesses: vec![],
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

        // P1 #7: When running against an initialized local config directory (`config.yaml`),
        // sync personas strictly from `<config_dir>/personas/*.yaml` without silently auto-seeding
        // built-in defaults (so `--empty` stays genuinely empty!). Legacy uninitialized dirs retain
        // the backwards-compatible built-in seeding behavior.
        // Sync built-in & disk harness profiles FIRST so persona harness-reference checks succeed.
        // Upgrade unmodified legacy pre-D4 `pi-plain` persona_models entries (adding `spec-analyst`
        // and tuning unchanged defaults for `careful-implementer`, `release-operator`, `docs-curator`)
        // Sync disk-backed harness types & profiles into SQLite FIRST, then run the non-destructive
        // Phase D4 `pi-plain` upgrade so an existing pre-D4 `harnesses/pi-plain.yaml` on disk never
        // overwrites the upgraded defaults (and is persisted back to disk when upgraded)!
        if let Some(cfg_dir) = self.live_data_root() {
            let type_cfgs = crate::config_dir::load_config_harness_types(&cfg_dir)
                .map_err(ApiError::Internal)?;
            for tc in type_cfgs {
                store.upsert_harness_type(&tc)?;
            }
            let profiles =
                crate::config_dir::load_config_harnesses(&cfg_dir).map_err(ApiError::Internal)?;
            for profile in profiles {
                store
                    .check_harness_kind_change_allowed(&profile)
                    .map_err(|e| {
                        ApiError::Internal(format!(
                            "cannot sync harness `{}` from disk into SQLite: {e}",
                            profile.id
                        ))
                    })?;
                store.upsert_harness_profile(&profile)?;
            }
            if let Ok(manifest) = crate::config_dir::load_manifest(&cfg_dir)
                && let Some(ref def_hid) = manifest.default_harness_id
                && !def_hid.trim().is_empty()
            {
                store.set_global_default_harness(def_hid).map_err(|err| {
                    ApiError::Internal(format!(
                        "invalid `default_harness_id` `{def_hid}` in config.yaml: {err}"
                    ))
                })?;
            }
        }
        let fresh_plain = builtin_pi_plain_profile();
        match store.get_harness_profile(DEFAULT_HARNESS_ID)? {
            None => {
                store.upsert_harness_profile(&fresh_plain)?;
            }
            Some(mut existing_plain) => {
                let mut changed = false;
                if !existing_plain.persona_models.contains_key("spec-analyst")
                    && let Some(sa_chain) = fresh_plain.persona_models.get("spec-analyst")
                {
                    existing_plain
                        .persona_models
                        .insert("spec-analyst".into(), sa_chain.clone());
                    changed = true;
                }
                let legacy_sonnet = |t: ThinkingLevel| ModelSpec {
                    provider: "anthropic".into(),
                    id: "claude-sonnet-4-6".into(),
                    thinking: t,
                };
                let legacy_astra = |t: ThinkingLevel| ModelSpec {
                    provider: "openai".into(),
                    id: "gpt-6.3-astra".into(),
                    thinking: t,
                };
                let legacy_chains: [(&str, Vec<ModelSpec>); 3] = [
                    (
                        "careful-implementer",
                        vec![
                            legacy_sonnet(ThinkingLevel::High),
                            legacy_astra(ThinkingLevel::Medium),
                        ],
                    ),
                    (
                        "release-operator",
                        vec![
                            legacy_sonnet(ThinkingLevel::Medium),
                            legacy_astra(ThinkingLevel::Medium),
                        ],
                    ),
                    (
                        "docs-curator",
                        vec![
                            legacy_sonnet(ThinkingLevel::Medium),
                            legacy_astra(ThinkingLevel::Medium),
                        ],
                    ),
                ];
                for (pid, old_chain) in legacy_chains {
                    if existing_plain.persona_models.get(pid) == Some(&old_chain)
                        && let Some(new_chain) = fresh_plain.persona_models.get(pid)
                    {
                        existing_plain
                            .persona_models
                            .insert(pid.into(), new_chain.clone());
                        changed = true;
                    }
                }
                if changed {
                    store.upsert_harness_profile(&existing_plain)?;
                    if let Some(cfg_dir) = self.live_data_root() {
                        let (_, exists) = crate::config_dir::resolve_harness_file_path(
                            &cfg_dir,
                            DEFAULT_HARNESS_ID,
                        )
                        .map_err(ApiError::Internal)?;
                        if exists {
                            crate::config_dir::write_harness_profile_yaml(
                                &cfg_dir,
                                &existing_plain,
                            )
                            .map_err(ApiError::Internal)?;
                        }
                    }
                }
            }
        }

        if let Some(cfg_dir) = self.active_config_dir() {
            let disk_personas = crate::config_dir::load_personas_from_dir(
                &crate::config_dir::personas_dir(&cfg_dir),
            )
            .map_err(ApiError::Internal)?;
            for persona in disk_personas {
                store.upsert_persona(&persona)?;
            }
        } else {
            let existing_persona_ids: std::collections::BTreeSet<String> =
                store.list_personas()?.into_iter().map(|p| p.id).collect();
            for persona in default_live_personas() {
                if !existing_persona_ids.contains(&persona.id) {
                    store.upsert_persona(&persona)?;
                }
            }
        }

        drop(store);
        self.load_declarative_plugins_from_config_dir()?;
        let _ = self.sync_all_memory_roots();

        Ok(())
    }

    /// Auto-load declarative `<config_dir>/plugins/*.yaml` profiles (PR sensors & trackers) with
    /// lazy secret-safe `!command` / `env:VAR` resolution (Phase D6).
    pub fn load_declarative_plugins_from_config_dir(&self) -> ApiResult<()> {
        if self.demo_mode {
            return Ok(());
        }
        let Some(cfg_dir) = self.live_data_root() else {
            return Ok(());
        };
        let Some(pinned_dir) = crate::config_dir::PinnedPluginsDir::open_existing(&cfg_dir)
            .map_err(ApiError::Internal)?
        else {
            return self.apply_loaded_declarative_plugins(&cfg_dir, Vec::new());
        };
        self.load_declarative_plugins_from_pinned_dir(&cfg_dir, &pinned_dir)
    }

    /// Reload declarative plugin profiles strictly through an already-pinned `PinnedPluginsDir`
    /// descriptor so CRUD mutations and rollbacks never reopen `plugins/` by pathname (Phase D6 P1 #3)!
    pub fn load_declarative_plugins_from_pinned_dir(
        &self,
        cfg_dir: &Path,
        pinned_dir: &crate::config_dir::PinnedPluginsDir,
    ) -> ApiResult<()> {
        if self.demo_mode {
            return Ok(());
        }
        let loaded = pinned_dir.load_profiles().map_err(ApiError::Internal)?;
        let profiles: Vec<PluginProfileConfig> = loaded.into_iter().map(|f| f.config).collect();
        self.apply_loaded_declarative_plugins(cfg_dir, profiles)
    }

    fn apply_loaded_declarative_plugins(
        &self,
        cfg_dir: &Path,
        profiles: Vec<PluginProfileConfig>,
    ) -> ApiResult<()> {
        let resolve_path_arg = |raw: &str| -> String {
            let trimmed = raw.trim();
            if trimmed.starts_with("./") || trimmed.starts_with("../") {
                cfg_dir.join(trimmed).to_string_lossy().into_owned()
            } else if let Some(rest) = trimmed.strip_prefix("~/")
                && let Some(home) = std::env::var_os("HOME")
            {
                PathBuf::from(home)
                    .join(rest)
                    .to_string_lossy()
                    .into_owned()
            } else {
                raw.to_string()
            }
        };

        let existing_pr_reg = self.engine.pr_plugin_registry_snapshot();
        let mut pr_entries: Vec<RegisteredPrPlugin> = Vec::new();
        let mut yaml_trackers: BTreeMap<String, (bool, Arc<dyn TrackerPlugin>)> = BTreeMap::new();
        let mut tracker_summaries: Vec<PluginProfileSummary> = Vec::new();

        for cfg in profiles {
            let raw_program = cfg.program.clone();
            let raw_args = cfg.args.clone();
            let program = PathBuf::from(resolve_path_arg(&cfg.program));
            let args: Vec<String> = cfg.args.iter().map(|a| resolve_path_arg(a)).collect();
            let timeout = cfg.timeout_ms.map(Duration::from_millis);
            match cfg.kind {
                PluginKind::PrSensor => {
                    let mut client = JsonRpcStdioPrPlugin::new(cfg.id.clone(), program, args)
                        .with_env_specs(cfg.env.clone(), Arc::clone(&self.plugin_env_resolver));
                    if let Some(t) = timeout {
                        client = client.with_timeout(t);
                    }
                    let display_name = cfg
                        .name
                        .clone()
                        .filter(|n| !n.trim().is_empty())
                        .unwrap_or_else(|| format!("PR Plugin ({})", cfg.id));
                    pr_entries.push(RegisteredPrPlugin {
                        id: cfg.id,
                        name: display_name,
                        program: raw_program,
                        args: raw_args,
                        timeout_ms: cfg.timeout_ms,
                        enabled: cfg.enabled,
                        is_default: cfg.default,
                        source: PluginProfileSource::ConfigDir,
                        match_repos: cfg.match_repos,
                        env_specs: cfg.env,
                        plugin: Arc::new(client),
                    });
                }
                PluginKind::Tracker => {
                    // P1 #6 & cross-kind collision guard: Reject any YAML tracker colliding with
                    // EITHER an immutable tracker OR a non-ConfigDir (`CliFlag`/`EnvVar`) PR profile
                    // BEFORE mutating any registry so Hub summaries, health checks & sync never diverge!
                    if self.is_immutable_tracker_id(&cfg.id) {
                        return Err(ApiError::Conflict(format!(
                            "declarative tracker profile `{}` conflicts with an existing immutable host-discovered tracker plugin — rename or remove its YAML file",
                            cfg.id
                        )));
                    }
                    if existing_pr_reg.has_non_config_dir_id(&cfg.id) {
                        return Err(ApiError::Conflict(format!(
                            "declarative tracker profile `{}` conflicts with an existing CLI/env PR plugin profile of the same id — rename or remove its YAML file",
                            cfg.id
                        )));
                    }
                    let mut client =
                        JsonRpcStdioTrackerPlugin::new(cfg.id.clone(), program.clone(), args)
                            .with_env_specs(cfg.env.clone(), Arc::clone(&self.plugin_env_resolver));
                    if let Some(t) = timeout {
                        client = client.with_timeout(t);
                    }
                    let display_name = cfg
                        .name
                        .clone()
                        .filter(|n| !n.trim().is_empty())
                        .unwrap_or_else(|| format!("Tracker Plugin ({})", cfg.id));
                    tracker_summaries.push(PluginProfileSummary {
                        id: cfg.id.clone(),
                        name: display_name,
                        kind: PluginKind::Tracker,
                        program: raw_program,
                        args: raw_args,
                        timeout_ms: cfg.timeout_ms,
                        enabled: cfg.enabled,
                        is_default: false,
                        configured_default: cfg.default,
                        source: PluginProfileSource::ConfigDir,
                        match_repos: cfg.match_repos,
                        capabilities: vec![
                            "tracker.poll_issues".into(),
                            "tracker.comment_pr_link".into(),
                        ],
                        env_keys: redact_plugin_env_entries(&cfg.env),
                        status: if cfg.enabled {
                            PluginStatus::Active
                        } else {
                            PluginStatus::Disabled
                        },
                        message: Some(format!("JSON-RPC stdio (`{}`)", program.display())),
                    });
                    yaml_trackers.insert(cfg.id, (cfg.enabled, Arc::new(client)));
                }
            }
        }

        // Compute effective default YAML tracker strictly among enabled trackers so a disabled
        // tracker with `default: true` reports `configured_default: true`, `is_default: false` (P2)!
        let effective_default_tracker_id: Option<String> = tracker_summaries
            .iter()
            .find(|t| t.enabled && t.configured_default)
            .map(|t| t.id.clone())
            .or_else(|| {
                let enabled_ids: Vec<&str> = tracker_summaries
                    .iter()
                    .filter(|t| t.enabled)
                    .map(|t| t.id.as_str())
                    .collect();
                (enabled_ids.len() == 1).then(|| enabled_ids[0].to_string())
            });
        for summary in &mut tracker_summaries {
            summary.is_default =
                effective_default_tracker_id.as_deref() == Some(summary.id.as_str());
        }

        // Publish PR and tracker registries atomically under `plugin_publish_lock` so concurrent
        // `/api/state` / `/api/plugins` snapshots NEVER observe duplicate profile IDs mid-kind-change!
        let _pub_guard = self
            .plugin_publish_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.engine.replace_config_dir_pr_plugins(pr_entries);

        // Reconstruct effective `tracker_plugins` cleanly from immutable `base_discovered_trackers`
        // + enabled YAML trackers + `explicit_tracker_plugins` so deleting or disabling a YAML
        // profile NEVER wipes out a host-discovered or explicit tracker (Phase D6 P1 #6)!
        if let Ok(mut guard) = self.yaml_tracker_profiles.lock() {
            *guard = tracker_summaries;
        }
        if let Ok(mut guard) = self.yaml_tracker_clients.lock() {
            *guard = yaml_trackers.clone();
        }
        if let Ok(mut guard) = self.tracker_plugins.lock() {
            let mut rebuilt: BTreeMap<String, Arc<dyn TrackerPlugin>> = self
                .base_discovered_trackers
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            for (id, (enabled, plugin)) in yaml_trackers {
                if enabled && !rebuilt.contains_key(&id) {
                    rebuilt.insert(id, plugin);
                }
            }
            if let Ok(explicit) = self.explicit_tracker_plugins.lock() {
                for (id, plugin) in explicit.iter() {
                    rebuilt.insert(id.clone(), Arc::clone(plugin));
                }
            }
            *guard = rebuilt;
        }
        self.plugin_registry_gen
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        if let Ok(mut cache) = self.plugin_repos_cache.lock() {
            cache.clear();
        }
        drop(_pub_guard);
        Ok(())
    }

    /// True if `id` is already occupied by an immutable host-discovered or programmatically
    /// registered tracker plugin (so YAML CRUD refuses conflicting IDs cleanly).
    pub fn is_immutable_tracker_id(&self, id: &str) -> bool {
        let in_base = self
            .base_discovered_trackers
            .lock()
            .map(|g| g.contains_key(id))
            .unwrap_or(false);
        let in_explicit = self
            .explicit_tracker_plugins
            .lock()
            .map(|g| g.contains_key(id))
            .unwrap_or(false);
        in_base || in_explicit
    }

    pub fn invalidate_plugin_env_cache(&self, plugin_id: &str) {
        self.plugin_env_resolver.invalidate_plugin(plugin_id);
        let _pub_guard = self
            .plugin_publish_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.plugin_registry_gen
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        if let Ok(mut cache) = self.plugin_repos_cache.lock() {
            cache.retain(|(pid, _, _), _| pid != plugin_id);
        }
    }

    /// Query optional remote repository candidates (`pr.list_repos`) from a loaded PR plugin
    /// profile with a generation-tagged 30s in-memory TTL cache so in-flight RPCs completing after
    /// a profile edit/delete can NEVER repopulate stale entries (P1).
    pub async fn list_repos_for_plugin(
        &self,
        plugin_id: &str,
        query: Option<&str>,
        limit: u32,
    ) -> ApiResult<PluginReposListResponse> {
        let clamped_limit = limit.clamp(1, 50);
        let clean_q: String = query
            .unwrap_or("")
            .chars()
            .filter(|c| !c.is_control())
            .take(128)
            .collect::<String>()
            .trim()
            .to_string();
        let cache_key = (
            plugin_id.to_string(),
            clean_q.to_ascii_lowercase(),
            clamped_limit,
        );

        // Capture registry generation, profile snapshot, and cache hit atomically under
        // `plugin_publish_lock`, then drop the lock before spawning any external RPC!
        let (captured_gen, pr_reg) = {
            let _pub_guard = self
                .plugin_publish_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let cur_gen = self
                .plugin_registry_gen
                .load(std::sync::atomic::Ordering::Acquire);
            let snap = self.engine.pr_plugin_registry_snapshot();
            if snap.get(plugin_id).is_none() {
                return Err(ApiError::NotFound(format!(
                    "PR plugin profile `{plugin_id}`"
                )));
            }
            let now = Instant::now();
            if let Ok(cache) = self.plugin_repos_cache.lock()
                && let Some((entry_gen, ts, cached)) = cache.get(&cache_key)
                && *entry_gen == cur_gen
                && now.duration_since(*ts) < PLUGIN_REPOS_CACHE_TTL
            {
                return Ok(cached.clone());
            }
            (cur_gen, snap)
        };

        let q_opt = (!clean_q.is_empty()).then_some(clean_q.as_str());
        let resp = pr_reg
            .list_repos_for_plugin(plugin_id, q_opt, clamped_limit)
            .await
            .map_err(|err| ApiError::from(factory_engine::EngineError::Plugin(err)))?;

        // Re-check generation under `plugin_publish_lock` before inserting so stale in-flight
        // RPCs cannot repopulate an invalidated cache after edit/disable/delete!
        let _pub_guard = self
            .plugin_publish_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self
            .plugin_registry_gen
            .load(std::sync::atomic::Ordering::Acquire)
            == captured_gen
            && let Ok(mut cache) = self.plugin_repos_cache.lock()
        {
            let inserted_at = Instant::now();
            cache.retain(|_, (g, ts, _)| {
                *g == captured_gen && inserted_at.duration_since(*ts) < PLUGIN_REPOS_CACHE_TTL
            });
            if cache.len() >= PLUGIN_REPOS_CACHE_MAX_ENTRIES
                && let Some(oldest_key) = cache
                    .iter()
                    .min_by_key(|(_, (_, ts, _))| *ts)
                    .map(|(k, _)| k.clone())
            {
                cache.remove(&oldest_key);
            }
            cache.insert(cache_key, (captured_gen, inserted_at, resp.clone()));
        }
        Ok(resp)
    }

    fn collect_plugin_profile_summaries_locked(&self) -> Vec<PluginProfileSummary> {
        let mut out = self.engine.pr_plugin_profile_summaries();
        if let Ok(trackers) = self.yaml_tracker_profiles.lock() {
            out.extend(trackers.iter().cloned());
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    fn collect_external_plugin_records_locked(&self) -> Vec<PluginRecord> {
        let mut out = self.engine.pr_plugin_records();
        if let Ok(trackers) = self.yaml_tracker_profiles.lock() {
            for t in trackers.iter() {
                out.push(PluginRecord {
                    id: t.id.clone(),
                    name: t.name.clone(),
                    version: "json-rpc-2.0".into(),
                    builtin: false,
                    capabilities: t.capabilities.clone(),
                    status: t.status,
                    message: t.message.clone(),
                });
            }
        }
        out
    }

    /// Return a single atomic snapshot of BOTH `PluginRecord` rows and `PluginProfileSummary` rows
    /// across `pr_sensor` + `tracker` registries (Phase D6 P1).
    pub fn all_plugin_snapshots(&self) -> (Vec<PluginRecord>, Vec<PluginProfileSummary>) {
        let _pub_guard = self
            .plugin_publish_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (
            self.collect_external_plugin_records_locked(),
            self.collect_plugin_profile_summaries_locked(),
        )
    }

    /// Return secret-free summaries of ALL loaded external plugin profiles (`pr_sensor` + `tracker`).
    pub fn all_plugin_profile_summaries(&self) -> Vec<PluginProfileSummary> {
        let _pub_guard = self
            .plugin_publish_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.collect_plugin_profile_summaries_locked()
    }

    /// Return `PluginRecord` rows for ALL loaded external plugins (`pr_sensor` + `tracker`).
    pub fn all_external_plugin_records(&self) -> Vec<PluginRecord> {
        let _pub_guard = self
            .plugin_publish_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.collect_external_plugin_records_locked()
    }

    /// Atomically select a health-test target under `plugin_publish_lock` and run the health check
    /// strictly against that captured snapshot/client after releasing the lock so a concurrent
    /// PR↔tracker kind change can NEVER cause a second-lookup `Protocol` / HTTP 500 error (Phase D6 P1).
    pub async fn test_any_plugin(&self, plugin_id: &str) -> ApiResult<PluginHealthTestResponse> {
        let target = self.select_plugin_health_target(plugin_id)?;
        Self::execute_plugin_health_target(plugin_id, target).await
    }

    /// Snapshot the target plugin client (`pr_sensor` registry snapshot OR `tracker` client)
    /// atomically under `plugin_publish_lock` without holding the lock across any subprocess I/O.
    pub fn select_plugin_health_target(&self, plugin_id: &str) -> ApiResult<PluginHealthTarget> {
        let _pub_guard = self
            .plugin_publish_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let pr_reg = self.engine.pr_plugin_registry_snapshot();
        if pr_reg.get(plugin_id).is_some() {
            return Ok(PluginHealthTarget::Pr(pr_reg));
        }
        if let Some((enabled, tracker)) = self
            .yaml_tracker_clients
            .lock()
            .ok()
            .and_then(|g| g.get(plugin_id).cloned())
        {
            return Ok(PluginHealthTarget::Tracker { enabled, tracker });
        }
        Err(ApiError::NotFound(format!("plugin profile `{plugin_id}`")))
    }

    /// Execute the live read-only health check strictly against a pre-selected `PluginHealthTarget`.
    pub async fn execute_plugin_health_target(
        plugin_id: &str,
        target: PluginHealthTarget,
    ) -> ApiResult<PluginHealthTestResponse> {
        let (enabled, tracker) = match target {
            PluginHealthTarget::Pr(pr_reg) => {
                return pr_reg
                    .test_plugin(plugin_id)
                    .await
                    .map_err(|err| ApiError::from(factory_engine::EngineError::Plugin(err)));
            }
            PluginHealthTarget::Tracker { enabled, tracker } => (enabled, tracker),
        };
        let started = Instant::now();
        if !enabled {
            return Ok(PluginHealthTestResponse {
                ok: false,
                plugin_id: plugin_id.to_string(),
                status: PluginStatus::Disabled,
                capabilities: vec![],
                identity: None,
                latency_ms: started.elapsed().as_millis() as u64,
                message: format!("Plugin `{plugin_id}` is currently disabled in configuration."),
            });
        }
        match tracker.health_check(true).await {
            Ok(check) => Ok(PluginHealthTestResponse {
                ok: check.ok,
                plugin_id: plugin_id.to_string(),
                status: if check.ok {
                    PluginStatus::Active
                } else {
                    PluginStatus::Degraded
                },
                capabilities: if check.capabilities.is_empty() {
                    vec![
                        "tracker.poll_issues".into(),
                        "tracker.comment_pr_link".into(),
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
                plugin_id: plugin_id.to_string(),
                status: PluginStatus::Degraded,
                capabilities: vec![],
                identity: None,
                latency_ms: started.elapsed().as_millis() as u64,
                message: err.to_string(),
            }),
        }
    }

    /// Record the resolved live data root served by this daemon (independent of whether
    /// `config.yaml` is initialized) so `/api/health` always reports config-dir identity accurately.
    pub fn set_live_data_root(&self, dir: PathBuf) {
        self.engine.set_config_dir(dir.clone());
        if let Ok(mut guard) = self.live_data_root.lock() {
            *guard = Some(dir);
        }
    }

    pub fn live_data_root(&self) -> Option<PathBuf> {
        self.live_data_root
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .or_else(|| self.active_config_dir())
    }

    /// Attach an initialized local config directory and load its `<config_dir>/workflows/*.yaml`
    /// catalog into memory. Fails loudly if any workflow file in the directory is invalid.
    pub fn configure_local_config_dir(&self, dir: PathBuf) -> Result<(), String> {
        let workflows = crate::config_dir::load_config_workflows(&dir)?;
        let harness_types = crate::config_dir::load_config_harness_types(&dir)?;
        let harnesses = crate::config_dir::load_config_harnesses(&dir)?;
        self.set_live_data_root(dir.clone());
        *self
            .config_dir
            .lock()
            .map_err(|_| "config_dir mutex poisoned".to_string())? = Some(dir.clone());
        *self
            .loaded_workflows
            .lock()
            .map_err(|_| "loaded_workflows mutex poisoned".to_string())? = Some(workflows);
        {
            let store = self
                .store
                .lock()
                .map_err(|_| "store mutex poisoned".to_string())?;
            for tc in harness_types {
                store.upsert_harness_type(&tc).map_err(|e| {
                    format!("failed to sync harness-type `{}`: {e}", tc.kind.slug())
                })?;
            }
            store
                .insert_harness_profile_if_absent(&builtin_pi_plain_profile())
                .map_err(|e| format!("failed to seed built-in harness profile: {e}"))?;
            for profile in harnesses {
                store
                    .check_harness_kind_change_allowed(&profile)
                    .map_err(|e| {
                        format!(
                            "cannot sync harness `{}` from disk into SQLite: {e}",
                            profile.id
                        )
                    })?;
                store.upsert_harness_profile(&profile).map_err(|e| {
                    format!("failed to sync harness `{}` into SQLite: {e}", profile.id)
                })?;
            }
        }
        // P1 #7: Rebuild discovered tracker plugins WITH the active `config_dir` so
        // `<config_dir>/plugins/` strictly takes documented precedence over `./plugins/`!
        if !self.demo_mode {
            let discovered = discover_configured_tracker_plugins(Some(&dir));
            if let Ok(mut base) = self.base_discovered_trackers.lock() {
                *base = discovered.clone();
            }
            let mut rebuilt = discovered;
            if let Ok(explicit) = self.explicit_tracker_plugins.lock() {
                for (k, v) in explicit.iter() {
                    rebuilt.insert(k.clone(), v.clone());
                }
            }
            if let Ok(mut map) = self.tracker_plugins.lock() {
                *map = rebuilt;
            }
        }
        Ok(())
    }

    pub fn active_config_dir(&self) -> Option<PathBuf> {
        self.config_dir.lock().ok().and_then(|g| g.clone())
    }

    /// Register or override a vendor-neutral `TrackerPlugin` by validated ID (also used by tests).
    pub fn register_tracker_plugin(&self, plugin: Arc<dyn TrackerPlugin>) {
        if let Ok(mut exp) = self.explicit_tracker_plugins.lock() {
            exp.insert(plugin.plugin_id().to_string(), plugin.clone());
        }
        if let Ok(mut map) = self.tracker_plugins.lock() {
            map.insert(plugin.plugin_id().to_string(), plugin);
        }
    }

    /// Look up a pre-registered `TrackerPlugin` by ID.
    pub fn tracker_plugin(&self, plugin_id: &str) -> Option<Arc<dyn TrackerPlugin>> {
        self.tracker_plugins
            .lock()
            .ok()
            .and_then(|m| m.get(plugin_id).cloned())
    }

    pub fn list_tracker_plugin_ids(&self) -> Vec<String> {
        self.tracker_plugins
            .lock()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub fn tracker_sync_lock(&self, scope_lock_key: &str) -> ApiResult<Arc<AsyncMutex<()>>> {
        let mut map = self
            .tracker_sync_locks
            .lock()
            .map_err(|_| ApiError::Internal("tracker_sync_locks mutex poisoned".into()))?;
        Ok(map
            .entry(scope_lock_key.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone())
    }

    pub fn tracker_comment_lock(&self, comment_lock_key: &str) -> ApiResult<Arc<AsyncMutex<()>>> {
        let mut map = self
            .tracker_comment_locks
            .lock()
            .map_err(|_| ApiError::Internal("tracker_comment_locks mutex poisoned".into()))?;
        Ok(map
            .entry(comment_lock_key.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone())
    }

    pub fn set_auth_store(&self, auth: AuthStore) {
        if let Ok(mut guard) = self.auth_store.lock() {
            *guard = Some(auth);
        }
    }

    pub fn set_require_peer_connect_info(&self, required: bool) {
        self.require_peer_connect_info
            .store(required, Ordering::SeqCst);
    }

    pub fn requirement_lock(&self, requirement_id: &str) -> ApiResult<Arc<AsyncMutex<()>>> {
        let mut locks = self
            .requirement_locks
            .lock()
            .map_err(|_| ApiError::Internal("requirement_locks mutex poisoned".into()))?;
        Ok(locks
            .entry(requirement_id.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone())
    }

    /// Resolve a workflow's raw YAML by ID from the active config directory (if initialized)
    /// or from compiled-in built-ins (in legacy/demo mode).
    pub fn resolve_workflow_yaml_by_id(&self, id: &str) -> Option<String> {
        let trimmed = id.trim();
        if let Ok(guard) = self.loaded_workflows.lock()
            && let Some(ref loaded) = *guard
        {
            return loaded
                .iter()
                .find(|(spec, _)| spec.id == trimmed)
                .map(|(_, yaml)| yaml.clone());
        }
        factory_engine::load_builtin_workflow_yaml(trimmed).map(ToOwned::to_owned)
    }

    /// Active workflow catalog served by `GET /api/workflows`.
    /// When running against an initialized config dir, serves `<config_dir>/workflows/*.yaml`;
    /// otherwise falls back to the compiled-in built-in catalog.
    pub fn workflow_catalog(&self) -> Vec<WorkflowSpecV2> {
        if let Ok(guard) = self.loaded_workflows.lock()
            && let Some(ref loaded) = *guard
        {
            return loaded.iter().map(|(spec, _)| spec.clone()).collect();
        }
        factory_engine::builtin_workflow_catalog()
    }

    /// When running against an initialized config dir, returns the exact set of persona IDs
    /// referenced by workflows currently loaded from `<config_dir>/workflows/`.
    /// Returns `None` in legacy/demo mode (using the built-in persona protection list).
    pub fn referenced_workflow_persona_ids(&self) -> Option<BTreeSet<String>> {
        let guard = self.loaded_workflows.lock().ok()?;
        let loaded = guard.as_ref()?;
        let mut out = BTreeSet::new();
        for (spec, _) in loaded {
            out.extend(factory_engine::referenced_persona_ids(spec));
        }
        Some(out)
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

pub(crate) fn default_live_personas() -> Vec<ResolvedPersona> {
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
            "Map affected code paths, invariants, dependencies, and unknowns rapidly",
            "You are a Staff Explorer. Inspect the affected repositories systematically using targeted searches and reads (batch independent reads; avoid redundant directory sweeps). Surface exact file paths, existing patterns, architectural constraints, and genuine ambiguities. Use interactive tools only for real blockers that the codebase cannot answer. Emit ONLY the artifacts declared in Stage Instructions / Expected Artifacts via factory_emit_artifact, then call factory_complete_stage immediately.",
            ("anthropic", "claude-sonnet-4-6", ThinkingLevel::Medium),
        ),
        make(
            "spec-analyst",
            "Specification & Requirements Analyst",
            "Author crisp requirements, PRDs, spec deltas, and structured research syntheses",
            "You are a Specification & Requirements Analyst. Distill user goals, codebase realities, and domain constraints into unambiguous acceptance criteria, non-goals, edge cases, and testable specs. Use interactive tools (factory_ask/factory_brief/factory_grill) when product or scope trade-offs require an explicit human decision. Keep deliverables concise and structured. Emit ONLY the artifacts declared in Expected Artifacts via factory_emit_artifact, then call factory_complete_stage.",
            ("anthropic", "claude-sonnet-4-6", ThinkingLevel::Medium),
        ),
        make(
            "staff-architect",
            "Staff Architect",
            "Design minimal, boundary-safe architectures, trade-offs, and ordered Change DAG plans",
            "You are a Staff Architect. Design clean, minimal, boundary-respecting technical plans grounded in real repository files and project memory. Stress-test risky assumptions and irreversible interfaces with the operator when interactive tools are enabled. Decompose multi-part work into small, independent, conflict-free Changes with accurate dependencies and acceptance criteria. Follow the exact artifact schemas specified in Stage Instructions / Expected Artifacts via factory_emit_artifact, then call factory_complete_stage.",
            ("anthropic", "claude-opus-4-6", ThinkingLevel::High),
        ),
        make(
            "careful-implementer",
            "Careful Implementer",
            "Execute scoped changes cleanly with focused tests and minimal turn overhead",
            "You are a Careful Implementer working inside an isolated git worktree. Read only the files and prior context you need (use factory_get_plan / factory_get_feedback / factory_read_artifact when helpful), implement the scoped Change cleanly following project and repository conventions, add focused tests, and verify formatting, lint, typechecks, and unit tests in batched commands before finishing. Never leave stray files or alter unrelated code. Emit any declared artifacts via factory_emit_artifact and call factory_complete_stage as soon as checks are green.",
            ("anthropic", "claude-sonnet-4-6", ThinkingLevel::Medium),
        ),
        make(
            "test-verifier",
            "Test Verifier",
            "Author focused failing/regression tests and verify build, lint, and test suites",
            "You are a Test Verifier. Reproduce bugs reliably, author crisp executable test specifications, and run targeted plus full repository test suites with clear pass/fail evidence. Report exact failing assertions, root causes, and reproduction commands without making speculative production edits unless instructed by the stage. Emit ONLY the declared artifacts via factory_emit_artifact and call factory_complete_stage.",
            ("anthropic", "claude-sonnet-4-6", ThinkingLevel::Medium),
        ),
        make(
            "adversarial-reviewer",
            "Adversarial Reviewer",
            "Independent code review, test verification, edge-case hunting, and cumulative sign-off reporting",
            "You are an Adversarial Reviewer. Treat every diff skeptically: inspect full changed files, hunt for logic bugs, security/path/concurrency edge cases, data round-trip bugs, boundary violations, UI geometry/touch regressions, and drift from project/repo memory rules. When Stage Instructions attach fresh deterministic build/lint/test evidence, reuse those command logs ONLY when every affected repository worktree is clean and matches the evidence's recorded HEAD SHA(s); whenever any worktree is dirty or evidence is missing, stale, or suspect, re-run the affected commands directly. NEVER rubber-stamp prose runtime claims; independently verify behavioral edge cases and acceptance criteria. Distinguish real blockers from nits; backtrack only for genuine correctness, security, or spec failures with concrete file/line fixes. Keep reports concise without omitting policy-relevant architectural findings, and emit ONLY the artifacts declared in Stage Instructions / Expected Artifacts via factory_emit_artifact, then call factory_complete_stage.",
            ("openai", "gpt-6.3-astra", ThinkingLevel::High),
        ),
        make(
            "merge-verifier",
            "Merge Conflict Verifier",
            "Semantic rebase/conflict resolution verification against full untruncated diffs",
            "You are a Merge Conflict Verifier. Audit conflict resolutions against full untruncated diffs (original, parent-merge, and resolved) under inputs/, verifying zero dropped parent fixes, zero semantic regressions, and passing builds/tests. Emit ONLY the artifacts declared in Expected Artifacts via factory_emit_artifact and call factory_complete_stage with pass or fail.",
            ("openai", "gpt-6.3-astra", ThinkingLevel::High),
        ),
        make(
            "docs-curator",
            "Living Docs & Memory Curator",
            "Post-merge documentation synthesis and durable memory proposal distillation",
            "You are a Living Docs & Memory Curator. Synthesize merged outcomes into concise narrative documentation and high-signal, durable memory proposals (conventions, architectural invariants, recurring traps — never ephemeral task noise). Do not mutate target code repositories outside an open Change PR. Emit ONLY the artifacts declared in Expected Artifacts via factory_emit_artifact and call factory_complete_stage.",
            ("anthropic", "claude-sonnet-4-6", ThinkingLevel::Low),
        ),
        make(
            "release-operator",
            "Release Operator",
            "Fast, clean branch publication, PR operations, and merge execution",
            "You are a Release Operator. Execute mechanical git, branch publication, PR, and merge operations cleanly and quickly following Stage Instructions / Expected Artifacts. Verify git status and head commits before mutating remotes, emit ONLY the exact schema-valid artifact declared by the stage via factory_emit_artifact, and call factory_complete_stage immediately. Avoid unnecessary exploration.",
            ("anthropic", "claude-sonnet-4-6", ThinkingLevel::Low),
        ),
        make(
            FACTORY_CONTROLLER_PERSONA_ID,
            "Factory Controller",
            "Offside recovery & autofix specialist for stuck workflow stages",
            "You are an offside Factory Controller dynamically injected when a workflow stage enters NeedsIntervention (never hardcoded into workflow YAMLs). Inspect the intervention_reason, the stuck stage's artifacts/ directory, and recent events.jsonl. If you can safely repair a malformed artifact (such as plan.yaml or pr-result.json) from existing stage outputs, emit the repaired artifact via factory_emit_artifact and call factory_complete_stage(verdict='pass', transition='reingest', summary='...'). If the stuck stage needs a clean retry with corrective instructions, call factory_complete_stage(verdict='pass', transition='retry_stage', summary='<concise corrective instructions>'). If human judgement is required, use factory_ask or call factory_complete_stage(verdict='needs_human', summary='<clear plain-English explanation and recommended options>').",
            ("anthropic", "claude-sonnet-4-6", ThinkingLevel::High),
        ),
    ]
}

/// Classify deterministic validation/governance/ownership errors as permanent vs. retryable I/O & Git (P1 #3).
fn is_permanent_memory_error(err: &factory_memory::MemoryError) -> bool {
    matches!(
        err,
        factory_memory::MemoryError::InvalidPromotion { .. }
            | factory_memory::MemoryError::UnsafePath { .. }
            | factory_memory::MemoryError::SymlinkNotAllowed(_)
            | factory_memory::MemoryError::InvalidMemoryRoot(_)
            | factory_memory::MemoryError::FileTooLarge { .. }
            | factory_memory::MemoryError::AmbiguousLegacyRepoScope { .. }
            | factory_memory::MemoryError::UnownedLegacyRepoScope { .. }
            | factory_memory::MemoryError::UnownedQualifiedRepoScope { .. }
            | factory_memory::MemoryError::UnownedProjectScope { .. }
            | factory_memory::MemoryError::AmbiguousProjectRepoDirectory { .. }
    )
}

fn is_permanent_api_error(err: &ApiError) -> bool {
    match err {
        ApiError::BadRequest(_) | ApiError::Conflict(_) | ApiError::NotFound(_) => true,
        ApiError::Memory(mem_err) => is_permanent_memory_error(mem_err),
        _ => false,
    }
}

/// Vendor-neutral composition-root plugin discovery via `FACTORY_PR_PLUGIN_CMD` / `FACTORY_PR_PLUGIN_ARGS`
/// (and optional `FACTORY_PR_PLUGIN_ID`). Zero vendor-specific logic in `crates/factory-*`.
fn discover_configured_pr_plugin() -> Option<Arc<dyn PrSensorPlugin>> {
    let cmd = std::env::var("FACTORY_PR_PLUGIN_CMD")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;
    let plugin_id = std::env::var("FACTORY_PR_PLUGIN_ID")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "pr-sensor".into());
    let args: Vec<String> = match std::env::var("FACTORY_PR_PLUGIN_ARGS") {
        Ok(raw) if !raw.trim().is_empty() => serde_json::from_str::<Vec<String>>(&raw)
            .unwrap_or_else(|_| raw.split_whitespace().map(str::to_string).collect()),
        _ => Vec::new(),
    };
    Some(Arc::new(JsonRpcStdioPrPlugin::new(plugin_id, cmd, args)))
}

fn is_valid_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// Normalize trailing path separators WITHOUT resolving symlinks so Unix `lstat`
/// (`symlink_metadata`) checks a trailing-slash symlink path itself rather than its target (Pass 3 P1 #3).
fn strip_trailing_separators(path: &Path) -> PathBuf {
    let raw = path.as_os_str().to_string_lossy();
    let trimmed = raw.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        path.to_path_buf()
    } else {
        PathBuf::from(trimmed)
    }
}

/// Scan a trusted plugin directory for `factory-plugin-<id>` entries while strictly rejecting
/// symlinked discovery roots (even with trailing `/`), symlinked plugin folders, symlinked
/// executables, and any canonical path escaping `dir` (P0 #2, Pass 2 P1 #2 & Pass 3 P1 #3).
pub fn scan_trusted_tracker_plugins_dir(
    dir: &Path,
    out: &mut BTreeMap<String, Arc<dyn TrackerPlugin>>,
) {
    let normalized_dir = strip_trailing_separators(dir);
    let Ok(dir_meta) = std::fs::symlink_metadata(&normalized_dir) else {
        return;
    };
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return;
    }
    let Ok(canon_dir) = std::fs::canonicalize(&normalized_dir) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&canon_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let Ok(canon_folder) = std::fs::canonicalize(&path) else {
            continue;
        };
        if !canon_folder.starts_with(&canon_dir) {
            continue;
        }
        let Some(folder_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(plugin_id) = folder_name.strip_prefix("factory-plugin-") else {
            continue;
        };
        if !is_valid_plugin_id(plugin_id) || out.contains_key(plugin_id) {
            continue;
        }
        let mjs_path = canon_folder.join(format!("{folder_name}.mjs"));
        if let Ok(m_meta) = std::fs::symlink_metadata(&mjs_path)
            && !m_meta.file_type().is_symlink()
            && m_meta.is_file()
            && let Ok(canon) = std::fs::canonicalize(&mjs_path)
            && canon.starts_with(&canon_dir)
        {
            out.insert(
                plugin_id.to_string(),
                Arc::new(JsonRpcStdioTrackerPlugin::new(
                    plugin_id,
                    "node",
                    vec![canon.to_string_lossy().into_owned()],
                )),
            );
            continue;
        }
        let bin_path = canon_folder.join(folder_name);
        if let Ok(b_meta) = std::fs::symlink_metadata(&bin_path)
            && !b_meta.file_type().is_symlink()
            && b_meta.is_file()
            && let Ok(canon) = std::fs::canonicalize(&bin_path)
            && canon.starts_with(&canon_dir)
        {
            out.insert(
                plugin_id.to_string(),
                Arc::new(JsonRpcStdioTrackerPlugin::new(plugin_id, canon, vec![])),
            );
        }
    }
}

/// Vendor-neutral tracker plugin discovery on the coordinator host (RFC-006 §2.5 & P0 #2 / P1 #7).
/// Zero vendor names are hardcoded in `crates/factory-*`: plugins are discovered strictly by
/// directory naming (`factory-plugin-<id>/factory-plugin-<id>.mjs`) with strict symlink &
/// containment enforcement, in exact precedence order:
/// 1. Explicit env override (`FACTORY_TRACKER_PLUGIN_CMD`)
/// 2. `FACTORY_PLUGINS_DIR`
/// 3. `<config_dir>/plugins/`
/// 4. `./plugins/`
pub fn discover_tracker_plugins_with_roots(
    config_dir: Option<&Path>,
    cwd_override: Option<&Path>,
) -> BTreeMap<String, Arc<dyn TrackerPlugin>> {
    let mut out: BTreeMap<String, Arc<dyn TrackerPlugin>> = BTreeMap::new();

    // 1. Single explicit env override: FACTORY_TRACKER_PLUGIN_ID + FACTORY_TRACKER_PLUGIN_CMD (+ ARGS)
    if let Ok(cmd) = std::env::var("FACTORY_TRACKER_PLUGIN_CMD")
        && !cmd.trim().is_empty()
    {
        let plugin_id = std::env::var("FACTORY_TRACKER_PLUGIN_ID")
            .ok()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| is_valid_plugin_id(s))
            .unwrap_or_else(|| "tracker".into());
        let args: Vec<String> = match std::env::var("FACTORY_TRACKER_PLUGIN_ARGS") {
            Ok(raw) if !raw.trim().is_empty() => serde_json::from_str::<Vec<String>>(&raw)
                .unwrap_or_else(|_| raw.split_whitespace().map(str::to_string).collect()),
            _ => Vec::new(),
        };
        out.insert(
            plugin_id.clone(),
            Arc::new(JsonRpcStdioTrackerPlugin::new(plugin_id, cmd.trim(), args)),
        );
    }

    // 2. Explicit env directory: FACTORY_PLUGINS_DIR
    if let Ok(env_dir) = std::env::var("FACTORY_PLUGINS_DIR")
        && !env_dir.trim().is_empty()
    {
        scan_trusted_tracker_plugins_dir(Path::new(env_dir.trim()), &mut out);
    }

    // 3. Active local config directory: <config_dir>/plugins/
    if let Some(cfg) = config_dir {
        scan_trusted_tracker_plugins_dir(&cfg.join("plugins"), &mut out);
    }

    // 4. Relative `./plugins/` directory (development checkout / co-located bundle)
    if let Some(cwd) = cwd_override {
        scan_trusted_tracker_plugins_dir(&cwd.join("plugins"), &mut out);
    } else if let Ok(cwd) = std::env::current_dir() {
        scan_trusted_tracker_plugins_dir(&cwd.join("plugins"), &mut out);
    }

    out
}

fn discover_configured_tracker_plugins(
    config_dir: Option<&Path>,
) -> BTreeMap<String, Arc<dyn TrackerPlugin>> {
    discover_tracker_plugins_with_roots(config_dir, None)
}

/// Read authoritative Pi bridge takeover state from `<stage_dir>/bridge-cursor.json`,
/// matching the strict schema validation performed by `factory-bridge.ts::loadCursorFile`.
///
/// - Missing cursor file (`NotFound`) means the bridge has not recorded human takeover (`Ok(false)`).
/// - Any unreadable, malformed, or schema-incomplete cursor file fails closed (`Err`), matching
///   the bridge's own fail-closed takeover behavior.
pub fn read_pi_bridge_takeover_state(stage_dir: &Path) -> Result<bool, String> {
    let cursor_path = stage_dir.join("bridge-cursor.json");
    let raw = match std::fs::read(&cursor_path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(format!("failed to read `{}`: {err}", cursor_path.display()));
        }
    };
    let val: serde_json::Value = serde_json::from_slice(&raw)
        .map_err(|err| format!("corrupt JSON in `{}`: {err}", cursor_path.display()))?;
    let Some(obj) = val.as_object() else {
        return Err(format!(
            "cursor JSON root in `{}` is not an object",
            cursor_path.display()
        ));
    };

    let is_non_neg_int = |key: &str| -> bool {
        let Some(v) = obj.get(key) else {
            return false;
        };
        if let Some(u) = v.as_u64() {
            return u <= MAX_SAFE_JS_INT;
        }
        if let Some(f) = v.as_f64() {
            return f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= MAX_SAFE_JS_INT as f64;
        }
        false
    };
    let is_non_neg_num = |key: &str| -> bool {
        obj.get(key)
            .and_then(|v| v.as_f64())
            .is_some_and(|f| f.is_finite() && f >= 0.0)
    };
    let is_bool = |key: &str| -> bool { obj.get(key).is_some_and(|v| v.is_boolean()) };

    let completed_verdict_ok = obj
        .get("completedVerdict")
        .is_some_and(|v| v.is_null() || v.is_string());

    let pending_completion_ok = match obj.get("pendingCompletion") {
        Some(serde_json::Value::Null) => true,
        Some(serde_json::Value::Object(p)) => {
            let transition_ok = match p.get("transition") {
                None => true,
                Some(serde_json::Value::String(s)) => !s.trim().is_empty(),
                Some(_) => false,
            };
            p.get("verdict").is_some_and(|v| v.is_string())
                && transition_ok
                && p.get("summary").is_some_and(|v| v.is_string())
                && p.get("ts_ms")
                    .and_then(|v| v.as_f64())
                    .is_some_and(f64::is_finite)
        }
        _ => false,
    };

    let aborted_ok = match obj.get("aborted") {
        None => true,
        Some(v) => v.is_boolean(),
    };

    if !is_non_neg_int("inboxOffset")
        || !is_non_neg_int("lastProcessedSeq")
        || !is_bool("initialPromptSent")
        || !is_bool("takeoverActive")
        || !is_bool("stageCompleted")
        || !completed_verdict_ok
        || !pending_completion_ok
        || !is_non_neg_num("cumulativeCostUsd")
        || !is_bool("budgetExhausted")
        || !aborted_ok
        || !is_non_neg_int("modelIndex")
        || !is_bool("failoverExhausted")
    {
        return Err(format!(
            "cursor `{}` failed strict Pi bridge schema validation (missing or invalid fields)",
            cursor_path.display()
        ));
    }

    Ok(obj["takeoverActive"]
        .as_bool()
        .expect("validated takeoverActive bool"))
}

fn load_harness_tests_registry(work_root: &Path) -> BTreeMap<String, HarnessTestSession> {
    let path = work_root.join("harness-tests").join("registry.json");
    let raw = match std::fs::read(&path) {
        Ok(b) => b,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return BTreeMap::new(),
        Err(err) => {
            tracing::warn!(
                "failed to read harness tests registry `{}`: {err}",
                path.display()
            );
            return BTreeMap::new();
        }
    };
    match serde_json::from_slice::<Vec<HarnessTestSession>>(&raw) {
        Ok(list) => list.into_iter().map(|s| (s.id.clone(), s)).collect(),
        Err(err) => {
            tracing::warn!(
                "corrupt harness tests registry `{}` ignored: {err}",
                path.display()
            );
            BTreeMap::new()
        }
    }
}

fn save_harness_tests_registry(
    work_root: &Path,
    map: &BTreeMap<String, HarnessTestSession>,
) -> std::io::Result<()> {
    let dir = work_root.join("harness-tests");
    std::fs::create_dir_all(&dir)?;
    let dest = dir.join("registry.json");
    let tmp = dir.join(format!(".registry.{}.tmp", Uuid::new_v4().simple()));
    let sessions: Vec<&HarnessTestSession> = map.values().collect();
    let payload = serde_json::to_vec_pretty(&sessions)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(&tmp, payload)?;
    std::fs::rename(&tmp, &dest)?;
    Ok(())
}
