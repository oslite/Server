use std::env;

#[derive(Clone, Debug)]
pub struct StripeConfig {
    pub secret_key: String,
    pub webhook_secret: String,
    pub price_basic: Option<String>,
    pub price_enterprise: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PayPalConfig {
    pub client_id: String,
    pub client_secret: String,
    pub webhook_id: String,
    pub plan_basic: Option<String>,
    pub plan_enterprise: Option<String>,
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
    pub usage_share: f64,
    pub stripe: Option<StripeConfig>,
    pub paypal: Option<PayPalConfig>,
    pub nowpayments: Option<NowPaymentsConfig>,
    pub smtp: Option<SmtpConfig>,
    pub download_repo: Option<String>,
    pub attachments: crate::workspace::extract::Limits,
}

fn valid_repo(repo: &str) -> bool {
    let mut parts = repo.split('/');
    let valid = |part: Option<&str>| {
        part.is_some_and(|part| {
            !part.is_empty()
                && part.len() <= 100
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
                && part != "."
                && part != ".."
        })
    };
    valid(parts.next()) && valid(parts.next()) && parts.next().is_none()
}

fn var(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

const MEGABYTE: u64 = 1024 * 1024;

fn number(name: &str, default: u64, min: u64, max: u64) -> u64 {
    var(name)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(default)
        .clamp(min, max)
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

        let stripe = match (var("STRIPE_SECRET_KEY"), var("STRIPE_WEBHOOK_SECRET")) {
            (Some(secret_key), Some(webhook_secret)) => Some(StripeConfig {
                secret_key,
                webhook_secret,
                price_basic: var("STRIPE_PRICE_BASIC"),
                price_enterprise: var("STRIPE_PRICE_ENTERPRISE"),
            }),
            _ => None,
        };

        let paypal = match (
            var("PAYPAL_CLIENT_ID"),
            var("PAYPAL_CLIENT_SECRET"),
            var("PAYPAL_WEBHOOK_ID"),
        ) {
            (Some(client_id), Some(client_secret), Some(webhook_id)) => {
                let live = var("PAYPAL_MODE").is_some_and(|mode| mode.eq_ignore_ascii_case("live"));
                Some(PayPalConfig {
                    client_id,
                    client_secret,
                    webhook_id,
                    plan_basic: var("PAYPAL_PLAN_BASIC"),
                    plan_enterprise: var("PAYPAL_PLAN_ENTERPRISE"),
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
            usage_share,
            stripe,
            paypal,
            nowpayments,
            smtp,
            download_repo: var("DOWNLOAD_REPO").filter(|repo| valid_repo(repo)),
            attachments: crate::workspace::extract::Limits::new(
                number("ATTACHMENT_MAX_MB", 25, 1, 100) * MEGABYTE,
                number("ATTACHMENT_MAX_ARCHIVE_FILES", 5000, 10, 50_000) as usize,
                number("ATTACHMENT_MAX_UNPACKED_MB", 300, 10, 2000) * MEGABYTE,
            ),
        })
    }
}
