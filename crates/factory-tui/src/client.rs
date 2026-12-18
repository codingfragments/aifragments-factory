use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use factory_domain::*;
use factory_store::FactoryStore;
use futures_util::StreamExt;
use reqwest::Url;
use serde::Deserialize;
use thiserror::Error;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

pub const DEFAULT_DAEMON_URL: &str = "http://127.0.0.1:4170";
const MAX_SSE_LINE_BYTES: usize = 64 * 1024;
const SSE_IDLE_READ_TIMEOUT_SECS: u64 = 45;
const HTTP_TIMEOUT_SECS: u64 = 10;

#[derive(Debug, Error)]
pub enum TuiError {
    #[error(
        "invalid daemon URL `{0}`: must be a valid http:// or https:// base URL without query, fragment, or userinfo"
    )]
    InvalidUrl(String),

    #[error("invalid identifier `{0}`: must match [A-Za-z0-9_-]{{1,128}}")]
    InvalidIdentifier(String),

    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("daemon returned {status}: {message}")]
    Api { status: u16, message: String },

    #[error("store error: {0}")]
    Store(#[from] factory_store::StoreError),

    #[error("bad input: {0}")]
    BadInput(String),
}

impl TuiError {
    /// True strictly when the error represents an unreachable daemon (connect / timeout failure),
    /// NOT an HTTP API error or JSON decode mismatch (P1-3).
    pub fn is_connectivity_error(&self) -> bool {
        match self {
            Self::Http(err) => err.is_connect() || err.is_timeout(),
            _ => false,
        }
    }
}

pub type TuiResult<T> = Result<T, TuiError>;

#[derive(Debug, Deserialize)]
struct ApiErrorEnvelope {
    error: Option<String>,
}

/// Abstract TUI backend implemented by both `HttpTuiClient` (live `factoryd`) and `DemoTuiClient` (`--demo`).
#[async_trait]
pub trait TuiBackend: Send + Sync {
    async fn fetch_state(&self) -> TuiResult<FactorySnapshot>;
    async fn resolve_gate(
        &self,
        gate_id: &str,
        response: serde_json::Value,
    ) -> TuiResult<ResolveGateResponse>;
    async fn focus_rex(
        &self,
        attempt_id: &str,
        client_id: Option<String>,
    ) -> TuiResult<FocusOutcome>;
    async fn create_feedback(&self, req: CreateFeedbackRequest) -> TuiResult<FeedbackItem>;
    async fn start_queued_requirement(
        &self,
        requirement_id: &str,
        req: StartQueuedRequirementRequest,
    ) -> TuiResult<StartRequirementResponse>;
    async fn fetch_artifact_content(&self, artifact_id: &str)
    -> TuiResult<ArtifactContentResponse>;
    async fn fetch_run_concurrency_report(&self, run_id: &str) -> TuiResult<PlanConcurrencyReport>;
    /// True only when running the local standalone in-memory demo client (no daemon).
    fn is_standalone_demo(&self) -> bool;
    fn endpoint_label(&self) -> String;
}

/// Validate a safe daemon path identifier matching `[A-Za-z0-9_-]{1,128}` (P2-1).
pub fn validate_safe_path_id(id: &str) -> TuiResult<()> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(TuiError::InvalidIdentifier(id.to_string()));
    }
    Ok(())
}

/// Validate and normalize a coordinator HTTP base URL using `reqwest::Url` (P2-1).
pub fn normalize_daemon_url(raw: &str) -> TuiResult<Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(TuiError::InvalidUrl(raw.to_string()));
    }
    let mut url = Url::parse(trimmed).map_err(|_| TuiError::InvalidUrl(raw.to_string()))?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(TuiError::InvalidUrl(raw.to_string()));
    }
    // Normalize trailing slashes from base path
    let cleaned_path = url.path().trim_end_matches('/').to_string();
    url.set_path(&cleaned_path);
    Ok(url)
}

/// Live HTTP + SSE client talking to `factoryd`.
#[derive(Debug, Clone)]
pub struct HttpTuiClient {
    base_url: Url,
    http: reqwest::Client,
    sse_http: reqwest::Client,
}

impl HttpTuiClient {
    pub fn new(base_url: &str) -> TuiResult<Self> {
        let base_url = normalize_daemon_url(base_url)?;
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(HTTP_TIMEOUT_SECS))
            .build()?;
        let sse_http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .build()?;
        Ok(Self {
            base_url,
            http,
            sse_http,
        })
    }

    pub fn base_url(&self) -> &str {
        self.base_url.as_str().trim_end_matches('/')
    }

    fn endpoint(&self, segments: &[&str]) -> TuiResult<Url> {
        let mut url = self.base_url.clone();
        {
            let mut path = url
                .path_segments_mut()
                .map_err(|_| TuiError::InvalidUrl(self.base_url.to_string()))?;
            path.pop_if_empty();
            for seg in segments {
                path.push(seg);
            }
        }
        Ok(url)
    }

    async fn decode_json<T: for<'de> Deserialize<'de>>(resp: reqwest::Response) -> TuiResult<T> {
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            let message = serde_json::from_str::<ApiErrorEnvelope>(&body)
                .ok()
                .and_then(|e| e.error)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    if body.trim().is_empty() {
                        status.to_string()
                    } else {
                        body
                    }
                });
            return Err(TuiError::Api {
                status: status.as_u16(),
                message,
            });
        }
        Ok(resp.json::<T>().await?)
    }

    /// Spawn a background SSE listener on `GET /api/events` with per-line size capping (64 KiB),
    /// idle read timeout (45s), exponential backoff reconnect, and clean shutdown (P2-2).
    pub fn spawn_sse_listener(
        &self,
        tx: mpsc::UnboundedSender<SseSignal>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        let url = self
            .endpoint(&["api", "events"])
            .expect("valid base_url produces valid events endpoint");
        let client = self.sse_http.clone();
        tokio::spawn(async move {
            let mut backoff = Duration::from_secs(1);
            loop {
                if *shutdown_rx.borrow() {
                    break;
                }
                let connect = tokio::select! {
                    _ = shutdown_rx.changed() => break,
                    res = client.get(url.clone()).header("accept", "text/event-stream").send() => res,
                };
                match connect {
                    Ok(resp) if resp.status().is_success() => {
                        backoff = Duration::from_secs(1);
                        let _ = tx.send(SseSignal::Connected);
                        let mut stream = resp.bytes_stream();
                        let mut line_buf: Vec<u8> = Vec::new();
                        let mut discarding_oversized = false;
                        loop {
                            let next_chunk = tokio::select! {
                                _ = shutdown_rx.changed() => return,
                                item = tokio::time::timeout(
                                    Duration::from_secs(SSE_IDLE_READ_TIMEOUT_SECS),
                                    stream.next()
                                ) => item,
                            };
                            let Ok(Some(Ok(chunk))) = next_chunk else {
                                break;
                            };
                            // Process byte-by-byte / slice-by-slice per LF so an oversized line
                            // never drops valid neighboring lines in the same network chunk (P2-2).
                            let mut slice = chunk.as_ref();
                            while !slice.is_empty() {
                                if let Some(nl_pos) = slice.iter().position(|&b| b == b'\n') {
                                    let head = &slice[..nl_pos];
                                    slice = &slice[nl_pos + 1..];
                                    if discarding_oversized {
                                        discarding_oversized = false;
                                        line_buf.clear();
                                        let _ = tx.send(SseSignal::RefreshNeeded);
                                        continue;
                                    }
                                    if line_buf.len().saturating_add(head.len())
                                        > MAX_SSE_LINE_BYTES
                                    {
                                        line_buf.clear();
                                        let _ = tx.send(SseSignal::RefreshNeeded);
                                        continue;
                                    }
                                    line_buf.extend_from_slice(head);
                                    let line = String::from_utf8_lossy(&line_buf);
                                    let trimmed = line.trim();
                                    if let Some(data) = trimmed.strip_prefix("data:")
                                        && !data.trim().is_empty()
                                    {
                                        let _ = tx.send(SseSignal::RefreshNeeded);
                                    }
                                    line_buf.clear();
                                } else {
                                    if !discarding_oversized {
                                        if line_buf.len().saturating_add(slice.len())
                                            > MAX_SSE_LINE_BYTES
                                        {
                                            line_buf.clear();
                                            discarding_oversized = true;
                                        } else {
                                            line_buf.extend_from_slice(slice);
                                        }
                                    }
                                    break;
                                }
                            }
                        }
                        let _ = tx.send(SseSignal::Disconnected);
                    }
                    _ => {
                        let _ = tx.send(SseSignal::Disconnected);
                    }
                }
                tokio::select! {
                    _ = shutdown_rx.changed() => break,
                    _ = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(Duration::from_secs(15));
            }
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseSignal {
    Connected,
    Disconnected,
    RefreshNeeded,
}

#[async_trait]
impl TuiBackend for HttpTuiClient {
    async fn fetch_state(&self) -> TuiResult<FactorySnapshot> {
        let url = self.endpoint(&["api", "state"])?;
        let resp = self.http.get(url).send().await?;
        Self::decode_json(resp).await
    }

    async fn resolve_gate(
        &self,
        gate_id: &str,
        response: serde_json::Value,
    ) -> TuiResult<ResolveGateResponse> {
        validate_safe_path_id(gate_id)?;
        let url = self.endpoint(&["api", "gates", gate_id, "resolve"])?;
        let resp = self
            .http
            .post(url)
            .json(&ResolveGateRequest { response })
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    async fn focus_rex(
        &self,
        attempt_id: &str,
        client_id: Option<String>,
    ) -> TuiResult<FocusOutcome> {
        validate_safe_path_id(attempt_id)?;
        let url = self.endpoint(&["api", "stages", attempt_id, "focus-rex"])?;
        let resp = self
            .http
            .post(url)
            .json(&FocusRexRequest { client_id })
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    async fn create_feedback(&self, req: CreateFeedbackRequest) -> TuiResult<FeedbackItem> {
        let url = self.endpoint(&["api", "feedback"])?;
        let resp = self.http.post(url).json(&req).send().await?;
        Self::decode_json(resp).await
    }

    async fn start_queued_requirement(
        &self,
        requirement_id: &str,
        req: StartQueuedRequirementRequest,
    ) -> TuiResult<StartRequirementResponse> {
        validate_safe_path_id(requirement_id)?;
        let url = self.endpoint(&["api", "requirements", requirement_id, "start"])?;
        let resp = self.http.post(url).json(&req).send().await?;
        Self::decode_json(resp).await
    }

    async fn fetch_artifact_content(
        &self,
        artifact_id: &str,
    ) -> TuiResult<ArtifactContentResponse> {
        validate_safe_path_id(artifact_id)?;
        let url = self.endpoint(&["api", "artifacts", artifact_id, "content"])?;
        let resp = self.http.get(url).send().await?;
        Self::decode_json(resp).await
    }

    async fn fetch_run_concurrency_report(&self, run_id: &str) -> TuiResult<PlanConcurrencyReport> {
        validate_safe_path_id(run_id)?;
        let url = self.endpoint(&["api", "runs", run_id, "concurrency-report"])?;
        let resp = self.http.get(url).send().await?;
        Self::decode_json(resp).await
    }

    fn is_standalone_demo(&self) -> bool {
        false
    }

    fn endpoint_label(&self) -> String {
        self.base_url().to_string()
    }
}

/// Standalone in-memory `--demo` backend seeded directly from `factory_store::demo::seed_demo`,
/// mirroring `factory-daemon --demo` persistence & idempotency semantics 1:1 (P1-5).
pub struct DemoTuiClient {
    store: Mutex<FactoryStore>,
}

impl DemoTuiClient {
    pub fn new() -> TuiResult<Self> {
        let store = FactoryStore::open_in_memory()?;
        factory_store::demo::seed_demo(&store)?;
        Ok(Self {
            store: Mutex::new(store),
        })
    }
}

#[async_trait]
impl TuiBackend for DemoTuiClient {
    async fn fetch_state(&self) -> TuiResult<FactorySnapshot> {
        let store = self
            .store
            .lock()
            .map_err(|_| TuiError::BadInput("demo store lock poisoned".into()))?;
        Ok(store.load_snapshot(true)?)
    }

    async fn resolve_gate(
        &self,
        gate_id: &str,
        response: serde_json::Value,
    ) -> TuiResult<ResolveGateResponse> {
        validate_safe_path_id(gate_id)?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        let store = self
            .store
            .lock()
            .map_err(|_| TuiError::BadInput("demo store lock poisoned".into()))?;
        let gate = store
            .list_gates(false)?
            .into_iter()
            .find(|g| g.id == gate_id)
            .ok_or_else(|| TuiError::Api {
                status: 404,
                message: format!("gate `{gate_id}` not found"),
            })?;

        if let GatePayload::HumanStageDecision {
            ref transitions, ..
        } = gate.request
        {
            let chosen = response
                .get("transition")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    TuiError::BadInput(
                        "HumanStageDecision requires a non-empty `transition`".into(),
                    )
                })?;
            if !transitions.iter().any(|t| t == chosen) {
                return Err(TuiError::BadInput(format!(
                    "transition `{chosen}` is not declared for gate `{gate_id}`"
                )));
            }
        }

        // Delegate idempotent retry & conflict semantics directly to FactoryStore::resolve_gate
        // (mirrors factory-daemon/src/routes.rs --demo behavior 1:1 without fabricating attempt verdicts).
        store.resolve_gate(gate_id, &response, now_ms)?;
        if gate.gate_type.is_worker_delivered() {
            store.mark_gate_delivered(gate_id, now_ms)?;
        }

        Ok(ResolveGateResponse {
            ok: true,
            gate_id: gate_id.to_string(),
            delivered: true,
        })
    }

    async fn focus_rex(
        &self,
        attempt_id: &str,
        _client_id: Option<String>,
    ) -> TuiResult<FocusOutcome> {
        validate_safe_path_id(attempt_id)?;
        let store = self
            .store
            .lock()
            .map_err(|_| TuiError::BadInput("demo store lock poisoned".into()))?;
        let att = store
            .list_stage_attempts(None)?
            .into_iter()
            .find(|a| a.id == attempt_id)
            .ok_or_else(|| TuiError::Api {
                status: 404,
                message: format!("stage attempt `{attempt_id}` not found"),
            })?;
        let handle = att
            .mux_handle
            .ok_or_else(|| TuiError::BadInput("stage attempt has no Rex mux handle".into()))?;
        Ok(FocusOutcome::ManualHint {
            reason: "Standalone --demo mode does not connect to a live Rex client.".into(),
            cli_command: format!("rex focus -s {} {}", handle.session_id, handle.block_id),
        })
    }

    async fn create_feedback(&self, req: CreateFeedbackRequest) -> TuiResult<FeedbackItem> {
        let title = req.title.trim();
        if title.is_empty() {
            return Err(TuiError::BadInput(
                "feedback title must not be empty".into(),
            ));
        }
        let item = FeedbackItem {
            id: format!("fb-{}", Uuid::new_v4().simple()),
            kind: req.kind,
            title: title.to_string(),
            notes: req.notes.trim().to_string(),
            route: req.route,
            project_id: req.project_id,
            run_id: req.run_id,
            stage_id: req.stage_id,
            screenshot_path: req.screenshot_path,
            status: FeedbackStatus::New,
            created_at_ms: chrono::Utc::now().timestamp_millis(),
        };
        let store = self
            .store
            .lock()
            .map_err(|_| TuiError::BadInput("demo store lock poisoned".into()))?;
        store.insert_feedback(&item)?;
        Ok(item)
    }

    async fn start_queued_requirement(
        &self,
        requirement_id: &str,
        _req: StartQueuedRequirementRequest,
    ) -> TuiResult<StartRequirementResponse> {
        Err(TuiError::BadInput(format!(
            "Starting queued requirement `{requirement_id}` is disabled in standalone --demo mode."
        )))
    }

    async fn fetch_artifact_content(
        &self,
        artifact_id: &str,
    ) -> TuiResult<ArtifactContentResponse> {
        Err(TuiError::Api {
            status: 404,
            message: format!(
                "artifact `{artifact_id}` content unavailable in standalone --demo mode"
            ),
        })
    }

    async fn fetch_run_concurrency_report(&self, run_id: &str) -> TuiResult<PlanConcurrencyReport> {
        Err(TuiError::Api {
            status: 404,
            message: format!(
                "concurrency report for `{run_id}` unavailable in standalone --demo mode"
            ),
        })
    }

    fn is_standalone_demo(&self) -> bool {
        true
    }

    fn endpoint_label(&self) -> String {
        "standalone --demo".into()
    }
}
