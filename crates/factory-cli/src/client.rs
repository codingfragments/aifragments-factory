use std::time::Duration;

use factory_domain::*;
use factory_tui::{normalize_daemon_url, validate_safe_path_id};
use reqwest::Url;
use serde::Deserialize;
use thiserror::Error;

const CLI_HTTP_TIMEOUT_SECS: u64 = 15;

#[derive(Debug, Error)]
pub enum CliError {
    #[error("invalid daemon URL `{0}`")]
    InvalidUrl(String),

    #[error("invalid identifier `{0}`: must match [A-Za-z0-9_-]{{1,128}}")]
    InvalidIdentifier(String),

    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("daemon returned HTTP {status}: {message}")]
    Api { status: u16, message: String },

    #[error("{0}")]
    Message(String),
}

pub type CliResult<T> = Result<T, CliError>;

#[derive(Debug, Deserialize)]
struct ApiErrorEnvelope {
    error: Option<String>,
}

/// Thin HTTP client covering every `factoryd` REST endpoint used by the `factory` CLI.
#[derive(Debug, Clone)]
pub struct FactoryClient {
    base_url: Url,
    http: reqwest::Client,
    pub(crate) has_bearer: bool,
}

tokio::task_local! {
    // Scope the global option to this invocation, never to process or child environments.
    pub(crate) static TOKEN_FILE: std::path::PathBuf;
}

fn bearer_headers() -> CliResult<reqwest::header::HeaderMap> {
    use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
    let invalid = || CliError::Message("invalid or empty bearer credential".into());
    let raw = match TOKEN_FILE.try_with(Clone::clone) {
        Ok(path) => std::fs::read_to_string(path)
            .map_err(|_| CliError::Message("cannot read --token-file".into()))?,
        Err(_) => match std::env::var("FACTORY_TOKEN") {
            Ok(value) => value,
            Err(std::env::VarError::NotPresent) => return Ok(HeaderMap::new()),
            Err(_) => return Err(invalid()),
        },
    };
    let token = raw.trim();
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(invalid());
    }
    let mut value = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| invalid())?;
    value.set_sensitive(true);
    let mut headers = HeaderMap::new();
    headers.insert(AUTHORIZATION, value);
    Ok(headers)
}

impl FactoryClient {
    pub fn new(raw_url: &str) -> CliResult<Self> {
        Self::build(raw_url, false)
    }

    /// Construct a client that strictly disables HTTP redirects (used by coordinator-local
    /// `factory mcp` so a loopback listener can never redirect off-host — P1 #6).
    pub fn new_no_redirects(raw_url: &str) -> CliResult<Self> {
        Self::build(raw_url, true)
    }

    fn build(raw_url: &str, no_redirects: bool) -> CliResult<Self> {
        let base_url =
            normalize_daemon_url(raw_url).map_err(|_| CliError::InvalidUrl(raw_url.to_string()))?;
        let headers = bearer_headers()?;
        let mut builder =
            reqwest::Client::builder().timeout(Duration::from_secs(CLI_HTTP_TIMEOUT_SECS));
        if no_redirects || !headers.is_empty() {
            builder = builder.redirect(reqwest::redirect::Policy::none());
        }
        if no_redirects {
            builder = builder.no_proxy();
        }
        let has_bearer = !headers.is_empty();
        let http = builder.default_headers(headers).build()?;
        Ok(Self {
            base_url,
            http,
            has_bearer,
        })
    }

    pub(crate) async fn diagnostic_get<T: serde::de::DeserializeOwned>(
        &self,
        path: &[&str],
        query: &serde_json::Value,
    ) -> CliResult<T> {
        let url = self.endpoint(path)?;
        Self::decode_json(self.http.get(url).query(query).send().await?).await
    }

    pub(crate) async fn intervene_run(
        &self,
        id: &str,
        action: InterveneAction,
        note: Option<String>,
    ) -> CliResult<InterveneRunResponse> {
        Self::check_id(id)?;
        let url = self.endpoint(&["api", "runs", id, "intervene"])?;
        Self::decode_json(
            self.http
                .post(url)
                .json(&InterveneRunRequest {
                    action,
                    note,
                    change_id: None,
                })
                .send()
                .await?,
        )
        .await
    }

    pub async fn diagnose_run(&self, id: &str) -> CliResult<RunDiagnosticsResponse> {
        Self::check_id(id)?;
        let url = self.endpoint(&["api", "runs", id, "diagnostics"])?;
        Self::decode_json(self.http.get(url).send().await?).await
    }

    pub async fn unblock_run(
        &self,
        id: &str,
        request: &UnblockRunRequest,
    ) -> CliResult<UnblockRunResponse> {
        Self::check_id(id)?;
        let url = self.endpoint(&["api", "runs", id, "unblock"])?;
        Self::decode_json(self.http.post(url).json(request).send().await?).await
    }

    pub fn base_url_str(&self) -> &str {
        self.base_url.as_str().trim_end_matches('/')
    }

    fn endpoint(&self, segments: &[&str]) -> CliResult<Url> {
        let mut url = self.base_url.clone();
        {
            let mut path = url
                .path_segments_mut()
                .map_err(|_| CliError::InvalidUrl(self.base_url.to_string()))?;
            path.pop_if_empty();
            for seg in segments {
                path.push(seg);
            }
        }
        Ok(url)
    }

    fn check_id(id: &str) -> CliResult<()> {
        validate_safe_path_id(id).map_err(|_| CliError::InvalidIdentifier(id.to_string()))
    }

    async fn decode_json<T: for<'de> Deserialize<'de>>(resp: reqwest::Response) -> CliResult<T> {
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
            return Err(CliError::Api {
                status: status.as_u16(),
                message,
            });
        }
        Ok(resp.json::<T>().await?)
    }

    async fn decode_text(resp: reqwest::Response) -> CliResult<String> {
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
            return Err(CliError::Api {
                status: status.as_u16(),
                message,
            });
        }
        // P1 #6: Propagate body read failures on 2xx responses instead of writing an empty string!
        Ok(resp.text().await?)
    }

    pub async fn probe_web_ui_available(&self) -> bool {
        let Ok(url) = self.endpoint(&[]) else {
            return false;
        };
        match self.http.head(url).send().await {
            Ok(resp) => resp.status().is_success(),
            Err(_) => false,
        }
    }

    pub async fn health(&self) -> CliResult<HealthResponse> {
        let resp = self
            .http
            .get(self.endpoint(&["api", "health"])?)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn state(&self) -> CliResult<FactorySnapshot> {
        let resp = self
            .http
            .get(self.endpoint(&["api", "state"])?)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn workflows(&self) -> CliResult<WorkflowCatalogResponse> {
        let resp = self
            .http
            .get(self.endpoint(&["api", "workflows"])?)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn create_project(
        &self,
        req: &CreateProjectRequest,
    ) -> CliResult<CreateProjectResponse> {
        let resp = self
            .http
            .post(self.endpoint(&["api", "projects"])?)
            .json(req)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn start_requirement(
        &self,
        req: &StartRequirementRequest,
    ) -> CliResult<StartRequirementResponse> {
        let resp = self
            .http
            .post(self.endpoint(&["api", "requirements", "start"])?)
            .json(req)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn archive_run(
        &self,
        run_id: &str,
        unarchive: bool,
    ) -> CliResult<ArchiveRunResponse> {
        Self::check_id(run_id)?;
        let resp = self
            .http
            .post(self.endpoint(&["api", "runs", run_id, "archive"])?)
            .json(&ArchiveRunRequest { unarchive })
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn promote_run_to_stacked(
        &self,
        run_id: &str,
    ) -> CliResult<PromoteRunToStackedResponse> {
        Self::check_id(run_id)?;
        let resp = self
            .http
            .post(self.endpoint(&["api", "runs", run_id, "stack-next"])?)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn update_run_auto_merge(
        &self,
        run_id: &str,
        enabled: bool,
    ) -> CliResult<UpdateRunAutoMergeResponse> {
        Self::check_id(run_id)?;
        let resp = self
            .http
            .put(self.endpoint(&["api", "runs", run_id, "auto-merge"])?)
            .json(&UpdateRunAutoMergeRequest { enabled })
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn steer_stage(
        &self,
        attempt_id: &str,
        mode: SteerMode,
        message: Option<String>,
    ) -> CliResult<CommandAck> {
        Self::check_id(attempt_id)?;
        let resp = self
            .http
            .post(self.endpoint(&["api", "stages", attempt_id, "steer"])?)
            .json(&SteerStageRequest { mode, message })
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn handback_stage(
        &self,
        attempt_id: &str,
        note: Option<String>,
    ) -> CliResult<CommandAck> {
        Self::check_id(attempt_id)?;
        let resp = self
            .http
            .post(self.endpoint(&["api", "stages", attempt_id, "handback"])?)
            .json(&HandbackRequest { note })
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn focus_rex(
        &self,
        attempt_id: &str,
        client_id: Option<String>,
    ) -> CliResult<FocusOutcome> {
        Self::check_id(attempt_id)?;
        let resp = self
            .http
            .post(self.endpoint(&["api", "stages", attempt_id, "focus-rex"])?)
            .json(&FocusRexRequest { client_id })
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn resolve_gate(
        &self,
        gate_id: &str,
        response: serde_json::Value,
    ) -> CliResult<ResolveGateResponse> {
        Self::check_id(gate_id)?;
        let resp = self
            .http
            .post(self.endpoint(&["api", "gates", gate_id, "resolve"])?)
            .json(&ResolveGateRequest { response })
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn create_persona(
        &self,
        persona: &ResolvedPersona,
    ) -> CliResult<PersonaActionResponse> {
        let resp = self
            .http
            .post(self.endpoint(&["api", "personas"])?)
            .json(persona)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn update_persona(
        &self,
        persona_id: &str,
        persona: &ResolvedPersona,
    ) -> CliResult<PersonaActionResponse> {
        Self::check_id(persona_id)?;
        let resp = self
            .http
            .put(self.endpoint(&["api", "personas", persona_id])?)
            .json(persona)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn delete_persona(&self, persona_id: &str) -> CliResult<DeletePersonaResponse> {
        Self::check_id(persona_id)?;
        let resp = self
            .http
            .delete(self.endpoint(&["api", "personas", persona_id])?)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn search_memory(
        &self,
        query: &str,
        limit: usize,
    ) -> CliResult<MemorySearchResponse> {
        let mut url = self.endpoint(&["api", "memory", "search"])?;
        url.query_pairs_mut()
            .append_pair("q", query)
            .append_pair("limit", &limit.to_string());
        let resp = self.http.get(url).send().await?;
        Self::decode_json(resp).await
    }

    pub async fn decide_memory_proposal(
        &self,
        proposal_id: &str,
        accept: bool,
    ) -> CliResult<MemoryProposalDecisionResponse> {
        Self::check_id(proposal_id)?;
        let action = if accept { "accept" } else { "reject" };
        let resp = self
            .http
            .post(self.endpoint(&["api", "memory", "proposals", proposal_id, action])?)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn acknowledge_memory_awareness(
        &self,
        event_id: &str,
    ) -> CliResult<MemoryAwarenessActionResponse> {
        Self::check_id(event_id)?;
        let resp = self
            .http
            .post(self.endpoint(&["api", "memory", "awareness", event_id, "acknowledge"])?)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn revert_memory_awareness(
        &self,
        event_id: &str,
    ) -> CliResult<MemoryAwarenessActionResponse> {
        Self::check_id(event_id)?;
        let resp = self
            .http
            .post(self.endpoint(&["api", "memory", "awareness", event_id, "revert"])?)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn list_feedback(&self) -> CliResult<Vec<FeedbackItem>> {
        let resp = self
            .http
            .get(self.endpoint(&["api", "feedback"])?)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn create_feedback(&self, req: &CreateFeedbackRequest) -> CliResult<FeedbackItem> {
        let resp = self
            .http
            .post(self.endpoint(&["api", "feedback"])?)
            .json(req)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn export_feedback_markdown(&self) -> CliResult<String> {
        let resp = self
            .http
            .get(self.endpoint(&["api", "feedback", "export.md"])?)
            .send()
            .await?;
        Self::decode_text(resp).await
    }

    pub async fn promote_feedback(
        &self,
        feedback_id: &str,
        req: &PromoteFeedbackRequest,
    ) -> CliResult<PromoteFeedbackResponse> {
        Self::check_id(feedback_id)?;
        let resp = self
            .http
            .post(self.endpoint(&["api", "feedback", feedback_id, "promote"])?)
            .json(req)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn create_requirement(
        &self,
        req: &CreateRequirementRequest,
    ) -> CliResult<CreateRequirementResponse> {
        let resp = self
            .http
            .post(self.endpoint(&["api", "requirements"])?)
            .json(req)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn import_requirements(
        &self,
        req: &ImportRequirementsRequest,
    ) -> CliResult<ImportRequirementsResponse> {
        let resp = self
            .http
            .post(self.endpoint(&["api", "requirements", "import"])?)
            .json(req)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn sync_tracker_requirements(
        &self,
        req: &SyncTrackerRequest,
    ) -> CliResult<SyncTrackerResponse> {
        let resp = self
            .http
            .post(self.endpoint(&["api", "requirements", "sync-tracker"])?)
            .json(req)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn comment_tracker_pr_link(
        &self,
        requirement_id: &str,
        req: &CommentTrackerPrLinkRequest,
    ) -> CliResult<CommentTrackerPrLinkResponse> {
        let resp = self
            .http
            .post(self.endpoint(&["api", "requirements", requirement_id, "comment-pr-link"])?)
            .json(req)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn list_requirements(
        &self,
        project: Option<&str>,
        status: Option<&str>,
        label: Option<&str>,
        source: Option<&str>,
    ) -> CliResult<ListRequirementsResponse> {
        let mut url = self.endpoint(&["api", "requirements"])?;
        {
            let mut pairs = url.query_pairs_mut();
            if let Some(p) = project {
                pairs.append_pair("project", p);
            }
            if let Some(s) = status {
                pairs.append_pair("status", s);
            }
            if let Some(l) = label {
                pairs.append_pair("label", l);
            }
            if let Some(src) = source {
                pairs.append_pair("source", src);
            }
        }
        let resp = self.http.get(url).send().await?;
        Self::decode_json(resp).await
    }

    pub async fn patch_requirement(
        &self,
        requirement_id: &str,
        req: &PatchRequirementRequest,
    ) -> CliResult<Requirement> {
        Self::check_id(requirement_id)?;
        let resp = self
            .http
            .patch(self.endpoint(&["api", "requirements", requirement_id])?)
            .json(req)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn start_queued_requirement(
        &self,
        requirement_id: &str,
        req: &StartQueuedRequirementRequest,
    ) -> CliResult<StartRequirementResponse> {
        Self::check_id(requirement_id)?;
        let resp = self
            .http
            .post(self.endpoint(&["api", "requirements", requirement_id, "start"])?)
            .json(req)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    // ---- Multi-Harness Profiles & Model Catalog ----

    pub async fn list_harnesses(&self) -> CliResult<Vec<HarnessProfile>> {
        let resp = self
            .http
            .get(self.endpoint(&["api", "harnesses"])?)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn import_harness(
        &self,
        req: &ImportHarnessProfileRequest,
    ) -> CliResult<HarnessProfileActionResponse> {
        let resp = self
            .http
            .post(self.endpoint(&["api", "harnesses", "import"])?)
            .json(req)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn export_harness_yaml(&self, id: &str) -> CliResult<String> {
        Self::check_id(id)?;
        let resp = self
            .http
            .get(self.endpoint(&["api", "harnesses", id, "export.yaml"])?)
            .send()
            .await?;
        Self::decode_text(resp).await
    }

    pub async fn delete_harness(&self, id: &str) -> CliResult<DeleteHarnessProfileResponse> {
        Self::check_id(id)?;
        let resp = self
            .http
            .delete(self.endpoint(&["api", "harnesses", id])?)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn get_harness_models(&self, id: &str) -> CliResult<HarnessCatalogSnapshot> {
        Self::check_id(id)?;
        let resp = self
            .http
            .get(self.endpoint(&["api", "harnesses", id, "models"])?)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn refresh_harness_catalog(
        &self,
        id: &str,
        req: &RefreshHarnessCatalogRequest,
    ) -> CliResult<RefreshHarnessCatalogResponse> {
        Self::check_id(id)?;
        let resp = self
            .http
            .post(self.endpoint(&["api", "harnesses", id, "refresh-catalog"])?)
            .json(req)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn copy_host_catalog(&self, id: &str) -> CliResult<CopyHostCatalogResponse> {
        Self::check_id(id)?;
        let resp = self
            .http
            .post(self.endpoint(&["api", "harnesses", id, "copy-host-catalog"])?)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn get_settings(&self) -> CliResult<FactorySettings> {
        let resp = self
            .http
            .get(self.endpoint(&["api", "settings"])?)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn set_default_harness(&self, id: &str) -> CliResult<UpdateDefaultHarnessResponse> {
        Self::check_id(id)?;
        let resp = self
            .http
            .put(self.endpoint(&["api", "settings", "default-harness"])?)
            .json(&UpdateDefaultHarnessRequest {
                default_harness_id: id.to_string(),
            })
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn list_prs(
        &self,
        project_id: Option<&str>,
        state: Option<&str>,
        include_superseded: bool,
    ) -> CliResult<ListPrsResponse> {
        let mut url = self.endpoint(&["api", "prs"])?;
        {
            let mut pairs = url.query_pairs_mut();
            if let Some(p) = project_id {
                pairs.append_pair("project_id", p);
            }
            if let Some(s) = state {
                pairs.append_pair("state", s);
            }
            if include_superseded {
                pairs.append_pair("include_superseded", "true");
            }
        }
        let resp = self.http.get(url).send().await?;
        Self::decode_json(resp).await
    }

    pub async fn poll_single_pr(&self, pr_id: &str) -> CliResult<PollPrResponse> {
        Self::check_id(pr_id)?;
        let resp = self
            .http
            .post(self.endpoint(&["api", "prs", pr_id, "poll"])?)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn poll_prs(&self, req: &PollPrRequest) -> CliResult<PollPrResponse> {
        let resp = self
            .http
            .post(self.endpoint(&["api", "prs", "poll"])?)
            .json(req)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn merge_pr(&self, pr_id: &str, req: &MergePrRequest) -> CliResult<MergePrResponse> {
        Self::check_id(pr_id)?;
        let resp = self
            .http
            .post(self.endpoint(&["api", "prs", pr_id, "merge"])?)
            .json(req)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn hide_pr(&self, pr_id: &str, hidden: bool) -> CliResult<HidePrResponse> {
        Self::check_id(pr_id)?;
        let resp = self
            .http
            .post(self.endpoint(&["api", "prs", pr_id, "hide"])?)
            .json(&HidePrRequest { hidden })
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn poll_run_prs(&self, run_id: &str) -> CliResult<PollPrResponse> {
        Self::check_id(run_id)?;
        let resp = self
            .http
            .post(self.endpoint(&["api", "runs", run_id, "poll-pr"])?)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn update_node_paths(
        &self,
        node_id: &str,
        req: &UpdateNodePathsRequest,
    ) -> CliResult<UpdateNodePathsResponse> {
        Self::check_id(node_id)?;
        let resp = self
            .http
            .put(self.endpoint(&["api", "nodes", node_id, "paths"])?)
            .json(req)
            .send()
            .await?;
        Self::decode_json(resp).await
    }

    pub async fn test_plugin(&self, plugin_id: &str) -> CliResult<PluginHealthTestResponse> {
        Self::check_id(plugin_id)?;
        let resp = self
            .http
            .post(self.endpoint(&["api", "plugins", plugin_id, "test"])?)
            .json(&serde_json::json!({}))
            .send()
            .await?;
        Self::decode_json(resp).await
    }
}
