pub mod ai;
pub mod auth;
pub mod usage;

use axum::extract::DefaultBodyLimit;
use axum::extract::Request;
use axum::http::header::CONTENT_TYPE;
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, REFERRER_POLICY, STRICT_TRANSPORT_SECURITY,
    X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use axum::http::HeaderValue;
use axum::http::{StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;

use crate::admin;
use crate::billing;
use crate::state::SharedState;

const MAX_BODY_BYTES: usize = 24 * 1024 * 1024;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/v1/status", get(auth::status))
        .route("/v1/auth/register", post(auth::register))
        .route("/v1/auth/login", post(auth::login))
        .route("/v1/auth/logout", post(auth::logout))
        .route("/v1/auth/verify-email", post(auth::verify_email))
        .route(
            "/v1/auth/resend-verification",
            post(auth::resend_verification),
        )
        .route("/v1/auth/request-reset", post(auth::request_reset))
        .route("/v1/auth/reset", post(auth::reset_password))
        .route("/v1/me", get(auth::me).patch(auth::update_profile))
        .route("/v1/me/password", post(auth::change_password))
        .route("/v1/me/delete", post(auth::delete_account))
        .route("/v1/usage", get(usage::current))
        .route("/v1/ai/messages", post(ai::messages))
        .route("/v1/billing/checkout", post(billing::checkout))
        .route("/v1/billing/portal", post(billing::portal))
        .route("/v1/billing/crypto/coins", get(billing::crypto::coins))
        .route("/v1/billing/crypto/payments", post(billing::crypto::create))
        .route(
            "/v1/billing/crypto/payments/:id",
            get(billing::crypto::status),
        )
        .route("/billing/success", get(billing::success))
        .route("/billing/cancelled", get(billing::cancelled))
        .route("/billing/return", get(billing::returned))
        .route("/webhooks/stripe", post(billing::stripe::webhook))
        .route("/webhooks/paypal", post(billing::paypal::webhook))
        .route("/webhooks/nowpayments", post(billing::nowpayments::webhook))
        .route("/v1/plans", get(billing::plans))
        .nest("/admin-api", admin::router(state.clone()))
        .fallback(fallback)
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

async fn fallback(uri: Uri) -> Response {
    let path = uri.path();
    if path == "/admin" || path.starts_with("/admin/") {
        return admin_page(path);
    }
    (StatusCode::NOT_FOUND, "Not found").into_response()
}

pub fn admin_asset(path: &str) -> Option<&'static admin::assets::Asset> {
    let name = path.strip_prefix("/admin/assets/")?;
    admin::assets::ASSETS
        .iter()
        .find(|asset| asset.name == name)
}

fn admin_page(path: &str) -> Response {
    if let Some(asset) = admin_asset(path) {
        return ([(CONTENT_TYPE, asset.content_type)], asset.bytes).into_response();
    }
    if path.starts_with("/admin/assets/") {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    }
    (
        [(CONTENT_TYPE, "text/html; charset=utf-8")],
        admin::assets::INDEX,
    )
        .into_response()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Surface {
    Api,
    AdminApi,
    AdminPage,
    AdminAsset,
}

fn surface(path: &str) -> Surface {
    if path.starts_with("/admin-api/") || path == "/admin-api" {
        Surface::AdminApi
    } else if path.starts_with("/admin/assets/") {
        Surface::AdminAsset
    } else if path == "/admin" || path.starts_with("/admin/") {
        Surface::AdminPage
    } else {
        Surface::Api
    }
}

const ADMIN_PAGE_POLICY: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; \
     font-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";
const API_POLICY: &str =
    "default-src 'none'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

async fn security_headers(request: Request, next: Next) -> Response {
    let surface = surface(request.uri().path());
    let mut response = next.run(request).await;
    let succeeded = response.status().is_success();
    let headers = response.headers_mut();
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(
        STRICT_TRANSPORT_SECURITY,
        HeaderValue::from_static("max-age=63072000; includeSubDomains"),
    );
    headers.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(match surface {
            Surface::AdminPage | Surface::AdminAsset => ADMIN_PAGE_POLICY,
            Surface::Api | Surface::AdminApi => API_POLICY,
        }),
    );
    if matches!(
        surface,
        Surface::AdminPage | Surface::AdminApi | Surface::AdminAsset
    ) {
        headers.insert(
            "x-robots-tag",
            HeaderValue::from_static("noindex, nofollow"),
        );
        headers.insert(
            "cross-origin-opener-policy",
            HeaderValue::from_static("same-origin"),
        );
        headers.insert(
            "cross-origin-resource-policy",
            HeaderValue::from_static("same-origin"),
        );
    }
    if surface == Surface::AdminAsset && succeeded {
        headers.insert(
            CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    }
    headers.insert(
        "permissions-policy",
        HeaderValue::from_static("camera=(), microphone=(), geolocation=(), payment=()"),
    );
    if !headers.contains_key(CACHE_CONTROL) {
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_paths() {
        assert_eq!(surface("/v1/me"), Surface::Api);
        assert_eq!(surface("/administrator"), Surface::Api);
        assert_eq!(surface("/admin"), Surface::AdminPage);
        assert_eq!(surface("/admin/users/abc"), Surface::AdminPage);
        assert_eq!(surface("/admin-api/users"), Surface::AdminApi);
        assert_eq!(surface("/admin/api/users"), Surface::AdminPage);
        assert_eq!(surface("/admin/assets/index-abc.js"), Surface::AdminAsset);
    }

    #[test]
    fn serves_the_embedded_panel() {
        assert!(admin::assets::INDEX.contains("/admin/assets/"));
        for asset in admin::assets::ASSETS {
            assert!(admin_asset(&format!("/admin/assets/{}", asset.name)).is_some());
            assert!(!asset.bytes.is_empty());
        }
        assert!(admin_asset("/admin/assets/../../etc/passwd").is_none());
    }
}
