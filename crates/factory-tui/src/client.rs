use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use factory_domain::*;
use factory_store::FactoryStore;
use futures_util::StreamExt;
use serde::Deserialize;
use thiserror::Error;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

pub const DEFAULT_DAEMON_URL: &str = "http://127.0.0.1:4170";
const MAX_SSE_LINE_BYTES: usize = 64 * 1024;
const HTTP_TIMEOUT_SECS: u64 = 10;

#[derive(Debug, Error)]
pub enum TuiError {
    #[error("invalid daemon URL `{0}`: must start with http:// or https:// and include a host")]
    InvalidUrl(String),

    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("daemon returned {status}: {message}")]
    Api { status: u16, message: String },

    #[error("store error: {0}")]
    Store(#[from] factory_store::StoreError),

    #[error("bad input: {0}")]
    BadInput(String),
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
    fn is_demo(&self) -> bool;
    fn endpoint_label(&self) -> String;
}

/// Validate and normalize a coordinator HTTP base URL.
pub fn normalize_daemon_url(raw: &str) -> TuiResult<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let rest = if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else {
        return Err(TuiError::InvalidUrl(raw.to_string()));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(TuiError::InvalidUrl(raw.to_string()));
    }
    Ok(trimmed.to_string())
}

/// Live HTTP + SSE client talking to `factoryd`.
#[derive(Debug, Clone)]
pub struct HttpTuiClient {
    base_url: String,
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
        &self.base_url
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

    /// Spawn a background SSE listener on `GET /api/events` that notifies `tx` whenever
    /// daemon state updates arrive. Uses bounded line buffering and exponential backoff reconnect.
    pub fn spawn_sse_listener(
        &self,
        tx: mpsc::UnboundedSender<SseSignal>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        let url = format!("{}/api/events", self.base_url);
        let client = self.sse_http.clone();
        tokio::spawn(async move {
            let mut backoff = Duration::from_secs(1);
            loop {
                if *shutdown_rx.borrow() {
                    break;
                }
                let connect = tokio::select! {
                    _ = shutdown_rx.changed() => break,
                    res = client.get(&url).header("accept", "text/event-stream").send() => res,
                };
                match connect {
                    Ok(resp) if resp.status().is_success() => {
                        backoff = Duration::from_secs(1);
                        let _ = tx.send(SseSignal::Connected);
                        let mut stream = resp.bytes_stream();
                        let mut buf: Vec<u8> = Vec::new();
                        loop {
                            let next_chunk = tokio::select! {
                                _ = shutdown_rx.changed() => return,
                                item = stream.next() => item,
                            };
                            let Some(chunk_res) = next_chunk else {
                                break;
                            };
                            let Ok(chunk) = chunk_res else {
                                break;
                            };
                            if buf.len().saturating_add(chunk.len()) > MAX_SSE_LINE_BYTES {
                                // Drop oversized frame defensively and force a clean state refresh
                                buf.clear();
                                let _ = tx.send(SseSignal::RefreshNeeded);
                                continue;
                            }
                            buf.extend_from_slice(&chunk);
                            while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                                let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
                                let line = String::from_utf8_lossy(&line_bytes);
                                let trimmed = line.trim();
                                if let Some(data) = trimmed.strip_prefix("data:") {
                                    let payload = data.trim();
                                    if !payload.is_empty() {
                                        let _ = tx.send(SseSignal::RefreshNeeded);
                                    }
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
        let resp = self
            .http
            .get(format!("{}/api/state", self.base_url))
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    async fn resolve_gate(
        &self,
        gate_id: &str,
        response: serde_json::Value,
    ) -> TuiResult<ResolveGateResponse> {
        let resp = self
            .http
            .post(format!("{}/api/gates/{gate_id}/resolve", self.base_url))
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
        let resp = self
            .http
            .post(format!(
                "{}/api/stages/{attempt_id}/focus-rex",
                self.base_url
            ))
            .json(&FocusRexRequest { client_id })
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    async fn create_feedback(&self, req: CreateFeedbackRequest) -> TuiResult<FeedbackItem> {
        let resp = self
            .http
            .post(format!("{}/api/feedback", self.base_url))
            .json(&req)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    fn is_demo(&self) -> bool {
        false
    }

    fn endpoint_label(&self) -> String {
        self.base_url.clone()
    }
}

/// Standalone in-memory `--demo` backend seeded directly from `factory_store::demo::seed_demo`.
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
        if gate.status != GateStatus::Pending {
            return Err(TuiError::Api {
                status: 409,
                message: format!("gate `{gate_id}` is already closed"),
            });
        }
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

        store.resolve_gate(gate_id, &response, now_ms)?;
        let still_pending = store
            .list_gates(true)?
            .into_iter()
            .any(|g| g.run_id == gate.run_id);
        if !still_pending {
            if let Some(mut att) = store
                .list_stage_attempts(Some(&gate.run_id))?
                .into_iter()
                .find(|a| a.id == gate.attempt_id)
                && att.status == StageAttemptStatus::WaitingForHuman
            {
                att.status = if gate.gate_type.is_coordinator_only() {
                    StageAttemptStatus::Succeeded
                } else {
                    StageAttemptStatus::Running
                };
                if gate.gate_type.is_coordinator_only() {
                    att.ended_at_ms = Some(now_ms);
                    att.verdict = Some(StageVerdict::Pass);
                }
                store.upsert_stage_attempt(&att)?;
            }
            if let Some(run) = store.list_runs()?.into_iter().find(|r| r.id == gate.run_id)
                && run.status == RunStatus::WaitingForHuman
            {
                store.update_run_status(&run.id, RunStatus::Running, None, now_ms)?;
            }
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
            reason: "Standalone --demo mode does not attach to a live Rex client.".into(),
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

    fn is_demo(&self) -> bool {
        true
    }

    fn endpoint_label(&self) -> String {
        "standalone --demo".into()
    }
}
