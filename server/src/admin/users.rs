use axum::extract::{Path, Query, State};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{QueryBuilder, Sqlite};

use super::audit::Entry;
use super::rbac::Permission;
use super::session::{Admin, AdminSession};
use super::{like_pattern, require_reason, Paging};
use crate::billing::{nowpayments, paypal, stripe};
use crate::client::describe_user_agent;
use crate::db::{self, now_millis, UserRow};
use crate::email::EmailKind;
use crate::error::{ApiError, ApiResult};
use crate::events::{self, billing_kind, kind, AuthEvent, BillingEvent};
use crate::plans::DAY_MS;
use crate::state::{ServerState, SharedState};
use crate::usage;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserFilters {
    q: Option<String>,
    status: Option<String>,
    plan: Option<String>,
    source: Option<String>,
    plan_status: Option<String>,
    sort: Option<String>,
    page: Option<i64>,
    #[serde(rename = "pageSize")]
    page_size: Option<i64>,
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct UserListRow {
    id: String,
    email: String,
    display_name: String,
    status: String,
    email_verified: bool,
    plan: Option<String>,
    plan_status: Option<String>,
    plan_expires_at: Option<i64>,
    plan_source: Option<String>,
    created_at: i64,
    last_login_at: Option<i64>,
    last_active_at: Option<i64>,
}

fn push_filters(builder: &mut QueryBuilder<'_, Sqlite>, filters: &UserFilters, now: i64) {
    builder.push(" WHERE 1 = 1");
    if let Some(q) = filters
        .q
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
    {
        let q = q.chars().take(200).collect::<String>();
        builder.push(" AND (u.email LIKE ");
        builder.push_bind(like_pattern(&q));
        builder.push(" ESCAPE '\\' OR u.display_name LIKE ");
        builder.push_bind(like_pattern(&q));
        builder.push(" ESCAPE '\\'");
        for column in [
            "u.id",
            "u.stripe_customer_id",
            "u.stripe_subscription_id",
            "u.paypal_subscription_id",
        ] {
            builder.push(format!(" OR {column} = "));
            builder.push_bind(q.clone());
        }
        builder.push(" OR u.id IN (SELECT user_id FROM crypto_orders WHERE id = ");
        builder.push_bind(q.clone());
        builder.push(" OR payment_id = ");
        builder.push_bind(q.clone());
        builder.push(") OR u.id IN (SELECT user_id FROM billing_events WHERE reference = ");
        builder.push_bind(q.clone());
        builder.push(") OR u.id IN (SELECT user_id FROM devices WHERE device_id = ");
        builder.push_bind(q);
        builder.push("))");
    }
    match filters.status.as_deref() {
        Some("active") => {
            builder.push(" AND u.status = 'active'");
        }
        Some("disabled") => {
            builder.push(" AND u.status = 'disabled'");
        }
        _ => {}
    }
    match filters.plan.as_deref() {
        None | Some("") | Some("any") => {}
        Some("free") => {
            builder.push(" AND (u.plan IS NULL OR u.plan = 'free' OR u.plan_expires_at IS NULL OR u.plan_expires_at <= ");
            builder.push_bind(now);
            builder.push(")");
        }
        Some("paid") => {
            builder.push(" AND u.plan IS NOT NULL AND u.plan != 'free' AND u.plan_expires_at > ");
            builder.push_bind(now);
        }
        Some(plan) => {
            builder.push(" AND u.plan = ");
            builder.push_bind(plan.to_string());
            builder.push(" AND u.plan_expires_at > ");
            builder.push_bind(now);
        }
    }
    if let Some(source) = filters
        .source
        .as_deref()
        .filter(|source| ["stripe", "paypal", "crypto", "manual"].contains(source))
    {
        builder.push(" AND u.plan_source = ");
        builder.push_bind(source.to_string());
        builder.push(" AND u.plan_expires_at > ");
        builder.push_bind(now);
    }
    if let Some(status) = filters
        .plan_status
        .as_deref()
        .filter(|status| ["active", "trialing", "past_due", "cancelling"].contains(status))
    {
        builder.push(" AND COALESCE(u.plan_status, 'active') = ");
        builder.push_bind(status.to_string());
        builder.push(" AND u.plan_expires_at > ");
        builder.push_bind(now);
    }
}

pub async fn search(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Query(filters): Query<UserFilters>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewUsers).await?;
    let paging = Paging::new(filters.page, filters.page_size);
    let now = now_millis();
    let mut count = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM users u");
    push_filters(&mut count, &filters, now);
    let total: i64 = count.build_query_scalar().fetch_one(&state.db).await?;
    let mut list = QueryBuilder::<Sqlite>::new(
        "SELECT u.id, u.email, u.display_name, u.status, u.email_verified, u.plan, u.plan_status, u.plan_expires_at, \
         u.plan_source, u.created_at, u.last_login_at, u.last_active_at FROM users u",
    );
    push_filters(&mut list, &filters, now);
    list.push(match filters.sort.as_deref() {
        Some("oldest") => " ORDER BY u.created_at ASC",
        Some("active") => " ORDER BY u.last_active_at IS NULL, u.last_active_at DESC",
        Some("email") => " ORDER BY u.email COLLATE NOCASE ASC",
        _ => " ORDER BY u.created_at DESC",
    });
    list.push(" LIMIT ");
    list.push_bind(paging.page_size);
    list.push(" OFFSET ");
    list.push_bind(paging.offset());
    let rows: Vec<UserListRow> = list.build_query_as().fetch_all(&state.db).await?;
    Ok(Json(paging.wrap(total, json!(rows))))
}

async fn load(state: &ServerState, id: &str) -> ApiResult<UserRow> {
    db::user_by_id(&state.db, id)
        .await?
        .ok_or_else(|| ApiError::NotFound("That user doesn't exist.".into()))
}

fn snapshot_of(user: &UserRow) -> Value {
    json!({
        "status": user.status,
        "disabledReason": user.disabled_reason,
        "plan": user.plan,
        "planStatus": user.plan_status,
        "planExpiresAt": user.plan_expires_at,
        "planSource": user.plan_source,
    })
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct SessionRow {
    id: String,
    created_at: i64,
    last_seen_at: Option<i64>,
    expires_at: i64,
    remember: bool,
    ip: Option<String>,
    user_agent: Option<String>,
    device_id: Option<String>,
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct DeviceRow {
    id: String,
    device_id: String,
    label: Option<String>,
    first_seen_at: i64,
    last_seen_at: i64,
    last_ip: Option<String>,
    revoked_at: Option<i64>,
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct BillingRow {
    pub id: String,
    pub user_id: Option<String>,
    pub provider: String,
    pub kind: String,
    pub plan: Option<String>,
    pub reference: Option<String>,
    pub amount_cents: Option<i64>,
    pub currency: Option<String>,
    pub status: String,
    pub detail: Option<String>,
    pub created_at: i64,
}

pub const BILLING_COLUMNS: &str =
    "id, user_id, provider, kind, plan, reference, amount_cents, currency, status, detail, created_at";

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct AuthEventRow {
    pub id: String,
    pub user_id: Option<String>,
    pub email: Option<String>,
    pub event: String,
    pub success: bool,
    pub ip: Option<String>,
    pub user_agent: Option<String>,
    pub device_id: Option<String>,
    pub detail: Option<String>,
    pub created_at: i64,
}

pub const AUTH_EVENT_COLUMNS: &str =
    "id, user_id, email, event, success, ip, user_agent, device_id, detail, created_at";

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct CryptoRow {
    id: String,
    plan: String,
    amount_cents: i64,
    status: String,
    payment_id: Option<String>,
    created_at: i64,
    paid_at: Option<i64>,
}

pub async fn profile(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewUsers).await?;
    let role = admin.role();
    let sees_network = role.allows(Permission::ViewSecurity);
    let user = load(&state, &id).await?;
    let now = now_millis();
    let pool = &state.db;

    let plan = match user.active_plan() {
        Some(plan_id) => state.catalog.plan(plan_id).await,
        None => None,
    };
    let limits = match &plan {
        Some(plan) => {
            let snapshot = usage::snapshot(&state, &user.id, plan).await?;
            json!({
                "session": { "used": snapshot.session.used, "limit": snapshot.session.limit, "resetsAt": snapshot.session.resets_at },
                "weekly": { "used": snapshot.weekly.used, "limit": snapshot.weekly.limit, "resetsAt": snapshot.weekly.resets_at },
            })
        }
        None => Value::Null,
    };
    let since = now - 30 * DAY_MS;
    let usage_summary: (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(CASE WHEN status = 'ok' THEN 1 ELSE 0 END), 0), \
         COALESCE(SUM(input_tokens + output_tokens), 0), COALESCE(SUM(cost_micros), 0), COUNT(DISTINCT conversation_ref) \
         FROM usage_events WHERE user_id = ? AND created_at >= ?",
    )
    .bind(&user.id)
    .bind(since)
    .fetch_one(pool)
    .await?;
    let lifetime_cost: Option<i64> =
        sqlx::query_scalar("SELECT SUM(cost_micros) FROM usage_events WHERE user_id = ?")
            .bind(&user.id)
            .fetch_one(pool)
            .await?;

    let mut sessions = sqlx::query_as::<_, SessionRow>(
        "SELECT id, created_at, last_seen_at, expires_at, remember, ip, user_agent, device_id FROM sessions \
         WHERE user_id = ? AND expires_at > ? ORDER BY COALESCE(last_seen_at, created_at) DESC LIMIT 50",
    )
    .bind(&user.id)
    .bind(now)
    .fetch_all(pool)
    .await?;
    let mut devices = sqlx::query_as::<_, DeviceRow>(
        "SELECT id, device_id, label, first_seen_at, last_seen_at, last_ip, revoked_at FROM devices WHERE user_id = ? \
         ORDER BY last_seen_at DESC LIMIT 50",
    )
    .bind(&user.id)
    .fetch_all(pool)
    .await?;
    if !sees_network {
        sessions.iter_mut().for_each(|session| session.ip = None);
        devices.iter_mut().for_each(|device| device.last_ip = None);
    }
    let sessions: Vec<Value> = sessions
        .into_iter()
        .map(|session| {
            let device = describe_user_agent(session.user_agent.as_deref().unwrap_or_default());
            let mut value = json!(session);
            value["device"] = json!(device);
            value
        })
        .collect();

    let billing = if role.allows(Permission::ViewBilling) {
        let rows = sqlx::query_as::<_, BillingRow>(&format!(
            "SELECT {BILLING_COLUMNS} FROM billing_events WHERE user_id = ? ORDER BY created_at DESC LIMIT 100"
        ))
        .bind(&user.id)
        .fetch_all(pool)
        .await?;
        let crypto = sqlx::query_as::<_, CryptoRow>(
            "SELECT id, plan, amount_cents, status, payment_id, created_at, paid_at FROM crypto_orders WHERE user_id = ? \
             ORDER BY created_at DESC LIMIT 50",
        )
        .bind(&user.id)
        .fetch_all(pool)
        .await?;
        json!({ "events": rows, "cryptoOrders": crypto })
    } else {
        Value::Null
    };

    let auth_events = if sees_network {
        let rows = sqlx::query_as::<_, AuthEventRow>(&format!(
            "SELECT {AUTH_EVENT_COLUMNS} FROM auth_events WHERE user_id = ? OR (user_id IS NULL AND email = ?) \
             ORDER BY created_at DESC LIMIT 100"
        ))
        .bind(&user.id)
        .bind(&user.email)
        .fetch_all(pool)
        .await?;
        json!(rows)
    } else {
        Value::Null
    };

    let admin_actions = if role.allows(Permission::ViewAudit) {
        let rows: Vec<(String, String, bool, Option<String>, i64)> = sqlx::query_as(
            "SELECT admin_email, action, success, reason, created_at FROM admin_audit WHERE target_type = 'user' AND target_id = ? \
             ORDER BY seq DESC LIMIT 50",
        )
        .bind(&user.id)
        .fetch_all(pool)
        .await?;
        json!(rows
            .into_iter()
            .map(|(email, action, success, reason, at)| json!({
                "adminEmail": email, "action": action, "success": success, "reason": reason, "createdAt": at
            }))
            .collect::<Vec<_>>())
    } else {
        Value::Null
    };

    Ok(Json(json!({
        "user": {
            "id": user.id,
            "email": user.email,
            "displayName": user.display_name,
            "emailVerified": user.email_verified,
            "status": user.status,
            "disabledReason": user.disabled_reason,
            "createdAt": user.created_at,
            "lastLoginAt": user.last_login_at,
            "lastActiveAt": user.last_active_at,
            "lockedUntil": user.locked_until.filter(|until| *until > now),
            "failedLogins": user.failed_logins,
        },
        "subscription": {
            "plan": user.active_plan(),
            "planName": plan.as_ref().map(|plan| plan.name.clone()),
            "storedPlan": user.plan,
            "status": user.plan_status,
            "expiresAt": user.plan_expires_at,
            "source": user.plan_source,
            "stripeCustomerId": user.stripe_customer_id,
            "stripeSubscriptionId": user.stripe_subscription_id,
            "paypalSubscriptionId": user.paypal_subscription_id,
            "active": user.active_plan().is_some(),
        },
        "limits": limits,
        "usage30d": {
            "requests": usage_summary.0,
            "replies": usage_summary.1,
            "tokens": usage_summary.2,
            "costMicros": usage_summary.3,
            "conversations": usage_summary.4,
            "lifetimeCostMicros": lifetime_cost.unwrap_or(0),
        },
        "sessions": sessions,
        "devices": devices,
        "billing": billing,
        "authEvents": auth_events,
        "adminActions": admin_actions,
        "networkVisible": sees_network,
        "conversationContent": "not_viewable",
    })))
}

pub async fn invoices(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewBilling).await?;
    let user = load(&state, &id).await?;
    let available = stripe::configured(&state);
    let invoices = match (&user.stripe_customer_id, available) {
        (Some(customer), true) => stripe::invoices_for(&state, customer).await?,
        _ => Vec::new(),
    };
    Ok(Json(
        json!({ "stripeConfigured": available, "invoices": invoices }),
    ))
}

async fn audited(
    state: &ServerState,
    admin: &AdminSession,
    action: &str,
    user: &UserRow,
    reason: &str,
    after: Option<Value>,
) -> ApiResult<Json<Value>> {
    admin
        .audit(
            state,
            Entry {
                action,
                target_type: Some("user"),
                target_id: Some(&user.id),
                success: true,
                reason: Some(reason),
                before: Some(snapshot_of(user)),
                after,
            },
        )
        .await?;
    Ok(Json(json!({ "ok": true })))
}

async fn failed(
    state: &ServerState,
    admin: &AdminSession,
    action: &str,
    user: &UserRow,
    reason: &str,
    error: &ApiError,
) {
    let result = admin
        .audit(
            state,
            Entry {
                action,
                target_type: Some("user"),
                target_id: Some(&user.id),
                success: false,
                reason: Some(reason),
                before: Some(snapshot_of(user)),
                after: Some(json!({ "error": error.to_string() })),
            },
        )
        .await;
    if let Err(audit_error) = result {
        tracing::error!("could not audit a failed admin action: {audit_error}");
    }
}

#[derive(Deserialize)]
pub struct ReasonInput {
    reason: Option<String>,
}

#[derive(Deserialize)]
pub struct StatusInput {
    disabled: bool,
    reason: Option<String>,
}

pub async fn set_status(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
    Json(input): Json<StatusInput>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ManageUsers).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let user = load(&state, &id).await?;
    let status = if input.disabled { "disabled" } else { "active" };
    sqlx::query("UPDATE users SET status = ?, disabled_reason = ?, updated_at = ? WHERE id = ?")
        .bind(status)
        .bind(if input.disabled {
            Some(reason.as_str())
        } else {
            None
        })
        .bind(now_millis())
        .bind(&user.id)
        .execute(&state.db)
        .await?;
    if input.disabled {
        db::delete_user_sessions(&state.db, &user.id).await?;
        events::record_auth(
            &state.db,
            &admin.client,
            AuthEvent {
                user_id: Some(&user.id),
                email: Some(&user.email),
                event: kind::ACCOUNT_DISABLED,
                success: true,
                detail: Some("by_admin"),
            },
        )
        .await;
    }
    let action = if input.disabled {
        "user.disable"
    } else {
        "user.enable"
    };
    audited(
        &state,
        &admin,
        action,
        &user,
        &reason,
        Some(json!({ "status": status })),
    )
    .await
}

pub async fn revoke_sessions(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
    Json(input): Json<ReasonInput>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ManageUsers).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let user = load(&state, &id).await?;
    db::delete_user_sessions(&state.db, &user.id).await?;
    audited(
        &state,
        &admin,
        "user.sessions_revoked",
        &user,
        &reason,
        None,
    )
    .await
}

async fn device_for(state: &ServerState, user: &UserRow, row_id: &str) -> ApiResult<DeviceRow> {
    sqlx::query_as::<_, DeviceRow>(
        "SELECT id, device_id, label, first_seen_at, last_seen_at, last_ip, revoked_at FROM devices WHERE id = ? AND user_id = ?",
    )
    .bind(row_id)
    .bind(&user.id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("That device isn't linked to this user.".into()))
}

pub async fn revoke_device(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Path((id, device)): Path<(String, String)>,
    Json(input): Json<ReasonInput>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ManageDevices).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let user = load(&state, &id).await?;
    let device = device_for(&state, &user, &device).await?;
    sqlx::query("UPDATE devices SET revoked_at = ? WHERE id = ?")
        .bind(now_millis())
        .bind(&device.id)
        .execute(&state.db)
        .await?;
    sqlx::query("DELETE FROM sessions WHERE user_id = ? AND device_id = ?")
        .bind(&user.id)
        .bind(&device.device_id)
        .execute(&state.db)
        .await?;
    audited(
        &state,
        &admin,
        "user.device_blocked",
        &user,
        &reason,
        Some(json!({ "device": device.id, "label": device.label })),
    )
    .await
}

pub async fn restore_device(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Path((id, device)): Path<(String, String)>,
    Json(input): Json<ReasonInput>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ManageDevices).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let user = load(&state, &id).await?;
    let device = device_for(&state, &user, &device).await?;
    sqlx::query("UPDATE devices SET revoked_at = NULL WHERE id = ?")
        .bind(&device.id)
        .execute(&state.db)
        .await?;
    audited(
        &state,
        &admin,
        "user.device_restored",
        &user,
        &reason,
        Some(json!({ "device": device.id, "label": device.label })),
    )
    .await
}

#[derive(Deserialize)]
pub struct PlanInput {
    action: String,
    plan: Option<String>,
    days: Option<i64>,
    reason: Option<String>,
}

async fn find_plan(state: &ServerState, id: Option<&str>) -> ApiResult<crate::plans::PlanRecord> {
    state
        .catalog
        .plan(id.unwrap_or_default())
        .await
        .ok_or_else(|| ApiError::Validation("Choose a plan.".into()))
}

fn provider_managed(user: &UserRow) -> bool {
    user.active_plan().is_some()
        && matches!(user.plan_source.as_deref(), Some("stripe") | Some("paypal"))
}

pub async fn change_plan(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
    Json(input): Json<PlanInput>,
) -> ApiResult<Json<Value>> {
    admin
        .require(&state, Permission::ManageSubscriptions)
        .await?;
    let reason = require_reason(input.reason.as_deref())?;
    let user = load(&state, &id).await?;
    let now = now_millis();
    let days = || {
        input
            .days
            .filter(|days| (1..=3650).contains(days))
            .ok_or_else(|| ApiError::Validation("Choose between 1 and 3650 days.".into()))
    };
    let action = format!("user.plan_{}", input.action);
    let outcome: ApiResult<Value> = async {
        match input.action.as_str() {
            "grant" => {
                if provider_managed(&user) {
                    return Err(ApiError::Conflict(
                        "This user pays through a subscription. Change or cancel it there instead of granting a plan.".into(),
                    ));
                }
                let plan = find_plan(&state, input.plan.as_deref()).await?;
                let days = days()?;
                let start = match (user.active_plan(), user.plan_expires_at) {
                    (Some(current), Some(expires)) if current == plan.id => expires.max(now),
                    _ => now,
                };
                let expires = start + days * DAY_MS;
                db::set_plan(&state.db, &user.id, &plan.id, expires, "manual").await?;
                events::record_billing(
                    &state.db,
                    BillingEvent {
                        user_id: Some(&user.id),
                        provider: "manual",
                        kind: billing_kind::MANUAL_GRANT,
                        plan: Some(&plan.id),
                        reference: Some(&admin.request_id),
                        amount_cents: Some(0),
                        status: "succeeded",
                        detail: Some(&format!("{days} days by {}", admin.admin.email)),
                        ..BillingEvent::default()
                    },
                )
                .await;
                Ok(json!({ "plan": plan.id, "expiresAt": expires, "source": "manual" }))
            }
            "extend" => {
                if provider_managed(&user) {
                    return Err(ApiError::Conflict(
                        "Subscription renewals are controlled by the payment provider and would overwrite an extension.".into(),
                    ));
                }
                let (Some(current), Some(expires)) = (user.active_plan(), user.plan_expires_at) else {
                    return Err(ApiError::Conflict("This user has no active plan to extend.".into()));
                };
                let days = days()?;
                let new_expiry = expires + days * DAY_MS;
                let source = user.plan_source.clone().unwrap_or_else(|| "manual".into());
                db::set_plan(&state.db, &user.id, current, new_expiry, &source).await?;
                Ok(json!({ "plan": current, "expiresAt": new_expiry }))
            }
            "change" => {
                let plan = find_plan(&state, input.plan.as_deref()).await?;
                match (user.plan_source.as_deref(), user.active_plan()) {
                    (_, None) => Err(ApiError::Conflict("This user has no active plan to change. Grant one instead.".into())),
                    (Some("stripe"), Some(_)) => {
                        let subscription = user
                            .stripe_subscription_id
                            .clone()
                            .ok_or_else(|| ApiError::Conflict("No Stripe subscription is linked to this user.".into()))?;
                        stripe::change_plan(&state, &subscription, &plan).await?;
                        Ok(json!({ "plan": plan.id, "provider": "stripe" }))
                    }
                    (Some("paypal"), Some(_)) => Err(ApiError::Conflict(
                        "PayPal requires the subscriber to approve plan changes. Ask them to switch plans from the app.".into(),
                    )),
                    (_, Some(_)) => {
                        let expires = user.plan_expires_at.unwrap_or(now);
                        let source = user.plan_source.clone().unwrap_or_else(|| "manual".into());
                        db::set_plan(&state.db, &user.id, &plan.id, expires, &source).await?;
                        Ok(json!({ "plan": plan.id, "expiresAt": expires }))
                    }
                }
            }
            "end" => {
                if provider_managed(&user) {
                    return Err(ApiError::Conflict("Cancel the subscription instead so the user isn't billed again.".into()));
                }
                db::end_plan(&state.db, &user.id).await?;
                Ok(json!({ "plan": null }))
            }
            _ => Err(ApiError::Validation("Choose grant, extend, change or end.".into())),
        }
    }
    .await;
    match outcome {
        Ok(after) => audited(&state, &admin, &action, &user, &reason, Some(after)).await,
        Err(error) => {
            failed(&state, &admin, &action, &user, &reason, &error).await;
            Err(error)
        }
    }
}

#[derive(Deserialize)]
pub struct CancelInput {
    immediately: Option<bool>,
    reason: Option<String>,
}

pub async fn cancel_subscription(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
    Json(input): Json<CancelInput>,
) -> ApiResult<Json<Value>> {
    admin
        .require(&state, Permission::ManageSubscriptions)
        .await?;
    let reason = require_reason(input.reason.as_deref())?;
    let user = load(&state, &id).await?;
    let immediately = input.immediately.unwrap_or(false);
    let outcome: ApiResult<Value> = match (user.plan_source.as_deref(), &user.stripe_subscription_id, &user.paypal_subscription_id) {
        (Some("stripe"), Some(subscription), _) => stripe::cancel_subscription(&state, subscription, immediately)
            .await
            .map(|_| json!({ "provider": "stripe", "immediately": immediately })),
        (Some("paypal"), _, Some(subscription)) => paypal::cancel_subscription(&state, subscription, &reason)
            .await
            .map(|_| json!({ "provider": "paypal", "immediately": false })),
        _ => Err(ApiError::Conflict(
            "This user has no card or PayPal subscription. End a manual or crypto plan from Change plan.".into(),
        )),
    };
    match outcome {
        Ok(after) => {
            audited(
                &state,
                &admin,
                "user.subscription_cancelled",
                &user,
                &reason,
                Some(after),
            )
            .await
        }
        Err(error) => {
            failed(
                &state,
                &admin,
                "user.subscription_cancelled",
                &user,
                &reason,
                &error,
            )
            .await;
            Err(error)
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefundInput {
    provider: String,
    reference: String,
    amount_cents: Option<i64>,
    reason: Option<String>,
}

pub async fn refund(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
    Json(input): Json<RefundInput>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::IssueRefunds).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let user = load(&state, &id).await?;
    let reference = input.reference.trim().to_string();
    let outcome: ApiResult<Value> = async {
        match input.provider.as_str() {
            "stripe" => {
                let customer = user
                    .stripe_customer_id
                    .as_deref()
                    .ok_or_else(|| ApiError::Conflict("This user has no Stripe customer record.".into()))?;
                stripe::refund_invoice(&state, &reference, customer, input.amount_cents).await
            }
            "paypal" => {
                let owned: Option<i64> = sqlx::query_scalar(
                    "SELECT 1 FROM billing_events WHERE provider = 'paypal' AND kind = 'payment' AND reference = ? AND user_id = ?",
                )
                .bind(&reference)
                .bind(&user.id)
                .fetch_optional(&state.db)
                .await?;
                if owned.is_none() {
                    return Err(ApiError::Validation("That PayPal payment isn't recorded for this user.".into()));
                }
                if input.amount_cents.is_some() {
                    return Err(ApiError::Validation("PayPal refunds from the admin panel are full refunds.".into()));
                }
                paypal::refund_sale(&state, &reference).await
            }
            "crypto" => {
                let order = db::crypto_order(&state.db, &reference)
                    .await?
                    .filter(|order| order.user_id == user.id)
                    .ok_or_else(|| ApiError::Validation("That crypto order isn't recorded for this user.".into()))?;
                if order.status != "paid" {
                    return Err(ApiError::Conflict("Only paid crypto orders can be marked as refunded.".into()));
                }
                nowpayments::revoke(&state, &order.id).await?;
                Ok(json!({ "id": order.id, "status": "marked_refunded", "manualTransferRequired": true }))
            }
            _ => Err(ApiError::Validation("Choose a payment provider.".into())),
        }
    }
    .await;
    match outcome {
        Ok(result) => {
            let after = json!({ "provider": input.provider, "reference": reference, "amountCents": input.amount_cents, "result": result });
            audited(&state, &admin, "user.refund", &user, &reason, Some(after)).await?;
            Ok(Json(json!({ "ok": true, "refund": result })))
        }
        Err(error) => {
            failed(&state, &admin, "user.refund", &user, &reason, &error).await;
            Err(error)
        }
    }
}

pub async fn reset_usage(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
    Json(input): Json<ReasonInput>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ResetUsage).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let user = load(&state, &id).await?;
    let windows = db::usage_windows(&state.db, &user.id).await?;
    sqlx::query("DELETE FROM usage_windows WHERE user_id = ?")
        .bind(&user.id)
        .execute(&state.db)
        .await?;
    let before = json!({ "sessionStartedAt": windows.session_started_at, "weeklyStartedAt": windows.weekly_started_at });
    audited(
        &state,
        &admin,
        "user.usage_reset",
        &user,
        &reason,
        Some(json!({ "previousWindows": before })),
    )
    .await
}

pub async fn send_password_reset(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
    Json(input): Json<ReasonInput>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ManageUsers).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let user = load(&state, &id).await?;
    if !state.email_enabled() {
        return Err(ApiError::Unavailable(
            "Email isn't configured on the server, so reset codes can't be sent.".into(),
        ));
    }
    crate::routes::auth::issue_code(
        &state,
        &user,
        crate::routes::auth::RESET_PURPOSE,
        EmailKind::PasswordReset,
    )
    .await?;
    audited(
        &state,
        &admin,
        "user.password_reset_sent",
        &user,
        &reason,
        None,
    )
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteInput {
    confirm_email: String,
    reason: Option<String>,
}

pub async fn delete_user(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
    Json(input): Json<DeleteInput>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::DeleteUsers).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let user = load(&state, &id).await?;
    if !input.confirm_email.trim().eq_ignore_ascii_case(&user.email) {
        return Err(ApiError::Validation(
            "Type the user's email address to confirm.".into(),
        ));
    }
    if provider_managed(&user) && user.plan_status.as_deref() != Some("cancelling") {
        return Err(ApiError::Conflict(
            "Cancel this user's subscription first so they aren't billed again.".into(),
        ));
    }
    admin
        .audit(
            &state,
            Entry {
                action: "user.delete",
                target_type: Some("user"),
                target_id: Some(&user.id),
                success: true,
                reason: Some(&reason),
                before: Some(
                    json!({ "email": user.email, "plan": user.plan, "createdAt": user.created_at }),
                ),
                after: None,
            },
        )
        .await?;
    db::delete_user(&state.db, &user.id).await?;
    Ok(Json(json!({ "ok": true })))
}
