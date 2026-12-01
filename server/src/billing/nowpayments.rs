use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use serde_json::Value;

use crate::config::NowPaymentsConfig;
use crate::db::{self, now_millis};
use crate::error::{ApiError, ApiResult};
use crate::events::{self, billing_kind, BillingEvent};
use crate::plans::CRYPTO_PERIOD_MS;
use crate::security::{constant_time_eq, hmac_sha512_hex};
use crate::state::{ServerState, SharedState};

pub(super) const API_BASE: &str = "https://api.nowpayments.io/v1";

pub(super) fn config(state: &ServerState) -> ApiResult<&NowPaymentsConfig> {
    state
        .config
        .nowpayments
        .as_ref()
        .ok_or_else(|| ApiError::Unavailable("Crypto payments aren't available right now.".into()))
}

pub fn signature_for(secret: &str, payload: &Value) -> String {
    hmac_sha512_hex(secret.as_bytes(), payload.to_string().as_bytes())
}

pub async fn webhook(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    let Ok(nowpayments) = config(&state) else {
        return StatusCode::NOT_FOUND;
    };
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return StatusCode::BAD_REQUEST;
    };
    let provided = headers
        .get("x-nowpayments-sig")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !constant_time_eq(&provided, &signature_for(&nowpayments.ipn_secret, &payload)) {
        tracing::warn!("rejected a crypto payment notification with an invalid signature");
        return StatusCode::BAD_REQUEST;
    }
    let Some(order_id) = payload.get("order_id").and_then(Value::as_str) else {
        return StatusCode::OK;
    };
    let outcome = match payload.get("payment_status").and_then(Value::as_str) {
        Some("confirmed" | "sending" | "finished") => fulfil(&state, order_id, &payload).await,
        Some("refunded") => revoke(&state, order_id).await,
        _ => return StatusCode::OK,
    };
    match outcome {
        Ok(()) => StatusCode::OK,
        Err(error) => {
            tracing::error!("crypto order {order_id} could not be fulfilled: {error}");
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}

pub async fn revoke(state: &ServerState, order_id: &str) -> ApiResult<()> {
    let Some(order) = db::crypto_order(&state.db, order_id).await? else {
        return Ok(());
    };
    if order.status != "paid" {
        return Ok(());
    }
    events::record_billing(
        &state.db,
        BillingEvent {
            user_id: Some(&order.user_id),
            provider: "nowpayments",
            kind: billing_kind::REFUND,
            plan: Some(&order.plan),
            reference: Some(order_id),
            amount_cents: Some(order.amount_cents),
            currency: Some("usd"),
            status: "succeeded",
            detail: None,
        },
    )
    .await;
    if let Some(user) = db::user_by_id(&state.db, &order.user_id).await? {
        if user.plan_source.as_deref() == Some("crypto") {
            db::end_plan(&state.db, &user.id).await?;
            tracing::info!("crypto: plan ended for {} after a refund", user.id);
        }
    }
    db::mark_crypto_order_refunded(&state.db, order_id).await
}

pub(super) async fn fulfil(state: &ServerState, order_id: &str, payload: &Value) -> ApiResult<()> {
    let Some(order) = db::crypto_order(&state.db, order_id).await? else {
        tracing::warn!("crypto payment for unknown order {order_id}");
        return Ok(());
    };
    if order.status != "pending" {
        return Ok(());
    }
    let paid_cents = payload
        .get("price_amount")
        .and_then(|value| {
            value
                .as_f64()
                .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
        })
        .map(|amount| (amount * 100.0).round() as i64)
        .unwrap_or(0);
    let currency = payload
        .get("price_currency")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if paid_cents < order.amount_cents || !currency.eq_ignore_ascii_case("usd") {
        tracing::warn!("crypto order {order_id} amount mismatch: {paid_cents} {currency}");
        return Ok(());
    }
    let Some(plan) = state.catalog.plan(&order.plan).await else {
        tracing::warn!("crypto order {order_id} is for unknown plan {}", order.plan);
        return Ok(());
    };
    let Some(user) = db::user_by_id(&state.db, &order.user_id).await? else {
        return Ok(());
    };
    if !db::mark_crypto_order_paid(&state.db, order_id).await? {
        return Ok(());
    }
    let now = now_millis();
    let start = match (user.active_plan(), user.plan_expires_at) {
        (Some(current), Some(expires)) if current == plan.id => expires.max(now),
        _ => now,
    };
    db::set_plan(
        &state.db,
        &user.id,
        &plan.id,
        start + CRYPTO_PERIOD_MS,
        "crypto",
    )
    .await?;
    events::record_billing(
        &state.db,
        BillingEvent {
            user_id: Some(&user.id),
            provider: "nowpayments",
            kind: billing_kind::PAYMENT,
            plan: Some(&plan.id),
            reference: Some(order_id),
            amount_cents: Some(order.amount_cents),
            currency: Some("usd"),
            status: "succeeded",
            detail: payload.get("pay_currency").and_then(Value::as_str),
        },
    )
    .await;
    tracing::info!("crypto: {} is on {} for 30 days", user.id, plan.id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_with_sorted_keys() {
        let payload: Value = serde_json::from_str(
            r#"{"payment_status":"finished","order_id":"o1","price_amount":19.99}"#,
        )
        .unwrap();
        assert_eq!(
            payload.to_string(),
            r#"{"order_id":"o1","payment_status":"finished","price_amount":19.99}"#
        );
        let signature = signature_for("secret", &payload);
        assert_eq!(signature.len(), 128);
        assert_eq!(
            signature,
            hmac_sha512_hex(b"secret", payload.to_string().as_bytes())
        );
    }
}
