pub mod ai;
pub mod auth;
pub mod usage;

use axum::extract::DefaultBodyLimit;
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, REFERRER_POLICY, STRICT_TRANSPORT_SECURITY,
    X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use axum::http::HeaderValue;
use axum::middleware;
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;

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
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::map_response(security_headers))
        .with_state(state)
}

async fn security_headers(mut response: Response) -> Response {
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
        HeaderValue::from_static(
            "default-src 'none'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        ),
    );
    headers.insert(
        "permissions-policy",
        HeaderValue::from_static("camera=(), microphone=(), geolocation=(), payment=()"),
    );
    if !headers.contains_key(CACHE_CONTROL) {
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}
