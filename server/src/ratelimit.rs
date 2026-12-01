use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::HeaderMap;

use crate::error::ApiError;

#[derive(Clone, Copy)]
pub struct Rule {
    pub name: &'static str,
    pub limit: usize,
    pub window: Duration,
}

pub const LOGIN_PER_IP: Rule = Rule {
    name: "login-ip",
    limit: 30,
    window: Duration::from_secs(10 * 60),
};
pub const LOGIN_PER_EMAIL: Rule = Rule {
    name: "login-email",
    limit: 10,
    window: Duration::from_secs(10 * 60),
};
pub const REGISTER_PER_IP: Rule = Rule {
    name: "register-ip",
    limit: 10,
    window: Duration::from_secs(60 * 60),
};
pub const RESET_REQUEST_PER_IP: Rule = Rule {
    name: "reset-request-ip",
    limit: 10,
    window: Duration::from_secs(60 * 60),
};
pub const CODE_PER_IP: Rule = Rule {
    name: "code-ip",
    limit: 30,
    window: Duration::from_secs(10 * 60),
};
pub const UPLOADS_PER_USER: Rule = Rule {
    name: "uploads-user",
    limit: 120,
    window: Duration::from_secs(10 * 60),
};
pub const CHECKOUT_PER_USER: Rule = Rule {
    name: "checkout-user",
    limit: 20,
    window: Duration::from_secs(10 * 60),
};

pub const ADMIN_LOGIN_PER_IP: Rule = Rule {
    name: "admin-login-ip",
    limit: 10,
    window: Duration::from_secs(15 * 60),
};
pub const ADMIN_LOGIN_PER_EMAIL: Rule = Rule {
    name: "admin-login-email",
    limit: 6,
    window: Duration::from_secs(15 * 60),
};
pub const ADMIN_CODE_PER_SESSION: Rule = Rule {
    name: "admin-code-session",
    limit: 6,
    window: Duration::from_secs(10 * 60),
};
pub const ADMIN_ACTIONS_PER_ADMIN: Rule = Rule {
    name: "admin-actions",
    limit: 120,
    window: Duration::from_secs(60),
};

const LONGEST_WINDOW: Duration = Duration::from_secs(60 * 60);

#[derive(Default)]
pub struct RateLimiter {
    buckets: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl RateLimiter {
    pub fn hit(&self, rule: Rule, subject: &str) -> Result<(), ApiError> {
        self.hit_at(rule, subject, Instant::now())
    }

    fn hit_at(&self, rule: Rule, subject: &str, now: Instant) -> Result<(), ApiError> {
        let Ok(mut buckets) = self.buckets.lock() else {
            return Ok(());
        };
        let bucket = buckets
            .entry(format!("{}:{}", rule.name, subject.to_ascii_lowercase()))
            .or_default();
        while bucket
            .front()
            .is_some_and(|first| now.duration_since(*first) >= rule.window)
        {
            bucket.pop_front();
        }
        if bucket.len() >= rule.limit {
            let retry = bucket
                .front()
                .map(|first| rule.window.saturating_sub(now.duration_since(*first)))
                .unwrap_or(rule.window);
            let minutes = retry.as_secs().div_ceil(60).max(1);
            return Err(ApiError::RateLimited(format!(
                "Too many attempts. Try again in {minutes} minute{}.",
                if minutes == 1 { "" } else { "s" }
            )));
        }
        bucket.push_back(now);
        Ok(())
    }

    pub fn prune(&self) {
        let now = Instant::now();
        if let Ok(mut buckets) = self.buckets.lock() {
            buckets.retain(|_, bucket| {
                bucket
                    .back()
                    .is_some_and(|last| now.duration_since(*last) < LONGEST_WINDOW)
            });
        }
    }
}

pub fn client_ip(headers: &HeaderMap) -> String {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };
    header("x-real-ip")
        .map(str::to_string)
        .or_else(|| {
            header("x-forwarded-for")
                .and_then(|value| value.rsplit(',').next())
                .map(|value| value.trim().to_string())
        })
        .filter(|ip| ip.len() <= 64)
        .unwrap_or_else(|| "unknown".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_after_the_limit_and_recovers() {
        let limiter = RateLimiter::default();
        let rule = Rule {
            name: "test",
            limit: 3,
            window: Duration::from_secs(60),
        };
        let start = Instant::now();
        for _ in 0..3 {
            assert!(limiter.hit_at(rule, "1.2.3.4", start).is_ok());
        }
        assert!(limiter.hit_at(rule, "1.2.3.4", start).is_err());
        assert!(limiter.hit_at(rule, "5.6.7.8", start).is_ok());
        assert!(limiter
            .hit_at(rule, "1.2.3.4", start + Duration::from_secs(61))
            .is_ok());
    }

    #[test]
    fn prefers_the_proxy_supplied_address() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "9.9.9.9, 1.1.1.1".parse().unwrap());
        assert_eq!(client_ip(&headers), "1.1.1.1");
        headers.insert("x-real-ip", "2.2.2.2".parse().unwrap());
        assert_eq!(client_ip(&headers), "2.2.2.2");
        assert_eq!(client_ip(&HeaderMap::new()), "unknown");
    }
}
