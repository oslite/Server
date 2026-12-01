use axum::extract::{Path, State};
use axum::http::header::SET_COOKIE;
use axum::http::HeaderMap;
use axum::response::{AppendHeaders, IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::audit::{self, Actor, Entry};
use super::session::{
    self, admin_by_email, admin_by_id, check_origin, stage, Admin, AdminRow, AdminSession,
    AdminView, PendingAdmin,
};
use super::{totp, vault};
use crate::client::{describe_user_agent, ClientInfo};
use crate::db::now_millis;
use crate::email;
use crate::error::{ApiError, ApiResult};
use crate::events::{self, kind, AuthEvent};
use crate::ratelimit::{ADMIN_CODE_PER_SESSION, ADMIN_LOGIN_PER_EMAIL, ADMIN_LOGIN_PER_IP};
use crate::security::{
    equalize_timing, generate_recovery_key, hash_secret, new_id, normalize_recovery_key,
    verify_secret,
};
use crate::state::{ServerState, SharedState};

const LOCK_AFTER_FAILURES: i64 = 5;
const MAX_LOCK_MINUTES: i64 = 60;
const RECOVERY_CODES: usize = 10;
const ADMIN_PASSWORD_MIN: usize = 14;
const RECOVERY_PURPOSE: &str = "admin-recovery";

pub fn lock_minutes(failures: i64) -> Option<i64> {
    if failures < LOCK_AFTER_FAILURES {
        return None;
    }
    let exponent = (failures - LOCK_AFTER_FAILURES).min(6) as u32;
    Some(2i64.pow(exponent).min(MAX_LOCK_MINUTES))
}

pub fn validate_admin_password(password: &str, email: &str) -> ApiResult<()> {
    let length = password.chars().count();
    if length < ADMIN_PASSWORD_MIN {
        return Err(ApiError::Validation(format!(
            "Admin passwords must be at least {ADMIN_PASSWORD_MIN} characters."
        )));
    }
    if length > 128 {
        return Err(ApiError::Validation(
            "Admin passwords must be at most 128 characters.".into(),
        ));
    }
    let classes = [
        password.chars().any(|c| c.is_lowercase()),
        password.chars().any(|c| c.is_uppercase()),
        password.chars().any(|c| c.is_ascii_digit()),
        password.chars().any(|c| !c.is_alphanumeric()),
    ]
    .into_iter()
    .filter(|present| *present)
    .count();
    if classes < 3 {
        return Err(ApiError::Validation(
            "Use at least three of: lowercase letters, uppercase letters, numbers and symbols."
                .into(),
        ));
    }
    let local = email.split('@').next().unwrap_or_default().to_lowercase();
    if local.len() >= 4 && password.to_lowercase().contains(&local) {
        return Err(ApiError::Validation(
            "Your password can't contain your email address.".into(),
        ));
    }
    Ok(())
}

fn too_many() -> ApiError {
    ApiError::RateLimited("Too many attempts. Try again later.".into())
}

async fn auth_event(
    state: &ServerState,
    client: &ClientInfo,
    email: &str,
    event: &str,
    success: bool,
    detail: Option<&str>,
) {
    events::record_auth(
        &state.db,
        client,
        AuthEvent {
            user_id: None,
            email: Some(email),
            event,
            success,
            detail,
        },
    )
    .await;
}

async fn register_failure(state: &ServerState, admin: &AdminRow) -> ApiResult<()> {
    let failures = admin.failed_logins + 1;
    let locked_until = lock_minutes(failures).map(|minutes| now_millis() + minutes * 60 * 1000);
    sqlx::query("UPDATE admins SET failed_logins = ?, locked_until = COALESCE(?, locked_until), updated_at = ? WHERE id = ?")
        .bind(failures)
        .bind(locked_until)
        .bind(now_millis())
        .bind(&admin.id)
        .execute(&state.db)
        .await?;
    Ok(())
}

fn session_response(issued: &session::IssuedSession, body: Value) -> Response {
    (
        AppendHeaders([(
            SET_COOKIE,
            session::cookie_header(&issued.token, issued.expires_at),
        )]),
        Json(body),
    )
        .into_response()
}

#[derive(Deserialize)]
pub struct LoginInput {
    email: String,
    password: String,
}

pub async fn login(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Json(input): Json<LoginInput>,
) -> ApiResult<Response> {
    check_origin(&state, &headers)?;
    let client = ClientInfo::from_headers(&headers);
    let email = input.email.trim().to_lowercase();
    if email.is_empty() || email.len() > 254 || input.password.len() > 256 {
        return Err(ApiError::InvalidCredentials);
    }
    if state.limiter.hit(ADMIN_LOGIN_PER_IP, &client.ip).is_err()
        || state.limiter.hit(ADMIN_LOGIN_PER_EMAIL, &email).is_err()
    {
        auth_event(
            &state,
            &client,
            &email,
            kind::ADMIN_LOGIN,
            false,
            Some("rate_limited"),
        )
        .await;
        return Err(too_many());
    }
    let Some(admin) = admin_by_email(&state, &email).await? else {
        equalize_timing(input.password).await;
        auth_event(
            &state,
            &client,
            &email,
            kind::ADMIN_LOGIN,
            false,
            Some("unknown_account"),
        )
        .await;
        return Err(ApiError::InvalidCredentials);
    };
    if admin.locked_until.is_some_and(|until| until > now_millis()) {
        equalize_timing(input.password).await;
        auth_event(
            &state,
            &client,
            &email,
            kind::ADMIN_LOGIN,
            false,
            Some("locked"),
        )
        .await;
        return Err(too_many());
    }
    let valid = verify_secret(input.password, admin.password_hash.clone()).await?;
    if !valid || admin.disabled {
        if !valid {
            register_failure(&state, &admin).await?;
        }
        let detail = if admin.disabled {
            "disabled"
        } else {
            "wrong_password"
        };
        auth_event(
            &state,
            &client,
            &email,
            kind::ADMIN_LOGIN,
            false,
            Some(detail),
        )
        .await;
        return Err(ApiError::InvalidCredentials);
    }
    let next = if admin.totp_secret.is_some() {
        stage::MFA
    } else {
        stage::ENROL
    };
    let issued = session::issue(&state, &admin.id, next, &client).await?;
    auth_event(
        &state,
        &client,
        &email,
        kind::ADMIN_LOGIN,
        true,
        Some("password_ok"),
    )
    .await;
    Ok(session_response(
        &issued,
        json!({ "stage": next, "csrfToken": issued.csrf_token }),
    ))
}

async fn advance(
    state: &ServerState,
    current: &AdminSession,
    admin: &AdminRow,
) -> ApiResult<(session::IssuedSession, &'static str)> {
    sqlx::query("DELETE FROM admin_sessions WHERE id = ?")
        .bind(&current.session_id)
        .execute(&state.db)
        .await?;
    let next = if admin.must_change_password {
        stage::CHANGE_PASSWORD
    } else {
        stage::ACTIVE
    };
    let issued = session::issue(state, &admin.id, next, &current.client).await?;
    Ok((issued, next))
}

async fn complete_sign_in(
    state: &ServerState,
    current: &AdminSession,
    method: &str,
) -> ApiResult<Response> {
    let admin = admin_by_id(state, &current.admin.id)
        .await?
        .ok_or(ApiError::Unauthenticated)?;
    let now = now_millis();
    sqlx::query("UPDATE admins SET failed_logins = 0, locked_until = NULL, last_login_at = ?, updated_at = ? WHERE id = ?")
        .bind(now)
        .bind(now)
        .bind(&admin.id)
        .execute(&state.db)
        .await?;
    let seen_before: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM auth_events WHERE email = ? AND event = ? AND success = 1 AND detail LIKE 'signed_in%' \
         AND ip = ? AND created_at > ? LIMIT 1",
    )
    .bind(&admin.email)
    .bind(kind::ADMIN_MFA)
    .bind(&current.client.ip)
    .bind(now - 90 * crate::plans::DAY_MS)
    .fetch_optional(&state.db)
    .await?;
    let first_login = admin.last_login_at.is_none();
    let unrecognised = seen_before.is_none() && !first_login;
    let detail = format!(
        "signed_in:{method}{}",
        if unrecognised { ":new_ip" } else { "" }
    );
    auth_event(
        state,
        &current.client,
        &admin.email,
        kind::ADMIN_MFA,
        true,
        Some(&detail),
    )
    .await;
    if unrecognised {
        auth_event(
            state,
            &current.client,
            &admin.email,
            kind::ADMIN_NEW_DEVICE,
            true,
            Some("unrecognised_ip"),
        )
        .await;
    }
    let (issued, next) = advance(state, current, &admin).await?;
    current
        .audit(
            state,
            Entry {
                action: "admin.sign_in",
                target_type: Some("admin"),
                target_id: Some(&admin.id),
                success: true,
                after: Some(json!({ "method": method, "unrecognisedIp": unrecognised })),
                ..Entry::default()
            },
        )
        .await?;
    notify_sign_in(state, &admin, &current.client, unrecognised).await;
    Ok(session_response(
        &issued,
        json!({ "stage": next, "csrfToken": issued.csrf_token }),
    ))
}

async fn notify_sign_in(
    state: &ServerState,
    admin: &AdminRow,
    client: &ClientInfo,
    unrecognised: bool,
) {
    let Some(smtp) = state.config.smtp.as_ref() else {
        return;
    };
    if !state.catalog.settings().await.admin_login_notifications && !unrecognised {
        return;
    }
    let subject = if unrecognised {
        "New sign-in to the Solis admin panel from an unrecognised network"
    } else {
        "New sign-in to the Solis admin panel"
    };
    let body = format!(
        "Hi {},\n\nYour Solis administrator account was just signed in to.\n\n    Network: {}\n    Browser: {}\n\n\
         If this was you, there's nothing to do. If it wasn't, ask a Super Administrator to disable your account \
         and reset your password and two-factor authentication immediately.\n\n— Solis",
        admin.name,
        client.ip,
        describe_user_agent(&client.user_agent),
    );
    let smtp = smtp.clone();
    let to = admin.email.clone();
    tokio::spawn(async move {
        if let Err(error) = email::send_notice(&smtp, &to, subject, body).await {
            tracing::warn!("admin sign-in notice failed: {error}");
        }
    });
}

#[derive(Deserialize)]
pub struct CodeInput {
    code: String,
}

pub async fn verify_mfa(
    State(state): State<SharedState>,
    PendingAdmin(current): PendingAdmin,
    Json(input): Json<CodeInput>,
) -> ApiResult<Response> {
    if current.stage != stage::MFA {
        return Err(ApiError::Conflict(
            "Two-factor verification isn't needed right now.".into(),
        ));
    }
    state
        .limiter
        .hit(ADMIN_CODE_PER_SESSION, &current.admin.id)
        .map_err(|_| too_many())?;
    let admin = admin_by_id(&state, &current.admin.id)
        .await?
        .ok_or(ApiError::Unauthenticated)?;
    let code = input.code.trim();
    let method = if code.chars().filter(char::is_ascii_digit).count() == 6 && code.len() <= 8 {
        if verify_totp(&state, &admin, code).await? {
            Some("totp")
        } else {
            None
        }
    } else if use_recovery_code(&state, &admin, code).await? {
        Some("recovery_code")
    } else {
        None
    };
    match method {
        Some(method) => complete_sign_in(&state, &current, method).await,
        None => {
            register_failure(&state, &admin).await?;
            auth_event(
                &state,
                &current.client,
                &admin.email,
                kind::ADMIN_MFA,
                false,
                Some("wrong_code"),
            )
            .await;
            if lock_minutes(admin.failed_logins + 1).is_some() {
                sqlx::query("DELETE FROM admin_sessions WHERE admin_id = ?")
                    .bind(&admin.id)
                    .execute(&state.db)
                    .await?;
                return Err(ApiError::Unauthenticated);
            }
            Err(ApiError::Validation(
                "That code isn't right. Check your authenticator app and try again.".into(),
            ))
        }
    }
}

async fn verify_totp(state: &ServerState, admin: &AdminRow, code: &str) -> ApiResult<bool> {
    let Some(sealed) = admin.totp_secret.as_deref() else {
        return Ok(false);
    };
    let secret = vault::open(&state.config.auth_secret, sealed)?;
    let digits: String = code.chars().filter(char::is_ascii_digit).collect();
    let Some(step) = totp::verify(&secret, &digits, now_millis() / 1000, admin.totp_last_step)
    else {
        return Ok(false);
    };
    let claimed = sqlx::query(
        "UPDATE admins SET totp_last_step = ? WHERE id = ? AND (totp_last_step IS NULL OR totp_last_step < ?)",
    )
    .bind(step)
    .bind(&admin.id)
    .bind(step)
    .execute(&state.db)
    .await?
    .rows_affected();
    Ok(claimed == 1)
}

async fn use_recovery_code(state: &ServerState, admin: &AdminRow, code: &str) -> ApiResult<bool> {
    let Some(normalized) = normalize_recovery_key(code) else {
        return Ok(false);
    };
    let used = sqlx::query(
        "UPDATE admin_recovery_codes SET used_at = ? WHERE admin_id = ? AND code_hash = ? AND used_at IS NULL",
    )
    .bind(now_millis())
    .bind(&admin.id)
    .bind(state.code_hash(RECOVERY_PURPOSE, &normalized))
    .execute(&state.db)
    .await?
    .rows_affected();
    Ok(used == 1)
}

pub async fn start_enrolment(
    State(state): State<SharedState>,
    PendingAdmin(current): PendingAdmin,
) -> ApiResult<Json<Value>> {
    if current.stage != stage::ENROL {
        return Err(ApiError::Conflict(
            "Two-factor authentication is already set up.".into(),
        ));
    }
    let secret = totp::generate_secret();
    sqlx::query("UPDATE admins SET totp_pending_secret = ?, updated_at = ? WHERE id = ?")
        .bind(vault::seal(&state.config.auth_secret, &secret)?)
        .bind(now_millis())
        .bind(&current.admin.id)
        .execute(&state.db)
        .await?;
    let uri = totp::provisioning_uri(&secret, &current.admin.email);
    Ok(Json(json!({
        "secret": totp::base32_encode(&secret),
        "uri": uri,
        "qrSvg": totp::qr_svg(&uri),
    })))
}

pub async fn confirm_enrolment(
    State(state): State<SharedState>,
    PendingAdmin(current): PendingAdmin,
    Json(input): Json<CodeInput>,
) -> ApiResult<Response> {
    if current.stage != stage::ENROL {
        return Err(ApiError::Conflict(
            "Two-factor authentication is already set up.".into(),
        ));
    }
    state
        .limiter
        .hit(ADMIN_CODE_PER_SESSION, &current.admin.id)
        .map_err(|_| too_many())?;
    let admin = admin_by_id(&state, &current.admin.id)
        .await?
        .ok_or(ApiError::Unauthenticated)?;
    let sealed = admin
        .totp_pending_secret
        .clone()
        .ok_or_else(|| ApiError::Conflict("Start setup again to get a new QR code.".into()))?;
    let secret = vault::open(&state.config.auth_secret, &sealed)?;
    let digits: String = input.code.chars().filter(char::is_ascii_digit).collect();
    let Some(step) = totp::verify(&secret, &digits, now_millis() / 1000, None) else {
        auth_event(
            &state,
            &current.client,
            &admin.email,
            kind::ADMIN_MFA,
            false,
            Some("enrolment_wrong_code"),
        )
        .await;
        return Err(ApiError::Validation(
            "That code isn't right. Check the time on your phone and try again.".into(),
        ));
    };
    sqlx::query(
        "UPDATE admins SET totp_secret = totp_pending_secret, totp_pending_secret = NULL, totp_last_step = ?, updated_at = ? \
         WHERE id = ? AND totp_pending_secret = ?",
    )
    .bind(step)
    .bind(now_millis())
    .bind(&admin.id)
    .bind(&sealed)
    .execute(&state.db)
    .await?;
    let codes = replace_recovery_codes(&state, &admin.id).await?;
    current
        .audit(
            &state,
            Entry {
                action: "admin.mfa_enrolled",
                target_type: Some("admin"),
                target_id: Some(&admin.id),
                success: true,
                ..Entry::default()
            },
        )
        .await?;
    let response = complete_sign_in(&state, &current, "totp_enrolment").await?;
    Ok(merge_body(response, json!({ "recoveryCodes": codes })).await)
}

async fn merge_body(response: Response, extra: Value) -> Response {
    let (parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, 64 * 1024)
        .await
        .unwrap_or_default();
    let mut value: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    if let (Some(target), Some(source)) = (value.as_object_mut(), extra.as_object()) {
        for (key, item) in source {
            target.insert(key.clone(), item.clone());
        }
    }
    let mut parts = parts;
    parts.headers.remove(axum::http::header::CONTENT_LENGTH);
    Response::from_parts(parts, axum::body::Body::from(value.to_string()))
}

async fn replace_recovery_codes(state: &ServerState, admin_id: &str) -> ApiResult<Vec<String>> {
    let codes: Vec<String> = (0..RECOVERY_CODES)
        .map(|_| generate_recovery_key())
        .collect();
    let mut transaction = state.db.begin().await?;
    sqlx::query("DELETE FROM admin_recovery_codes WHERE admin_id = ?")
        .bind(admin_id)
        .execute(&mut *transaction)
        .await?;
    for code in &codes {
        sqlx::query("INSERT INTO admin_recovery_codes (id, admin_id, code_hash) VALUES (?, ?, ?)")
            .bind(new_id())
            .bind(admin_id)
            .bind(state.code_hash(RECOVERY_PURPOSE, code))
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;
    Ok(codes)
}

pub async fn regenerate_recovery_codes(
    State(state): State<SharedState>,
    Admin(current): Admin,
    Json(input): Json<CodeInput>,
) -> ApiResult<Json<Value>> {
    state
        .limiter
        .hit(ADMIN_CODE_PER_SESSION, &current.admin.id)
        .map_err(|_| too_many())?;
    let admin = admin_by_id(&state, &current.admin.id)
        .await?
        .ok_or(ApiError::Unauthenticated)?;
    if !verify_totp(&state, &admin, &input.code).await? {
        return Err(ApiError::Validation("That code isn't right.".into()));
    }
    let codes = replace_recovery_codes(&state, &admin.id).await?;
    current
        .audit(
            &state,
            Entry {
                action: "admin.recovery_codes_regenerated",
                target_type: Some("admin"),
                target_id: Some(&admin.id),
                success: true,
                ..Entry::default()
            },
        )
        .await?;
    Ok(Json(json!({ "recoveryCodes": codes })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordInput {
    current_password: String,
    new_password: String,
}

pub async fn change_password(
    State(state): State<SharedState>,
    PendingAdmin(current): PendingAdmin,
    Json(input): Json<PasswordInput>,
) -> ApiResult<Response> {
    if current.stage != stage::CHANGE_PASSWORD && current.stage != stage::ACTIVE {
        return Err(ApiError::Forbidden(
            "Finish two-factor verification first.".into(),
        ));
    }
    state
        .limiter
        .hit(ADMIN_CODE_PER_SESSION, &current.admin.id)
        .map_err(|_| too_many())?;
    let admin = admin_by_id(&state, &current.admin.id)
        .await?
        .ok_or(ApiError::Unauthenticated)?;
    if !verify_secret(input.current_password.clone(), admin.password_hash.clone()).await? {
        register_failure(&state, &admin).await?;
        return Err(ApiError::Validation(
            "Your current password isn't right.".into(),
        ));
    }
    if input.current_password == input.new_password {
        return Err(ApiError::Validation(
            "Choose a password you haven't used here before.".into(),
        ));
    }
    validate_admin_password(&input.new_password, &admin.email)?;
    let hash = hash_secret(input.new_password).await?;
    sqlx::query("UPDATE admins SET password_hash = ?, must_change_password = 0, failed_logins = 0, updated_at = ? WHERE id = ?")
        .bind(hash)
        .bind(now_millis())
        .bind(&admin.id)
        .execute(&state.db)
        .await?;
    sqlx::query("DELETE FROM admin_sessions WHERE admin_id = ? AND id != ?")
        .bind(&admin.id)
        .bind(&current.session_id)
        .execute(&state.db)
        .await?;
    current
        .audit(
            &state,
            Entry {
                action: "admin.password_changed",
                target_type: Some("admin"),
                target_id: Some(&admin.id),
                success: true,
                ..Entry::default()
            },
        )
        .await?;
    let refreshed = admin_by_id(&state, &admin.id)
        .await?
        .ok_or(ApiError::Unauthenticated)?;
    let (issued, next) = advance(&state, &current, &refreshed).await?;
    Ok(session_response(
        &issued,
        json!({ "stage": next, "csrfToken": issued.csrf_token }),
    ))
}

pub async fn current_session(
    State(state): State<SharedState>,
    PendingAdmin(current): PendingAdmin,
) -> Json<Value> {
    let role = current.role();
    let active = current.stage == stage::ACTIVE;
    Json(json!({
        "stage": current.stage,
        "csrfToken": current.csrf_token,
        "expiresAt": current.expires_at,
        "idleMinutes": state.catalog.settings().await.admin_idle_minutes,
        "admin": AdminView::from(&current.admin),
        "permissions": if active { json!(role.permissions()) } else { json!([]) },
    }))
}

pub async fn logout(
    State(state): State<SharedState>,
    PendingAdmin(current): PendingAdmin,
) -> ApiResult<Response> {
    sqlx::query("DELETE FROM admin_sessions WHERE id = ?")
        .bind(&current.session_id)
        .execute(&state.db)
        .await?;
    if current.stage == stage::ACTIVE {
        current
            .audit(
                &state,
                Entry {
                    action: "admin.sign_out",
                    target_type: Some("admin"),
                    target_id: Some(&current.admin.id),
                    success: true,
                    ..Entry::default()
                },
            )
            .await?;
    }
    Ok((
        AppendHeaders([(SET_COOKIE, session::clear_cookie_header())]),
        Json(json!({ "ok": true })),
    )
        .into_response())
}

#[derive(serde::Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    id: String,
    stage: String,
    ip: Option<String>,
    user_agent: Option<String>,
    created_at: i64,
    last_seen_at: i64,
    expires_at: i64,
}

pub async fn list_sessions_for(state: &ServerState, admin_id: &str) -> ApiResult<Vec<Value>> {
    let rows = sqlx::query_as::<_, SessionView>(
        "SELECT id, stage, ip, user_agent, created_at, last_seen_at, expires_at FROM admin_sessions \
         WHERE admin_id = ? AND expires_at > ? ORDER BY last_seen_at DESC",
    )
    .bind(admin_id)
    .bind(now_millis())
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let device = describe_user_agent(row.user_agent.as_deref().unwrap_or_default());
            let mut value = json!(row);
            value["device"] = json!(device);
            value
        })
        .collect())
}

pub async fn my_sessions(
    State(state): State<SharedState>,
    Admin(current): Admin,
) -> ApiResult<Json<Value>> {
    let sessions = list_sessions_for(&state, &current.admin.id).await?;
    Ok(Json(
        json!({ "sessions": sessions, "currentId": current.session_id }),
    ))
}

pub async fn revoke_my_session(
    State(state): State<SharedState>,
    Admin(current): Admin,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let removed = sqlx::query("DELETE FROM admin_sessions WHERE id = ? AND admin_id = ?")
        .bind(&id)
        .bind(&current.admin.id)
        .execute(&state.db)
        .await?
        .rows_affected();
    if removed == 0 {
        return Err(ApiError::NotFound("That session has already ended.".into()));
    }
    current
        .audit(
            &state,
            Entry {
                action: "admin.session_revoked",
                target_type: Some("admin_session"),
                target_id: Some(&id),
                success: true,
                ..Entry::default()
            },
        )
        .await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn cli_audit(
    state_db: &sqlx::SqlitePool,
    auth_secret: &str,
    action: &str,
    target: &str,
    after: Value,
) -> ApiResult<()> {
    let request_id = new_id();
    audit::append(
        state_db,
        auth_secret,
        &Actor {
            admin_id: None,
            email: "command-line",
            ip: "local",
            request_id: &request_id,
        },
        Entry {
            action,
            target_type: Some("admin"),
            target_id: Some(target),
            success: true,
            after: Some(after),
            ..Entry::default()
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lockout_grows_and_caps() {
        assert_eq!(lock_minutes(4), None);
        assert_eq!(lock_minutes(5), Some(1));
        assert_eq!(lock_minutes(6), Some(2));
        assert_eq!(lock_minutes(8), Some(8));
        assert_eq!(lock_minutes(11), Some(60));
        assert_eq!(lock_minutes(500), Some(60));
    }

    #[test]
    fn admin_passwords_are_strong() {
        assert!(validate_admin_password("short1A!", "ops@example.com").is_err());
        assert!(validate_admin_password("alllowercaseletters", "ops@example.com").is_err());
        assert!(validate_admin_password("Correct-Horse-Battery-9", "ops@example.com").is_ok());
        assert!(validate_admin_password("Jordan-Smith-Account-9", "jordan@example.com").is_err());
    }
}
