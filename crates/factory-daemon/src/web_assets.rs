use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderValue, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};

include!(concat!(env!("OUT_DIR"), "/embedded_web_assets.rs"));

/// Static Web UI asset source served by `factoryd` on non-`/api/*` routes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebAssetsConfig {
    /// Serve the SvelteKit static bundle embedded at compile time (`--features embed-web`).
    Embedded,
    /// Serve a static directory on disk (dev override via `--web-dir`).
    Disk(PathBuf),
    /// Serve an explicit in-memory static table (used in unit tests).
    StaticTable(&'static [(&'static str, &'static [u8])]),
    /// Disable static Web UI serving (return 404 for non-`/api/*` routes).
    Disabled,
}

impl WebAssetsConfig {
    pub fn embedded_default() -> Self {
        if EMBEDDED_WEB_ASSETS.is_empty() {
            Self::Disabled
        } else {
            Self::Embedded
        }
    }

    pub fn is_available(&self) -> bool {
        match self {
            Self::Embedded => !EMBEDDED_WEB_ASSETS.is_empty(),
            Self::Disk(_) => true,
            Self::StaticTable(t) => !t.is_empty(),
            Self::Disabled => false,
        }
    }
}

/// Attach the Web UI static + SPA fallback handler to an existing API router.
/// `/api/*` routes registered on `api_router` always take precedence; unknown `/api/*`
/// paths return structured JSON 404 and NEVER fall back to `index.html`.
pub fn attach_web_assets(api_router: Router, config: WebAssetsConfig) -> Router {
    let shared = Arc::new(config);
    api_router.fallback(move |req: Request<Body>| {
        let cfg = shared.clone();
        async move { serve_web_fallback(cfg, req).await }
    })
}

async fn serve_web_fallback(config: Arc<WebAssetsConfig>, req: Request<Body>) -> Response {
    let raw_path = req.uri().path().to_string();

    // Hard invariant: unmatched `/api` or `/api/*` paths NEVER return HTML SPA fallback!
    if raw_path == "/api" || raw_path.starts_with("/api/") {
        return json_error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("unknown API route `{raw_path}`"),
        );
    }

    let method = req.method().clone();
    if method != Method::GET && method != Method::HEAD {
        return json_error_response(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            format!("method {method} is not allowed for static Web UI route `{raw_path}`"),
        );
    }
    let is_head = method == Method::HEAD;

    let Some(clean_rel) = normalize_web_rel_path(&raw_path) else {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "invalid Web UI asset path".into(),
        );
    };

    match config.as_ref() {
        WebAssetsConfig::Disabled => not_embedded_response(is_head),
        WebAssetsConfig::Embedded => serve_from_table(EMBEDDED_WEB_ASSETS, &clean_rel, is_head),
        WebAssetsConfig::StaticTable(table) => serve_from_table(table, &clean_rel, is_head),
        WebAssetsConfig::Disk(root) => serve_from_disk(root, &clean_rel, is_head),
    }
}

fn json_error_response(status: StatusCode, code: &'static str, error: String) -> Response {
    let body = serde_json::json!({ "error": error, "code": code }).to_string();
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(Body::from(body))
        .unwrap_or_else(|_| status.into_response())
}

fn not_embedded_response(is_head: bool) -> Response {
    let msg = "Web UI assets are not embedded in this build. Run `mise run web-dev`, pass `--web-dir web/build`, or compile with `--features embed-web`.\n";
    let body = if is_head {
        Body::empty()
    } else {
        Body::from(msg)
    };
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(body)
        .unwrap_or_else(|_| StatusCode::NOT_FOUND.into_response())
}

/// Normalize a request URL path to a safe relative path (`""` for `/`).
/// Rejects `..`, backslashes, NUL bytes, and control characters.
fn normalize_web_rel_path(raw: &str) -> Option<String> {
    if raw.contains('\\') || raw.chars().any(|c| c.is_control()) {
        return None;
    }
    let trimmed = raw.trim_start_matches('/');
    if trimmed.is_empty() {
        return Some(String::new());
    }
    let mut parts = Vec::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_str()?;
                if s.is_empty() {
                    continue;
                }
                parts.push(s);
            }
            Component::CurDir => continue,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(parts.join("/"))
}

fn has_file_extension(rel: &str) -> bool {
    rel.rsplit('/')
        .next()
        .is_some_and(|seg| !seg.is_empty() && seg.contains('.'))
}

fn mime_for_path(rel: &str) -> &'static str {
    let ext = rel
        .rsplit('.')
        .next()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "wasm" => "application/wasm",
        "txt" | "map" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn cache_control_for(rel: &str) -> &'static str {
    if rel.starts_with("_app/immutable/") {
        "public, max-age=31536000, immutable"
    } else if rel == "index.html" || rel.ends_with(".html") {
        "no-cache"
    } else {
        "public, max-age=300"
    }
}

fn build_asset_response(rel: &str, bytes: Vec<u8>, is_head: bool) -> Response {
    let len = bytes.len();
    let body = if is_head {
        Body::empty()
    } else {
        Body::from(bytes)
    };
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime_for_path(rel))
        .header(header::CACHE_CONTROL, cache_control_for(rel))
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if let Ok(len_val) = HeaderValue::from_str(&len.to_string()) {
        builder = builder.header(header::CONTENT_LENGTH, len_val);
    }
    builder
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn lookup_table<'a>(table: &'a [(&'a str, &'a [u8])], rel: &str) -> Option<&'a [u8]> {
    table
        .binary_search_by_key(&rel, |(k, _)| *k)
        .ok()
        .map(|idx| table[idx].1)
        .or_else(|| table.iter().find(|(k, _)| *k == rel).map(|(_, v)| *v))
}

fn serve_from_table(table: &[(&str, &[u8])], clean_rel: &str, is_head: bool) -> Response {
    if table.is_empty() {
        return not_embedded_response(is_head);
    }
    if clean_rel.is_empty() {
        return match lookup_table(table, "index.html") {
            Some(bytes) => build_asset_response("index.html", bytes.to_vec(), is_head),
            None => StatusCode::NOT_FOUND.into_response(),
        };
    }
    if let Some(bytes) = lookup_table(table, clean_rel) {
        return build_asset_response(clean_rel, bytes.to_vec(), is_head);
    }
    // Missing asset with file extension returns 404 (never serves index.html as a JS/CSS file!)
    if has_file_extension(clean_rel) {
        return StatusCode::NOT_FOUND.into_response();
    }
    // Extensionless client route (e.g. /hub, /runs/run-1) -> SPA fallback to index.html
    match lookup_table(table, "index.html") {
        Some(bytes) => build_asset_response("index.html", bytes.to_vec(), is_head),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn read_verified_file(canonical_root: &Path, candidate: &Path) -> Option<Vec<u8>> {
    let canonical = std::fs::canonicalize(candidate).ok()?;
    if !canonical.starts_with(canonical_root) {
        return None;
    }
    let meta = std::fs::metadata(&canonical).ok()?;
    if !meta.is_file() {
        return None;
    }
    std::fs::read(&canonical).ok()
}

fn serve_from_disk(root: &Path, clean_rel: &str, is_head: bool) -> Response {
    let Ok(canonical_root) = std::fs::canonicalize(root) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if clean_rel.is_empty() {
        let index_path = canonical_root.join("index.html");
        return match read_verified_file(&canonical_root, &index_path) {
            Some(bytes) => build_asset_response("index.html", bytes, is_head),
            None => StatusCode::NOT_FOUND.into_response(),
        };
    }
    let candidate = canonical_root.join(clean_rel);
    if let Some(bytes) = read_verified_file(&canonical_root, &candidate) {
        return build_asset_response(clean_rel, bytes, is_head);
    }
    if has_file_extension(clean_rel) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let index_path = canonical_root.join("index.html");
    match read_verified_file(&canonical_root, &index_path) {
        Some(bytes) => build_asset_response("index.html", bytes, is_head),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
