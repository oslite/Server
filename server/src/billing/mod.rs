pub mod crypto;
pub mod nowpayments;
pub mod paypal;
pub mod stripe;

use axum::extract::State;
use axum::response::Html;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{ApiError, ApiResult};
use crate::plans::PlanRecord;
use crate::ratelimit::CHECKOUT_PER_USER;
use crate::state::{AuthUser, ServerState, SharedState};

pub fn provider_error(body: &Value) -> String {
    let message = [
        "/error/message",
        "/error/code",
        "/message",
        "/name",
        "/error_description",
        "/code",
    ]
    .iter()
    .find_map(|pointer| body.pointer(pointer).and_then(Value::as_str))
    .unwrap_or("no details");
    message.chars().take(200).collect()
}

const PAYPAL_MANAGE_URL: &str = "https://www.paypal.com/myaccount/autopay/";

#[derive(Deserialize)]
pub struct CheckoutInput {
    plan: String,
    method: String,
    #[serde(default)]
    client: Option<String>,
}

pub struct ReturnUrls {
    pub success: String,
    pub cancel: String,
    pub manage: String,
}

impl ReturnUrls {
    pub fn for_client(base: &str, web: bool) -> ReturnUrls {
        let base = base.trim_end_matches('/');
        if web {
            ReturnUrls {
                success: format!("{base}/app/?billing=success"),
                cancel: format!("{base}/app/?billing=cancelled"),
                manage: format!("{base}/app/"),
            }
        } else {
            ReturnUrls {
                success: format!("{base}/billing/success"),
                cancel: format!("{base}/billing/cancelled"),
                manage: format!("{base}/billing/return"),
            }
        }
    }
}

#[derive(Deserialize)]
pub struct EmbeddedCheckoutInput {
    plan: String,
    parent: String,
}

#[derive(Deserialize, Default)]
pub struct PortalInput {
    #[serde(default)]
    client: Option<String>,
}

pub async fn orderable_plan(state: &ServerState, id: &str) -> ApiResult<PlanRecord> {
    state
        .catalog
        .plan(id.trim())
        .await
        .filter(|plan| plan.enabled)
        .ok_or_else(|| {
            ApiError::Validation("That plan isn't available. Choose another plan.".into())
        })
}

pub async fn plans(State(state): State<SharedState>) -> Json<Value> {
    let share = state.catalog.settings().await.usage_share;
    let plans = state.catalog.plans().await;
    let smallest = plans
        .iter()
        .filter(|plan| plan.enabled)
        .map(|plan| plan.monthly_usage_micros(share))
        .min()
        .unwrap_or(1)
        .max(1);
    Json(json!({
        "plans": plans
            .iter()
            .filter(|plan| plan.enabled)
            .map(|plan| json!({
                "id": plan.id,
                "name": plan.name,
                "description": plan.description,
                "priceCents": plan.price_cents,
                "interval": plan.billing_interval,
                "trialDays": plan.trial_days,
                "usageMultiple": (plan.monthly_usage_micros(share) as f64 / smallest as f64 * 10.0).round() / 10.0,
                "card": plan.stripe_price_id.is_some(),
                "paypal": plan.paypal_plan_id.is_some(),
            }))
            .collect::<Vec<_>>()
    }))
}

pub async fn checkout(
    State(state): State<SharedState>,
    auth: AuthUser,
    Json(input): Json<CheckoutInput>,
) -> ApiResult<Json<Value>> {
    if state.email_enabled() && !auth.user.email_verified {
        return Err(ApiError::EmailNotVerified);
    }
    state.limiter.hit(CHECKOUT_PER_USER, &auth.user.id)?;
    let plan = orderable_plan(&state, &input.plan).await?;
    let urls = ReturnUrls::for_client(
        &state.config.public_url,
        input.client.as_deref() == Some("web"),
    );
    let url = match input.method.as_str() {
        "card" | "apple_pay" | "google_pay" => {
            stripe::checkout(&state, &auth.user, &plan, &urls).await?
        }
        "paypal" => paypal::checkout(&state, &auth.user, &plan, &urls).await?,
        _ => return Err(ApiError::Validation("Choose a payment method.".into())),
    };
    Ok(Json(json!({ "url": url })))
}

pub async fn embedded_checkout(
    State(state): State<SharedState>,
    auth: AuthUser,
    Json(input): Json<EmbeddedCheckoutInput>,
) -> ApiResult<Json<Value>> {
    if state.email_enabled() && !auth.user.email_verified {
        return Err(ApiError::EmailNotVerified);
    }
    let parent = input.parent.trim();
    if !crate::pages::pay::parent_allowed(parent, &state.config.public_url) {
        return Err(ApiError::Validation(
            "In-app checkout isn't available here.".into(),
        ));
    }
    state.limiter.hit(CHECKOUT_PER_USER, &auth.user.id)?;
    let plan = orderable_plan(&state, &input.plan).await?;
    let (secret, key) = stripe::embedded_checkout(&state, &auth.user, &plan).await?;
    Ok(Json(json!({
        "checkoutUrl": crate::pages::pay::checkout_url(&state.config.public_url, &secret, &key, parent),
    })))
}

pub async fn portal(
    State(state): State<SharedState>,
    auth: AuthUser,
    input: Option<Json<PortalInput>>,
) -> ApiResult<Json<Value>> {
    let web = input.and_then(|Json(input)| input.client).as_deref() == Some("web");
    let urls = ReturnUrls::for_client(&state.config.public_url, web);
    let url = match (
        auth.user.plan_source.as_deref(),
        auth.user.stripe_customer_id.as_deref(),
        auth.user.paypal_subscription_id.as_deref(),
    ) {
        (Some("paypal"), _, Some(_)) => PAYPAL_MANAGE_URL.to_string(),
        (_, Some(customer), _) => stripe::portal(&state, customer, &urls.manage).await?,
        (_, None, Some(_)) => PAYPAL_MANAGE_URL.to_string(),
        _ => {
            return Err(ApiError::NotFound(
                "There's no subscription to manage on this account.".into(),
            ))
        }
    };
    Ok(Json(json!({ "url": url })))
}

fn page(title: &str, message: &str) -> Html<String> {
    Html(format!(
        r##"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>{title} · Solis</title><style>
*{{box-sizing:border-box}}html,body{{height:100%;margin:0}}body{{display:grid;place-items:center;background:#0b0b0b;color:#ededed;font:15px/1.55 -apple-system,BlinkMacSystemFont,"Segoe UI",Inter,sans-serif;background-image:radial-gradient(rgba(255,255,255,.07) 1px,transparent 1px);background-size:22px 22px}}
main{{width:min(420px,calc(100% - 48px));padding:36px 32px;border-radius:18px;background:#141414;border:1px solid rgba(255,255,255,.08);text-align:center;animation:rise .5s cubic-bezier(.16,1,.3,1) both}}
svg{{display:block;margin:0 auto 18px}}h1{{margin:0;font-size:22px;font-weight:600;letter-spacing:-.01em}}p{{margin:10px 0 0;color:#a3a3a3}}
@keyframes rise{{from{{opacity:0;transform:translateY(10px)}}to{{opacity:1;transform:none}}}}</style></head>
<body><main><svg width="36" height="36" viewBox="0 0 24 24" fill="#ededed"><path d="M12 1.5c.6 5.2 2.3 8.3 10.5 10.5-8.2 2.2-9.9 5.3-10.5 10.5-.6-5.2-2.3-8.3-10.5-10.5C9.7 9.8 11.4 6.7 12 1.5Z"/></svg><h1>{title}</h1><p>{message}</p></main></body></html>"##
    ))
}

pub async fn success() -> Html<String> {
    page(
        "You're all set",
        "Your payment is being confirmed. Head back to Solis — your plan activates automatically within a minute.",
    )
}

pub async fn cancelled() -> Html<String> {
    page(
        "Checkout cancelled",
        "No payment was taken. You can close this tab and return to Solis.",
    )
}

pub async fn returned() -> Html<String> {
    page(
        "Billing updated",
        "You can close this tab and return to Solis.",
    )
}

#[derive(serde::Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct HistoryRow {
    id: String,
    provider: String,
    kind: String,
    plan: Option<String>,
    amount_cents: Option<i64>,
    currency: Option<String>,
    status: String,
    created_at: i64,
}

pub async fn history(State(state): State<SharedState>, auth: AuthUser) -> ApiResult<Json<Value>> {
    let events: Vec<HistoryRow> = sqlx::query_as(
        "SELECT id, provider, kind, plan, amount_cents, currency, status, created_at FROM billing_events \
         WHERE user_id = ? AND kind IN ('payment', 'payment_failed', 'refund', 'manual_grant') \
         ORDER BY created_at DESC LIMIT 50",
    )
    .bind(&auth.user.id)
    .fetch_all(&state.db)
    .await?;
    let invoices = match (&auth.user.stripe_customer_id, stripe::configured(&state)) {
        (Some(customer), true) => {
            stripe::invoices_for(&state, customer)
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!("could not load invoices: {error}");
                    Vec::new()
                })
        }
        _ => Vec::new(),
    };
    Ok(Json(json!({ "events": events, "invoices": invoices })))
}
