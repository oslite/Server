use std::env;

#[derive(Clone, Debug)]
pub struct StripeConfig {
    pub secret_key: String,
    pub webhook_secret: String,
    pub price_basic: String,
    pub price_enterprise: String,
}

#[derive(Clone, Debug)]
pub struct PayPalConfig {
    pub client_id: String,
    pub client_secret: String,
    pub webhook_id: String,
    pub plan_basic: String,
    pub plan_enterprise: String,
    pub api_base: String,
}

#[derive(Clone, Debug)]
pub struct NowPaymentsConfig {
    pub api_key: String,
    pub ipn_secret: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmtpSecurity {
    Tls,
    StartTls,
}

#[derive(Clone, Debug)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub from: String,
    pub security: SmtpSecurity,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub port: u16,
    pub database_url: String,
    pub public_url: String,
    pub auth_secret: String,
    pub anthropic_key: String,
    pub anthropic_base_url: String,
    pub model: String,
    pub usage_share: f64,
    pub stripe: Option<StripeConfig>,
    pub paypal: Option<PayPalConfig>,
    pub nowpayments: Option<NowPaymentsConfig>,
    pub smtp: Option<SmtpConfig>,
}

fn var(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn required(name: &str) -> Result<String, String> {
    var(name).ok_or_else(|| format!("{name} must be set"))
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        let auth_secret = required("AUTH_SECRET")?;
        if auth_secret.len() < 32 {
            return Err("AUTH_SECRET must be at least 32 characters".into());
        }
        let public_url = required("PUBLIC_URL")?.trim_end_matches('/').to_string();
        let usage_share = var("USAGE_SHARE")
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|share| *share > 0.0 && *share <= 1.0)
            .unwrap_or(0.6);

        let stripe = match (
            var("STRIPE_SECRET_KEY"),
            var("STRIPE_WEBHOOK_SECRET"),
            var("STRIPE_PRICE_BASIC"),
            var("STRIPE_PRICE_ENTERPRISE"),
        ) {
            (Some(secret_key), Some(webhook_secret), Some(price_basic), Some(price_enterprise)) => {
                Some(StripeConfig {
                    secret_key,
                    webhook_secret,
                    price_basic,
                    price_enterprise,
                })
            }
            _ => None,
        };

        let paypal = match (
            var("PAYPAL_CLIENT_ID"),
            var("PAYPAL_CLIENT_SECRET"),
            var("PAYPAL_WEBHOOK_ID"),
            var("PAYPAL_PLAN_BASIC"),
            var("PAYPAL_PLAN_ENTERPRISE"),
        ) {
            (
                Some(client_id),
                Some(client_secret),
                Some(webhook_id),
                Some(plan_basic),
                Some(plan_enterprise),
            ) => {
                let live = var("PAYPAL_MODE").is_some_and(|mode| mode.eq_ignore_ascii_case("live"));
                Some(PayPalConfig {
                    client_id,
                    client_secret,
                    webhook_id,
                    plan_basic,
                    plan_enterprise,
                    api_base: if live {
                        "https://api-m.paypal.com".into()
                    } else {
                        "https://api-m.sandbox.paypal.com".into()
                    },
                })
            }
            _ => None,
        };

        let nowpayments = match (var("NOWPAYMENTS_API_KEY"), var("NOWPAYMENTS_IPN_SECRET")) {
            (Some(api_key), Some(ipn_secret)) => Some(NowPaymentsConfig {
                api_key,
                ipn_secret,
            }),
            _ => None,
        };

        let smtp = match (
            var("SMTP_HOST"),
            var("SMTP_USERNAME"),
            var("SMTP_PASSWORD"),
            var("SMTP_FROM"),
        ) {
            (Some(host), Some(username), Some(password), Some(from)) => {
                let security = match var("SMTP_SECURITY").map(|value| value.to_lowercase()) {
                    Some(value) if value == "starttls" => SmtpSecurity::StartTls,
                    _ => SmtpSecurity::Tls,
                };
                let default_port = if security == SmtpSecurity::Tls {
                    465
                } else {
                    587
                };
                Some(SmtpConfig {
                    host,
                    port: var("SMTP_PORT")
                        .and_then(|port| port.parse().ok())
                        .unwrap_or(default_port),
                    username,
                    password,
                    from,
                    security,
                })
            }
            _ => None,
        };

        Ok(Self {
            port: var("PORT")
                .and_then(|port| port.parse().ok())
                .unwrap_or(8787),
            database_url: var("DATABASE_URL")
                .unwrap_or_else(|| "sqlite://data/solis.db?mode=rwc".into()),
            public_url,
            auth_secret,
            anthropic_key: required("ANTHROPIC_API_KEY")?,
            anthropic_base_url: var("ANTHROPIC_BASE_URL")
                .unwrap_or_else(|| "https://api.anthropic.com/v1".into())
                .trim_end_matches('/')
                .to_string(),
            model: var("AI_MODEL").unwrap_or_else(|| "claude-opus-4-6".into()),
            usage_share,
            stripe,
            paypal,
            nowpayments,
            smtp,
        })
    }
}
