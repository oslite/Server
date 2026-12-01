use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{QueryBuilder, Sqlite};

use super::dashboard::scalar;
use super::rbac::Permission;
use super::session::Admin;
use super::users::{AuthEventRow, AUTH_EVENT_COLUMNS};
use super::{like_pattern, Paging};
use crate::client::describe_user_agent;
use crate::db::now_millis;
use crate::error::{ApiError, ApiResult};
use crate::plans::DAY_MS;
use crate::state::SharedState;

const FAILED_LOGINS_PER_IP: i64 = 10;
const FAILED_LOGINS_PER_ACCOUNT: i64 = 5;
const IPS_PER_ACCOUNT: i64 = 5;

pub async fn overview(
    State(state): State<SharedState>,
    Admin(admin): Admin,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewSecurity).await?;
    let pool = &state.db;
    let now = now_millis();
    let day = now - DAY_MS;
    let week = now - 7 * DAY_MS;

    let noisy_ips: Vec<(String, i64, i64)> = sqlx::query_as(
        "SELECT ip, COUNT(*), MAX(created_at) FROM auth_events WHERE success = 0 AND event IN ('login', 'admin_login', 'admin_mfa') \
         AND created_at >= ? AND ip IS NOT NULL GROUP BY ip HAVING COUNT(*) >= ? ORDER BY 2 DESC LIMIT 20",
    )
    .bind(day)
    .bind(FAILED_LOGINS_PER_IP)
    .fetch_all(pool)
    .await?;
    let targeted_accounts: Vec<(String, i64, i64)> = sqlx::query_as(
        "SELECT email, COUNT(*), MAX(created_at) FROM auth_events WHERE success = 0 AND event = 'login' AND email IS NOT NULL \
         AND created_at >= ? GROUP BY email HAVING COUNT(*) >= ? ORDER BY 2 DESC LIMIT 20",
    )
    .bind(day)
    .bind(FAILED_LOGINS_PER_ACCOUNT)
    .fetch_all(pool)
    .await?;
    let shared_accounts: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT s.user_id, COALESCE(u.email, ''), COUNT(DISTINCT s.ip) FROM sessions s LEFT JOIN users u ON u.id = s.user_id \
         WHERE s.ip IS NOT NULL AND COALESCE(s.last_seen_at, s.created_at) >= ? GROUP BY s.user_id HAVING COUNT(DISTINCT s.ip) >= ? \
         ORDER BY 3 DESC LIMIT 20",
    )
    .bind(day)
    .bind(IPS_PER_ACCOUNT)
    .fetch_all(pool)
    .await?;
    let admin_new_networks: Vec<(String, Option<String>, i64)> = sqlx::query_as(
        "SELECT COALESCE(email, ''), ip, created_at FROM auth_events WHERE event = 'admin_new_device' AND created_at >= ? \
         ORDER BY created_at DESC LIMIT 20",
    )
    .bind(week)
    .fetch_all(pool)
    .await?;
    let blocked_devices: Vec<(String, Option<String>, i64)> = sqlx::query_as(
        "SELECT COALESCE(email, ''), ip, created_at FROM auth_events WHERE event = 'blocked_device' AND created_at >= ? \
         ORDER BY created_at DESC LIMIT 20",
    )
    .bind(week)
    .fetch_all(pool)
    .await?;
    let denied_admin_actions = scalar(
        pool,
        "SELECT COUNT(*) FROM admin_audit WHERE action = 'permission.denied' AND created_at >= ?",
        &[week],
    )
    .await?;

    let mut alerts: Vec<Value> = Vec::new();
    for (ip, count, last) in &noisy_ips {
        alerts.push(json!({
            "severity": "high", "kind": "failed_logins_ip", "subject": ip, "count": count, "lastSeenAt": last,
            "message": format!("{count} failed sign-ins from this address in the last 24 hours"),
        }));
    }
    for (email, count, last) in &targeted_accounts {
        alerts.push(json!({
            "severity": "medium", "kind": "failed_logins_account", "subject": email, "count": count, "lastSeenAt": last,
            "message": format!("{count} failed sign-ins to this account in the last 24 hours"),
        }));
    }
    for (user_id, email, count) in &shared_accounts {
        alerts.push(json!({
            "severity": "low", "kind": "many_networks", "subject": email, "userId": user_id, "count": count,
            "message": format!("Signed in from {count} different networks in the last 24 hours"),
        }));
    }
    for (email, ip, at) in &admin_new_networks {
        alerts.push(json!({
            "severity": "medium", "kind": "admin_new_network", "subject": email, "ip": ip, "lastSeenAt": at,
            "message": "Administrator signed in from a network not seen in the last 90 days",
        }));
    }
    for (email, ip, at) in &blocked_devices {
        alerts.push(json!({
            "severity": "low", "kind": "blocked_device", "subject": email, "ip": ip, "lastSeenAt": at,
            "message": "A blocked device tried to sign in",
        }));
    }
    if denied_admin_actions > 0 {
        alerts.push(json!({
            "severity": "medium", "kind": "admin_denied", "subject": "Administrators", "count": denied_admin_actions,
            "message": format!("{denied_admin_actions} admin requests were refused for lack of permission in the last 7 days"),
        }));
    }

    let counts: Vec<(String, i64, i64)> = sqlx::query_as(
        "SELECT event, SUM(CASE WHEN success = 1 THEN 1 ELSE 0 END), SUM(CASE WHEN success = 0 THEN 1 ELSE 0 END) \
         FROM auth_events WHERE created_at >= ? GROUP BY event",
    )
    .bind(day)
    .fetch_all(pool)
    .await?;
    Ok(Json(json!({
        "alerts": alerts,
        "last24h": counts.iter().map(|(event, ok, failed)| json!({ "event": event, "succeeded": ok, "failed": failed })).collect::<Vec<_>>(),
        "retentionDays": state.catalog.settings().await.security_log_retention_days,
        "geolocation": "not_configured",
    })))
}

#[derive(Debug, Default, Deserialize)]
pub struct EventFilters {
    event: Option<String>,
    success: Option<String>,
    q: Option<String>,
    page: Option<i64>,
    #[serde(rename = "pageSize")]
    page_size: Option<i64>,
}

fn push_filters(builder: &mut QueryBuilder<'_, Sqlite>, filters: &EventFilters) {
    builder.push(" WHERE 1 = 1");
    if let Some(event) = filters
        .event
        .as_deref()
        .filter(|event| !event.is_empty() && event.len() < 40)
    {
        builder.push(" AND event = ");
        builder.push_bind(event.to_string());
    }
    match filters.success.as_deref() {
        Some("true") => {
            builder.push(" AND success = 1");
        }
        Some("false") => {
            builder.push(" AND success = 0");
        }
        _ => {}
    }
    if let Some(q) = filters
        .q
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
    {
        let q: String = q.chars().take(200).collect();
        builder.push(" AND (ip = ");
        builder.push_bind(q.clone());
        builder.push(" OR user_id = ");
        builder.push_bind(q.clone());
        builder.push(" OR device_id = ");
        builder.push_bind(q.clone());
        builder.push(" OR email LIKE ");
        builder.push_bind(like_pattern(&q));
        builder.push(" ESCAPE '\\')");
    }
}

pub async fn events(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Query(filters): Query<EventFilters>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewSecurity).await?;
    let paging = Paging::new(filters.page, filters.page_size);
    let mut count = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM auth_events");
    push_filters(&mut count, &filters);
    let total: i64 = count.build_query_scalar().fetch_one(&state.db).await?;
    let mut list =
        QueryBuilder::<Sqlite>::new(format!("SELECT {AUTH_EVENT_COLUMNS} FROM auth_events"));
    push_filters(&mut list, &filters);
    list.push(" ORDER BY created_at DESC LIMIT ");
    list.push_bind(paging.page_size);
    list.push(" OFFSET ");
    list.push_bind(paging.offset());
    let rows: Vec<AuthEventRow> = list.build_query_as().fetch_all(&state.db).await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let device = describe_user_agent(row.user_agent.as_deref().unwrap_or_default());
            let mut value = json!(row);
            value["device"] = json!(device);
            value
        })
        .collect();
    Ok(Json(paging.wrap(total, json!(items))))
}

pub fn valid_ip(ip: &str) -> bool {
    ip.parse::<std::net::IpAddr>().is_ok()
}

pub async fn ip_lookup(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Path(ip): Path<String>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewSecurity).await?;
    if !valid_ip(&ip) {
        return Err(ApiError::Validation(
            "That isn't a valid IP address.".into(),
        ));
    }
    let pool = &state.db;
    let accounts: Vec<(String, String, String, i64)> = sqlx::query_as(
        "SELECT u.id, u.email, u.status, MAX(x.seen) FROM ( \
            SELECT user_id, COALESCE(last_seen_at, created_at) AS seen FROM sessions WHERE ip = ? \
            UNION ALL SELECT user_id, created_at FROM auth_events WHERE ip = ? AND user_id IS NOT NULL \
            UNION ALL SELECT user_id, last_seen_at FROM devices WHERE last_ip = ? \
         ) x JOIN users u ON u.id = x.user_id GROUP BY u.id ORDER BY 4 DESC LIMIT 100",
    )
    .bind(&ip)
    .bind(&ip)
    .bind(&ip)
    .fetch_all(pool)
    .await?;
    let summary: (i64, i64, Option<i64>, Option<i64>) = sqlx::query_as::<_, (Option<i64>, Option<i64>, Option<i64>, Option<i64>)>(
        "SELECT SUM(CASE WHEN success = 1 THEN 1 ELSE 0 END), SUM(CASE WHEN success = 0 THEN 1 ELSE 0 END), MIN(created_at), MAX(created_at) \
         FROM auth_events WHERE ip = ?",
    )
    .bind(&ip)
    .fetch_one(pool)
    .await
    .map(|(ok, failed, first, last)| (ok.unwrap_or(0), failed.unwrap_or(0), first, last))?;
    Ok(Json(json!({
        "ip": ip,
        "accounts": accounts.iter().map(|(id, email, status, seen)| json!({ "userId": id, "email": email, "status": status, "lastSeenAt": seen })).collect::<Vec<_>>(),
        "succeeded": summary.0,
        "failed": summary.1,
        "firstSeenAt": summary.2,
        "lastSeenAt": summary.3,
        "geolocation": "not_configured",
    })))
}

#[derive(Debug, Default, Deserialize)]
pub struct DeviceFilters {
    q: Option<String>,
    revoked: Option<String>,
    page: Option<i64>,
    #[serde(rename = "pageSize")]
    page_size: Option<i64>,
}

pub async fn devices(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Query(filters): Query<DeviceFilters>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewSecurity).await?;
    let paging = Paging::new(filters.page, filters.page_size);
    let push = |builder: &mut QueryBuilder<'_, Sqlite>| {
        builder.push(" WHERE 1 = 1");
        if filters.revoked.as_deref() == Some("true") {
            builder.push(" AND d.revoked_at IS NOT NULL");
        }
        if let Some(q) = filters
            .q
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
        {
            let q: String = q.chars().take(200).collect();
            builder.push(" AND (d.device_id = ");
            builder.push_bind(q.clone());
            builder.push(" OR d.last_ip = ");
            builder.push_bind(q.clone());
            builder.push(" OR u.email LIKE ");
            builder.push_bind(like_pattern(&q));
            builder.push(" ESCAPE '\\')");
        }
    };
    let mut count = QueryBuilder::<Sqlite>::new(
        "SELECT COUNT(*) FROM devices d JOIN users u ON u.id = d.user_id",
    );
    push(&mut count);
    let total: i64 = count.build_query_scalar().fetch_one(&state.db).await?;
    let mut list = QueryBuilder::<Sqlite>::new(
        "SELECT d.id, d.user_id, u.email, d.device_id, d.label, d.first_seen_at, d.last_seen_at, d.last_ip, d.revoked_at, \
         (SELECT COUNT(DISTINCT user_id) FROM devices other WHERE other.device_id = d.device_id) \
         FROM devices d JOIN users u ON u.id = d.user_id",
    );
    push(&mut list);
    list.push(" ORDER BY d.last_seen_at DESC LIMIT ");
    list.push_bind(paging.page_size);
    list.push(" OFFSET ");
    list.push_bind(paging.offset());
    #[allow(clippy::type_complexity)]
    let rows: Vec<(
        String,
        String,
        String,
        String,
        Option<String>,
        i64,
        i64,
        Option<String>,
        Option<i64>,
        i64,
    )> = list.build_query_as().fetch_all(&state.db).await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(id, user_id, email, device_id, label, first, last, ip, revoked, accounts)| {
            json!({
                "id": id, "userId": user_id, "email": email, "deviceId": device_id, "label": label,
                "firstSeenAt": first, "lastSeenAt": last, "lastIp": ip, "revokedAt": revoked, "accountsOnDevice": accounts,
            })
        })
        .collect();
    Ok(Json(paging.wrap(total, json!(items))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ip_validation() {
        assert!(valid_ip("203.0.113.9"));
        assert!(valid_ip("2001:db8::1"));
        assert!(!valid_ip("203.0.113.9; DROP TABLE users"));
        assert!(!valid_ip("unknown"));
    }
}
