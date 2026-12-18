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
            None,
        );
    }

    let method = req.method().clone();
    if method != Method::GET && method != Method::HEAD {
        return json_error_response(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            format!("method {method} is not allowed for static Web UI route `{raw_path}`"),
            Some("GET, HEAD"),
        );
    }
    let is_head = method == Method::HEAD;

    let Some(clean_rel) = normalize_web_rel_path(&raw_path) else {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "invalid Web UI asset path".into(),
            None,
        );
    };

    match config.as_ref() {
        WebAssetsConfig::Disabled => not_embedded_response(is_head),
        WebAssetsConfig::Embedded => serve_from_table(EMBEDDED_WEB_ASSETS, &clean_rel, is_head),
        WebAssetsConfig::StaticTable(table) => serve_from_table(table, &clean_rel, is_head),
        WebAssetsConfig::Disk(root) => {
            let root_owned = root.clone();
            let rel_owned = clean_rel;
            match tokio::task::spawn_blocking(move || {
                resolve_disk_asset(&root_owned, &rel_owned, is_head)
            })
            .await
            {
                Ok(Some((served_rel, bytes, content_len))) => {
                    build_asset_response(&served_rel, bytes, content_len, is_head)
                }
                Ok(None) => StatusCode::NOT_FOUND.into_response(),
                Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            }
        }
    }
}

fn json_error_response(
    status: StatusCode,
    code: &'static str,
    error: String,
    allow: Option<&'static str>,
) -> Response {
    let body = serde_json::json!({ "error": error, "code": code }).to_string();
    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if let Some(allow_val) = allow {
        builder = builder.header(header::ALLOW, allow_val);
    }
    builder
        .body(Body::from(body))
        .unwrap_or_else(|_| status.into_response())
}

fn not_embedded_response(is_head: bool) -> Response {
    let msg = "Web UI assets are not embedded in this build. Run `mise run web-dev`, pass `--web-dir web/build`, or compile with `--features embed-web`.\n";
    let len = msg.len();
    let body = if is_head {
        Body::empty()
    } else {
        Body::from(msg)
    };
    let mut builder = Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if let Ok(len_val) = HeaderValue::from_str(&len.to_string()) {
        builder = builder.header(header::CONTENT_LENGTH, len_val);
    }
    builder
        .body(body)
        .unwrap_or_else(|_| StatusCode::NOT_FOUND.into_response())
}

fn decode_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Strictly percent-decode a single URI path segment (rejecting malformed `%` escapes,
/// encoded `/` or `\`, NUL/control bytes, `.` / `..` traversal, and invalid UTF-8).
fn decode_path_segment(raw_seg: &str) -> Option<String> {
    let bytes = raw_seg.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = decode_hex_nibble(bytes[i + 1])?;
            let lo = decode_hex_nibble(bytes[i + 2])?;
            let val = (hi << 4) | lo;
            // Reject encoded path separators (%2F, %5C) and NUL (%00)
            if val == b'/' || val == b'\\' || val == 0 {
                return None;
            }
            decoded.push(val);
            i += 3;
        } else {
            if bytes[i] == b'\\' || bytes[i] == 0 {
                return None;
            }
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    let s = String::from_utf8(decoded).ok()?;
    if s.chars().any(|c| c.is_control()) {
        return None;
    }
    Some(s)
}

/// Decode and normalize a request URL path to a safe relative path (`""` for `/`).
/// Rejects malformed percent-encoding, encoded separators, `..`, backslashes, NUL, and control chars.
fn normalize_web_rel_path(raw: &str) -> Option<String> {
    if raw.contains('\\') || raw.chars().any(|c| c.is_control()) {
        return None;
    }
    let trimmed = raw.trim_start_matches('/');
    if trimmed.is_empty() {
        return Some(String::new());
    }
    let mut parts = Vec::new();
    for raw_seg in trimmed.split('/') {
        if raw_seg.is_empty() {
            continue;
        }
        let seg = decode_path_segment(raw_seg)?;
        if seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        // Double-check against std::path::Component invariants
        let mut comps = Path::new(&seg).components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(_)), None) => parts.push(seg),
            _ => return None,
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

fn build_asset_response(
    rel: &str,
    bytes: Option<Vec<u8>>,
    content_len: u64,
    is_head: bool,
) -> Response {
    let body = if is_head {
        Body::empty()
    } else {
        Body::from(bytes.unwrap_or_default())
    };
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime_for_path(rel))
        .header(header::CACHE_CONTROL, cache_control_for(rel))
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if let Ok(len_val) = HeaderValue::from_str(&content_len.to_string()) {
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
    let resolve_entry = |rel: &str, bytes: &[u8]| {
        build_asset_response(
            rel,
            if is_head { None } else { Some(bytes.to_vec()) },
            bytes.len() as u64,
            is_head,
        )
    };
    if clean_rel.is_empty() {
        return match lookup_table(table, "index.html") {
            Some(bytes) => resolve_entry("index.html", bytes),
            None => StatusCode::NOT_FOUND.into_response(),
        };
    }
    if let Some(bytes) = lookup_table(table, clean_rel) {
        return resolve_entry(clean_rel, bytes);
    }
    if has_file_extension(clean_rel) {
        return StatusCode::NOT_FOUND.into_response();
    }
    match lookup_table(table, "index.html") {
        Some(bytes) => resolve_entry("index.html", bytes),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn read_verified_disk_file(
    canonical_root: &Path,
    candidate: &Path,
    is_head: bool,
) -> Option<(Option<Vec<u8>>, u64)> {
    let canonical = std::fs::canonicalize(candidate).ok()?;
    if !canonical.starts_with(canonical_root) {
        return None;
    }
    let meta = std::fs::metadata(&canonical).ok()?;
    if !meta.is_file() {
        return None;
    }
    if is_head {
        // P1 #4: HEAD inspects metadata only — never reads entire file into memory.
        return Some((None, meta.len()));
    }
    let bytes = std::fs::read(&canonical).ok()?;
    let len = bytes.len() as u64;
    Some((Some(bytes), len))
}

fn resolve_disk_asset(
    root: &Path,
    clean_rel: &str,
    is_head: bool,
) -> Option<(String, Option<Vec<u8>>, u64)> {
    let canonical_root = std::fs::canonicalize(root).ok()?;
    if clean_rel.is_empty() {
        let index_path = canonical_root.join("index.html");
        let (bytes, len) = read_verified_disk_file(&canonical_root, &index_path, is_head)?;
        return Some(("index.html".into(), bytes, len));
    }
    let candidate = canonical_root.join(clean_rel);
    if let Some((bytes, len)) = read_verified_disk_file(&canonical_root, &candidate, is_head) {
        return Some((clean_rel.to_string(), bytes, len));
    }
    if has_file_extension(clean_rel) {
        return None;
    }
    let index_path = canonical_root.join("index.html");
    let (bytes, len) = read_verified_disk_file(&canonical_root, &index_path, is_head)?;
    Some(("index.html".into(), bytes, len))
}
