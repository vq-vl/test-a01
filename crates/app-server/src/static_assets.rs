use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

use crate::auth::json_error;

#[derive(RustEmbed)]
#[folder = "../../ui"]
struct UiAssets;

/// Serves embedded offline UI assets compiled directly from `ui/` via `rust-embed`.
pub fn serve_static(path: &str) -> Response {
    let trimmed = path.trim_start_matches('/');
    if trimmed == "api" || trimmed.starts_with("api/") {
        return json_error(StatusCode::NOT_FOUND, "NOT_FOUND", "API endpoint not found");
    }
    if trimmed.contains('\\') || trimmed.contains('\0') || trimmed.split('/').any(|seg| seg == "..")
    {
        return (StatusCode::BAD_REQUEST, "Invalid path").into_response();
    }

    let asset_path = if trimmed.is_empty() {
        "index.html"
    } else {
        trimmed
    };

    match UiAssets::get(asset_path) {
        Some(content) => {
            let mime = mime_guess::from_path(asset_path).first_or_octet_stream();
            let ct = mime_with_utf8(mime.as_ref());
            let mut resp = (StatusCode::OK, content.data.into_owned()).into_response();
            if let Ok(val) = HeaderValue::from_str(&ct) {
                resp.headers_mut().insert(CONTENT_TYPE, val);
            }
            resp.headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            resp.headers_mut()
                .insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
            resp
        }
        None => (StatusCode::NOT_FOUND, "Not Found").into_response(),
    }
}

fn mime_with_utf8(mime: &str) -> String {
    if mime.contains("charset=") {
        return mime.to_string();
    }
    if mime.starts_with("text/")
        || mime == "application/javascript"
        || mime == "application/json"
        || mime == "image/svg+xml"
    {
        format!("{mime}; charset=utf-8")
    } else {
        mime.to_string()
    }
}
