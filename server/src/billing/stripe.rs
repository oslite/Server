use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use serde_json::Value;

use super::provider_error;
use crate::config::StripeConfig;
use crate::db::{self, now_millis, UserRow};
use crate::error::{ApiError, ApiResult};
use crate::plans::{Plan, RENEWAL_GRACE_MS};
use crate::security::{constant_time_eq, hmac_sha256_hex};
use crate::state::{ServerState, SharedState};

const API_BASE: &str = "https://api.stripe.com/v1";
const API_VERSION: &str = "2024-06-20";
const SIGNATURE_TOLERANCE_SECS: i64 = 300;

fn config(state: &ServerState) -> ApiResult<&StripeConfig> {
    state
        .config
        .stripe
        .as_ref()
        .ok_or_else(|| ApiError::Unavailable("Card payments aren't available right now.".into()))
}

async fn call(
    state: &ServerState,
    method: reqwest::Method,
    path: &str,
    form: &[(String, String)],
) -> ApiResult<Value> {
    let stripe = config(state)?;
    let mut request = state
        .http
        .request(method.clone(), format!("{API_BASE}{path}"))
        .bearer_auth(&stripe.secret_key)
        .header("Stripe-Version", API_VERSION);
    if method == reqwest::Method::POST {
        request = request.form(form);
    }
    let response = request.send().await.map_err(|error| {
        tracing::warn!("stripe request failed: {error}");
        ApiError::Unavailable("Payments are unavailable right now. Try again shortly.".into())
    })?;
    let status = response.status();
    let body: Value = response.json().await.unwrap_or_default();
    if !status.is_success() {
        tracing::warn!("stripe {path} returned {status}: {}", provider_error(&body));
        return Err(ApiError::Upstream(
            "The payment page couldn't be opened. Try again shortly.".into(),
        ));
    }
    Ok(body)
}

fn price_for(stripe: &StripeConfig, plan: Plan) -> &str {
    match plan {
        Plan::Basic => &stripe.price_basic,
        Plan::Enterprise => &stripe.price_enterprise,
    }
}

fn plan_for_price(stripe: &StripeConfig, price: &str) -> Option<Plan> {
    Plan::ALL
        .into_iter()
        .find(|plan| price_for(stripe, *plan) == price)
}

pub async fn checkout(state: &ServerState, user: &UserRow, plan: Plan) -> ApiResult<String> {
    let stripe = config(state)?;
    if user.active_plan().is_some() && user.plan_source.as_deref() == Some("stripe") {
        return Err(ApiError::Conflict(
            "You already have a card subscription. Use Manage billing to change it.".into(),
        ));
    }
    let base = &state.config.public_url;
    let mut form: Vec<(String, String)> = vec![
        ("mode".into(), "subscription".into()),
        (
            "line_items[0][price]".into(),
            price_for(stripe, plan).into(),
        ),
        ("line_items[0][quantity]".into(), "1".into()),
        ("client_reference_id".into(), user.id.clone()),
        ("metadata[user_id]".into(), user.id.clone()),
        (
            "subscription_data[metadata][user_id]".into(),
            user.id.clone(),
        ),
        (
            "subscription_data[metadata][plan]".into(),
            plan.as_str().into(),
        ),
        ("allow_promotion_codes".into(), "true".into()),
        ("success_url".into(), format!("{base}/billing/success")),
        ("cancel_url".into(), format!("{base}/billing/cancelled")),
    ];
    match &user.stripe_customer_id {
        Some(customer) => form.push(("customer".into(), customer.clone())),
        None => form.push(("customer_email".into(), user.email.clone())),
    }
    let session = call(state, reqwest::Method::POST, "/checkout/sessions", &form).await?;
    session
        .get("url")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| ApiError::internal("checkout session has no url"))
}

pub async fn portal(state: &ServerState, customer: &str) -> ApiResult<String> {
    let form = vec![
        ("customer".to_string(), customer.to_string()),
        (
            "return_url".to_string(),
            format!("{}/billing/return", state.config.public_url),
        ),
    ];
    let session = call(
        state,
        reqwest::Method::POST,
        "/billing_portal/sessions",
        &form,
    )
    .await?;
    session
        .get("url")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| ApiError::internal("portal session has no url"))
}

pub fn verify_signature(secret: &str, header: &str, payload: &[u8], now_secs: i64) -> bool {
    let mut timestamp = None;
    let mut signatures = Vec::new();
    for part in header.split(',') {
        match part.trim().split_once('=') {
            Some(("t", value)) => timestamp = value.parse::<i64>().ok(),
            Some(("v1", value)) => signatures.push(value.to_string()),
            _ => {}
        }
    }
    let Some(timestamp) = timestamp else {
        return false;
    };
    if (now_secs - timestamp).abs() > SIGNATURE_TOLERANCE_SECS {
        return false;
    }
    let mut signed = timestamp.to_string().into_bytes();
    signed.push(b'.');
    signed.extend_from_slice(payload);
    let expected = hmac_sha256_hex(secret.as_bytes(), &signed);
    signatures
        .iter()
        .any(|signature| constant_time_eq(signature, &expected))
}

fn subscription_id(object: &Value) -> Option<String> {
    if object.get("object").and_then(Value::as_str) == Some("subscription") {
        return object.get("id").and_then(Value::as_str).map(str::to_string);
    }
    object
        .get("subscription")
        .and_then(Value::as_str)
        .or_else(|| {
            object
                .pointer("/parent/subscription_details/subscription")
                .and_then(Value::as_str)
        })
        .map(str::to_string)
}

pub async fn webhook(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    let Ok(stripe) = config(&state) else {
        return StatusCode::NOT_FOUND;
    };
    let signature = headers
        .get("stripe-signature")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !verify_signature(
        &stripe.webhook_secret,
        signature,
        &body,
        now_millis() / 1000,
    ) {
        tracing::warn!("rejected a stripe webhook with an invalid signature");
        return StatusCode::BAD_REQUEST;
    }
    let Ok(event) = serde_json::from_slice::<Value>(&body) else {
        return StatusCode::BAD_REQUEST;
    };
    let kind = event
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let object = event.pointer("/data/object").cloned().unwrap_or_default();
    if kind == "charge.refunded" {
        return match revoke_refunded(&state, &object).await {
            Ok(()) => StatusCode::OK,
            Err(error) => {
                tracing::error!("stripe refund handling failed: {error}");
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
    }
    let relevant = matches!(
        kind,
        "checkout.session.completed"
            | "invoice.paid"
            | "invoice.payment_succeeded"
            | "customer.subscription.created"
            | "customer.subscription.updated"
            | "customer.subscription.deleted"
    );
    if !relevant {
        return StatusCode::OK;
    }
    let Some(subscription) = subscription_id(&object) else {
        return StatusCode::OK;
    };
    match sync_subscription(&state, &subscription).await {
        Ok(()) => StatusCode::OK,
        Err(error) => {
            tracing::error!("stripe sync failed for {subscription}: {error}");
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}

async fn revoke_refunded(state: &ServerState, charge: &Value) -> ApiResult<()> {
    if charge.get("refunded").and_then(Value::as_bool) != Some(true) {
        return Ok(());
    }
    let Some(customer) = charge.get("customer").and_then(Value::as_str) else {
        return Ok(());
    };
    if let Some(user) = db::user_by_stripe_customer(&state.db, customer).await? {
        if user.plan_source.as_deref() == Some("stripe") {
            db::end_plan(&state.db, &user.id).await?;
            tracing::info!("stripe: plan ended for {} after a full refund", user.id);
        }
    }
    Ok(())
}

async fn sync_subscription(state: &ServerState, id: &str) -> ApiResult<()> {
    let stripe = config(state)?;
    let subscription = call(
        state,
        reqwest::Method::GET,
        &format!("/subscriptions/{id}"),
        &[],
    )
    .await?;
    let customer = subscription
        .get("customer")
        .and_then(Value::as_str)
        .map(str::to_string);
    let metadata_user = subscription
        .pointer("/metadata/user_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    let user = match metadata_user {
        Some(user_id) => db::user_by_id(&state.db, &user_id).await?,
        None => match &customer {
            Some(customer) => db::user_by_stripe_customer(&state.db, customer).await?,
            None => None,
        },
    };
    let Some(user) = user else {
        tracing::warn!("stripe subscription {id} has no matching user");
        return Ok(());
    };

    let status = subscription
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let price = subscription
        .pointer("/items/data/0/price/id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let period_end = subscription
        .get("current_period_end")
        .or_else(|| subscription.pointer("/items/data/0/current_period_end"))
        .and_then(Value::as_i64);

    match (status, plan_for_price(stripe, price), period_end) {
        ("active" | "trialing" | "past_due", Some(plan), Some(period_end)) => {
            db::set_stripe_ids(&state.db, &user.id, customer.as_deref(), Some(id)).await?;
            db::set_plan(
                &state.db,
                &user.id,
                plan,
                period_end * 1000 + RENEWAL_GRACE_MS,
                "stripe",
            )
            .await?;
            tracing::info!(
                "stripe: {} is on {} until {period_end}",
                user.id,
                plan.as_str()
            );
        }
        ("canceled" | "unpaid" | "incomplete_expired", _, _) => {
            db::set_stripe_ids(&state.db, &user.id, customer.as_deref(), None).await?;
            if user.plan_source.as_deref() == Some("stripe")
                && user.stripe_subscription_id.as_deref() == Some(id)
            {
                db::end_plan(&state.db, &user.id).await?;
                tracing::info!("stripe: plan ended for {}", user.id);
            }
        }
        _ => {
            db::set_stripe_ids(&state.db, &user.id, customer.as_deref(), None).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_stripe_signatures() {
        let secret = "whsec_test";
        let payload = br#"{"id":"evt_1"}"#;
        let mut signed = b"1700000000.".to_vec();
        signed.extend_from_slice(payload);
        let signature = hmac_sha256_hex(secret.as_bytes(), &signed);
        let header = format!("t=1700000000,v1={signature},v0=ignored");
        assert!(verify_signature(secret, &header, payload, 1_700_000_100));
        assert!(!verify_signature(secret, &header, payload, 1_700_001_000));
        assert!(!verify_signature(
            "whsec_other",
            &header,
            payload,
            1_700_000_100
        ));
        assert!(!verify_signature(
            secret,
            &header,
            br#"{"id":"evt_2"}"#,
            1_700_000_100
        ));
    }

    #[test]
    fn finds_subscription_ids_across_api_versions() {
        let legacy = serde_json::json!({ "object": "invoice", "subscription": "sub_1" });
        let current = serde_json::json!({
            "object": "invoice",
            "parent": { "subscription_details": { "subscription": "sub_2" } }
        });
        let direct = serde_json::json!({ "object": "subscription", "id": "sub_3" });
        assert_eq!(subscription_id(&legacy).as_deref(), Some("sub_1"));
        assert_eq!(subscription_id(&current).as_deref(), Some("sub_2"));
        assert_eq!(subscription_id(&direct).as_deref(), Some("sub_3"));
    }
}
