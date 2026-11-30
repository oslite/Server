pub mod ai;
pub mod auth;
pub mod usage;

use axum::extract::DefaultBodyLimit;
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
        .with_state(state)
}
