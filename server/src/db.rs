use std::str::FromStr;

use serde::Serialize;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::SqlitePool;

use crate::client::ClientInfo;
use crate::error::ApiResult;
use crate::security::new_id;

pub async fn connect(url: &str) -> Result<SqlitePool, sqlx::Error> {
    if let Some(path) = url
        .strip_prefix("sqlite://")
        .map(|rest| rest.split('?').next().unwrap_or(rest))
    {
        if let Some(parent) = std::path::Path::new(path).parent() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    let options = SqliteConnectOptions::from_str(url)?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true)
        .busy_timeout(std::time::Duration::from_secs(10));
    let pool = SqlitePoolOptions::new()
        .max_connections(8)
        .connect_with(options)
        .await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    Ok(pool)
}

pub fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct UserRow {
    pub id: String,
    pub email: String,
    pub display_name: String,
    pub password_hash: String,
    pub recovery_hash: String,
    pub email_verified: bool,
    pub failed_logins: i64,
    pub locked_until: Option<i64>,
    pub plan: Option<String>,
    pub plan_expires_at: Option<i64>,
    pub plan_source: Option<String>,
    pub stripe_customer_id: Option<String>,
    pub stripe_subscription_id: Option<String>,
    pub paypal_subscription_id: Option<String>,
    pub status: String,
    pub disabled_reason: Option<String>,
    pub plan_status: Option<String>,
    pub last_login_at: Option<i64>,
    pub last_active_at: Option<i64>,
    pub created_at: i64,
}

impl UserRow {
    pub fn active_plan(&self) -> Option<&str> {
        match (self.plan.as_deref(), self.plan_expires_at) {
            (Some(plan), Some(expires)) if expires > now_millis() && plan != "free" => Some(plan),
            _ => None,
        }
    }

    pub fn is_disabled(&self) -> bool {
        self.status == "disabled"
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserView {
    pub id: String,
    pub email: String,
    pub display_name: String,
    pub email_verified: bool,
    pub plan: String,
    pub plan_expires_at: Option<i64>,
    pub plan_source: Option<String>,
    pub can_manage_billing: bool,
    pub created_at: i64,
    pub avatar: Option<String>,
}

impl UserView {
    pub async fn with_avatar(mut self, pool: &SqlitePool) -> ApiResult<UserView> {
        self.avatar = user_avatar(pool, &self.id).await?;
        Ok(self)
    }
}

pub async fn user_avatar(pool: &SqlitePool, id: &str) -> ApiResult<Option<String>> {
    Ok(
        sqlx::query_scalar::<_, Option<String>>("SELECT avatar FROM users WHERE id = ?")
            .bind(id)
            .fetch_optional(pool)
            .await?
            .flatten(),
    )
}

pub async fn set_avatar(pool: &SqlitePool, id: &str, avatar: Option<&str>) -> ApiResult<()> {
    sqlx::query("UPDATE users SET avatar = ?, updated_at = ? WHERE id = ?")
        .bind(avatar)
        .bind(now_millis())
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

impl From<&UserRow> for UserView {
    fn from(user: &UserRow) -> Self {
        let plan = user.active_plan();
        UserView {
            id: user.id.clone(),
            email: user.email.clone(),
            display_name: user.display_name.clone(),
            email_verified: user.email_verified,
            plan: plan.unwrap_or("free").to_string(),
            plan_expires_at: plan.and(user.plan_expires_at),
            plan_source: plan.and(user.plan_source.clone()),
            can_manage_billing: user.stripe_customer_id.is_some()
                || user.paypal_subscription_id.is_some(),
            created_at: user.created_at,
            avatar: None,
        }
    }
}

const USER_COLUMNS: &str =
    "id, email, display_name, password_hash, recovery_hash, email_verified, \
    failed_logins, locked_until, plan, plan_expires_at, plan_source, stripe_customer_id, \
    stripe_subscription_id, paypal_subscription_id, status, disabled_reason, plan_status, \
    last_login_at, last_active_at, created_at";

pub async fn user_by_id(pool: &SqlitePool, id: &str) -> ApiResult<Option<UserRow>> {
    let query = format!("SELECT {USER_COLUMNS} FROM users WHERE id = ?");
    Ok(sqlx::query_as::<_, UserRow>(&query)
        .bind(id)
        .fetch_optional(pool)
        .await?)
}

pub async fn user_by_email(pool: &SqlitePool, email: &str) -> ApiResult<Option<UserRow>> {
    let query = format!("SELECT {USER_COLUMNS} FROM users WHERE email = ? COLLATE NOCASE");
    Ok(sqlx::query_as::<_, UserRow>(&query)
        .bind(email)
        .fetch_optional(pool)
        .await?)
}

pub async fn user_by_stripe_customer(
    pool: &SqlitePool,
    customer: &str,
) -> ApiResult<Option<UserRow>> {
    let query = format!("SELECT {USER_COLUMNS} FROM users WHERE stripe_customer_id = ?");
    Ok(sqlx::query_as::<_, UserRow>(&query)
        .bind(customer)
        .fetch_optional(pool)
        .await?)
}

pub async fn insert_user(
    pool: &SqlitePool,
    id: &str,
    email: &str,
    display_name: &str,
    password_hash: &str,
    recovery_hash: &str,
    email_verified: bool,
) -> ApiResult<()> {
    let now = now_millis();
    sqlx::query(
        "INSERT INTO users (id, email, display_name, password_hash, recovery_hash, email_verified, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(email)
    .bind(display_name)
    .bind(password_hash)
    .bind(recovery_hash)
    .bind(email_verified)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn record_failed_login(
    pool: &SqlitePool,
    id: &str,
    failures: i64,
    locked_until: Option<i64>,
) -> ApiResult<()> {
    sqlx::query("UPDATE users SET failed_logins = ?, locked_until = ? WHERE id = ?")
        .bind(failures)
        .bind(locked_until)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn mark_login(pool: &SqlitePool, id: &str) -> ApiResult<()> {
    let now = now_millis();
    sqlx::query("UPDATE users SET last_login_at = ?, last_active_at = ? WHERE id = ?")
        .bind(now)
        .bind(now)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn clear_login_failures(pool: &SqlitePool, id: &str) -> ApiResult<()> {
    sqlx::query("UPDATE users SET failed_logins = 0, locked_until = NULL WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn update_display_name(pool: &SqlitePool, id: &str, name: &str) -> ApiResult<()> {
    sqlx::query("UPDATE users SET display_name = ?, updated_at = ? WHERE id = ?")
        .bind(name)
        .bind(now_millis())
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn update_password(pool: &SqlitePool, id: &str, password_hash: &str) -> ApiResult<()> {
    sqlx::query("UPDATE users SET password_hash = ?, failed_logins = 0, locked_until = NULL, updated_at = ? WHERE id = ?")
        .bind(password_hash)
        .bind(now_millis())
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn update_recovery_hash(
    pool: &SqlitePool,
    id: &str,
    recovery_hash: &str,
) -> ApiResult<()> {
    sqlx::query("UPDATE users SET recovery_hash = ?, updated_at = ? WHERE id = ?")
        .bind(recovery_hash)
        .bind(now_millis())
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn mark_email_verified(pool: &SqlitePool, id: &str) -> ApiResult<()> {
    sqlx::query("UPDATE users SET email_verified = 1, updated_at = ? WHERE id = ?")
        .bind(now_millis())
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete_user(pool: &SqlitePool, id: &str) -> ApiResult<()> {
    sqlx::query("DELETE FROM users WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_plan(
    pool: &SqlitePool,
    id: &str,
    plan: &str,
    expires_at: i64,
    source: &str,
) -> ApiResult<()> {
    sqlx::query("UPDATE users SET plan = ?, plan_expires_at = ?, plan_source = ?, plan_status = 'active', updated_at = ? WHERE id = ?")
        .bind(plan)
        .bind(expires_at)
        .bind(source)
        .bind(now_millis())
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_plan_status(pool: &SqlitePool, id: &str, status: &str) -> ApiResult<()> {
    sqlx::query("UPDATE users SET plan_status = ?, updated_at = ? WHERE id = ?")
        .bind(status)
        .bind(now_millis())
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn end_plan(pool: &SqlitePool, id: &str) -> ApiResult<()> {
    sqlx::query(
        "UPDATE users SET plan_expires_at = ?, plan_status = 'ended', updated_at = ? WHERE id = ?",
    )
    .bind(now_millis())
    .bind(now_millis())
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn set_stripe_ids(
    pool: &SqlitePool,
    id: &str,
    customer: Option<&str>,
    subscription: Option<&str>,
) -> ApiResult<()> {
    sqlx::query(
        "UPDATE users SET stripe_customer_id = COALESCE(?, stripe_customer_id), \
         stripe_subscription_id = COALESCE(?, stripe_subscription_id), updated_at = ? WHERE id = ?",
    )
    .bind(customer)
    .bind(subscription)
    .bind(now_millis())
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn set_paypal_subscription(
    pool: &SqlitePool,
    id: &str,
    subscription: &str,
) -> ApiResult<()> {
    sqlx::query("UPDATE users SET paypal_subscription_id = ?, updated_at = ? WHERE id = ?")
        .bind(subscription)
        .bind(now_millis())
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub const REMEMBERED_SESSION_MS: i64 = 30 * crate::plans::DAY_MS;
pub const TRANSIENT_SESSION_MS: i64 = 12 * crate::plans::HOUR_MS;

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct SessionRow {
    pub id: String,
    pub user_id: String,
    pub expires_at: i64,
    pub remember: bool,
    pub last_seen_at: Option<i64>,
    pub device_id: Option<String>,
}

impl SessionRow {
    pub fn lifetime(&self) -> i64 {
        if self.remember {
            REMEMBERED_SESSION_MS
        } else {
            TRANSIENT_SESSION_MS
        }
    }

    pub fn extension(&self, now: i64) -> Option<i64> {
        let lifetime = self.lifetime();
        (self.expires_at - now < lifetime / 2).then_some(now + lifetime)
    }
}

pub async fn insert_session(
    pool: &SqlitePool,
    user_id: &str,
    token_hash: &str,
    expires_at: i64,
    remember: bool,
    client: &ClientInfo,
) -> ApiResult<()> {
    let now = now_millis();
    sqlx::query("INSERT INTO sessions (id, user_id, token_hash, expires_at, remember, created_at, last_seen_at, ip, user_agent, device_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
        .bind(new_id())
        .bind(user_id)
        .bind(token_hash)
        .bind(expires_at)
        .bind(remember)
        .bind(now)
        .bind(now)
        .bind(&client.ip)
        .bind(&client.user_agent)
        .bind(client.device_id.as_deref())
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn find_session(pool: &SqlitePool, token_hash: &str) -> ApiResult<Option<SessionRow>> {
    Ok(sqlx::query_as::<_, SessionRow>(
        "SELECT id, user_id, expires_at, remember, last_seen_at, device_id FROM sessions WHERE token_hash = ? AND expires_at > ?",
    )
    .bind(token_hash)
    .bind(now_millis())
    .fetch_optional(pool)
    .await?)
}

pub async fn extend_session(pool: &SqlitePool, id: &str, expires_at: i64) -> ApiResult<()> {
    sqlx::query("UPDATE sessions SET expires_at = ?, last_seen_at = ? WHERE id = ?")
        .bind(expires_at)
        .bind(now_millis())
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn user_by_paypal_subscription(
    pool: &SqlitePool,
    subscription: &str,
) -> ApiResult<Option<UserRow>> {
    let query = format!("SELECT {USER_COLUMNS} FROM users WHERE paypal_subscription_id = ?");
    Ok(sqlx::query_as::<_, UserRow>(&query)
        .bind(subscription)
        .fetch_optional(pool)
        .await?)
}

pub async fn touch_session(pool: &SqlitePool, session_id: &str, user_id: &str) -> ApiResult<()> {
    let now = now_millis();
    sqlx::query("UPDATE sessions SET last_seen_at = ? WHERE id = ?")
        .bind(now)
        .bind(session_id)
        .execute(pool)
        .await?;
    sqlx::query("UPDATE users SET last_active_at = ? WHERE id = ?")
        .bind(now)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete_session(pool: &SqlitePool, id: &str) -> ApiResult<()> {
    sqlx::query("DELETE FROM sessions WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete_other_sessions(pool: &SqlitePool, user_id: &str, keep: &str) -> ApiResult<()> {
    sqlx::query("DELETE FROM sessions WHERE user_id = ? AND id <> ?")
        .bind(user_id)
        .bind(keep)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete_user_sessions(pool: &SqlitePool, user_id: &str) -> ApiResult<()> {
    sqlx::query("DELETE FROM sessions WHERE user_id = ?")
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn purge_expired(pool: &SqlitePool) -> ApiResult<()> {
    let now = now_millis();
    sqlx::query("DELETE FROM sessions WHERE expires_at <= ?")
        .bind(now)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM email_codes WHERE expires_at <= ?")
        .bind(now)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM crypto_orders WHERE status = 'pending' AND created_at <= ?")
        .bind(now - 7 * crate::plans::DAY_MS)
        .execute(pool)
        .await?;
    Ok(())
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct EmailCodeRow {
    pub id: String,
    pub code_hash: String,
    pub attempts: i64,
    pub expires_at: i64,
    pub created_at: i64,
}

pub async fn latest_code(
    pool: &SqlitePool,
    user_id: &str,
    purpose: &str,
) -> ApiResult<Option<EmailCodeRow>> {
    Ok(sqlx::query_as::<_, EmailCodeRow>(
        "SELECT id, code_hash, attempts, expires_at, created_at FROM email_codes \
         WHERE user_id = ? AND purpose = ? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(user_id)
    .bind(purpose)
    .fetch_optional(pool)
    .await?)
}

pub async fn replace_code(
    pool: &SqlitePool,
    user_id: &str,
    purpose: &str,
    code_hash: &str,
    expires_at: i64,
) -> ApiResult<()> {
    clear_codes(pool, user_id, purpose).await?;
    sqlx::query("INSERT INTO email_codes (id, user_id, purpose, code_hash, expires_at, created_at) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(new_id())
        .bind(user_id)
        .bind(purpose)
        .bind(code_hash)
        .bind(expires_at)
        .bind(now_millis())
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn increment_code_attempts(pool: &SqlitePool, id: &str) -> ApiResult<()> {
    sqlx::query("UPDATE email_codes SET attempts = attempts + 1 WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn clear_codes(pool: &SqlitePool, user_id: &str, purpose: &str) -> ApiResult<()> {
    sqlx::query("DELETE FROM email_codes WHERE user_id = ? AND purpose = ?")
        .bind(user_id)
        .bind(purpose)
        .execute(pool)
        .await?;
    Ok(())
}

#[derive(Clone, Copy, Debug, Default, sqlx::FromRow)]
pub struct WindowRow {
    pub session_started_at: Option<i64>,
    pub weekly_started_at: Option<i64>,
}

pub async fn usage_windows(pool: &SqlitePool, user_id: &str) -> ApiResult<WindowRow> {
    Ok(sqlx::query_as::<_, WindowRow>(
        "SELECT session_started_at, weekly_started_at FROM usage_windows WHERE user_id = ?",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?
    .unwrap_or_default())
}

pub async fn save_usage_windows(
    pool: &SqlitePool,
    user_id: &str,
    windows: WindowRow,
) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO usage_windows (user_id, session_started_at, weekly_started_at) VALUES (?, ?, ?) \
         ON CONFLICT (user_id) DO UPDATE SET session_started_at = excluded.session_started_at, \
         weekly_started_at = excluded.weekly_started_at",
    )
    .bind(user_id)
    .bind(windows.session_started_at)
    .bind(windows.weekly_started_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn usage_since(pool: &SqlitePool, user_id: &str, since: i64) -> ApiResult<i64> {
    let total: Option<i64> = sqlx::query_scalar(
        "SELECT SUM(cost_micros) FROM usage_events WHERE user_id = ? AND created_at >= ?",
    )
    .bind(user_id)
    .bind(since)
    .fetch_one(pool)
    .await?;
    Ok(total.unwrap_or(0))
}

pub struct UsageRecord<'a> {
    pub user_id: &'a str,
    pub model: Option<&'a str>,
    pub status: &'a str,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost_micros: i64,
    pub duration_ms: Option<i64>,
    pub first_token_ms: Option<i64>,
    pub conversation_ref: Option<&'a str>,
    pub error_kind: Option<&'a str>,
}

pub async fn record_usage(pool: &SqlitePool, record: UsageRecord<'_>) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO usage_events (id, user_id, input_tokens, output_tokens, cost_micros, created_at, model, status, \
         duration_ms, first_token_ms, conversation_ref, error_kind) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(new_id())
    .bind(record.user_id)
    .bind(record.input_tokens)
    .bind(record.output_tokens)
    .bind(record.cost_micros)
    .bind(now_millis())
    .bind(record.model)
    .bind(record.status)
    .bind(record.duration_ms)
    .bind(record.first_token_ms)
    .bind(record.conversation_ref)
    .bind(record.error_kind)
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct CryptoOrderRow {
    pub id: String,
    pub user_id: String,
    pub plan: String,
    pub amount_cents: i64,
    pub status: String,
}

pub async fn insert_crypto_order(
    pool: &SqlitePool,
    id: &str,
    user_id: &str,
    plan: &str,
    amount_cents: i64,
) -> ApiResult<()> {
    sqlx::query("INSERT INTO crypto_orders (id, user_id, plan, amount_cents, status, created_at) VALUES (?, ?, ?, ?, 'pending', ?)")
        .bind(id)
        .bind(user_id)
        .bind(plan)
        .bind(amount_cents)
        .bind(now_millis())
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn crypto_order(pool: &SqlitePool, id: &str) -> ApiResult<Option<CryptoOrderRow>> {
    Ok(sqlx::query_as::<_, CryptoOrderRow>(
        "SELECT id, user_id, plan, amount_cents, status FROM crypto_orders WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn mark_crypto_order_refunded(pool: &SqlitePool, id: &str) -> ApiResult<()> {
    sqlx::query("UPDATE crypto_orders SET status = 'refunded' WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_crypto_payment_id(
    pool: &SqlitePool,
    order_id: &str,
    payment_id: &str,
) -> ApiResult<()> {
    sqlx::query("UPDATE crypto_orders SET payment_id = ? WHERE id = ?")
        .bind(payment_id)
        .bind(order_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn crypto_order_for_payment(
    pool: &SqlitePool,
    user_id: &str,
    payment_id: &str,
) -> ApiResult<Option<CryptoOrderRow>> {
    Ok(sqlx::query_as::<_, CryptoOrderRow>(
        "SELECT id, user_id, plan, amount_cents, status FROM crypto_orders WHERE payment_id = ? AND user_id = ?",
    )
    .bind(payment_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?)
}

pub async fn mark_crypto_order_paid(pool: &SqlitePool, id: &str) -> ApiResult<bool> {
    let result = sqlx::query(
        "UPDATE crypto_orders SET status = 'paid', paid_at = ? WHERE id = ? AND status = 'pending'",
    )
    .bind(now_millis())
    .bind(id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}
