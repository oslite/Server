use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use serde_json::{json, Value};

use crate::config::NowPaymentsConfig;
use crate::db::{self, now_millis, UserRow};
use crate::error::{ApiError, ApiResult};
use crate::plans::{Plan, CRYPTO_PERIOD_MS};
use crate::security::{constant_time_eq, hmac_sha512_hex, new_id};
use crate::state::{ServerState, SharedState};

pub(super) const API_BASE: &str = "https://api.nowpayments.io/v1";

pub(super) fn config(state: &ServerState) -> ApiResult<&NowPaymentsConfig> {
    state
        .config
        .nowpayments
        .as_ref()
        .ok_or_else(|| ApiError::Unavailable("Crypto payments aren't available right now.".into()))
}

pub async fn checkout(state: &ServerState, user: &UserRow, plan: Plan) -> ApiResult<String> {
    let nowpayments = config(state)?;
    let order_id = new_id();
    let base = &state.config.public_url;
    let amount = plan.price_cents() as f64 / 100.0;
    let body = json!({
        "price_amount": amount,
        "price_currency": "usd",
        "order_id": order_id,
        "order_description": format!("Solis {} — 30 days", plan.name()),
        "ipn_callback_url": format!("{base}/webhooks/nowpayments"),
        "success_url": format!("{base}/billing/success"),
        "cancel_url": format!("{base}/billing/cancelled"),
    });
    let response = state
        .http
        .post(format!("{API_BASE}/invoice"))
        .header("x-api-key", &nowpayments.api_key)
        .json(&body)
        .send()
        .await
        .map_err(|error| {
            tracing::warn!("nowpayments request failed: {error}");
            ApiError::Unavailable(
                "Crypto payments are unavailable right now. Try again shortly.".into(),
            )
        })?;
    let status = response.status();
    let invoice: Value = response.json().await.unwrap_or_default();
    let url = invoice
        .get("invoice_url")
        .and_then(Value::as_str)
        .filter(|_| status.is_success())
        .ok_or_else(|| {
            tracing::warn!("nowpayments invoice returned {status}: {invoice}");
            ApiError::Upstream(
                "The crypto payment page couldn't be opened. Try again shortly.".into(),
            )
        })?
        .to_string();
    db::insert_crypto_order(&state.db, &order_id, &user.id, plan, plan.price_cents()).await?;
    Ok(url)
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
    if !matches!(
        payload.get("payment_status").and_then(Value::as_str),
        Some("confirmed" | "sending" | "finished")
    ) {
        return StatusCode::OK;
    }
    let Some(order_id) = payload.get("order_id").and_then(Value::as_str) else {
        return StatusCode::OK;
    };
    match fulfil(&state, order_id, &payload).await {
        Ok(()) => StatusCode::OK,
        Err(error) => {
            tracing::error!("crypto order {order_id} could not be fulfilled: {error}");
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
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
    let Some(plan) = Plan::parse(&order.plan) else {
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
        (Some(current), Some(expires)) if current == plan => expires.max(now),
        _ => now,
    };
    db::set_plan(
        &state.db,
        &user.id,
        plan,
        start + CRYPTO_PERIOD_MS,
        "crypto",
    )
    .await?;
    tracing::info!("crypto: {} is on {} for 30 days", user.id, plan.as_str());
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
