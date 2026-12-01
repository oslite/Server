pub mod ai;
pub mod auth;
pub mod downloads;
pub mod usage;

use axum::extract::DefaultBodyLimit;
use axum::extract::Request;
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, REFERRER_POLICY, STRICT_TRANSPORT_SECURITY,
    X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use axum::http::HeaderValue;
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;

use crate::admin;
use crate::billing;
use crate::pages::{surface, Surface};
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
        .route("/v1/me/avatar", post(auth::update_avatar))
        .route("/v1/me/delete", post(auth::delete_account))
        .route("/v1/usage", get(usage::current))
        .route("/v1/ai/messages", post(ai::messages))
        .route("/v1/billing/checkout", post(billing::checkout))
        .route("/v1/billing/portal", post(billing::portal))
        .route("/v1/billing/history", get(billing::history))
        .route(
            "/v1/billing/stripe/embedded",
            post(billing::embedded_checkout),
        )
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
        .route("/v1/downloads", get(downloads::latest))
        .merge(crate::workspace::routes::router())
        .nest("/admin-api", admin::router(state.clone()))
        .fallback(crate::pages::serve)
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

const ADMIN_PAGE_POLICY: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; \
     font-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";
const WEB_PAGE_POLICY: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; \
     font-src 'self' data:; media-src 'self' blob:; connect-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self'; \
     frame-ancestors 'none'";
const PAY_PAGE_POLICY: &str = "default-src 'self'; script-src 'self' https://js.stripe.com https://*.js.stripe.com; \
     style-src 'self' 'unsafe-inline'; img-src 'self' data: https://*.stripe.com; font-src 'self' data:; \
     frame-src https://js.stripe.com https://*.js.stripe.com https://hooks.stripe.com https://checkout.stripe.com; \
     connect-src 'self' https://api.stripe.com https://checkout.stripe.com https://*.stripe.com; object-src 'none'; \
     base-uri 'none'; form-action 'self'; \
     frame-ancestors 'self' tauri://localhost http://tauri.localhost https://tauri.localhost";
const API_POLICY: &str =
    "default-src 'none'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

async fn security_headers(request: Request, next: Next) -> Response {
    let surface = surface(request.uri().path());
    let mut response = next.run(request).await;
    let succeeded = response.status().is_success();
    let headers = response.headers_mut();
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    if surface != Surface::PayPage {
        headers.insert(X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    }
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(
        STRICT_TRANSPORT_SECURITY,
        HeaderValue::from_static("max-age=63072000; includeSubDomains"),
    );
    headers.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(match surface {
            Surface::AdminPage => ADMIN_PAGE_POLICY,
            Surface::PayPage => PAY_PAGE_POLICY,
            Surface::AppPage | Surface::SitePage | Surface::Asset => WEB_PAGE_POLICY,
            Surface::Api | Surface::AdminApi => API_POLICY,
        }),
    );
    if matches!(
        surface,
        Surface::AdminPage | Surface::AdminApi | Surface::AppPage | Surface::PayPage
    ) {
        headers.insert(
            "x-robots-tag",
            HeaderValue::from_static("noindex, nofollow"),
        );
    }
    if !matches!(surface, Surface::Api | Surface::PayPage) {
        headers.insert(
            "cross-origin-opener-policy",
            HeaderValue::from_static("same-origin"),
        );
        headers.insert(
            "cross-origin-resource-policy",
            HeaderValue::from_static("same-origin"),
        );
    }
    if surface == Surface::Asset && succeeded {
        headers.insert(
            CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    }
    if matches!(surface, Surface::AppPage | Surface::SitePage) && succeeded {
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    }
    headers.insert(
        "permissions-policy",
        HeaderValue::from_static(match surface {
            Surface::PayPage => {
                "camera=(), microphone=(), geolocation=(), payment=(self \"https://js.stripe.com\" \"https://checkout.stripe.com\")"
            }
            Surface::AppPage => "camera=(), microphone=(), geolocation=(), payment=(self)",
            _ => "camera=(), microphone=(), geolocation=(), payment=()",
        }),
    );
    if !headers.contains_key(CACHE_CONTROL) {
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}
