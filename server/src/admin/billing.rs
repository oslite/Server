use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{QueryBuilder, Sqlite};

use super::audit::Entry;
use super::dashboard::{active_plan_counts, recurring_revenue, scalar, series};
use super::rbac::Permission;
use super::session::Admin;
use super::users::{BillingRow, BILLING_COLUMNS};
use super::{
    instrumented_since, like_pattern, range_from, require_reason, PageQuery, Paging, RangeQuery,
};
use crate::db::now_millis;
use crate::error::{ApiError, ApiResult};
use crate::plans::{valid_plan_id, PlanRecord};
use crate::state::SharedState;

pub async fn summary(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Query(query): Query<RangeQuery>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewBilling).await?;
    let pool = &state.db;
    let range = range_from(pool, &query).await?;
    let window = [range.from, range.to];
    let by_provider: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT provider, kind, COUNT(*), COALESCE(SUM(amount_cents), 0) FROM billing_events \
         WHERE created_at >= ? AND created_at < ? GROUP BY provider, kind",
    )
    .bind(range.from)
    .bind(range.to)
    .fetch_all(pool)
    .await?;
    let revenue = scalar(
        pool,
        "SELECT SUM(amount_cents) FROM billing_events WHERE kind = 'payment' AND status = 'succeeded' AND created_at >= ? AND created_at < ?",
        &window,
    )
    .await?;
    let refunds = scalar(pool, "SELECT SUM(amount_cents) FROM billing_events WHERE kind = 'refund' AND created_at >= ? AND created_at < ?", &window).await?;
    let revenue_series = series(
        pool,
        &range,
        "SELECT (created_at - ?) / ? AS bucket, CAST(COALESCE(SUM(amount_cents), 0) AS REAL) / 100.0 FROM billing_events \
         WHERE kind = 'payment' AND status = 'succeeded' AND created_at >= ? AND created_at < ? GROUP BY bucket",
        &[],
    )
    .await?;
    let failures_series = series(
        pool,
        &range,
        "SELECT (created_at - ?) / ? AS bucket, CAST(COUNT(*) AS REAL) FROM billing_events \
         WHERE kind = 'payment_failed' AND created_at >= ? AND created_at < ? GROUP BY bucket",
        &[],
    )
    .await?;
    let counts = active_plan_counts(&state).await?;
    let mrr = recurring_revenue(&state).await?;
    Ok(Json(json!({
        "range": { "from": range.from, "to": range.to, "bucketMs": range.bucket_ms },
        "instrumentedSince": instrumented_since(pool).await?,
        "revenueCents": revenue,
        "refundCents": refunds,
        "netCents": revenue - refunds,
        "mrrCents": mrr,
        "arrCents": mrr * 12,
        "activePlans": counts.iter().map(|(plan, status, count)| json!({ "plan": plan, "status": status, "count": count })).collect::<Vec<_>>(),
        "byProvider": by_provider.iter().map(|(provider, kind, count, amount)| json!({
            "provider": provider, "kind": kind, "count": count, "amountCents": amount
        })).collect::<Vec<_>>(),
        "series": { "revenue": revenue_series, "failedPayments": failures_series },
    })))
}

#[derive(Debug, Default, Deserialize)]
pub struct EventFilters {
    kind: Option<String>,
    provider: Option<String>,
    q: Option<String>,
    page: Option<i64>,
    #[serde(rename = "pageSize")]
    page_size: Option<i64>,
}

fn push_event_filters(builder: &mut QueryBuilder<'_, Sqlite>, filters: &EventFilters) {
    builder.push(" WHERE 1 = 1");
    if let Some(kind) = filters
        .kind
        .as_deref()
        .filter(|kind| !kind.is_empty() && kind.len() < 40)
    {
        builder.push(" AND b.kind = ");
        builder.push_bind(kind.to_string());
    }
    if let Some(provider) = filters
        .provider
        .as_deref()
        .filter(|provider| !provider.is_empty() && provider.len() < 40)
    {
        builder.push(" AND b.provider = ");
        builder.push_bind(provider.to_string());
    }
    if let Some(q) = filters
        .q
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
    {
        let q: String = q.chars().take(200).collect();
        builder.push(" AND (b.reference = ");
        builder.push_bind(q.clone());
        builder.push(" OR b.user_id = ");
        builder.push_bind(q.clone());
        builder.push(" OR b.user_id IN (SELECT id FROM users WHERE email LIKE ");
        builder.push_bind(like_pattern(&q));
        builder.push(" ESCAPE '\\'))");
    }
}

pub async fn events(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Query(filters): Query<EventFilters>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewBilling).await?;
    let paging = Paging::new(filters.page, filters.page_size);
    let mut count = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM billing_events b");
    push_event_filters(&mut count, &filters);
    let total: i64 = count.build_query_scalar().fetch_one(&state.db).await?;
    let columns = BILLING_COLUMNS
        .split(", ")
        .map(|column| format!("b.{column}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut list = QueryBuilder::<Sqlite>::new(format!("SELECT {columns} FROM billing_events b"));
    push_event_filters(&mut list, &filters);
    list.push(" ORDER BY b.created_at DESC LIMIT ");
    list.push_bind(paging.page_size);
    list.push(" OFFSET ");
    list.push_bind(paging.offset());
    let rows: Vec<BillingRow> = list.build_query_as().fetch_all(&state.db).await?;
    let emails = emails_for(
        &state,
        rows.iter().filter_map(|row| row.user_id.clone()).collect(),
    )
    .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let email = row.user_id.as_ref().and_then(|id| emails.get(id)).cloned();
            let mut value = json!(row);
            value["email"] = json!(email);
            value
        })
        .collect();
    Ok(Json(paging.wrap(total, json!(items))))
}

async fn emails_for(
    state: &SharedState,
    ids: Vec<String>,
) -> ApiResult<std::collections::HashMap<String, String>> {
    if ids.is_empty() {
        return Ok(Default::default());
    }
    let mut builder = QueryBuilder::<Sqlite>::new("SELECT id, email FROM users WHERE id IN (");
    let mut separated = builder.separated(", ");
    for id in ids {
        separated.push_bind(id);
    }
    separated.push_unseparated(")");
    let rows: Vec<(String, String)> = builder.build_query_as().fetch_all(&state.db).await?;
    Ok(rows.into_iter().collect())
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionFilters {
    plan: Option<String>,
    source: Option<String>,
    status: Option<String>,
    page: Option<i64>,
    #[serde(rename = "pageSize")]
    page_size: Option<i64>,
}

pub async fn subscriptions(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Query(filters): Query<SubscriptionFilters>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewBilling).await?;
    let paging = Paging::new(filters.page, filters.page_size);
    let now = now_millis();
    let push = |builder: &mut QueryBuilder<'_, Sqlite>| {
        builder.push(" WHERE plan IS NOT NULL AND plan != 'free' AND plan_expires_at > ");
        builder.push_bind(now);
        if let Some(plan) = filters.plan.as_deref().filter(|plan| !plan.is_empty()) {
            builder.push(" AND plan = ");
            builder.push_bind(plan.to_string());
        }
        if let Some(source) = filters
            .source
            .as_deref()
            .filter(|source| !source.is_empty())
        {
            builder.push(" AND plan_source = ");
            builder.push_bind(source.to_string());
        }
        if let Some(status) = filters
            .status
            .as_deref()
            .filter(|status| !status.is_empty())
        {
            builder.push(" AND COALESCE(plan_status, 'active') = ");
            builder.push_bind(status.to_string());
        }
    };
    let mut count = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM users");
    push(&mut count);
    let total: i64 = count.build_query_scalar().fetch_one(&state.db).await?;
    let mut list = QueryBuilder::<Sqlite>::new(
        "SELECT id, email, plan, COALESCE(plan_status, 'active'), plan_source, plan_expires_at, stripe_subscription_id, \
         paypal_subscription_id FROM users",
    );
    push(&mut list);
    list.push(" ORDER BY plan_expires_at ASC LIMIT ");
    list.push_bind(paging.page_size);
    list.push(" OFFSET ");
    list.push_bind(paging.offset());
    let rows: Vec<(
        String,
        String,
        String,
        String,
        Option<String>,
        i64,
        Option<String>,
        Option<String>,
    )> = list.build_query_as().fetch_all(&state.db).await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(
            |(id, email, plan, status, source, expires, stripe, paypal)| {
                json!({
                    "userId": id, "email": email, "plan": plan, "status": status, "source": source,
                    "expiresAt": expires, "providerReference": stripe.or(paypal),
                })
            },
        )
        .collect();
    Ok(Json(paging.wrap(total, json!(items))))
}

pub async fn crypto_orders(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Query(page): Query<PageQuery>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewBilling).await?;
    let paging = Paging::from_query(&page);
    let total = scalar(&state.db, "SELECT COUNT(*) FROM crypto_orders", &[]).await?;
    let rows: Vec<(String, String, String, String, i64, String, Option<String>, i64, Option<i64>)> = sqlx::query_as(
        "SELECT o.id, o.user_id, COALESCE(u.email, ''), o.plan, o.amount_cents, o.status, o.payment_id, o.created_at, o.paid_at \
         FROM crypto_orders o LEFT JOIN users u ON u.id = o.user_id ORDER BY o.created_at DESC LIMIT ? OFFSET ?",
    )
    .bind(paging.page_size)
    .bind(paging.offset())
    .fetch_all(&state.db)
    .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(id, user_id, email, plan, amount, status, payment, created, paid)| {
            json!({
                "id": id, "userId": user_id, "email": email, "plan": plan, "amountCents": amount,
                "status": status, "paymentId": payment, "createdAt": created, "paidAt": paid,
            })
        })
        .collect();
    Ok(Json(paging.wrap(total, json!(items))))
}

pub async fn list_plans(
    State(state): State<SharedState>,
    Admin(admin): Admin,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewBilling).await?;
    let counts = active_plan_counts(&state).await?;
    let share = state.catalog.settings().await.usage_share;
    let plans: Vec<Value> = state
        .catalog
        .plans()
        .await
        .into_iter()
        .map(|plan| {
            let subscribers: i64 = counts
                .iter()
                .filter(|(id, _, _)| *id == plan.id)
                .map(|(_, _, count)| count)
                .sum();
            let usage_cents = plan.monthly_usage_micros(share) / 10_000;
            let mut value = json!(plan);
            value["subscribers"] = json!(subscribers);
            value["effectiveUsageCents"] = json!(usage_cents);
            value
        })
        .collect();
    Ok(Json(json!({ "plans": plans, "usageShare": share })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanInput {
    id: Option<String>,
    name: Option<String>,
    description: Option<String>,
    price_cents: Option<i64>,
    billing_interval: Option<String>,
    #[serde(default, deserialize_with = "present")]
    monthly_usage_cents: Option<Option<i64>>,
    trial_days: Option<i64>,
    enabled: Option<bool>,
    sort_order: Option<i64>,
    #[serde(default, deserialize_with = "present")]
    stripe_price_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    paypal_plan_id: Option<Option<String>>,
    reason: Option<String>,
}

fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

fn clean_reference(
    value: Option<String>,
    prefix: Option<&str>,
    label: &str,
) -> ApiResult<Option<String>> {
    let Some(value) = value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };
    let valid = value.len() <= 100
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        && prefix.map_or(true, |prefix| value.starts_with(prefix));
    if !valid {
        return Err(ApiError::Validation(format!(
            "That {label} doesn't look right."
        )));
    }
    Ok(Some(value))
}

pub fn apply_plan_input(mut plan: PlanRecord, input: PlanInput) -> ApiResult<PlanRecord> {
    if let Some(name) = input.name {
        let name = name.trim().to_string();
        if name.is_empty() || name.chars().count() > 40 {
            return Err(ApiError::Validation(
                "Plan names must be 1 to 40 characters.".into(),
            ));
        }
        plan.name = name;
    }
    if let Some(description) = input.description {
        plan.description = description.trim().chars().take(300).collect();
    }
    if let Some(price) = input.price_cents {
        if !(50..=1_000_000).contains(&price) {
            return Err(ApiError::Validation(
                "Prices must be between $0.50 and $10,000.".into(),
            ));
        }
        plan.price_cents = price;
    }
    if let Some(interval) = input.billing_interval {
        if interval != "month" && interval != "year" {
            return Err(ApiError::Validation(
                "Billing interval must be month or year.".into(),
            ));
        }
        plan.billing_interval = interval;
    }
    if let Some(usage) = input.monthly_usage_cents {
        if usage.is_some_and(|cents| !(1..=10_000_000).contains(&cents)) {
            return Err(ApiError::Validation(
                "Monthly usage must be between $0.01 and $100,000.".into(),
            ));
        }
        plan.monthly_usage_cents = usage;
    }
    if let Some(trial) = input.trial_days {
        if !(0..=90).contains(&trial) {
            return Err(ApiError::Validation("Trials can be 0 to 90 days.".into()));
        }
        plan.trial_days = trial;
    }
    if let Some(enabled) = input.enabled {
        plan.enabled = enabled;
    }
    if let Some(order) = input.sort_order {
        plan.sort_order = order.clamp(0, 10_000);
    }
    if let Some(price) = input.stripe_price_id {
        plan.stripe_price_id = clean_reference(price, Some("price_"), "Stripe price ID")?;
    }
    if let Some(paypal) = input.paypal_plan_id {
        plan.paypal_plan_id = clean_reference(paypal, Some("P-"), "PayPal plan ID")?;
    }
    Ok(plan)
}

async fn save_plan(state: &SharedState, plan: &PlanRecord, insert: bool) -> ApiResult<()> {
    let sql = if insert {
        "INSERT INTO plans (name, description, price_cents, billing_interval, monthly_usage_cents, trial_days, enabled, sort_order, \
         stripe_price_id, paypal_plan_id, updated_at, created_at, id) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
    } else {
        "UPDATE plans SET name = ?, description = ?, price_cents = ?, billing_interval = ?, monthly_usage_cents = ?, trial_days = ?, \
         enabled = ?, sort_order = ?, stripe_price_id = ?, paypal_plan_id = ?, updated_at = ? WHERE created_at = ? AND id = ?"
    };
    let result = sqlx::query(sql)
        .bind(&plan.name)
        .bind(&plan.description)
        .bind(plan.price_cents)
        .bind(&plan.billing_interval)
        .bind(plan.monthly_usage_cents)
        .bind(plan.trial_days)
        .bind(plan.enabled)
        .bind(plan.sort_order)
        .bind(&plan.stripe_price_id)
        .bind(&plan.paypal_plan_id)
        .bind(plan.updated_at)
        .bind(plan.created_at)
        .bind(&plan.id)
        .execute(&state.db)
        .await;
    match result {
        Ok(_) => Ok(()),
        Err(error) => {
            let error = ApiError::from(error);
            if error.is_unique_violation() {
                Err(ApiError::Conflict(
                    "A plan with that ID already exists.".into(),
                ))
            } else {
                Err(error)
            }
        }
    }
}

pub async fn create_plan(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Json(input): Json<PlanInput>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ManagePlans).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let id = input.id.clone().unwrap_or_default().trim().to_lowercase();
    if !valid_plan_id(&id) || id == "free" {
        return Err(ApiError::Validation(
            "Plan IDs use 2 to 32 lowercase letters, numbers and dashes.".into(),
        ));
    }
    if input.name.is_none() || input.price_cents.is_none() {
        return Err(ApiError::Validation(
            "New plans need a name and a price.".into(),
        ));
    }
    let now = now_millis();
    let blank = PlanRecord {
        id: id.clone(),
        name: String::new(),
        description: String::new(),
        price_cents: 0,
        billing_interval: "month".into(),
        monthly_usage_cents: None,
        trial_days: 0,
        enabled: false,
        sort_order: 100,
        stripe_price_id: None,
        paypal_plan_id: None,
        created_at: now,
        updated_at: now,
    };
    let plan = apply_plan_input(blank, input)?;
    save_plan(&state, &plan, true).await?;
    state.catalog.reload(&state.db).await?;
    admin
        .audit(
            &state,
            Entry {
                action: "plan.create",
                target_type: Some("plan"),
                target_id: Some(&plan.id),
                success: true,
                reason: Some(&reason),
                after: Some(json!(plan)),
                ..Entry::default()
            },
        )
        .await?;
    Ok(Json(json!({ "plan": plan })))
}

pub async fn update_plan(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
    Json(input): Json<PlanInput>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ManagePlans).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let before = state
        .catalog
        .plan(&id)
        .await
        .ok_or_else(|| ApiError::NotFound("That plan doesn't exist.".into()))?;
    let mut plan = apply_plan_input(before.clone(), input)?;
    plan.updated_at = now_millis();
    if !plan.enabled {
        let others = state
            .catalog
            .plans()
            .await
            .into_iter()
            .filter(|other| other.id != plan.id && other.enabled)
            .count();
        if others == 0 {
            return Err(ApiError::Conflict(
                "At least one plan must stay available for purchase.".into(),
            ));
        }
    }
    save_plan(&state, &plan, false).await?;
    state.catalog.reload(&state.db).await?;
    admin
        .audit(
            &state,
            Entry {
                action: "plan.update",
                target_type: Some("plan"),
                target_id: Some(&plan.id),
                success: true,
                reason: Some(&reason),
                before: Some(json!(before)),
                after: Some(json!(plan)),
            },
        )
        .await?;
    let warning = (before.price_cents != plan.price_cents
        && (plan.stripe_price_id == before.stripe_price_id && plan.stripe_price_id.is_some()
            || plan.paypal_plan_id == before.paypal_plan_id && plan.paypal_plan_id.is_some()))
    .then_some(
        "Card and PayPal subscribers are charged the price set in Stripe and PayPal. Create a new price there and paste its ID here to match.",
    );
    Ok(Json(json!({ "plan": plan, "warning": warning })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> PlanRecord {
        PlanRecord {
            id: "basic".into(),
            name: "Basic".into(),
            description: String::new(),
            price_cents: 1999,
            billing_interval: "month".into(),
            monthly_usage_cents: None,
            trial_days: 0,
            enabled: true,
            sort_order: 10,
            stripe_price_id: None,
            paypal_plan_id: None,
            created_at: 0,
            updated_at: 0,
        }
    }

    fn input() -> PlanInput {
        serde_json::from_str("{}").unwrap()
    }

    #[test]
    fn rejects_bad_values() {
        let mut bad_price = input();
        bad_price.price_cents = Some(10);
        assert!(apply_plan_input(base(), bad_price).is_err());
        let mut bad_trial = input();
        bad_trial.trial_days = Some(365);
        assert!(apply_plan_input(base(), bad_trial).is_err());
        let mut bad_stripe = input();
        bad_stripe.stripe_price_id = Some(Some("prod_123".into()));
        assert!(apply_plan_input(base(), bad_stripe).is_err());
    }

    #[test]
    fn clears_and_sets_provider_ids() {
        let parsed: PlanInput = serde_json::from_str(
            r#"{"stripePriceId":"price_abc","paypalPlanId":null,"monthlyUsageCents":null}"#,
        )
        .unwrap();
        let mut plan = base();
        plan.paypal_plan_id = Some("P-OLD".into());
        plan.monthly_usage_cents = Some(500);
        let updated = apply_plan_input(plan, parsed).unwrap();
        assert_eq!(updated.stripe_price_id.as_deref(), Some("price_abc"));
        assert_eq!(updated.paypal_plan_id, None);
        assert_eq!(updated.monthly_usage_cents, None);
    }
}
