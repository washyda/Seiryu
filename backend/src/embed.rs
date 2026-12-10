use std::borrow::Cow;

use axum::{
    body::Body,
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../web/dist"]
struct WebAssets;

pub async fn serve_spa(uri: Uri) -> impl IntoResponse {
    let path = uri.path().trim_start_matches('/');

    // Never serve SPA HTML for unknown API endpoints
    if path.starts_with("api/") || path == "api" {
        return (StatusCode::NOT_FOUND, "API endpoint not found").into_response();
    }

    if !path.is_empty() {
        if let Some(file) = WebAssets::get(path) {
            return asset_response(path, file.data);
        }
    }

    match WebAssets::get("index.html") {
        Some(index) => asset_response("index.html", index.data),
        None => (
            StatusCode::NOT_FOUND,
            "Frontend assets not embedded. Build web/ first.",
        )
            .into_response(),
    }
}

fn asset_response(path: &str, bytes: Cow<'static, [u8]>) -> Response {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime.as_ref())
        .header(header::CACHE_CONTROL, cache)
        .body(Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}
