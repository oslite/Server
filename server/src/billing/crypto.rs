use std::collections::HashSet;
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::Json;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use qrcode::render::svg;
use qrcode::QrCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use super::nowpayments::{config, fulfil, API_BASE};
use super::provider_error;
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::plans::Plan;
use crate::ratelimit::CHECKOUT_PER_USER;
use crate::security::new_id;
use crate::state::{AuthUser, ServerState, SharedState};

const COIN_CACHE_TTL: Duration = Duration::from_secs(60 * 60);
const PAID_STATUSES: &[&str] = &["confirmed", "sending", "finished"];
const POPULAR: &[&str] = &[
    "btc",
    "eth",
    "usdttrc20",
    "usdterc20",
    "usdc",
    "sol",
    "ltc",
    "trx",
    "bnbbsc",
    "usdtbsc",
    "doge",
    "xrp",
    "ton",
    "usdtsol",
    "usdcsol",
    "matic",
    "dai",
    "bch",
    "ada",
    "xmr",
];

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoinView {
    pub code: String,
    pub name: String,
    pub ticker: String,
    pub network: Option<String>,
}

fn unavailable() -> ApiError {
    ApiError::Unavailable("Crypto payments are unavailable right now. Try again shortly.".into())
}

async fn get_json(state: &ServerState, path: &str) -> ApiResult<Value> {
    let nowpayments = config(state)?;
    let response = state
        .http
        .get(format!("{API_BASE}{path}"))
        .header("x-api-key", &nowpayments.api_key)
        .send()
        .await
        .map_err(|error| {
            tracing::warn!("nowpayments {path} failed: {error}");
            unavailable()
        })?;
    let status = response.status();
    let body: Value = response.json().await.unwrap_or_default();
    if !status.is_success() {
        tracing::warn!(
            "nowpayments {path} returned {status}: {}",
            provider_error(&body)
        );
        return Err(unavailable());
    }
    Ok(body)
}

fn network_label(network: &str) -> String {
    match network.to_ascii_lowercase().as_str() {
        "btc" => "Bitcoin".into(),
        "eth" => "Ethereum".into(),
        "trx" | "tron" => "TRON".into(),
        "bsc" | "bnbbsc" => "BNB Chain".into(),
        "sol" => "Solana".into(),
        "matic" | "polygon" => "Polygon".into(),
        "ton" => "TON".into(),
        "arbitrum" | "arb" => "Arbitrum".into(),
        "base" => "Base".into(),
        "op" | "optimism" => "Optimism".into(),
        "avaxc" | "avax" => "Avalanche".into(),
        "ltc" => "Litecoin".into(),
        "doge" => "Dogecoin".into(),
        "xrp" => "XRP Ledger".into(),
        other => other.to_ascii_uppercase(),
    }
}

fn ticker_for(code: &str) -> String {
    let lower = code.to_ascii_lowercase();
    for stable in ["usdt", "usdc", "dai"] {
        if lower.starts_with(stable) {
            return stable.to_ascii_uppercase();
        }
    }
    match lower.as_str() {
        "bnbbsc" => "BNB".into(),
        _ => lower.to_ascii_uppercase(),
    }
}

pub fn order_coins(mut coins: Vec<CoinView>) -> Vec<CoinView> {
    let rank = |code: &str| {
        POPULAR
            .iter()
            .position(|popular| *popular == code)
            .unwrap_or(usize::MAX)
    };
    coins.sort_by(|left, right| {
        rank(&left.code)
            .cmp(&rank(&right.code))
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });
    coins
}

async fn load_coins(state: &ServerState) -> ApiResult<Vec<CoinView>> {
    let selected: HashSet<String> = get_json(state, "/merchant/coins")
        .await
        .ok()
        .and_then(|body| body.get("selectedCurrencies").cloned())
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_ascii_lowercase)
        .collect();

    let catalog = get_json(state, "/full-currencies").await.ok();
    let mut coins: Vec<CoinView> = catalog
        .as_ref()
        .and_then(|body| body.get("currencies"))
        .and_then(Value::as_array)
        .map(|currencies| {
            currencies
                .iter()
                .filter(|currency| {
                    currency
                        .get("enable")
                        .and_then(Value::as_bool)
                        .unwrap_or(true)
                })
                .filter_map(|currency| {
                    let code = currency.get("code")?.as_str()?.to_ascii_lowercase();
                    if !selected.is_empty() && !selected.contains(&code) {
                        return None;
                    }
                    let name = currency
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| code.to_ascii_uppercase());
                    let network = currency
                        .get("network")
                        .and_then(Value::as_str)
                        .filter(|network| !network.is_empty())
                        .map(network_label);
                    Some(CoinView {
                        ticker: ticker_for(&code),
                        code,
                        name,
                        network,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    if coins.is_empty() {
        let fallback: Vec<String> = if selected.is_empty() {
            POPULAR.iter().map(|code| code.to_string()).collect()
        } else {
            selected.into_iter().collect()
        };
        coins = fallback
            .into_iter()
            .map(|code| CoinView {
                ticker: ticker_for(&code),
                name: code.to_ascii_uppercase(),
                code,
                network: None,
            })
            .collect();
    }
    Ok(order_coins(coins))
}

pub async fn coins(State(state): State<SharedState>, _auth: AuthUser) -> ApiResult<Json<Value>> {
    config(&state)?;
    let mut cache = state.crypto_coins.lock().await;
    if let Some((coins, loaded)) = cache.as_ref() {
        if loaded.elapsed() < COIN_CACHE_TTL {
            return Ok(Json(json!({ "coins": coins })));
        }
    }
    let coins = load_coins(&state).await?;
    *cache = Some((coins.clone(), Instant::now()));
    Ok(Json(json!({ "coins": coins })))
}

#[derive(Deserialize)]
pub struct CreateInput {
    plan: String,
    coin: String,
}

fn number_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Number(number) => Some(number.to_string()),
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

fn parse_time(value: Option<&Value>) -> Option<i64> {
    let text = value?.as_str()?;
    OffsetDateTime::parse(text, &Rfc3339)
        .ok()
        .map(|time| (time.unix_timestamp_nanos() / 1_000_000) as i64)
}

pub fn qr_data_uri(text: &str) -> Option<String> {
    let code = QrCode::new(text.as_bytes()).ok()?;
    let image = code
        .render::<svg::Color>()
        .min_dimensions(220, 220)
        .quiet_zone(true)
        .dark_color(svg::Color("#0b0b0b"))
        .light_color(svg::Color("#ffffff"))
        .build();
    Some(format!(
        "data:image/svg+xml;base64,{}",
        STANDARD.encode(image)
    ))
}

pub async fn create(
    State(state): State<SharedState>,
    auth: AuthUser,
    Json(input): Json<CreateInput>,
) -> ApiResult<Json<Value>> {
    let nowpayments = config(&state)?;
    if state.email_enabled() && !auth.user.email_verified {
        return Err(ApiError::EmailNotVerified);
    }
    state.limiter.hit(CHECKOUT_PER_USER, &auth.user.id)?;
    let plan =
        Plan::parse(&input.plan).ok_or_else(|| ApiError::Validation("Choose a plan.".into()))?;
    let coin = input.coin.trim().to_ascii_lowercase();
    if coin.is_empty() || coin.len() > 20 || !coin.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        return Err(ApiError::Validation("Choose a coin.".into()));
    }

    let order_id = new_id();
    let body = json!({
        "price_amount": plan.price_cents() as f64 / 100.0,
        "price_currency": "usd",
        "pay_currency": coin,
        "order_id": order_id,
        "order_description": format!("Solis {} — 30 days", plan.name()),
        "ipn_callback_url": format!("{}/webhooks/nowpayments", state.config.public_url),
        "is_fixed_rate": true,
    });
    let response = state
        .http
        .post(format!("{API_BASE}/payment"))
        .header("x-api-key", &nowpayments.api_key)
        .json(&body)
        .send()
        .await
        .map_err(|error| {
            tracing::warn!("nowpayments payment request failed: {error}");
            unavailable()
        })?;
    let status = response.status();
    let payment: Value = response.json().await.unwrap_or_default();
    if !status.is_success() {
        tracing::warn!(
            "nowpayments payment returned {status}: {}",
            provider_error(&payment)
        );
        let detail = format!(
            "{} {}",
            payment
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            payment
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
        )
        .to_ascii_lowercase();
        let ticker = ticker_for(&coin);
        return Err(
            if detail.contains("minimal") || detail.contains("too small") {
                ApiError::Validation(format!(
                    "{ticker} needs a larger payment than this plan. Pick another coin."
                ))
            } else if detail.contains("currency") {
                ApiError::Validation(format!(
                    "{ticker} isn't available right now. Pick another coin."
                ))
            } else {
                ApiError::Upstream(
                    "The payment couldn't be created. Try again or pick another coin.".into(),
                )
            },
        );
    }

    let payment_id = number_text(payment.get("payment_id"))
        .ok_or_else(|| ApiError::internal("payment has no id"))?;
    let address = payment
        .get("pay_address")
        .and_then(Value::as_str)
        .filter(|address| !address.is_empty())
        .ok_or_else(|| ApiError::internal("payment has no address"))?
        .to_string();
    let amount = number_text(payment.get("pay_amount"))
        .ok_or_else(|| ApiError::internal("payment has no amount"))?;

    db::insert_crypto_order(
        &state.db,
        &order_id,
        &auth.user.id,
        plan,
        plan.price_cents(),
    )
    .await?;
    db::set_crypto_payment_id(&state.db, &order_id, &payment_id).await?;

    let coins = state
        .crypto_coins
        .lock()
        .await
        .as_ref()
        .map(|(coins, _)| coins.clone());
    let known = coins
        .as_ref()
        .and_then(|coins| coins.iter().find(|entry| entry.code == coin).cloned());
    let extra_id = payment
        .get("payin_extra_id")
        .and_then(Value::as_str)
        .filter(|extra| !extra.is_empty())
        .map(str::to_string);

    Ok(Json(json!({
        "paymentId": payment_id,
        "plan": plan.as_str(),
        "coin": coin,
        "ticker": known.as_ref().map(|entry| entry.ticker.clone()).unwrap_or_else(|| ticker_for(&coin)),
        "coinName": known.as_ref().map(|entry| entry.name.clone()).unwrap_or_else(|| ticker_for(&coin)),
        "network": known.and_then(|entry| entry.network),
        "address": address,
        "extraId": extra_id,
        "amount": amount,
        "priceUsd": format!("{:.2}", plan.price_cents() as f64 / 100.0),
        "expiresAt": parse_time(payment.get("expiration_estimate_date")),
        "status": payment.get("payment_status").and_then(Value::as_str).unwrap_or("waiting"),
        "qr": qr_data_uri(&address),
    })))
}

pub async fn status(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(payment_id): Path<String>,
) -> ApiResult<Json<Value>> {
    if payment_id.is_empty()
        || payment_id.len() > 40
        || !payment_id.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        return Err(ApiError::NotFound("That payment wasn't found.".into()));
    }
    let order = db::crypto_order_for_payment(&state.db, &auth.user.id, &payment_id)
        .await?
        .ok_or_else(|| ApiError::NotFound("That payment wasn't found.".into()))?;
    let payment = get_json(&state, &format!("/payment/{payment_id}")).await?;
    let payment_status = payment
        .get("payment_status")
        .and_then(Value::as_str)
        .unwrap_or("waiting")
        .to_string();
    if PAID_STATUSES.contains(&payment_status.as_str()) && order.status == "pending" {
        fulfil(&state, &order.id, &payment).await?;
    }
    let user = db::user_by_id(&state.db, &auth.user.id)
        .await?
        .ok_or(ApiError::Unauthenticated)?;
    let plan_active = db::crypto_order(&state.db, &order.id)
        .await?
        .is_some_and(|order| order.status == "paid")
        && user.active_plan().is_some();
    Ok(Json(json!({
        "status": payment_status,
        "amount": number_text(payment.get("pay_amount")),
        "amountPaid": number_text(payment.get("actually_paid")).unwrap_or_else(|| "0".into()),
        "planActive": plan_active,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_popular_coins_first() {
        let coin = |code: &str, name: &str| CoinView {
            code: code.into(),
            name: name.into(),
            ticker: ticker_for(code),
            network: None,
        };
        let ordered = order_coins(vec![
            coin("zec", "Zcash"),
            coin("eth", "Ethereum"),
            coin("aave", "Aave"),
            coin("btc", "Bitcoin"),
        ]);
        let codes: Vec<&str> = ordered.iter().map(|coin| coin.code.as_str()).collect();
        assert_eq!(codes, ["btc", "eth", "aave", "zec"]);
    }

    #[test]
    fn derives_tickers() {
        assert_eq!(ticker_for("usdttrc20"), "USDT");
        assert_eq!(ticker_for("USDCSOL"), "USDC");
        assert_eq!(ticker_for("bnbbsc"), "BNB");
        assert_eq!(ticker_for("btc"), "BTC");
    }

    #[test]
    fn renders_a_qr_code() {
        let uri = qr_data_uri("bc1qexampleaddress0000000000000000000000").unwrap();
        assert!(uri.starts_with("data:image/svg+xml;base64,"));
    }
}
