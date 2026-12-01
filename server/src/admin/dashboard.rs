use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::Json;
use serde_json::{json, Value};
use sqlx::SqlitePool;

use super::rbac::Permission;
use super::session::Admin;
use super::{fill_series, instrumented_since, range_from, Range, RangeQuery};
use crate::db::now_millis;
use crate::error::ApiResult;
use crate::plans::DAY_MS;
use crate::state::{ServerState, SharedState};

pub async fn scalar(pool: &SqlitePool, sql: &str, binds: &[i64]) -> ApiResult<i64> {
    let mut query = sqlx::query_scalar::<_, Option<i64>>(sql);
    for bind in binds {
        query = query.bind(*bind);
    }
    Ok(query.fetch_one(pool).await?.unwrap_or(0))
}

pub async fn series(
    pool: &SqlitePool,
    range: &Range,
    sql: &str,
    extra: &[i64],
) -> ApiResult<Value> {
    let mut query = sqlx::query_as::<_, (i64, f64)>(sql)
        .bind(range.from)
        .bind(range.bucket_ms)
        .bind(range.from)
        .bind(range.to);
    for bind in extra {
        query = query.bind(*bind);
    }
    let points = query.fetch_all(pool).await?;
    Ok(fill_series(range, &points))
}

async fn active_since(pool: &SqlitePool, since: i64) -> ApiResult<i64> {
    scalar(
        pool,
        "SELECT COUNT(DISTINCT user_id) FROM usage_events WHERE status = 'ok' AND created_at >= ?",
        &[since],
    )
    .await
}

pub async fn active_plan_counts(state: &ServerState) -> ApiResult<Vec<(String, String, i64)>> {
    Ok(sqlx::query_as::<_, (String, String, i64)>(
        "SELECT plan, COALESCE(plan_status, 'active'), COUNT(*) FROM users \
         WHERE plan IS NOT NULL AND plan != 'free' AND plan_expires_at > ? GROUP BY plan, COALESCE(plan_status, 'active')",
    )
    .bind(now_millis())
    .fetch_all(&state.db)
    .await?)
}

pub async fn recurring_revenue(state: &ServerState) -> ApiResult<i64> {
    let counts = active_plan_counts(state).await?;
    let plans: HashMap<String, i64> = state
        .catalog
        .plans()
        .await
        .into_iter()
        .map(|plan| (plan.id.clone(), plan.monthly_price_cents()))
        .collect();
    Ok(counts
        .iter()
        .filter(|(_, status, _)| status != "trialing")
        .map(|(plan, _, count)| plans.get(plan).copied().unwrap_or(0) * count)
        .sum())
}

pub async fn overview(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Query(query): Query<RangeQuery>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewDashboard).await?;
    let pool = &state.db;
    let range = range_from(pool, &query).await?;
    let now = now_millis();
    let window = [range.from, range.to];

    let total_users = scalar(pool, "SELECT COUNT(*) FROM users", &[]).await?;
    let new_users = scalar(
        pool,
        "SELECT COUNT(*) FROM users WHERE created_at >= ? AND created_at < ?",
        &window,
    )
    .await?;
    let disabled_users = scalar(
        pool,
        "SELECT COUNT(*) FROM users WHERE status = 'disabled'",
        &[],
    )
    .await?;
    let daily = active_since(pool, now - DAY_MS).await?;
    let weekly = active_since(pool, now - 7 * DAY_MS).await?;
    let monthly = active_since(pool, now - 30 * DAY_MS).await?;
    let active_range = scalar(
        pool,
        "SELECT COUNT(DISTINCT user_id) FROM usage_events WHERE status = 'ok' AND created_at >= ? AND created_at < ?",
        &window,
    )
    .await?;
    let live_sessions = scalar(
        pool,
        "SELECT COUNT(*) FROM sessions WHERE expires_at > ? AND last_seen_at > ?",
        &[now, now - DAY_MS],
    )
    .await?;
    let requests = scalar(
        pool,
        "SELECT COUNT(*) FROM usage_events WHERE created_at >= ? AND created_at < ?",
        &window,
    )
    .await?;
    let replies = scalar(
        pool,
        "SELECT COUNT(*) FROM usage_events WHERE status = 'ok' AND created_at >= ? AND created_at < ?",
        &window,
    )
    .await?;
    let conversations = scalar(
        pool,
        "SELECT COUNT(DISTINCT conversation_ref) FROM usage_events WHERE conversation_ref IS NOT NULL AND created_at >= ? AND created_at < ?",
        &window,
    )
    .await?;
    let tokens = scalar(
        pool,
        "SELECT SUM(input_tokens + output_tokens) FROM usage_events WHERE created_at >= ? AND created_at < ?",
        &window,
    )
    .await?;
    let cost_micros = scalar(
        pool,
        "SELECT SUM(cost_micros) FROM usage_events WHERE created_at >= ? AND created_at < ?",
        &window,
    )
    .await?;

    let revenue = scalar(
        pool,
        "SELECT SUM(amount_cents) FROM billing_events WHERE kind = 'payment' AND status = 'succeeded' AND created_at >= ? AND created_at < ?",
        &window,
    )
    .await?;
    let refunds = scalar(
        pool,
        "SELECT SUM(amount_cents) FROM billing_events WHERE kind = 'refund' AND created_at >= ? AND created_at < ?",
        &window,
    )
    .await?;
    let purchases = scalar(
        pool,
        "SELECT COUNT(*) FROM billing_events WHERE kind = 'payment' AND status = 'succeeded' AND created_at >= ? AND created_at < ?",
        &window,
    )
    .await?;
    let failed_payments = scalar(
        pool,
        "SELECT COUNT(*) FROM billing_events WHERE kind = 'payment_failed' AND created_at >= ? AND created_at < ?",
        &window,
    )
    .await?;
    let cancellations_30d = scalar(
        pool,
        "SELECT COUNT(DISTINCT user_id) FROM billing_events WHERE kind = 'subscription_cancelled' AND created_at >= ?",
        &[now - 30 * DAY_MS],
    )
    .await?;

    let plan_counts = active_plan_counts(&state).await?;
    let paying: i64 = plan_counts
        .iter()
        .filter(|(_, status, _)| status != "trialing")
        .map(|(_, _, count)| count)
        .sum();
    let subscribers: i64 = plan_counts.iter().map(|(_, _, count)| count).sum();
    let mrr = recurring_revenue(&state).await?;
    let names = state.catalog.plan_names().await;
    let mut by_plan: HashMap<String, i64> = HashMap::new();
    let mut by_status: HashMap<String, i64> = HashMap::new();
    for (plan, status, count) in &plan_counts {
        *by_plan
            .entry(names.get(plan).cloned().unwrap_or_else(|| plan.clone()))
            .or_default() += count;
        *by_status.entry(status.clone()).or_default() += count;
    }

    let signups = series(
        pool,
        &range,
        "SELECT (created_at - ?) / ? AS bucket, CAST(COUNT(*) AS REAL) FROM users WHERE created_at >= ? AND created_at < ? GROUP BY bucket",
        &[],
    )
    .await?;
    let request_series = series(
        pool,
        &range,
        "SELECT (created_at - ?) / ? AS bucket, CAST(COUNT(*) AS REAL) FROM usage_events WHERE created_at >= ? AND created_at < ? GROUP BY bucket",
        &[],
    )
    .await?;
    let active_series = series(
        pool,
        &range,
        "SELECT (created_at - ?) / ? AS bucket, CAST(COUNT(DISTINCT user_id) AS REAL) FROM usage_events \
         WHERE status = 'ok' AND created_at >= ? AND created_at < ? GROUP BY bucket",
        &[],
    )
    .await?;
    let revenue_series = series(
        pool,
        &range,
        "SELECT (created_at - ?) / ? AS bucket, CAST(COALESCE(SUM(amount_cents), 0) AS REAL) / 100.0 FROM billing_events \
         WHERE kind = 'payment' AND status = 'succeeded' AND created_at >= ? AND created_at < ? GROUP BY bucket",
        &[],
    )
    .await?;
    let cost_series = series(
        pool,
        &range,
        "SELECT (created_at - ?) / ? AS bucket, CAST(COALESCE(SUM(cost_micros), 0) AS REAL) / 1000000.0 FROM usage_events \
         WHERE created_at >= ? AND created_at < ? GROUP BY bucket",
        &[],
    )
    .await?;

    Ok(Json(json!({
        "range": { "from": range.from, "to": range.to, "bucketMs": range.bucket_ms },
        "instrumentedSince": instrumented_since(pool).await?,
        "users": {
            "total": total_users,
            "new": new_users,
            "disabled": disabled_users,
            "activeInRange": active_range,
            "daily": daily,
            "weekly": weekly,
            "monthly": monthly,
            "liveSessions": live_sessions,
        },
        "usage": {
            "requests": requests,
            "replies": replies,
            "conversations": conversations,
            "tokens": tokens,
            "costMicros": cost_micros,
        },
        "billing": {
            "subscribers": subscribers,
            "paying": paying,
            "byPlan": by_plan,
            "byStatus": by_status,
            "mrrCents": mrr,
            "arrCents": mrr * 12,
            "revenueCents": revenue,
            "refundCents": refunds,
            "purchases": purchases,
            "failedPayments": failed_payments,
            "conversionRate": if total_users > 0 { paying as f64 / total_users as f64 } else { 0.0 },
            "churn30d": if paying + cancellations_30d > 0 {
                cancellations_30d as f64 / (paying + cancellations_30d) as f64
            } else {
                0.0
            },
        },
        "series": {
            "signups": signups,
            "requests": request_series,
            "activeUsers": active_series,
            "revenue": revenue_series,
            "cost": cost_series,
        },
    })))
}
