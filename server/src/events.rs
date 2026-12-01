use serde::Serialize;
use sqlx::SqlitePool;

use crate::client::ClientInfo;
use crate::db::now_millis;
use crate::error::ApiResult;
use crate::security::new_id;

pub mod kind {
    pub const LOGIN: &str = "login";
    pub const REGISTER: &str = "register";
    pub const LOGOUT: &str = "logout";
    pub const PASSWORD_CHANGED: &str = "password_changed";
    pub const PASSWORD_RESET: &str = "password_reset";
    pub const EMAIL_VERIFIED: &str = "email_verified";
    pub const NEW_DEVICE: &str = "new_device";
    pub const BLOCKED_DEVICE: &str = "blocked_device";
    pub const ACCOUNT_DISABLED: &str = "account_disabled";
    pub const ACCOUNT_DELETED: &str = "account_deleted";
    pub const RATE_LIMITED: &str = "rate_limited";
    pub const ADMIN_LOGIN: &str = "admin_login";
    pub const ADMIN_MFA: &str = "admin_mfa";
    pub const ADMIN_NEW_DEVICE: &str = "admin_new_device";
}

pub struct AuthEvent<'a> {
    pub user_id: Option<&'a str>,
    pub email: Option<&'a str>,
    pub event: &'a str,
    pub success: bool,
    pub detail: Option<&'a str>,
}

pub async fn record_auth(pool: &SqlitePool, client: &ClientInfo, event: AuthEvent<'_>) {
    let result = sqlx::query(
        "INSERT INTO auth_events (id, user_id, email, event, success, ip, user_agent, device_id, detail, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(new_id())
    .bind(event.user_id)
    .bind(event.email.map(str::to_lowercase))
    .bind(event.event)
    .bind(event.success)
    .bind(&client.ip)
    .bind(&client.user_agent)
    .bind(client.device_id.as_deref())
    .bind(event.detail)
    .bind(now_millis())
    .execute(pool)
    .await;
    if let Err(error) = result {
        tracing::warn!("could not record auth event: {error}");
    }
}

#[derive(Default)]
pub struct BillingEvent<'a> {
    pub user_id: Option<&'a str>,
    pub provider: &'a str,
    pub kind: &'a str,
    pub plan: Option<&'a str>,
    pub reference: Option<&'a str>,
    pub amount_cents: Option<i64>,
    pub currency: Option<&'a str>,
    pub status: &'a str,
    pub detail: Option<&'a str>,
}

pub mod billing_kind {
    pub const PAYMENT: &str = "payment";
    pub const PAYMENT_FAILED: &str = "payment_failed";
    pub const REFUND: &str = "refund";
    pub const SUBSCRIPTION_STARTED: &str = "subscription_started";
    pub const SUBSCRIPTION_CANCELLED: &str = "subscription_cancelled";
    pub const SUBSCRIPTION_CHANGED: &str = "subscription_changed";
    pub const MANUAL_GRANT: &str = "manual_grant";
}

pub async fn record_billing(pool: &SqlitePool, event: BillingEvent<'_>) {
    if let Some(reference) = event.reference {
        let duplicate: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM billing_events WHERE reference = ? AND kind = ? AND provider = ? LIMIT 1",
        )
        .bind(reference)
        .bind(event.kind)
        .bind(event.provider)
        .fetch_optional(pool)
        .await
        .unwrap_or(None);
        if duplicate.is_some() {
            return;
        }
    }
    let result = sqlx::query(
        "INSERT INTO billing_events (id, user_id, provider, kind, plan, reference, amount_cents, currency, status, detail, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(new_id())
    .bind(event.user_id)
    .bind(event.provider)
    .bind(event.kind)
    .bind(event.plan)
    .bind(event.reference)
    .bind(event.amount_cents)
    .bind(event.currency.map(str::to_ascii_lowercase))
    .bind(event.status)
    .bind(event.detail)
    .bind(now_millis())
    .execute(pool)
    .await;
    if let Err(error) = result {
        tracing::warn!("could not record billing event: {error}");
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceCheck {
    pub known: bool,
    pub revoked: bool,
}

pub async fn register_device(
    pool: &SqlitePool,
    user_id: &str,
    client: &ClientInfo,
) -> ApiResult<DeviceCheck> {
    let Some(device_id) = client.device_id.as_deref() else {
        return Ok(DeviceCheck {
            known: true,
            revoked: false,
        });
    };
    let existing: Option<(String, Option<i64>)> =
        sqlx::query_as("SELECT id, revoked_at FROM devices WHERE user_id = ? AND device_id = ?")
            .bind(user_id)
            .bind(device_id)
            .fetch_optional(pool)
            .await?;
    let now = now_millis();
    match existing {
        Some((id, revoked_at)) => {
            sqlx::query("UPDATE devices SET last_seen_at = ?, last_ip = ?, label = ? WHERE id = ?")
                .bind(now)
                .bind(&client.ip)
                .bind(client.device_label())
                .bind(id)
                .execute(pool)
                .await?;
            Ok(DeviceCheck {
                known: true,
                revoked: revoked_at.is_some(),
            })
        }
        None => {
            sqlx::query(
                "INSERT INTO devices (id, user_id, device_id, label, first_seen_at, last_seen_at, last_ip) VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(new_id())
            .bind(user_id)
            .bind(device_id)
            .bind(client.device_label())
            .bind(now)
            .bind(now)
            .bind(&client.ip)
            .execute(pool)
            .await?;
            Ok(DeviceCheck {
                known: false,
                revoked: false,
            })
        }
    }
}

pub async fn device_revoked(pool: &SqlitePool, user_id: &str, device_id: &str) -> ApiResult<bool> {
    let revoked: Option<Option<i64>> =
        sqlx::query_scalar("SELECT revoked_at FROM devices WHERE user_id = ? AND device_id = ?")
            .bind(user_id)
            .bind(device_id)
            .fetch_optional(pool)
            .await?;
    Ok(matches!(revoked, Some(Some(_))))
}

pub async fn purge_old(pool: &SqlitePool, retention_days: i64) -> ApiResult<()> {
    let cutoff = now_millis() - retention_days * crate::plans::DAY_MS;
    sqlx::query("DELETE FROM auth_events WHERE created_at < ?")
        .bind(cutoff)
        .execute(pool)
        .await?;
    sqlx::query("UPDATE sessions SET ip = NULL, user_agent = NULL WHERE created_at < ?")
        .bind(cutoff)
        .execute(pool)
        .await?;
    sqlx::query("UPDATE devices SET last_ip = NULL WHERE last_seen_at < ?")
        .bind(cutoff)
        .execute(pool)
        .await?;
    Ok(())
}
