use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;

use crate::web_session;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::client::ClientInfo;
use crate::db::{self, now_millis, UserRow, UserView, REMEMBERED_SESSION_MS, TRANSIENT_SESSION_MS};
use crate::email::{self, EmailKind};
use crate::error::{ApiError, ApiResult};
use crate::events::{self, kind, AuthEvent};
use crate::ratelimit::{
    CODE_PER_IP, LOGIN_PER_EMAIL, LOGIN_PER_IP, REGISTER_PER_IP, RESET_REQUEST_PER_IP,
};
use crate::security::{
    constant_time_eq, equalize_timing, generate_numeric_code, generate_recovery_key,
    generate_token, hash_secret, new_id, normalize_recovery_key, verify_secret,
};
use crate::state::{disabled_error, AuthUser, SharedState};
use crate::validation::{normalize_email, validate_display_name, validate_password};

const MAX_FAILED_LOGINS: i64 = 5;
const LOCKOUT_MS: i64 = 15 * 60 * 1000;
const CODE_TTL_MS: i64 = 15 * 60 * 1000;
const RESEND_INTERVAL_MS: i64 = 60 * 1000;
const MAX_CODE_ATTEMPTS: i64 = 5;
const VERIFY_PURPOSE: &str = "verify_email";
pub(crate) const RESET_PURPOSE: &str = "reset_password";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterInput {
    email: String,
    display_name: String,
    password: String,
    #[serde(default)]
    remember: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginInput {
    email: String,
    password: String,
    #[serde(default)]
    remember: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionOutcome {
    #[serde(skip_serializing_if = "String::is_empty")]
    token: String,
    expires_at: i64,
    user: UserView,
    recovery_key: Option<String>,
    verification_required: bool,
    notice: Option<String>,
}

pub async fn status(State(state): State<SharedState>) -> Json<Value> {
    Json(json!({
        "emailEnabled": state.email_enabled(),
        "payments": {
            "card": state.config.stripe.is_some(),
            "cardEmbedded": state
                .config
                .stripe
                .as_ref()
                .is_some_and(|stripe| stripe.publishable_key.is_some()),
            "paypal": state.config.paypal.is_some(),
            "crypto": state.config.nowpayments.is_some(),
        }
    }))
}

async fn open_session(
    state: &SharedState,
    user: &UserRow,
    remember: bool,
    client: &ClientInfo,
) -> ApiResult<(String, i64)> {
    let device = events::register_device(&state.db, &user.id, client).await?;
    if device.revoked {
        events::record_auth(
            &state.db,
            client,
            AuthEvent {
                user_id: Some(&user.id),
                email: Some(&user.email),
                event: kind::BLOCKED_DEVICE,
                success: false,
                detail: None,
            },
        )
        .await;
        return Err(ApiError::Forbidden(
            "This device has been signed out of your account. Contact support if this wasn't you."
                .into(),
        ));
    }
    if !device.known {
        events::record_auth(
            &state.db,
            client,
            AuthEvent {
                user_id: Some(&user.id),
                email: Some(&user.email),
                event: kind::NEW_DEVICE,
                success: true,
                detail: Some(&client.device_label()),
            },
        )
        .await;
    }
    db::mark_login(&state.db, &user.id).await?;
    let token = generate_token();
    let expires_at = now_millis()
        + if remember {
            REMEMBERED_SESSION_MS
        } else {
            TRANSIENT_SESSION_MS
        };
    db::insert_session(
        &state.db,
        &user.id,
        &state.token_hash(&token),
        expires_at,
        remember,
        client,
    )
    .await?;
    Ok((token, expires_at))
}

async fn record(state: &SharedState, client: &ClientInfo, user: &UserRow, event: &str) {
    events::record_auth(
        &state.db,
        client,
        AuthEvent {
            user_id: Some(&user.id),
            email: Some(&user.email),
            event,
            success: true,
            detail: None,
        },
    )
    .await;
}

async fn load(state: &SharedState, id: &str) -> ApiResult<UserRow> {
    db::user_by_id(&state.db, id)
        .await?
        .ok_or(ApiError::Unauthenticated)
}

fn session_response(headers: &HeaderMap, remember: bool, mut outcome: SessionOutcome) -> Response {
    if !web_session::is_web(headers) {
        return Json(outcome).into_response();
    }
    let cookie = web_session::session_cookie(&outcome.token, remember);
    outcome.token = String::new();
    web_session::with_cookie(Json(outcome), cookie)
}

pub async fn register(
    State(state): State<SharedState>,
    client: ClientInfo,
    headers: HeaderMap,
    Json(input): Json<RegisterInput>,
) -> ApiResult<Response> {
    state.limiter.hit(REGISTER_PER_IP, &client.ip)?;
    if !state.catalog.settings().await.registration_open {
        return Err(ApiError::Unavailable(
            "New sign-ups are paused right now. Please try again later.".into(),
        ));
    }
    let display_name = validate_display_name(&input.display_name)?;
    let email = normalize_email(&input.email)?;
    validate_password(&input.password)?;
    let duplicate = || {
        ApiError::Conflict(
            "An account with this email already exists. Try signing in instead.".into(),
        )
    };
    if db::user_by_email(&state.db, &email).await?.is_some() {
        return Err(duplicate());
    }

    let recovery_key = generate_recovery_key();
    let password_hash = hash_secret(input.password).await?;
    let recovery_hash = hash_secret(recovery_key.clone()).await?;
    let id = new_id();
    let email_enabled = state.email_enabled();
    if let Err(error) = db::insert_user(
        &state.db,
        &id,
        &email,
        &display_name,
        &password_hash,
        &recovery_hash,
        !email_enabled,
    )
    .await
    {
        return Err(if error.is_unique_violation() {
            duplicate()
        } else {
            error
        });
    }

    let user = load(&state, &id).await?;
    let mut notice = None;
    if email_enabled {
        if let Err(error) = issue_code(&state, &user, VERIFY_PURPOSE, EmailKind::Verification).await
        {
            notice = Some(format!(
                "Your account was created, but the verification email could not be sent: {error}"
            ));
        }
    }
    events::record_auth(
        &state.db,
        &client,
        AuthEvent {
            user_id: Some(&user.id),
            email: Some(&user.email),
            event: kind::REGISTER,
            success: true,
            detail: None,
        },
    )
    .await;
    let (token, expires_at) = open_session(&state, &user, input.remember, &client).await?;
    Ok(session_response(
        &headers,
        input.remember,
        SessionOutcome {
            token,
            expires_at,
            user: UserView::from(&user),
            recovery_key: Some(recovery_key),
            verification_required: email_enabled,
            notice,
        },
    ))
}

pub async fn login(
    State(state): State<SharedState>,
    client: ClientInfo,
    headers: HeaderMap,
    Json(input): Json<LoginInput>,
) -> ApiResult<Response> {
    let failure = |user_id: Option<String>, email: String, detail: &'static str| {
        let state = state.clone();
        let client = client.clone();
        async move {
            events::record_auth(
                &state.db,
                &client,
                AuthEvent {
                    user_id: user_id.as_deref(),
                    email: Some(&email),
                    event: kind::LOGIN,
                    success: false,
                    detail: Some(detail),
                },
            )
            .await;
        }
    };
    if let Err(error) = state.limiter.hit(LOGIN_PER_IP, &client.ip) {
        failure(None, input.email.trim().to_string(), "rate_limited").await;
        return Err(error);
    }
    let email = normalize_email(&input.email)?;
    if let Err(error) = state.limiter.hit(LOGIN_PER_EMAIL, &email) {
        failure(None, email.clone(), "rate_limited").await;
        return Err(error);
    }
    if input.password.is_empty() {
        return Err(ApiError::Validation("Enter your password.".into()));
    }
    let Some(user) = db::user_by_email(&state.db, &email).await? else {
        equalize_timing(input.password).await;
        failure(None, email, "unknown_account").await;
        return Err(ApiError::InvalidCredentials);
    };
    let now = now_millis();
    if let Some(locked_until) = user.locked_until.filter(|until| *until > now) {
        let minutes = ((locked_until - now) as f64 / 60_000.0).ceil() as i64;
        return Err(ApiError::RateLimited(format!(
            "Too many failed sign-in attempts. Try again in {minutes} minute(s)."
        )));
    }
    if !verify_secret(input.password, user.password_hash.clone()).await? {
        failure(Some(user.id.clone()), email.clone(), "wrong_password").await;
        let failures = user.failed_logins + 1;
        if failures >= MAX_FAILED_LOGINS {
            db::record_failed_login(&state.db, &user.id, 0, Some(now + LOCKOUT_MS)).await?;
            return Err(ApiError::RateLimited(
                "Too many failed sign-in attempts. Try again in 15 minutes.".into(),
            ));
        }
        db::record_failed_login(&state.db, &user.id, failures, None).await?;
        return Err(ApiError::InvalidCredentials);
    }
    if user.is_disabled() {
        failure(Some(user.id.clone()), email, "account_disabled").await;
        return Err(disabled_error(&user));
    }
    db::clear_login_failures(&state.db, &user.id).await?;
    let (token, expires_at) = open_session(&state, &user, input.remember, &client).await?;
    events::record_auth(
        &state.db,
        &client,
        AuthEvent {
            user_id: Some(&user.id),
            email: Some(&user.email),
            event: kind::LOGIN,
            success: true,
            detail: None,
        },
    )
    .await;
    Ok(session_response(
        &headers,
        input.remember,
        SessionOutcome {
            token,
            expires_at,
            verification_required: state.email_enabled() && !user.email_verified,
            user: UserView::from(&user).with_avatar(&state.db).await?,
            recovery_key: None,
            notice: None,
        },
    ))
}

pub async fn logout(
    State(state): State<SharedState>,
    client: ClientInfo,
    headers: HeaderMap,
    auth: AuthUser,
) -> ApiResult<Response> {
    db::delete_session(&state.db, &auth.session.id).await?;
    events::record_auth(
        &state.db,
        &client,
        AuthEvent {
            user_id: Some(&auth.user.id),
            email: Some(&auth.user.email),
            event: kind::LOGOUT,
            success: true,
            detail: None,
        },
    )
    .await;
    let body = Json(json!({ "ok": true }));
    if web_session::is_web(&headers) {
        return Ok(web_session::with_cookie(body, web_session::clear_cookie()));
    }
    Ok(body.into_response())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeView {
    #[serde(flatten)]
    user: UserView,
    session_expires_at: i64,
}

pub async fn me(State(state): State<SharedState>, auth: AuthUser) -> ApiResult<Json<MeView>> {
    Ok(Json(MeView {
        user: UserView::from(&auth.user).with_avatar(&state.db).await?,
        session_expires_at: auth.session.expires_at,
    }))
}

#[derive(Deserialize)]
pub struct AvatarInput {
    avatar: Option<String>,
}

pub async fn update_avatar(
    State(state): State<SharedState>,
    auth: AuthUser,
    Json(input): Json<AvatarInput>,
) -> ApiResult<Json<UserView>> {
    let avatar = input
        .avatar
        .map(|value| crate::workspace::validation::validate_avatar(&value))
        .transpose()?;
    db::set_avatar(&state.db, &auth.user.id, avatar.as_deref()).await?;
    Ok(Json(
        UserView::from(&load(&state, &auth.user.id).await?)
            .with_avatar(&state.db)
            .await?,
    ))
}

pub(crate) async fn issue_code(
    state: &SharedState,
    user: &UserRow,
    purpose: &str,
    kind: EmailKind,
) -> ApiResult<()> {
    let smtp = state
        .config
        .smtp
        .as_ref()
        .ok_or_else(|| ApiError::Unavailable("Email isn't available right now.".into()))?;
    if let Some(previous) = db::latest_code(&state.db, &user.id, purpose).await? {
        let elapsed = now_millis() - previous.created_at;
        if elapsed < RESEND_INTERVAL_MS {
            let wait = (RESEND_INTERVAL_MS - elapsed) / 1000 + 1;
            return Err(ApiError::RateLimited(format!(
                "Please wait {wait} seconds before requesting another code."
            )));
        }
    }
    let code = generate_numeric_code();
    db::replace_code(
        &state.db,
        &user.id,
        purpose,
        &state.code_hash(purpose, &code),
        now_millis() + CODE_TTL_MS,
    )
    .await?;
    email::send_code(smtp, &user.email, &user.display_name, &code, kind).await
}

async fn consume_code(
    state: &SharedState,
    user_id: &str,
    purpose: &str,
    code: &str,
) -> ApiResult<()> {
    let invalid = || ApiError::Validation("That code is invalid or has expired.".into());
    let code: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
    if code.len() != 6 {
        return Err(invalid());
    }
    let Some(record) = db::latest_code(&state.db, user_id, purpose).await? else {
        return Err(invalid());
    };
    if record.expires_at <= now_millis() || record.attempts >= MAX_CODE_ATTEMPTS {
        db::clear_codes(&state.db, user_id, purpose).await?;
        return Err(ApiError::Validation(
            "That code has expired. Request a new one and try again.".into(),
        ));
    }
    if !constant_time_eq(&state.code_hash(purpose, &code), &record.code_hash) {
        db::increment_code_attempts(&state.db, &record.id).await?;
        return Err(invalid());
    }
    db::clear_codes(&state.db, user_id, purpose).await
}

#[derive(Deserialize)]
pub struct CodeInput {
    code: String,
}

pub async fn verify_email(
    State(state): State<SharedState>,
    client: ClientInfo,
    auth: AuthUser,
    Json(input): Json<CodeInput>,
) -> ApiResult<Json<UserView>> {
    state.limiter.hit(CODE_PER_IP, &client.ip)?;
    consume_code(&state, &auth.user.id, VERIFY_PURPOSE, &input.code).await?;
    db::mark_email_verified(&state.db, &auth.user.id).await?;
    record(&state, &client, &auth.user, kind::EMAIL_VERIFIED).await;
    Ok(Json(
        UserView::from(&load(&state, &auth.user.id).await?)
            .with_avatar(&state.db)
            .await?,
    ))
}

pub async fn resend_verification(
    State(state): State<SharedState>,
    auth: AuthUser,
) -> ApiResult<Json<Value>> {
    if !auth.user.email_verified {
        issue_code(&state, &auth.user, VERIFY_PURPOSE, EmailKind::Verification).await?;
    }
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct EmailInput {
    email: String,
}

pub async fn request_reset(
    State(state): State<SharedState>,
    client: ClientInfo,
    Json(input): Json<EmailInput>,
) -> ApiResult<Json<Value>> {
    state.limiter.hit(RESET_REQUEST_PER_IP, &client.ip)?;
    if !state.email_enabled() {
        return Err(ApiError::Unavailable(
            "Email reset isn't available. Use the recovery key you saved when you registered."
                .into(),
        ));
    }
    let email = normalize_email(&input.email)?;
    if let Some(user) = db::user_by_email(&state.db, &email).await? {
        if let Err(error) = issue_code(&state, &user, RESET_PURPOSE, EmailKind::PasswordReset).await
        {
            tracing::info!("password reset code not sent: {error}");
        }
    }
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetInput {
    email: String,
    code: String,
    new_password: String,
}

pub async fn reset_password(
    State(state): State<SharedState>,
    client: ClientInfo,
    Json(input): Json<ResetInput>,
) -> ApiResult<Json<Value>> {
    state.limiter.hit(CODE_PER_IP, &client.ip)?;
    let email = normalize_email(&input.email)?;
    validate_password(&input.new_password)?;
    let invalid =
        || ApiError::Validation("That code or recovery key is invalid or has expired.".into());
    let Some(user) = db::user_by_email(&state.db, &email).await? else {
        equalize_timing(input.code).await;
        return Err(invalid());
    };

    let mut new_recovery_key = None;
    if let Some(recovery_key) = normalize_recovery_key(&input.code) {
        if !verify_secret(recovery_key, user.recovery_hash.clone()).await? {
            return Err(invalid());
        }
        let rotated = generate_recovery_key();
        db::update_recovery_hash(&state.db, &user.id, &hash_secret(rotated.clone()).await?).await?;
        new_recovery_key = Some(rotated);
    } else {
        consume_code(&state, &user.id, RESET_PURPOSE, &input.code).await?;
    }
    db::update_password(&state.db, &user.id, &hash_secret(input.new_password).await?).await?;
    db::delete_user_sessions(&state.db, &user.id).await?;
    record(&state, &client, &user, kind::PASSWORD_RESET).await;
    Ok(Json(json!({ "newRecoveryKey": new_recovery_key })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileInput {
    display_name: String,
}

pub async fn update_profile(
    State(state): State<SharedState>,
    auth: AuthUser,
    Json(input): Json<ProfileInput>,
) -> ApiResult<Json<UserView>> {
    let name = validate_display_name(&input.display_name)?;
    db::update_display_name(&state.db, &auth.user.id, &name).await?;
    Ok(Json(
        UserView::from(&load(&state, &auth.user.id).await?)
            .with_avatar(&state.db)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordInput {
    current_password: String,
    new_password: String,
}

pub async fn change_password(
    State(state): State<SharedState>,
    client: ClientInfo,
    auth: AuthUser,
    Json(input): Json<PasswordInput>,
) -> ApiResult<Json<Value>> {
    validate_password(&input.new_password)?;
    if !verify_secret(input.current_password, auth.user.password_hash.clone()).await? {
        return Err(ApiError::Validation(
            "Your current password is incorrect.".into(),
        ));
    }
    db::update_password(
        &state.db,
        &auth.user.id,
        &hash_secret(input.new_password).await?,
    )
    .await?;
    db::delete_other_sessions(&state.db, &auth.user.id, &auth.session.id).await?;
    record(&state, &client, &auth.user, kind::PASSWORD_CHANGED).await;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct DeleteInput {
    #[serde(default)]
    password: String,
}

pub async fn delete_account(
    State(state): State<SharedState>,
    client: ClientInfo,
    auth: AuthUser,
    Json(input): Json<DeleteInput>,
) -> ApiResult<Json<Value>> {
    if !verify_secret(input.password, auth.user.password_hash.clone()).await? {
        return Err(ApiError::Validation("Your password is incorrect.".into()));
    }
    if auth.user.active_plan().is_some()
        && matches!(
            auth.user.plan_source.as_deref(),
            Some("stripe") | Some("paypal")
        )
    {
        return Err(ApiError::Conflict(
            "Cancel your subscription in Plans → Manage billing before deleting your account."
                .into(),
        ));
    }
    record(&state, &client, &auth.user, kind::ACCOUNT_DELETED).await;
    db::delete_user(&state.db, &auth.user.id).await?;
    Ok(Json(json!({ "ok": true })))
}
