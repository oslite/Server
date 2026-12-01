use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::async_trait;
use axum::extract::FromRequestParts;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use sqlx::SqlitePool;

use crate::billing::crypto::CoinView;
use crate::catalog::Catalog;
use crate::config::Config;
use crate::db::{self, now_millis, SessionRow, UserRow};
use crate::error::ApiError;
use crate::events;
use crate::ratelimit::RateLimiter;
use crate::security::hmac_sha256_hex;

const ACTIVITY_GRANULARITY_MS: i64 = 5 * 60 * 1000;

pub fn disabled_error(user: &UserRow) -> ApiError {
    ApiError::AccountDisabled(match user.disabled_reason.as_deref() {
        Some(reason) if !reason.is_empty() => format!("This account has been suspended: {reason}"),
        _ => "This account has been suspended. Contact support if you think this is a mistake."
            .into(),
    })
}

pub struct ServerState {
    pub db: SqlitePool,
    pub config: Config,
    pub http: reqwest::Client,
    pub in_flight: Mutex<HashMap<String, u32>>,
    pub paypal_token: tokio::sync::Mutex<Option<(String, Instant)>>,
    pub crypto_coins: tokio::sync::Mutex<Option<(Vec<CoinView>, Instant)>>,
    pub downloads: tokio::sync::Mutex<Option<(serde_json::Value, Instant)>>,
    pub limiter: RateLimiter,
    pub catalog: Catalog,
    pub started_at: Instant,
    pub generations: crate::workspace::generations::GenerationRegistry,
    pub extractions: Arc<tokio::sync::Semaphore>,
}

pub type SharedState = Arc<ServerState>;

impl ServerState {
    pub fn token_hash(&self, token: &str) -> String {
        hmac_sha256_hex(self.config.auth_secret.as_bytes(), token.as_bytes())
    }

    pub fn code_hash(&self, purpose: &str, code: &str) -> String {
        hmac_sha256_hex(
            self.config.auth_secret.as_bytes(),
            format!("{purpose}:{code}").as_bytes(),
        )
    }

    pub fn email_enabled(&self) -> bool {
        self.config.smtp.is_some()
    }
}

pub struct AuthUser {
    pub user: UserRow,
    pub session: SessionRow,
}

#[async_trait]
impl FromRequestParts<SharedState> for AuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &SharedState) -> Result<Self, ApiError> {
        let token = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .map(str::to_string)
            .or_else(|| crate::web_session::cookie_token(&parts.headers))
            .ok_or(ApiError::Unauthenticated)?;
        let mut session = db::find_session(&state.db, &state.token_hash(&token))
            .await?
            .ok_or(ApiError::Unauthenticated)?;
        let user = db::user_by_id(&state.db, &session.user_id)
            .await?
            .ok_or(ApiError::Unauthenticated)?;
        if user.is_disabled() {
            db::delete_user_sessions(&state.db, &user.id).await?;
            return Err(disabled_error(&user));
        }
        if let Some(device_id) = session.device_id.as_deref() {
            if events::device_revoked(&state.db, &user.id, device_id).await? {
                db::delete_session(&state.db, &session.id).await?;
                return Err(ApiError::Unauthenticated);
            }
        }
        let now = now_millis();
        if let Some(extended) = session.extension(now) {
            db::extend_session(&state.db, &session.id, extended).await?;
            session.expires_at = extended;
        }
        if session
            .last_seen_at
            .map_or(true, |seen| now - seen > ACTIVITY_GRANULARITY_MS)
        {
            db::touch_session(&state.db, &session.id, &user.id).await?;
        }

        Ok(AuthUser { user, session })
    }
}

pub struct InFlightGuard {
    state: SharedState,
    user_id: String,
}

impl InFlightGuard {
    pub fn acquire(state: &SharedState, user_id: &str, limit: u32) -> Option<InFlightGuard> {
        let mut map = state.in_flight.lock().ok()?;
        let count = map.entry(user_id.to_string()).or_insert(0);
        if *count >= limit {
            return None;
        }
        *count += 1;
        Some(InFlightGuard {
            state: state.clone(),
            user_id: user_id.to_string(),
        })
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.state.in_flight.lock() {
            if let Some(count) = map.get_mut(&self.user_id) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    map.remove(&self.user_id);
                }
            }
        }
    }
}
