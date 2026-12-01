use std::convert::Infallible;

use axum::async_trait;
use axum::extract::FromRequestParts;
use axum::http::header::USER_AGENT;
use axum::http::request::Parts;
use axum::http::HeaderMap;

use crate::ratelimit::client_ip;

const MAX_USER_AGENT: usize = 200;
const DEVICE_HEADER: &str = "x-solis-device";

#[derive(Clone, Debug, Default)]
pub struct ClientInfo {
    pub ip: String,
    pub user_agent: String,
    pub device_id: Option<String>,
}

impl ClientInfo {
    pub fn from_headers(headers: &HeaderMap) -> ClientInfo {
        let user_agent = headers
            .get(USER_AGENT)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .chars()
            .take(MAX_USER_AGENT)
            .collect();
        let device_id = headers
            .get(DEVICE_HEADER)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| valid_device_id(value))
            .map(str::to_string);
        ClientInfo {
            ip: client_ip(headers),
            user_agent,
            device_id,
        }
    }

    pub fn device_label(&self) -> String {
        describe_user_agent(&self.user_agent)
    }
}

pub fn valid_device_id(value: &str) -> bool {
    (16..=64).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

pub fn describe_user_agent(agent: &str) -> String {
    let lower = agent.to_ascii_lowercase();
    let os = if lower.contains("windows") {
        "Windows"
    } else if lower.contains("mac") || lower.contains("darwin") {
        "macOS"
    } else if lower.contains("android") {
        "Android"
    } else if lower.contains("iphone") || lower.contains("ipad") || lower.contains("ios") {
        "iOS"
    } else if lower.contains("linux") {
        "Linux"
    } else {
        "Unknown OS"
    };
    let client = if lower.starts_with("solis/") {
        "Solis app"
    } else if lower.contains("edg/") {
        "Edge"
    } else if lower.contains("chrome/") {
        "Chrome"
    } else if lower.contains("firefox/") {
        "Firefox"
    } else if lower.contains("safari/") {
        "Safari"
    } else if agent.is_empty() {
        "Unknown client"
    } else {
        "Other client"
    };
    format!("{client} · {os}")
}

#[async_trait]
impl<S: Send + Sync> FromRequestParts<S> for ClientInfo {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Infallible> {
        Ok(ClientInfo::from_headers(&parts.headers))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_common_agents() {
        assert_eq!(
            describe_user_agent("Solis/1.0.0 (windows; x86_64)"),
            "Solis app · Windows"
        );
        assert_eq!(
            describe_user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0) AppleWebKit/605 Version/17 Safari/605"),
            "Safari · macOS"
        );
        assert_eq!(describe_user_agent(""), "Unknown client · Unknown OS");
    }

    #[test]
    fn accepts_only_random_style_device_ids() {
        assert!(valid_device_id("0b6c1f5e-8f6a-4f1e-9b7e-2a1d3c4b5a69"));
        assert!(!valid_device_id("short"));
        assert!(!valid_device_id("has spaces in it but long enough"));
    }
}
