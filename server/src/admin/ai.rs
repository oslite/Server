use std::time::{Duration, Instant};

use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::audit::Entry;
use super::dashboard::{scalar, series};
use super::rbac::Permission;
use super::session::Admin;
use super::{instrumented_since, range_from, require_reason, RangeQuery};
use crate::catalog::ModelRecord;
use crate::db::now_millis;
use crate::error::{ApiError, ApiResult};
use crate::plans::HOUR_MS;
use crate::state::SharedState;

const PROVIDER_VERSION: &str = "2023-06-01";

pub fn percentile(sorted: &[i64], fraction: f64) -> Option<i64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = ((sorted.len() as f64 - 1.0) * fraction).round() as usize;
    sorted.get(rank.min(sorted.len() - 1)).copied()
}

pub async fn analytics(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Query(query): Query<RangeQuery>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewAi).await?;
    let pool = &state.db;
    let range = range_from(pool, &query).await?;
    let window = [range.from, range.to];
    let by_status: Vec<(String, i64)> = sqlx::query_as(
        "SELECT status, COUNT(*) FROM usage_events WHERE created_at >= ? AND created_at < ? GROUP BY status",
    )
    .bind(range.from)
    .bind(range.to)
    .fetch_all(pool)
    .await?;
    let reasons: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT status, COALESCE(error_kind, 'unknown'), COUNT(*) FROM usage_events \
         WHERE status IN ('rejected', 'error') AND created_at >= ? AND created_at < ? GROUP BY status, error_kind ORDER BY 3 DESC",
    )
    .bind(range.from)
    .bind(range.to)
    .fetch_all(pool)
    .await?;
    let by_model: Vec<(String, i64, i64, i64, i64, i64, Option<f64>)> = sqlx::query_as(
        "SELECT model, COUNT(*), SUM(CASE WHEN status = 'error' THEN 1 ELSE 0 END), COALESCE(SUM(input_tokens), 0), \
         COALESCE(SUM(output_tokens), 0), COALESCE(SUM(cost_micros), 0), AVG(duration_ms) FROM usage_events \
         WHERE model IS NOT NULL AND created_at >= ? AND created_at < ? GROUP BY model ORDER BY 2 DESC",
    )
    .bind(range.from)
    .bind(range.to)
    .fetch_all(pool)
    .await?;
    let mut durations: Vec<i64> = sqlx::query_scalar(
        "SELECT duration_ms FROM usage_events WHERE status = 'ok' AND duration_ms IS NOT NULL AND created_at >= ? AND created_at < ? \
         ORDER BY created_at DESC LIMIT 50000",
    )
    .bind(range.from)
    .bind(range.to)
    .fetch_all(pool)
    .await?;
    let mut first_tokens: Vec<i64> = sqlx::query_scalar(
        "SELECT first_token_ms FROM usage_events WHERE status = 'ok' AND first_token_ms IS NOT NULL AND created_at >= ? AND created_at < ? \
         ORDER BY created_at DESC LIMIT 50000",
    )
    .bind(range.from)
    .bind(range.to)
    .fetch_all(pool)
    .await?;
    durations.sort_unstable();
    first_tokens.sort_unstable();
    let input_tokens = scalar(
        pool,
        "SELECT SUM(input_tokens) FROM usage_events WHERE created_at >= ? AND created_at < ?",
        &window,
    )
    .await?;
    let output_tokens = scalar(
        pool,
        "SELECT SUM(output_tokens) FROM usage_events WHERE created_at >= ? AND created_at < ?",
        &window,
    )
    .await?;
    let cost = scalar(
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
    let top_users: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT e.user_id, COALESCE(u.email, ''), COUNT(*), COALESCE(SUM(e.cost_micros), 0) FROM usage_events e \
         LEFT JOIN users u ON u.id = e.user_id WHERE e.created_at >= ? AND e.created_at < ? \
         GROUP BY e.user_id ORDER BY 4 DESC LIMIT 10",
    )
    .bind(range.from)
    .bind(range.to)
    .fetch_all(pool)
    .await?;
    let requests_series = series(
        pool,
        &range,
        "SELECT (created_at - ?) / ? AS bucket, CAST(COUNT(*) AS REAL) FROM usage_events WHERE created_at >= ? AND created_at < ? GROUP BY bucket",
        &[],
    )
    .await?;
    let errors_series = series(
        pool,
        &range,
        "SELECT (created_at - ?) / ? AS bucket, CAST(COUNT(*) AS REAL) FROM usage_events \
         WHERE status = 'error' AND created_at >= ? AND created_at < ? GROUP BY bucket",
        &[],
    )
    .await?;
    let latency_series = series(
        pool,
        &range,
        "SELECT (created_at - ?) / ? AS bucket, CAST(COALESCE(AVG(first_token_ms), 0) AS REAL) FROM usage_events \
         WHERE status = 'ok' AND first_token_ms IS NOT NULL AND created_at >= ? AND created_at < ? GROUP BY bucket",
        &[],
    )
    .await?;
    let tokens_series = series(
        pool,
        &range,
        "SELECT (created_at - ?) / ? AS bucket, CAST(COALESCE(SUM(input_tokens + output_tokens), 0) AS REAL) FROM usage_events \
         WHERE created_at >= ? AND created_at < ? GROUP BY bucket",
        &[],
    )
    .await?;
    let total: i64 = by_status.iter().map(|(_, count)| count).sum();
    let count_of = |status: &str| {
        by_status
            .iter()
            .find(|(name, _)| name == status)
            .map(|(_, count)| *count)
            .unwrap_or(0)
    };
    Ok(Json(json!({
        "range": { "from": range.from, "to": range.to, "bucketMs": range.bucket_ms },
        "instrumentedSince": instrumented_since(pool).await?,
        "totals": {
            "requests": total,
            "ok": count_of("ok"),
            "errors": count_of("error"),
            "rejected": count_of("rejected"),
            "cancelled": count_of("cancelled"),
            "errorRate": if total > 0 { count_of("error") as f64 / total as f64 } else { 0.0 },
            "inputTokens": input_tokens,
            "outputTokens": output_tokens,
            "costMicros": cost,
            "revenueCents": revenue,
            "grossMarginCents": revenue - cost / 10_000,
        },
        "latency": {
            "samples": durations.len(),
            "durationP50": percentile(&durations, 0.5),
            "durationP95": percentile(&durations, 0.95),
            "firstTokenP50": percentile(&first_tokens, 0.5),
            "firstTokenP95": percentile(&first_tokens, 0.95),
        },
        "reasons": reasons.iter().map(|(status, kind, count)| json!({ "status": status, "kind": kind, "count": count })).collect::<Vec<_>>(),
        "byModel": by_model.iter().map(|(model, requests, errors, input, output, cost, avg)| json!({
            "model": model, "requests": requests, "errors": errors, "inputTokens": input, "outputTokens": output,
            "costMicros": cost, "avgDurationMs": avg.map(|value| value.round() as i64),
        })).collect::<Vec<_>>(),
        "topUsers": top_users.iter().map(|(id, email, requests, cost)| json!({
            "userId": id, "email": email, "requests": requests, "costMicros": cost,
        })).collect::<Vec<_>>(),
        "series": {
            "requests": requests_series,
            "errors": errors_series,
            "firstTokenMs": latency_series,
            "tokens": tokens_series,
        },
    })))
}

pub async fn conversations(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Query(query): Query<RangeQuery>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewAi).await?;
    let pool = &state.db;
    let range = range_from(pool, &query).await?;
    let lengths: Vec<i64> = sqlx::query_scalar(
        "SELECT COUNT(*) FROM usage_events WHERE status = 'ok' AND conversation_ref IS NOT NULL AND created_at >= ? AND created_at < ? \
         GROUP BY conversation_ref",
    )
    .bind(range.from)
    .bind(range.to)
    .fetch_all(pool)
    .await?;
    let untracked = scalar(
        pool,
        "SELECT COUNT(*) FROM usage_events WHERE status = 'ok' AND conversation_ref IS NULL AND created_at >= ? AND created_at < ?",
        &[range.from, range.to],
    )
    .await?;
    let buckets = [
        (1, 1, "1 reply"),
        (2, 5, "2–5 replies"),
        (6, 20, "6–20 replies"),
        (21, i64::MAX, "21+ replies"),
    ];
    let distribution: Vec<Value> = buckets
        .iter()
        .map(|(low, high, label)| {
            json!({ "label": label, "count": lengths.iter().filter(|length| **length >= *low && **length <= *high).count() })
        })
        .collect();
    let replies: i64 = lengths.iter().sum();
    let new_series = series(
        pool,
        &range,
        "SELECT (first_at - ?) / ? AS bucket, CAST(COUNT(*) AS REAL) FROM \
         (SELECT MIN(created_at) AS first_at FROM usage_events WHERE conversation_ref IS NOT NULL GROUP BY conversation_ref) \
         WHERE first_at >= ? AND first_at < ? GROUP BY bucket",
        &[],
    )
    .await?;
    Ok(Json(json!({
        "range": { "from": range.from, "to": range.to, "bucketMs": range.bucket_ms },
        "instrumentedSince": instrumented_since(pool).await?,
        "conversations": lengths.len(),
        "replies": replies,
        "averageReplies": if lengths.is_empty() { 0.0 } else { replies as f64 / lengths.len() as f64 },
        "untrackedReplies": untracked,
        "distribution": distribution,
        "series": { "started": new_series },
        "contentStored": false,
    })))
}

pub async fn list_models(
    State(state): State<SharedState>,
    Admin(admin): Admin,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewAi).await?;
    let since = now_millis() - 30 * 24 * HOUR_MS;
    let stats: Vec<(String, i64, i64, i64)> = sqlx::query_as(
        "SELECT model, COUNT(*), SUM(CASE WHEN status = 'error' THEN 1 ELSE 0 END), COALESCE(SUM(cost_micros), 0) \
         FROM usage_events WHERE model IS NOT NULL AND created_at >= ? GROUP BY model",
    )
    .bind(since)
    .fetch_all(&state.db)
    .await?;
    let models: Vec<Value> = state
        .catalog
        .models()
        .await
        .into_iter()
        .map(|model| {
            let usage = stats.iter().find(|(id, _, _, _)| *id == model.id);
            let mut value = json!(model);
            value["requests30d"] = json!(usage.map(|row| row.1).unwrap_or(0));
            value["errors30d"] = json!(usage.map(|row| row.2).unwrap_or(0));
            value["costMicros30d"] = json!(usage.map(|row| row.3).unwrap_or(0));
            value
        })
        .collect();
    Ok(Json(json!({ "models": models })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInput {
    id: Option<String>,
    display_name: Option<String>,
    enabled: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    fallback_model: Option<Option<String>>,
    max_output_tokens: Option<i64>,
    input_micros_per_mtok: Option<i64>,
    output_micros_per_mtok: Option<i64>,
    reason: Option<String>,
}

fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

pub fn valid_model_id(id: &str) -> bool {
    (3..=80).contains(&id.len())
        && id.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'-' | b'.' | b'_' | b'@' | b':')
        })
}

pub fn apply_model_input(
    mut model: ModelRecord,
    input: &ModelInput,
    known: &[ModelRecord],
) -> ApiResult<ModelRecord> {
    if let Some(name) = &input.display_name {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 40 {
            return Err(ApiError::Validation(
                "Display names must be 1 to 40 characters.".into(),
            ));
        }
        model.display_name = name.to_string();
    }
    if let Some(enabled) = input.enabled {
        if !enabled && model.is_default {
            return Err(ApiError::Conflict(
                "Choose another default model before disabling this one.".into(),
            ));
        }
        model.enabled = enabled;
    }
    if let Some(fallback) = &input.fallback_model {
        let fallback = fallback
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if let Some(id) = fallback {
            if id == model.id {
                return Err(ApiError::Validation(
                    "A model can't fall back to itself.".into(),
                ));
            }
            if !known.iter().any(|candidate| candidate.id == id) {
                return Err(ApiError::Validation(
                    "Add the fallback model before selecting it.".into(),
                ));
            }
        }
        model.fallback_model = fallback.map(str::to_string);
    }
    if let Some(tokens) = input.max_output_tokens {
        if !(256..=128_000).contains(&tokens) {
            return Err(ApiError::Validation(
                "Maximum reply length must be between 256 and 128,000 tokens.".into(),
            ));
        }
        model.max_output_tokens = tokens;
    }
    for (value, target) in [
        (
            input.input_micros_per_mtok,
            &mut model.input_micros_per_mtok,
        ),
        (
            input.output_micros_per_mtok,
            &mut model.output_micros_per_mtok,
        ),
    ] {
        if let Some(price) = value {
            if !(0..=1_000_000_000).contains(&price) {
                return Err(ApiError::Validation(
                    "Token prices must be between $0 and $1,000 per million tokens.".into(),
                ));
            }
            *target = price;
        }
    }
    Ok(model)
}

async fn store_model(state: &SharedState, model: &ModelRecord) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO ai_models (id, display_name, enabled, is_default, fallback_model, max_output_tokens, input_micros_per_mtok, \
         output_micros_per_mtok, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT (id) DO UPDATE SET \
         display_name = excluded.display_name, enabled = excluded.enabled, fallback_model = excluded.fallback_model, \
         max_output_tokens = excluded.max_output_tokens, input_micros_per_mtok = excluded.input_micros_per_mtok, \
         output_micros_per_mtok = excluded.output_micros_per_mtok, updated_at = excluded.updated_at",
    )
    .bind(&model.id)
    .bind(&model.display_name)
    .bind(model.enabled)
    .bind(model.is_default)
    .bind(&model.fallback_model)
    .bind(model.max_output_tokens)
    .bind(model.input_micros_per_mtok)
    .bind(model.output_micros_per_mtok)
    .bind(now_millis())
    .execute(&state.db)
    .await?;
    state.catalog.reload(&state.db).await
}

pub async fn create_model(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Json(input): Json<ModelInput>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ManageModels).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let id = input.id.clone().unwrap_or_default().trim().to_string();
    if !valid_model_id(&id) {
        return Err(ApiError::Validation(
            "Use the provider's model ID, for example claude-sonnet-4-5.".into(),
        ));
    }
    let known = state.catalog.models().await;
    if known.iter().any(|model| model.id == id) {
        return Err(ApiError::Conflict(
            "That model has already been added.".into(),
        ));
    }
    if input.display_name.is_none()
        || input.input_micros_per_mtok.is_none()
        || input.output_micros_per_mtok.is_none()
    {
        return Err(ApiError::Validation(
            "New models need a display name and input and output prices.".into(),
        ));
    }
    let blank = ModelRecord {
        id,
        display_name: String::new(),
        enabled: false,
        is_default: false,
        fallback_model: None,
        max_output_tokens: 16_000,
        input_micros_per_mtok: 0,
        output_micros_per_mtok: 0,
        updated_at: now_millis(),
    };
    let model = apply_model_input(blank, &input, &known)?;
    store_model(&state, &model).await?;
    admin
        .audit(
            &state,
            Entry {
                action: "model.create",
                target_type: Some("model"),
                target_id: Some(&model.id),
                success: true,
                reason: Some(&reason),
                after: Some(json!(model)),
                ..Entry::default()
            },
        )
        .await?;
    Ok(Json(json!({ "model": model })))
}

pub async fn update_model(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
    Json(input): Json<ModelInput>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ManageModels).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let known = state.catalog.models().await;
    let before = known
        .iter()
        .find(|model| model.id == id)
        .cloned()
        .ok_or_else(|| ApiError::NotFound("That model doesn't exist.".into()))?;
    let model = apply_model_input(before.clone(), &input, &known)?;
    store_model(&state, &model).await?;
    admin
        .audit(
            &state,
            Entry {
                action: "model.update",
                target_type: Some("model"),
                target_id: Some(&model.id),
                success: true,
                reason: Some(&reason),
                before: Some(json!(before)),
                after: Some(json!(model)),
            },
        )
        .await?;
    Ok(Json(json!({ "model": model })))
}

#[derive(Deserialize)]
pub struct ReasonInput {
    reason: Option<String>,
}

pub async fn make_default(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
    Json(input): Json<ReasonInput>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ManageModels).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let model = state
        .catalog
        .model(&id)
        .await
        .ok_or_else(|| ApiError::NotFound("That model doesn't exist.".into()))?;
    if !model.enabled {
        return Err(ApiError::Conflict(
            "Enable the model before making it the default.".into(),
        ));
    }
    let previous = state.catalog.default_model().await.map(|model| model.id);
    let mut transaction = state.db.begin().await?;
    sqlx::query("UPDATE ai_models SET is_default = 0, updated_at = ? WHERE is_default = 1")
        .bind(now_millis())
        .execute(&mut *transaction)
        .await?;
    sqlx::query("UPDATE ai_models SET is_default = 1, updated_at = ? WHERE id = ?")
        .bind(now_millis())
        .bind(&model.id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    state.catalog.reload(&state.db).await?;
    admin
        .audit(
            &state,
            Entry {
                action: "model.set_default",
                target_type: Some("model"),
                target_id: Some(&model.id),
                success: true,
                reason: Some(&reason),
                before: Some(json!({ "default": previous })),
                after: Some(json!({ "default": model.id })),
            },
        )
        .await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn health_check(
    State(state): State<SharedState>,
    Admin(admin): Admin,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewAi).await?;
    let database_started = Instant::now();
    let database_ok = sqlx::query_scalar::<_, i64>("SELECT 1")
        .fetch_one(&state.db)
        .await
        .is_ok();
    let database_ms = database_started.elapsed().as_millis() as i64;

    let provider_started = Instant::now();
    let response = state
        .http
        .get(format!(
            "{}/models?limit=100",
            state.config.anthropic_base_url
        ))
        .header("x-api-key", &state.config.anthropic_key)
        .header("anthropic-version", PROVIDER_VERSION)
        .timeout(Duration::from_secs(15))
        .send()
        .await;
    let provider_ms = provider_started.elapsed().as_millis() as i64;
    let (provider_status, available) = match response {
        Ok(response) if response.status().is_success() => {
            let body: Value = response.json().await.unwrap_or_default();
            let ids: Vec<String> = body
                .get("data")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| {
                            item.get("id").and_then(Value::as_str).map(str::to_string)
                        })
                        .collect()
                })
                .unwrap_or_default();
            ("ok".to_string(), ids)
        }
        Ok(response) => (format!("http_{}", response.status().as_u16()), Vec::new()),
        Err(error) if error.is_timeout() => ("timeout".to_string(), Vec::new()),
        Err(_) => ("unreachable".to_string(), Vec::new()),
    };
    let configured = state.catalog.models().await;
    let missing: Vec<&str> = if available.is_empty() {
        Vec::new()
    } else {
        configured
            .iter()
            .filter(|model| model.enabled && !available.contains(&model.id))
            .map(|model| model.id.as_str())
            .collect()
    };
    let since = now_millis() - HOUR_MS;
    let recent: (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(CASE WHEN status = 'error' THEN 1 ELSE 0 END), 0) FROM usage_events WHERE created_at >= ?",
    )
    .bind(since)
    .fetch_one(&state.db)
    .await?;
    Ok(Json(json!({
        "checkedAt": now_millis(),
        "database": { "ok": database_ok, "latencyMs": database_ms },
        "provider": { "status": provider_status, "latencyMs": provider_ms, "availableModels": available, "missingModels": missing },
        "lastHour": { "requests": recent.0, "errors": recent.1 },
        "defaultModel": state.catalog.default_model().await.map(|model| model.id),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str) -> ModelRecord {
        ModelRecord {
            id: id.into(),
            display_name: id.into(),
            enabled: true,
            is_default: false,
            fallback_model: None,
            max_output_tokens: 16_000,
            input_micros_per_mtok: 1,
            output_micros_per_mtok: 1,
            updated_at: 0,
        }
    }

    #[test]
    fn percentiles_pick_ranks() {
        let values: Vec<i64> = (1..=100).collect();
        assert_eq!(percentile(&values, 0.5), Some(51));
        assert_eq!(percentile(&values, 0.95), Some(95));
        assert_eq!(percentile(&[], 0.5), None);
        assert_eq!(percentile(&[7], 0.95), Some(7));
    }

    #[test]
    fn model_rules_hold() {
        assert!(valid_model_id("claude-sonnet-4-5"));
        assert!(!valid_model_id("Claude Sonnet"));
        let known = vec![model("a-1"), model("b-2")];
        let mut default = model("a-1");
        default.is_default = true;
        let disable: ModelInput = serde_json::from_str(r#"{"enabled":false}"#).unwrap();
        assert!(apply_model_input(default, &disable, &known).is_err());
        let selfish: ModelInput = serde_json::from_str(r#"{"fallbackModel":"a-1"}"#).unwrap();
        assert!(apply_model_input(model("a-1"), &selfish, &known).is_err());
        let unknown: ModelInput = serde_json::from_str(r#"{"fallbackModel":"zzz"}"#).unwrap();
        assert!(apply_model_input(model("a-1"), &unknown, &known).is_err());
        let good: ModelInput = serde_json::from_str(r#"{"fallbackModel":"b-2"}"#).unwrap();
        assert_eq!(
            apply_model_input(model("a-1"), &good, &known)
                .unwrap()
                .fallback_model
                .as_deref(),
            Some("b-2")
        );
        let clear: ModelInput = serde_json::from_str(r#"{"fallbackModel":null}"#).unwrap();
        let mut with_fallback = model("a-1");
        with_fallback.fallback_model = Some("b-2".into());
        assert_eq!(
            apply_model_input(with_fallback, &clear, &known)
                .unwrap()
                .fallback_model,
            None
        );
    }
}
