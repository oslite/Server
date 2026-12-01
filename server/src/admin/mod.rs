pub mod ai;
pub mod assets;
pub mod audit;
pub mod auth;
pub mod billing;
pub mod dashboard;
pub mod rbac;
pub mod security;
pub mod session;
pub mod system;
pub mod totp;
pub mod users;
pub mod vault;

use axum::middleware;
use axum::routing::{delete, get, patch, post};
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::SqlitePool;

use crate::db::now_millis;
use crate::error::{ApiError, ApiResult};
use crate::plans::{DAY_MS, HOUR_MS};
use crate::state::SharedState;

pub fn router(state: SharedState) -> Router<SharedState> {
    let guarded = Router::new()
        .route("/auth/session", get(auth::current_session))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/mfa", post(auth::verify_mfa))
        .route("/auth/enrol", post(auth::start_enrolment))
        .route("/auth/enrol/confirm", post(auth::confirm_enrolment))
        .route("/auth/password", post(auth::change_password))
        .route(
            "/auth/recovery-codes",
            post(auth::regenerate_recovery_codes),
        )
        .route("/auth/sessions", get(auth::my_sessions))
        .route("/auth/sessions/:id", delete(auth::revoke_my_session))
        .route("/dashboard", get(dashboard::overview))
        .route("/users", get(users::search))
        .route("/users/:id", get(users::profile).delete(users::delete_user))
        .route("/users/:id/invoices", get(users::invoices))
        .route("/users/:id/status", post(users::set_status))
        .route("/users/:id/sessions/revoke", post(users::revoke_sessions))
        .route(
            "/users/:id/devices/:device/revoke",
            post(users::revoke_device),
        )
        .route(
            "/users/:id/devices/:device/restore",
            post(users::restore_device),
        )
        .route("/users/:id/plan", post(users::change_plan))
        .route(
            "/users/:id/subscription/cancel",
            post(users::cancel_subscription),
        )
        .route("/users/:id/refund", post(users::refund))
        .route("/users/:id/usage/reset", post(users::reset_usage))
        .route(
            "/users/:id/password-reset",
            post(users::send_password_reset),
        )
        .route("/billing/summary", get(billing::summary))
        .route("/billing/events", get(billing::events))
        .route("/billing/subscriptions", get(billing::subscriptions))
        .route("/billing/crypto-orders", get(billing::crypto_orders))
        .route(
            "/plans",
            get(billing::list_plans).post(billing::create_plan),
        )
        .route("/plans/:id", patch(billing::update_plan))
        .route("/ai/analytics", get(ai::analytics))
        .route("/ai/conversations", get(ai::conversations))
        .route("/ai/models", get(ai::list_models).post(ai::create_model))
        .route("/ai/models/:id", patch(ai::update_model))
        .route("/ai/models/:id/default", post(ai::make_default))
        .route("/ai/health", post(ai::health_check))
        .route("/security/overview", get(security::overview))
        .route("/security/events", get(security::events))
        .route("/security/ip/:ip", get(security::ip_lookup))
        .route("/security/devices", get(security::devices))
        .route("/audit", get(system::audit_log))
        .route("/audit/verify", get(system::verify_audit))
        .route("/system", get(system::overview))
        .route("/system/roles", get(system::roles))
        .route(
            "/system/settings",
            get(system::settings).put(system::update_settings),
        )
        .route(
            "/system/admins",
            get(system::list_admins).post(system::create_admin),
        )
        .route("/system/admins/:id", patch(system::update_admin))
        .route(
            "/system/admins/:id/reset-password",
            post(system::reset_admin_password),
        )
        .route(
            "/system/admins/:id/reset-mfa",
            post(system::reset_admin_mfa),
        )
        .route(
            "/system/admins/:id/sessions/revoke",
            post(system::revoke_admin_sessions),
        )
        .route_layer(middleware::from_fn_with_state(state, session::guard));
    Router::new()
        .route("/auth/login", post(auth::login))
        .merge(guarded)
        .fallback(|| async { ApiError::NotFound("That admin endpoint doesn't exist.".into()) })
}

pub fn require_reason(reason: Option<&str>) -> ApiResult<String> {
    let reason = reason.unwrap_or_default().trim();
    if reason.chars().count() < 3 {
        return Err(ApiError::Validation(
            "Add a short reason. It is kept in the audit log.".into(),
        ));
    }
    Ok(reason.chars().take(500).collect())
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageQuery {
    pub page: Option<i64>,
    pub page_size: Option<i64>,
}

pub struct Paging {
    pub page: i64,
    pub page_size: i64,
}

impl Paging {
    pub fn new(page: Option<i64>, page_size: Option<i64>) -> Paging {
        Paging {
            page: page.unwrap_or(1).clamp(1, 100_000),
            page_size: page_size.unwrap_or(25).clamp(5, 100),
        }
    }

    pub fn from_query(query: &PageQuery) -> Paging {
        Paging::new(query.page, query.page_size)
    }

    pub fn offset(&self) -> i64 {
        (self.page - 1) * self.page_size
    }

    pub fn wrap(&self, total: i64, items: Value) -> Value {
        json!({
            "items": items,
            "page": self.page,
            "pageSize": self.page_size,
            "total": total,
            "pages": ((total + self.page_size - 1) / self.page_size).max(1),
        })
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct RangeQuery {
    pub range: Option<String>,
    pub from: Option<i64>,
    pub to: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub from: i64,
    pub to: i64,
    pub bucket_ms: i64,
}

const WEEK_MS: i64 = 7 * DAY_MS;
const MAX_BUCKETS: i64 = 400;

pub fn bucket_for(span: i64) -> i64 {
    let bucket = if span <= 2 * DAY_MS {
        HOUR_MS
    } else if span <= 120 * DAY_MS {
        DAY_MS
    } else {
        WEEK_MS
    };
    let mut bucket = bucket;
    while span / bucket > MAX_BUCKETS {
        bucket *= 2;
    }
    bucket
}

pub fn resolve_range(query: &RangeQuery, now: i64, earliest: i64) -> ApiResult<Range> {
    let today = now - now.rem_euclid(DAY_MS);
    let (from, to) = match query.range.as_deref().unwrap_or("30d") {
        "today" => (today, now),
        "7d" => (now - 7 * DAY_MS, now),
        "30d" => (now - 30 * DAY_MS, now),
        "90d" => (now - 90 * DAY_MS, now),
        "all" => (earliest.min(now - DAY_MS), now),
        "custom" => {
            let (Some(from), Some(to)) = (query.from, query.to) else {
                return Err(ApiError::Validation("Choose a start and end date.".into()));
            };
            if from >= to {
                return Err(ApiError::Validation(
                    "The start date must be before the end date.".into(),
                ));
            }
            if to - from > 3 * 366 * DAY_MS {
                return Err(ApiError::Validation(
                    "Custom ranges can cover at most three years.".into(),
                ));
            }
            (from, to.min(now))
        }
        _ => {
            return Err(ApiError::Validation(
                "That date range isn't supported.".into(),
            ))
        }
    };
    let from = from.max(0);
    let to = to.max(from + 1);
    Ok(Range {
        from,
        to,
        bucket_ms: bucket_for(to - from),
    })
}

pub async fn range_from(pool: &SqlitePool, query: &RangeQuery) -> ApiResult<Range> {
    let earliest: Option<i64> = sqlx::query_scalar("SELECT MIN(created_at) FROM users")
        .fetch_one(pool)
        .await?;
    resolve_range(query, now_millis(), earliest.unwrap_or_else(now_millis))
}

pub fn fill_series(range: &Range, points: &[(i64, f64)]) -> Value {
    let count = ((range.to - range.from) / range.bucket_ms + 1).clamp(1, MAX_BUCKETS + 1);
    let mut values = vec![0.0; count as usize];
    for (bucket, value) in points {
        if (0..count).contains(bucket) {
            values[*bucket as usize] += value;
        }
    }
    Value::Array(
        values
            .into_iter()
            .enumerate()
            .map(|(index, value)| json!({ "t": range.from + index as i64 * range.bucket_ms, "v": value }))
            .collect(),
    )
}

pub async fn instrumented_since(pool: &SqlitePool) -> ApiResult<Option<i64>> {
    Ok(sqlx::query_scalar(
        "SELECT CAST(strftime('%s', installed_on) AS INTEGER) * 1000 FROM _sqlx_migrations WHERE version = 20261203000000",
    )
    .fetch_optional(pool)
    .await
    .unwrap_or(None))
}

pub fn like_pattern(text: &str) -> String {
    let escaped: String = text
        .chars()
        .flat_map(|c| match c {
            '%' | '_' | '\\' => vec!['\\', c],
            _ => vec![c],
        })
        .collect();
    format!("%{escaped}%")
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_764_460_800_000 + 15 * HOUR_MS;

    #[test]
    fn presets_resolve() {
        let query = |range: &str| RangeQuery {
            range: Some(range.into()),
            ..RangeQuery::default()
        };
        let today = resolve_range(&query("today"), NOW, 0).unwrap();
        assert_eq!(today.from, 1_764_460_800_000);
        assert_eq!(today.bucket_ms, HOUR_MS);
        let week = resolve_range(&query("7d"), NOW, 0).unwrap();
        assert_eq!(week.to - week.from, 7 * DAY_MS);
        assert_eq!(week.bucket_ms, DAY_MS);
        let all = resolve_range(&query("all"), NOW, NOW - 400 * DAY_MS).unwrap();
        assert_eq!(all.bucket_ms, WEEK_MS);
        assert!(resolve_range(&query("forever"), NOW, 0).is_err());
    }

    #[test]
    fn custom_ranges_are_checked() {
        let custom = |from, to| RangeQuery {
            range: Some("custom".into()),
            from: Some(from),
            to: Some(to),
        };
        assert!(resolve_range(&custom(NOW, NOW - 1), NOW, 0).is_err());
        assert!(resolve_range(&custom(0, NOW), NOW, 0).is_err());
        let ok = resolve_range(&custom(NOW - DAY_MS, NOW + DAY_MS), NOW, 0).unwrap();
        assert_eq!(ok.to, NOW);
    }

    #[test]
    fn series_fill_gaps_with_zero() {
        let range = Range {
            from: 0,
            to: 3 * DAY_MS,
            bucket_ms: DAY_MS,
        };
        let series = fill_series(&range, &[(1, 2.0), (3, 5.0), (9, 1.0)]);
        let values: Vec<f64> = series
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["v"].as_f64().unwrap())
            .collect();
        assert_eq!(values, vec![0.0, 2.0, 0.0, 5.0]);
    }

    #[test]
    fn bucket_count_is_bounded() {
        assert!((3 * 366 * DAY_MS) / bucket_for(3 * 366 * DAY_MS) <= MAX_BUCKETS);
    }

    #[test]
    fn like_patterns_escape_wildcards() {
        assert_eq!(like_pattern("50%_off"), "%50\\%\\_off%");
    }

    #[test]
    fn reasons_are_required() {
        assert!(require_reason(None).is_err());
        assert!(require_reason(Some("  ")).is_err());
        assert_eq!(
            require_reason(Some(" refund requested ")).unwrap(),
            "refund requested"
        );
    }
}
