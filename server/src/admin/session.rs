use axum::async_trait;
use axum::extract::{FromRequestParts, Request, State};
use axum::http::header::{COOKIE, SET_COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::json;

use super::audit::{self, Actor, Entry};
use super::rbac::{Permission, Role};
use crate::client::ClientInfo;
use crate::db::now_millis;
use crate::error::{ApiError, ApiResult};
use crate::ratelimit::ADMIN_ACTIONS_PER_ADMIN;
use crate::security::{constant_time_eq, generate_token, new_id};
use crate::state::{ServerState, SharedState};

pub const COOKIE_NAME: &str = "solis_admin";
pub const CSRF_HEADER: &str = "x-csrf-token";
const COOKIE_PATH: &str = "/admin-api";
const PENDING_LIFETIME_MS: i64 = 10 * 60 * 1000;
const ABSOLUTE_LIFETIME_MS: i64 = 12 * 60 * 60 * 1000;
const ROTATE_AFTER_MS: i64 = 60 * 60 * 1000;
const ROTATION_GRACE_MS: i64 = 60 * 1000;
const SEEN_GRANULARITY_MS: i64 = 30 * 1000;

pub mod stage {
    pub const MFA: &str = "mfa";
    pub const ENROL: &str = "enrol";
    pub const CHANGE_PASSWORD: &str = "change_password";
    pub const ACTIVE: &str = "active";
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct AdminRow {
    pub id: String,
    pub email: String,
    pub name: String,
    pub role: String,
    pub password_hash: String,
    pub must_change_password: bool,
    pub totp_secret: Option<String>,
    pub totp_pending_secret: Option<String>,
    pub totp_last_step: Option<i64>,
    pub failed_logins: i64,
    pub locked_until: Option<i64>,
    pub disabled: bool,
    pub last_login_at: Option<i64>,
    pub created_at: i64,
}

pub const ADMIN_COLUMNS: &str = "id, email, name, role, password_hash, must_change_password, totp_secret, \
     totp_pending_secret, totp_last_step, failed_logins, locked_until, disabled, last_login_at, created_at";

impl AdminRow {
    pub fn role(&self) -> Role {
        Role::parse(&self.role).unwrap_or(Role::ReadOnly)
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminView {
    pub id: String,
    pub email: String,
    pub name: String,
    pub role: Role,
    pub role_label: &'static str,
    pub mfa_enabled: bool,
    pub disabled: bool,
    pub must_change_password: bool,
    pub locked_until: Option<i64>,
    pub last_login_at: Option<i64>,
    pub created_at: i64,
}

impl From<&AdminRow> for AdminView {
    fn from(admin: &AdminRow) -> Self {
        AdminView {
            id: admin.id.clone(),
            email: admin.email.clone(),
            name: admin.name.clone(),
            role: admin.role(),
            role_label: admin.role().label(),
            mfa_enabled: admin.totp_secret.is_some(),
            disabled: admin.disabled,
            must_change_password: admin.must_change_password,
            locked_until: admin.locked_until.filter(|until| *until > now_millis()),
            last_login_at: admin.last_login_at,
            created_at: admin.created_at,
        }
    }
}

#[derive(Clone, Debug, sqlx::FromRow)]
struct SessionRow {
    id: String,
    admin_id: String,
    csrf_token: String,
    stage: String,
    rotated_at: i64,
    last_seen_at: i64,
    expires_at: i64,
}

pub async fn admin_by_id(state: &ServerState, id: &str) -> ApiResult<Option<AdminRow>> {
    Ok(
        sqlx::query_as::<_, AdminRow>(&format!("SELECT {ADMIN_COLUMNS} FROM admins WHERE id = ?"))
            .bind(id)
            .fetch_optional(&state.db)
            .await?,
    )
}

pub async fn admin_by_email(state: &ServerState, email: &str) -> ApiResult<Option<AdminRow>> {
    Ok(sqlx::query_as::<_, AdminRow>(&format!(
        "SELECT {ADMIN_COLUMNS} FROM admins WHERE email = ?"
    ))
    .bind(email.trim())
    .fetch_optional(&state.db)
    .await?)
}

pub struct IssuedSession {
    pub token: String,
    pub csrf_token: String,
    pub expires_at: i64,
}

pub async fn issue(
    state: &ServerState,
    admin_id: &str,
    next_stage: &str,
    client: &ClientInfo,
) -> ApiResult<IssuedSession> {
    let token = generate_token();
    let csrf_token = generate_token();
    let now = now_millis();
    let expires_at = now
        + if next_stage == stage::ACTIVE {
            ABSOLUTE_LIFETIME_MS
        } else {
            PENDING_LIFETIME_MS
        };
    sqlx::query(
        "INSERT INTO admin_sessions (id, admin_id, token_hash, csrf_token, stage, ip, user_agent, created_at, rotated_at, \
         last_seen_at, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(new_id())
    .bind(admin_id)
    .bind(state.token_hash(&token))
    .bind(&csrf_token)
    .bind(next_stage)
    .bind(&client.ip)
    .bind(&client.user_agent)
    .bind(now)
    .bind(now)
    .bind(now)
    .bind(expires_at)
    .execute(&state.db)
    .await?;
    Ok(IssuedSession {
        token,
        csrf_token,
        expires_at,
    })
}

pub fn cookie_header(token: &str, expires_at: i64) -> HeaderValue {
    let max_age = ((expires_at - now_millis()) / 1000).max(0);
    HeaderValue::from_str(&format!(
        "{COOKIE_NAME}={token}; Path={COOKIE_PATH}; Max-Age={max_age}; HttpOnly; Secure; SameSite=Strict"
    ))
    .expect("token is url-safe")
}

pub fn clear_cookie_header() -> HeaderValue {
    HeaderValue::from_static(
        "solis_admin=; Path=/admin-api; Max-Age=0; HttpOnly; Secure; SameSite=Strict",
    )
}

fn cookie_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE_NAME)
        .map(|(_, value)| value.trim().to_string())
        .filter(|value| !value.is_empty() && value.len() <= 128)
}

pub fn check_origin(state: &ServerState, headers: &HeaderMap) -> ApiResult<()> {
    let allowed = state.config.public_url.trim_end_matches('/');
    if let Some(origin) = headers.get("origin").and_then(|value| value.to_str().ok()) {
        if origin != "null" && origin.trim_end_matches('/') == allowed {
            return Ok(());
        }
        return Err(ApiError::Forbidden(
            "This request came from an unexpected origin.".into(),
        ));
    }
    match headers
        .get("sec-fetch-site")
        .and_then(|value| value.to_str().ok())
    {
        None | Some("same-origin") | Some("none") => Ok(()),
        Some(_) => Err(ApiError::Forbidden(
            "This request came from an unexpected origin.".into(),
        )),
    }
}

#[derive(Clone)]
pub struct AdminSession {
    pub admin: AdminRow,
    pub session_id: String,
    pub stage: String,
    pub csrf_token: String,
    pub expires_at: i64,
    pub client: ClientInfo,
    pub request_id: String,
}

impl AdminSession {
    pub fn role(&self) -> Role {
        self.admin.role()
    }

    pub fn actor(&self) -> Actor<'_> {
        Actor {
            admin_id: Some(&self.admin.id),
            email: &self.admin.email,
            ip: &self.client.ip,
            request_id: &self.request_id,
        }
    }

    pub async fn audit(&self, state: &ServerState, entry: Entry<'_>) -> ApiResult<()> {
        audit::append(&state.db, &state.config.auth_secret, &self.actor(), entry).await
    }

    pub async fn require(&self, state: &ServerState, permission: Permission) -> ApiResult<()> {
        if self.role().allows(permission) {
            return Ok(());
        }
        let after = json!({ "permission": permission });
        if let Err(error) = self
            .audit(
                state,
                Entry {
                    action: "permission.denied",
                    success: false,
                    after: Some(after),
                    ..Entry::default()
                },
            )
            .await
        {
            tracing::error!("could not audit a denied request: {error}");
        }
        Err(ApiError::Forbidden(
            "Your role doesn't allow this action.".into(),
        ))
    }
}

pub async fn guard(State(state): State<SharedState>, mut request: Request, next: Next) -> Response {
    match authenticate(&state, &mut request).await {
        Ok(rotated) => {
            let mut response = next.run(request).await;
            if let Some(cookie) = rotated {
                response.headers_mut().append(SET_COOKIE, cookie);
            }
            response
        }
        Err(error) => {
            let unauthenticated = matches!(error, ApiError::Unauthenticated);
            let mut response = error.into_response();
            if unauthenticated {
                response
                    .headers_mut()
                    .append(SET_COOKIE, clear_cookie_header());
            }
            response
        }
    }
}

async fn authenticate(
    state: &SharedState,
    request: &mut Request,
) -> ApiResult<Option<HeaderValue>> {
    let headers = request.headers();
    let token = cookie_token(headers).ok_or(ApiError::Unauthenticated)?;
    let hash = state.token_hash(&token);
    let now = now_millis();
    let session = sqlx::query_as::<_, SessionRow>(
        "SELECT id, admin_id, csrf_token, stage, rotated_at, last_seen_at, expires_at FROM admin_sessions \
         WHERE token_hash = ? OR (previous_token_hash = ? AND previous_valid_until > ?)",
    )
    .bind(&hash)
    .bind(&hash)
    .bind(now)
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::Unauthenticated)?;

    let idle_ms = state.catalog.settings().await.admin_idle_minutes * 60 * 1000;
    if session.expires_at <= now || now - session.last_seen_at > idle_ms {
        sqlx::query("DELETE FROM admin_sessions WHERE id = ?")
            .bind(&session.id)
            .execute(&state.db)
            .await?;
        return Err(ApiError::Unauthenticated);
    }
    let admin = admin_by_id(state, &session.admin_id)
        .await?
        .ok_or(ApiError::Unauthenticated)?;
    if admin.disabled {
        sqlx::query("DELETE FROM admin_sessions WHERE admin_id = ?")
            .bind(&admin.id)
            .execute(&state.db)
            .await?;
        return Err(ApiError::Unauthenticated);
    }

    let mutating = !matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    if mutating {
        check_origin(state, headers)?;
        let supplied = headers
            .get(CSRF_HEADER)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if !constant_time_eq(supplied, &session.csrf_token) {
            return Err(ApiError::Forbidden(
                "Your admin session token is out of date. Reload the page.".into(),
            ));
        }
        if session.stage == stage::ACTIVE {
            state.limiter.hit(ADMIN_ACTIONS_PER_ADMIN, &admin.id)?;
        }
    }

    let mut rotated = None;
    if session.stage == stage::ACTIVE && now - session.rotated_at > ROTATE_AFTER_MS {
        let fresh = generate_token();
        let changed = sqlx::query(
            "UPDATE admin_sessions SET previous_token_hash = token_hash, previous_valid_until = ?, token_hash = ?, \
             rotated_at = ?, last_seen_at = ? WHERE id = ? AND rotated_at = ?",
        )
        .bind(now + ROTATION_GRACE_MS)
        .bind(state.token_hash(&fresh))
        .bind(now)
        .bind(now)
        .bind(&session.id)
        .bind(session.rotated_at)
        .execute(&state.db)
        .await?
        .rows_affected();
        if changed == 1 {
            rotated = Some(cookie_header(&fresh, session.expires_at));
        }
    } else if now - session.last_seen_at > SEEN_GRANULARITY_MS {
        sqlx::query("UPDATE admin_sessions SET last_seen_at = ? WHERE id = ?")
            .bind(now)
            .bind(&session.id)
            .execute(&state.db)
            .await?;
    }

    let client = ClientInfo::from_headers(request.headers());
    request.extensions_mut().insert(AdminSession {
        admin,
        session_id: session.id,
        stage: session.stage,
        csrf_token: session.csrf_token,
        expires_at: session.expires_at,
        client,
        request_id: new_id(),
    });
    Ok(rotated)
}

pub struct PendingAdmin(pub AdminSession);

#[async_trait]
impl FromRequestParts<SharedState> for PendingAdmin {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &SharedState) -> Result<Self, ApiError> {
        parts
            .extensions
            .get::<AdminSession>()
            .cloned()
            .map(PendingAdmin)
            .ok_or(ApiError::Unauthenticated)
    }
}

pub struct Admin(pub AdminSession);

#[async_trait]
impl FromRequestParts<SharedState> for Admin {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &SharedState) -> Result<Self, ApiError> {
        let session = parts
            .extensions
            .get::<AdminSession>()
            .cloned()
            .ok_or(ApiError::Unauthenticated)?;
        if session.stage != stage::ACTIVE {
            return Err(ApiError::Forbidden(
                "Finish signing in before using the admin panel.".into(),
            ));
        }
        Ok(Admin(session))
    }
}

pub async fn purge(state: &ServerState) -> ApiResult<()> {
    sqlx::query("DELETE FROM admin_sessions WHERE expires_at <= ?")
        .bind(now_millis())
        .execute(&state.db)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_admin_cookie_among_others() {
        let mut headers = HeaderMap::new();
        headers.insert(
            COOKIE,
            HeaderValue::from_static("theme=dark; solis_admin=abc123; other=1"),
        );
        assert_eq!(cookie_token(&headers).as_deref(), Some("abc123"));
        let mut empty = HeaderMap::new();
        empty.insert(COOKIE, HeaderValue::from_static("solis_admin="));
        assert_eq!(cookie_token(&empty), None);
        assert_eq!(cookie_token(&HeaderMap::new()), None);
    }

    #[test]
    fn cookie_is_locked_down() {
        let value = cookie_header("tok", now_millis() + 60_000);
        let text = value.to_str().unwrap();
        for flag in ["HttpOnly", "Secure", "SameSite=Strict", "Path=/admin-api"] {
            assert!(text.contains(flag), "{flag}");
        }
    }
}
