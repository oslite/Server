use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("{0}")]
    Validation(String),
    #[error("Incorrect email or password.")]
    InvalidCredentials,
    #[error("Your session has ended. Please sign in again.")]
    Unauthenticated,
    #[error("Please verify your email address to continue.")]
    EmailNotVerified,
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    AccountDisabled(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    PlanRequired(String),
    #[error("{message}")]
    UsageLimit {
        message: String,
        resets_at: Option<i64>,
    },
    #[error("{0}")]
    RateLimited(String),
    #[error("{0}")]
    Unavailable(String),
    #[error("{0}")]
    Upstream(String),
    #[error("Something went wrong on our side. Please try again.")]
    Database(#[from] sqlx::Error),
    #[error("Something went wrong on our side. Please try again.")]
    Internal(String),
}

impl ApiError {
    pub fn internal(error: impl std::fmt::Display) -> Self {
        ApiError::Internal(error.to_string())
    }

    pub fn is_unique_violation(&self) -> bool {
        matches!(self, ApiError::Database(sqlx::Error::Database(error)) if error.is_unique_violation())
    }

    fn parts(&self) -> (StatusCode, &'static str) {
        match self {
            ApiError::Validation(_) => (StatusCode::BAD_REQUEST, "validation"),
            ApiError::InvalidCredentials => (StatusCode::UNAUTHORIZED, "invalid_credentials"),
            ApiError::Unauthenticated => (StatusCode::UNAUTHORIZED, "unauthenticated"),
            ApiError::EmailNotVerified => (StatusCode::FORBIDDEN, "email_not_verified"),
            ApiError::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
            ApiError::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
            ApiError::AccountDisabled(_) => (StatusCode::FORBIDDEN, "account_disabled"),
            ApiError::Forbidden(_) => (StatusCode::FORBIDDEN, "forbidden"),
            ApiError::PlanRequired(_) => (StatusCode::PAYMENT_REQUIRED, "plan_required"),
            ApiError::UsageLimit { .. } => (StatusCode::TOO_MANY_REQUESTS, "usage_limit"),
            ApiError::RateLimited(_) => (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
            ApiError::Unavailable(_) => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
            ApiError::Upstream(_) => (StatusCode::BAD_GATEWAY, "upstream"),
            ApiError::Database(_) | ApiError::Internal(_) => {
                (StatusCode::INTERNAL_SERVER_ERROR, "internal")
            }
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match &self {
            ApiError::Database(error) => tracing::error!("database error: {error}"),
            ApiError::Internal(message) => tracing::error!("internal error: {message}"),
            _ => {}
        }
        let (status, code) = self.parts();
        let resets_at = match &self {
            ApiError::UsageLimit { resets_at, .. } => *resets_at,
            _ => None,
        };
        let body = json!({
            "error": { "code": code, "message": self.to_string(), "resetsAt": resets_at }
        });
        (status, Json(body)).into_response()
    }
}

pub type ApiResult<T> = Result<T, ApiError>;
