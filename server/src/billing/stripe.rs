use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use serde_json::{json, Value};

use super::provider_error;
use crate::config::StripeConfig;
use crate::db::{self, now_millis, UserRow};
use crate::error::{ApiError, ApiResult};
use crate::events::{self, billing_kind, BillingEvent};
use crate::plans::{PlanRecord, RENEWAL_GRACE_MS};
use crate::security::{constant_time_eq, hmac_sha256_hex};
use crate::state::{ServerState, SharedState};

const API_BASE: &str = "https://api.stripe.com/v1";
const API_VERSION: &str = "2025-03-31.basil";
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
            "The card payment provider couldn't complete that request. Try again shortly.".into(),
        ));
    }
    Ok(body)
}

pub enum CheckoutPage<'a> {
    Hosted(&'a super::ReturnUrls),
    Embedded,
}

pub async fn checkout(
    state: &ServerState,
    user: &UserRow,
    plan: &PlanRecord,
    urls: &super::ReturnUrls,
) -> ApiResult<String> {
    let session = create_session(state, user, plan, CheckoutPage::Hosted(urls)).await?;
    session
        .get("url")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| ApiError::internal("checkout session has no url"))
}

pub async fn embedded_checkout(
    state: &ServerState,
    user: &UserRow,
    plan: &PlanRecord,
) -> ApiResult<(String, String)> {
    let publishable_key = config(state)?
        .publishable_key
        .clone()
        .ok_or_else(|| ApiError::Unavailable("In-app card checkout isn't set up yet.".into()))?;
    let session = create_session(state, user, plan, CheckoutPage::Embedded).await?;
    let secret = session
        .get("client_secret")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| ApiError::internal("checkout session has no client secret"))?;
    Ok((secret, publishable_key))
}

async fn create_session(
    state: &ServerState,
    user: &UserRow,
    plan: &PlanRecord,
    page: CheckoutPage<'_>,
) -> ApiResult<Value> {
    config(state)?;
    let price = plan.stripe_price_id.clone().ok_or_else(|| {
        ApiError::Unavailable(format!(
            "Card payments for {} aren't set up yet.",
            plan.name
        ))
    })?;
    if user.active_plan().is_some() && user.plan_source.as_deref() == Some("stripe") {
        return Err(ApiError::Conflict(
            "You already have a card subscription. Use Manage billing to change it.".into(),
        ));
    }
    let mut form: Vec<(String, String)> = vec![
        ("mode".into(), "subscription".into()),
        ("line_items[0][price]".into(), price),
        ("line_items[0][quantity]".into(), "1".into()),
        ("client_reference_id".into(), user.id.clone()),
        ("metadata[user_id]".into(), user.id.clone()),
        (
            "subscription_data[metadata][user_id]".into(),
            user.id.clone(),
        ),
        ("subscription_data[metadata][plan]".into(), plan.id.clone()),
        ("allow_promotion_codes".into(), "true".into()),
    ];
    match page {
        CheckoutPage::Hosted(urls) => {
            form.push(("success_url".into(), urls.success.clone()));
            form.push(("cancel_url".into(), urls.cancel.clone()));
        }
        CheckoutPage::Embedded => {
            form.push(("ui_mode".into(), "embedded".into()));
            form.push(("redirect_on_completion".into(), "never".into()));
        }
    }
    if plan.trial_days > 0 && user.plan.is_none() {
        form.push((
            "subscription_data[trial_period_days]".into(),
            plan.trial_days.to_string(),
        ));
    }
    match &user.stripe_customer_id {
        Some(customer) => form.push(("customer".into(), customer.clone())),
        None => form.push(("customer_email".into(), user.email.clone())),
    }
    call(state, reqwest::Method::POST, "/checkout/sessions", &form).await
}

pub async fn portal(state: &ServerState, customer: &str, return_url: &str) -> ApiResult<String> {
    let form = vec![
        ("customer".to_string(), customer.to_string()),
        ("return_url".to_string(), return_url.to_string()),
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
    if kind == "invoice.paid" || kind == "invoice.payment_failed" {
        if let Err(error) = record_invoice(&state, kind, &object).await {
            tracing::error!("stripe invoice recording failed: {error}");
            return StatusCode::INTERNAL_SERVER_ERROR;
        }
    }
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
            | "invoice.payment_failed"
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
    let user = db::user_by_stripe_customer(&state.db, customer).await?;
    events::record_billing(
        &state.db,
        BillingEvent {
            user_id: user.as_ref().map(|user| user.id.as_str()),
            provider: "stripe",
            kind: billing_kind::REFUND,
            plan: user.as_ref().and_then(|user| user.plan.as_deref()),
            reference: charge.get("id").and_then(Value::as_str),
            amount_cents: charge.get("amount_refunded").and_then(Value::as_i64),
            currency: charge.get("currency").and_then(Value::as_str),
            status: "succeeded",
            detail: None,
        },
    )
    .await;
    if let Some(user) = user {
        if user.plan_source.as_deref() == Some("stripe") {
            db::end_plan(&state.db, &user.id).await?;
            tracing::info!("stripe: plan ended for {} after a full refund", user.id);
        }
    }
    Ok(())
}

async fn record_invoice(state: &ServerState, kind: &str, invoice: &Value) -> ApiResult<()> {
    let customer = invoice.get("customer").and_then(Value::as_str);
    let user = match customer {
        Some(customer) => db::user_by_stripe_customer(&state.db, customer).await?,
        None => None,
    };
    let price = invoice
        .pointer("/lines/data/0/price/id")
        .or_else(|| invoice.pointer("/lines/data/0/pricing/price_details/price"))
        .and_then(Value::as_str);
    let plan = match price {
        Some(price) => state
            .catalog
            .plan_for_stripe_price(price)
            .await
            .map(|plan| plan.id),
        None => None,
    };
    let paid = kind == "invoice.paid";
    events::record_billing(
        &state.db,
        BillingEvent {
            user_id: user.as_ref().map(|user| user.id.as_str()),
            provider: "stripe",
            kind: if paid {
                billing_kind::PAYMENT
            } else {
                billing_kind::PAYMENT_FAILED
            },
            plan: plan.as_deref(),
            reference: invoice.get("id").and_then(Value::as_str),
            amount_cents: invoice
                .get(if paid { "amount_paid" } else { "amount_due" })
                .and_then(Value::as_i64),
            currency: invoice.get("currency").and_then(Value::as_str),
            status: if paid { "succeeded" } else { "failed" },
            detail: invoice.get("billing_reason").and_then(Value::as_str),
        },
    )
    .await;
    Ok(())
}

async fn sync_subscription(state: &ServerState, id: &str) -> ApiResult<()> {
    config(state)?;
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

    let cancelling = subscription
        .get("cancel_at_period_end")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    match (
        status,
        state.catalog.plan_for_stripe_price(price).await,
        period_end,
    ) {
        ("active" | "trialing" | "past_due", Some(plan), Some(period_end)) => {
            let previous_plan = user.active_plan().map(str::to_string);
            db::set_stripe_ids(&state.db, &user.id, customer.as_deref(), Some(id)).await?;
            db::set_plan(
                &state.db,
                &user.id,
                &plan.id,
                period_end * 1000 + RENEWAL_GRACE_MS,
                "stripe",
            )
            .await?;
            let plan_status = match (status, cancelling) {
                (_, true) => "cancelling",
                ("trialing", _) => "trialing",
                ("past_due", _) => "past_due",
                _ => "active",
            };
            db::set_plan_status(&state.db, &user.id, plan_status).await?;
            let changed = previous_plan.as_deref() != Some(plan.id.as_str());
            if changed {
                events::record_billing(
                    &state.db,
                    BillingEvent {
                        user_id: Some(&user.id),
                        provider: "stripe",
                        kind: if previous_plan.is_none() {
                            billing_kind::SUBSCRIPTION_STARTED
                        } else {
                            billing_kind::SUBSCRIPTION_CHANGED
                        },
                        plan: Some(&plan.id),
                        reference: Some(&format!("{id}:{}:{period_end}", plan.id)),
                        status: plan_status,
                        ..BillingEvent::default()
                    },
                )
                .await;
            }
            tracing::info!("stripe: {} is on {} until {period_end}", user.id, plan.id);
        }
        ("canceled" | "unpaid" | "incomplete_expired", _, _) => {
            db::set_stripe_ids(&state.db, &user.id, customer.as_deref(), None).await?;
            if user.plan_source.as_deref() == Some("stripe")
                && user.stripe_subscription_id.as_deref() == Some(id)
            {
                db::end_plan(&state.db, &user.id).await?;
                events::record_billing(
                    &state.db,
                    BillingEvent {
                        user_id: Some(&user.id),
                        provider: "stripe",
                        kind: billing_kind::SUBSCRIPTION_CANCELLED,
                        plan: user.plan.as_deref(),
                        reference: Some(id),
                        status,
                        ..BillingEvent::default()
                    },
                )
                .await;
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
    fn finds_invoice_payments_across_api_versions() {
        let legacy = serde_json::json!({ "payment_intent": "pi_1" });
        let current = serde_json::json!({ "payments": { "data": [
            { "status": "open", "payment": { "payment_intent": "pi_2" } },
            { "status": "paid", "payment": { "type": "payment_intent", "payment_intent": "pi_3" } }
        ] } });
        assert_eq!(invoice_payment_intent(&legacy).as_deref(), Some("pi_1"));
        assert_eq!(invoice_payment_intent(&current).as_deref(), Some("pi_3"));
        assert_eq!(invoice_payment_intent(&serde_json::json!({})), None);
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

pub async fn cancel_subscription(
    state: &ServerState,
    id: &str,
    immediately: bool,
) -> ApiResult<()> {
    if immediately {
        call(
            state,
            reqwest::Method::DELETE,
            &format!("/subscriptions/{id}"),
            &[],
        )
        .await?;
    } else {
        call(
            state,
            reqwest::Method::POST,
            &format!("/subscriptions/{id}"),
            &[("cancel_at_period_end".to_string(), "true".to_string())],
        )
        .await?;
    }
    sync_subscription(state, id).await
}

pub async fn change_plan(state: &ServerState, id: &str, plan: &PlanRecord) -> ApiResult<()> {
    let price = plan.stripe_price_id.clone().ok_or_else(|| {
        ApiError::Validation(format!("{} has no Stripe price configured.", plan.name))
    })?;
    let subscription = call(
        state,
        reqwest::Method::GET,
        &format!("/subscriptions/{id}"),
        &[],
    )
    .await?;
    let item = subscription
        .pointer("/items/data/0/id")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::internal("subscription has no items"))?
        .to_string();
    call(
        state,
        reqwest::Method::POST,
        &format!("/subscriptions/{id}"),
        &[
            ("items[0][id]".to_string(), item),
            ("items[0][price]".to_string(), price),
            (
                "proration_behavior".to_string(),
                "create_prorations".to_string(),
            ),
            ("metadata[plan]".to_string(), plan.id.clone()),
        ],
    )
    .await?;
    sync_subscription(state, id).await
}

pub async fn refund_invoice(
    state: &ServerState,
    invoice_id: &str,
    customer: &str,
    amount_cents: Option<i64>,
) -> ApiResult<Value> {
    if !invoice_id.starts_with("in_")
        || invoice_id.len() > 64
        || !invoice_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Err(ApiError::Validation(
            "That isn't a Stripe invoice ID.".into(),
        ));
    }
    let invoice = call(
        state,
        reqwest::Method::GET,
        &format!("/invoices/{invoice_id}?expand[]=payments"),
        &[],
    )
    .await?;
    if invoice.get("customer").and_then(Value::as_str) != Some(customer) {
        return Err(ApiError::Validation(
            "That invoice doesn't belong to this user.".into(),
        ));
    }
    let payment_intent = invoice_payment_intent(&invoice)
        .ok_or_else(|| ApiError::Validation("That invoice has no payment to refund.".into()))?;
    let mut form = vec![("payment_intent".to_string(), payment_intent)];
    if let Some(amount) = amount_cents {
        if amount <= 0 {
            return Err(ApiError::Validation(
                "Refund amount must be positive.".into(),
            ));
        }
        form.push(("amount".to_string(), amount.to_string()));
    }
    let refund = call(state, reqwest::Method::POST, "/refunds", &form).await?;
    Ok(json!({
        "id": refund.get("id"),
        "status": refund.get("status"),
        "amount": refund.get("amount"),
        "currency": refund.get("currency"),
    }))
}

fn invoice_payment_intent(invoice: &Value) -> Option<String> {
    if let Some(intent) = invoice.get("payment_intent").and_then(Value::as_str) {
        return Some(intent.to_string());
    }
    invoice
        .pointer("/payments/data")
        .and_then(Value::as_array)?
        .iter()
        .filter(|payment| payment.get("status").and_then(Value::as_str) == Some("paid"))
        .find_map(|payment| {
            payment
                .pointer("/payment/payment_intent")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}

pub async fn invoices_for(state: &ServerState, customer: &str) -> ApiResult<Vec<Value>> {
    if !customer.starts_with("cus_")
        || customer.len() > 64
        || !customer
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Ok(Vec::new());
    }
    let list = call(
        state,
        reqwest::Method::GET,
        &format!("/invoices?customer={customer}&limit=24"),
        &[],
    )
    .await?;
    Ok(list
        .get("data")
        .and_then(Value::as_array)
        .map(|invoices| {
            invoices
                .iter()
                .map(|invoice| {
                    json!({
                        "id": invoice.get("id"),
                        "number": invoice.get("number"),
                        "status": invoice.get("status"),
                        "amountPaid": invoice.get("amount_paid"),
                        "amountDue": invoice.get("amount_due"),
                        "currency": invoice.get("currency"),
                        "created": invoice.get("created").and_then(Value::as_i64).map(|seconds| seconds * 1000),
                        "hostedUrl": invoice.get("hosted_invoice_url"),
                    })
                })
                .collect()
        })
        .unwrap_or_default())
}

pub fn configured(state: &ServerState) -> bool {
    state.config.stripe.is_some()
}
