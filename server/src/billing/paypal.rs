use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use serde_json::{json, Value};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use super::provider_error;
use crate::config::PayPalConfig;
use crate::db::{self, UserRow};
use crate::error::{ApiError, ApiResult};
use crate::events::{self, billing_kind, BillingEvent};
use crate::plans::{PlanRecord, RENEWAL_GRACE_MS};
use crate::state::{ServerState, SharedState};

fn config(state: &ServerState) -> ApiResult<&PayPalConfig> {
    state
        .config
        .paypal
        .as_ref()
        .ok_or_else(|| ApiError::Unavailable("PayPal isn't available right now.".into()))
}

fn unavailable() -> ApiError {
    ApiError::Unavailable("PayPal is unavailable right now. Try again shortly.".into())
}

async fn access_token(state: &ServerState) -> ApiResult<String> {
    let paypal = config(state)?;
    let mut cached = state.paypal_token.lock().await;
    if let Some((token, expires)) = cached.as_ref() {
        if *expires > Instant::now() {
            return Ok(token.clone());
        }
    }
    let response = state
        .http
        .post(format!("{}/v1/oauth2/token", paypal.api_base))
        .basic_auth(&paypal.client_id, Some(&paypal.client_secret))
        .form(&[("grant_type", "client_credentials")])
        .send()
        .await
        .map_err(|error| {
            tracing::warn!("paypal token request failed: {error}");
            unavailable()
        })?;
    let status = response.status();
    let body: Value = response.json().await.unwrap_or_default();
    let token = body
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|_| status.is_success())
        .ok_or_else(|| {
            tracing::warn!(
                "paypal token request returned {status}: {}",
                provider_error(&body)
            );
            unavailable()
        })?
        .to_string();
    let lifetime = body
        .get("expires_in")
        .and_then(Value::as_u64)
        .unwrap_or(300);
    *cached = Some((
        token.clone(),
        Instant::now() + Duration::from_secs(lifetime.saturating_sub(60)),
    ));
    Ok(token)
}

async fn call(
    state: &ServerState,
    method: reqwest::Method,
    path: &str,
    body: Option<String>,
) -> ApiResult<Value> {
    let paypal = config(state)?;
    let token = access_token(state).await?;
    let mut request = state
        .http
        .request(method, format!("{}{path}", paypal.api_base))
        .bearer_auth(token)
        .header("content-type", "application/json");
    if let Some(body) = body {
        request = request.body(body);
    }
    let response = request.send().await.map_err(|error| {
        tracing::warn!("paypal request failed: {error}");
        unavailable()
    })?;
    let status = response.status();
    let body: Value = response.json().await.unwrap_or_default();
    if !status.is_success() {
        tracing::warn!("paypal {path} returned {status}: {}", provider_error(&body));
        return Err(unavailable());
    }
    Ok(body)
}

pub async fn checkout(state: &ServerState, user: &UserRow, plan: &PlanRecord) -> ApiResult<String> {
    config(state)?;
    let paypal_plan = plan.paypal_plan_id.clone().ok_or_else(|| {
        ApiError::Unavailable(format!(
            "PayPal payments for {} aren't set up yet.",
            plan.name
        ))
    })?;
    if user.active_plan().is_some() && user.plan_source.as_deref() == Some("paypal") {
        return Err(ApiError::Conflict(
            "You already have a PayPal subscription. Use Manage billing to change it.".into(),
        ));
    }
    let base = &state.config.public_url;
    let body = json!({
        "plan_id": paypal_plan,
        "custom_id": user.id,
        "subscriber": { "email_address": user.email },
        "application_context": {
            "brand_name": "Solis",
            "user_action": "SUBSCRIBE_NOW",
            "shipping_preference": "NO_SHIPPING",
            "return_url": format!("{base}/billing/success"),
            "cancel_url": format!("{base}/billing/cancelled"),
        }
    });
    let subscription = call(
        state,
        reqwest::Method::POST,
        "/v1/billing/subscriptions",
        Some(body.to_string()),
    )
    .await?;
    if let Some(id) = subscription.get("id").and_then(Value::as_str) {
        db::set_paypal_subscription(&state.db, &user.id, id).await?;
    }
    subscription
        .get("links")
        .and_then(Value::as_array)
        .and_then(|links| {
            links
                .iter()
                .find(|link| link.get("rel").and_then(Value::as_str) == Some("approve"))
        })
        .and_then(|link| link.get("href").and_then(Value::as_str))
        .map(str::to_string)
        .ok_or_else(|| ApiError::internal("paypal subscription has no approval link"))
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
}

pub fn verification_body(headers: &HeaderMap, webhook_id: &str, raw_event: &str) -> String {
    let field = |value: &str| serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into());
    format!(
        "{{\"auth_algo\":{},\"cert_url\":{},\"transmission_id\":{},\"transmission_sig\":{},\"transmission_time\":{},\"webhook_id\":{},\"webhook_event\":{}}}",
        field(header(headers, "paypal-auth-algo")),
        field(header(headers, "paypal-cert-url")),
        field(header(headers, "paypal-transmission-id")),
        field(header(headers, "paypal-transmission-sig")),
        field(header(headers, "paypal-transmission-time")),
        field(webhook_id),
        raw_event,
    )
}

pub async fn webhook(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    let Ok(paypal) = config(&state) else {
        return StatusCode::NOT_FOUND;
    };
    let Ok(raw) = std::str::from_utf8(&body) else {
        return StatusCode::BAD_REQUEST;
    };
    let Ok(event) = serde_json::from_str::<Value>(raw) else {
        return StatusCode::BAD_REQUEST;
    };
    let verification = call(
        &state,
        reqwest::Method::POST,
        "/v1/notifications/verify-webhook-signature",
        Some(verification_body(&headers, &paypal.webhook_id, raw)),
    )
    .await;
    let verified = matches!(
        verification
            .as_ref()
            .ok()
            .and_then(|result| result.get("verification_status"))
            .and_then(Value::as_str),
        Some("SUCCESS")
    );
    if !verified {
        tracing::warn!("rejected a paypal webhook that failed verification");
        return StatusCode::BAD_REQUEST;
    }

    let kind = event
        .get("event_type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    record_sale_event(&state, kind, &event).await;
    let subscription = if kind.starts_with("BILLING.SUBSCRIPTION.") {
        event.pointer("/resource/id").and_then(Value::as_str)
    } else if kind == "PAYMENT.SALE.COMPLETED" {
        event
            .pointer("/resource/billing_agreement_id")
            .and_then(Value::as_str)
    } else {
        None
    };
    let Some(subscription) = subscription.map(str::to_string) else {
        return StatusCode::OK;
    };
    match sync_subscription(&state, &subscription).await {
        Ok(()) => StatusCode::OK,
        Err(error) => {
            tracing::error!("paypal sync failed for {subscription}: {error}");
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}

async fn record_sale_event(state: &ServerState, kind: &str, event: &Value) {
    let (billing, status) = match kind {
        "PAYMENT.SALE.COMPLETED" => (billing_kind::PAYMENT, "succeeded"),
        "PAYMENT.SALE.DENIED" => (billing_kind::PAYMENT_FAILED, "failed"),
        "BILLING.SUBSCRIPTION.PAYMENT.FAILED" => (billing_kind::PAYMENT_FAILED, "failed"),
        "PAYMENT.SALE.REFUNDED" | "PAYMENT.SALE.REVERSED" => (billing_kind::REFUND, "succeeded"),
        _ => return,
    };
    let resource = event.get("resource").cloned().unwrap_or_default();
    let subscription = resource
        .get("billing_agreement_id")
        .or_else(|| resource.get("id").filter(|_| kind.starts_with("BILLING.")))
        .and_then(Value::as_str);
    let user = match subscription {
        Some(subscription) => db::user_by_paypal_subscription(&state.db, subscription)
            .await
            .unwrap_or(None),
        None => None,
    };
    let amount = resource
        .pointer("/amount/total")
        .or_else(|| resource.pointer("/amount/value"))
        .and_then(|value| {
            value
                .as_str()
                .and_then(|text| text.parse::<f64>().ok())
                .or_else(|| value.as_f64())
        })
        .map(|amount| (amount * 100.0).round() as i64);
    events::record_billing(
        &state.db,
        BillingEvent {
            user_id: user.as_ref().map(|user| user.id.as_str()),
            provider: "paypal",
            kind: billing,
            plan: user.as_ref().and_then(|user| user.plan.as_deref()),
            reference: resource.get("id").and_then(Value::as_str),
            amount_cents: amount,
            currency: resource
                .pointer("/amount/currency")
                .or_else(|| resource.pointer("/amount/currency_code"))
                .and_then(Value::as_str),
            status,
            detail: subscription,
        },
    )
    .await;
    if billing == billing_kind::REFUND {
        if let Some(user) = user.filter(|user| user.plan_source.as_deref() == Some("paypal")) {
            if let Err(error) = db::end_plan(&state.db, &user.id).await {
                tracing::error!("paypal refund could not end plan: {error}");
            }
        }
    }
}

pub async fn cancel_subscription(state: &ServerState, id: &str, reason: &str) -> ApiResult<()> {
    call(
        state,
        reqwest::Method::POST,
        &format!("/v1/billing/subscriptions/{id}/cancel"),
        Some(json!({ "reason": reason.chars().take(120).collect::<String>() }).to_string()),
    )
    .await?;
    if let Some(user) = db::user_by_paypal_subscription(&state.db, id).await? {
        db::set_plan_status(&state.db, &user.id, "cancelling").await?;
        events::record_billing(
            &state.db,
            BillingEvent {
                user_id: Some(&user.id),
                provider: "paypal",
                kind: billing_kind::SUBSCRIPTION_CANCELLED,
                plan: user.plan.as_deref(),
                reference: Some(id),
                status: "cancelled",
                ..BillingEvent::default()
            },
        )
        .await;
    }
    Ok(())
}

pub async fn refund_sale(state: &ServerState, sale_id: &str) -> ApiResult<Value> {
    if sale_id.is_empty()
        || sale_id.len() > 64
        || !sale_id.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        return Err(ApiError::Validation("That isn't a PayPal sale ID.".into()));
    }
    let refund = call(
        state,
        reqwest::Method::POST,
        &format!("/v1/payments/sale/{sale_id}/refund"),
        Some("{}".to_string()),
    )
    .await?;
    Ok(json!({ "id": refund.get("id"), "status": refund.get("state") }))
}

async fn sync_subscription(state: &ServerState, id: &str) -> ApiResult<()> {
    config(state)?;
    let subscription = call(
        state,
        reqwest::Method::GET,
        &format!("/v1/billing/subscriptions/{id}"),
        None,
    )
    .await?;
    let Some(user_id) = subscription.get("custom_id").and_then(Value::as_str) else {
        return Ok(());
    };
    let Some(user) = db::user_by_id(&state.db, user_id).await? else {
        return Ok(());
    };
    db::set_paypal_subscription(&state.db, &user.id, id).await?;
    let status = subscription
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let plan = match subscription.get("plan_id").and_then(Value::as_str) {
        Some(paypal_plan) => state.catalog.plan_for_paypal_plan(paypal_plan).await,
        None => None,
    };
    let next_billing = subscription
        .pointer("/billing_info/next_billing_time")
        .and_then(Value::as_str)
        .and_then(|value| OffsetDateTime::parse(value, &Rfc3339).ok())
        .map(|time| (time.unix_timestamp_nanos() / 1_000_000) as i64);
    if let ("ACTIVE", Some(plan), Some(next_billing)) = (status, plan.as_ref(), next_billing) {
        let started = user.active_plan().is_none();
        db::set_plan(
            &state.db,
            &user.id,
            &plan.id,
            next_billing + RENEWAL_GRACE_MS,
            "paypal",
        )
        .await?;
        if started {
            events::record_billing(
                &state.db,
                BillingEvent {
                    user_id: Some(&user.id),
                    provider: "paypal",
                    kind: billing_kind::SUBSCRIPTION_STARTED,
                    plan: Some(&plan.id),
                    reference: Some(&format!("{id}:start:{next_billing}")),
                    status: "active",
                    ..BillingEvent::default()
                },
            )
            .await;
        }
        tracing::info!("paypal: {} is on {} until {next_billing}", user.id, plan.id);
    } else if matches!(status, "CANCELLED" | "SUSPENDED" | "EXPIRED") {
        let plan_status = if status == "SUSPENDED" {
            "past_due"
        } else {
            "cancelling"
        };
        db::set_plan_status(&state.db, &user.id, plan_status).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_raw_event_untouched() {
        let mut headers = HeaderMap::new();
        headers.insert("paypal-transmission-id", "abc".parse().unwrap());
        let raw = r#"{"z":1,"a":{"y":2,"b":3}}"#;
        let body = verification_body(&headers, "WH-1", raw);
        assert!(body.ends_with(&format!("\"webhook_event\":{raw}}}")));
        let parsed: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["transmission_id"], "abc");
        assert_eq!(parsed["webhook_id"], "WH-1");
    }
}
