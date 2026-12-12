//! Structured Error Architecture (rust-101 Ch.26, 28 + rust-advance Ch.21).
//!
//! - แยก Domain/Application Error แบบมีโครงสร้างชัดเจนด้วย `thiserror`
//! - มี `is_retryable()` เพื่อแยก transient error (timeout/rate-limit/db-busy) ออกจาก permanent error
//! - แปลงเป็น HTTP JSON envelope ผ่าน `axum::response::IntoResponse` โดยไม่รั่ว internal details

use std::fmt::Write as _;

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use thiserror::Error;
use utoipa::ToSchema;

pub type AppResult<T> = Result<T, AppError>;

/// Structured Error ประจำทั้งระบบ API
#[derive(Debug, Error)]
pub enum AppError {
    #[error("validation error: {0}")]
    Validation(String),

    #[error("unauthorized: {0}")]
    Unauthorized(String),

    #[error("invalid webhook signature")]
    InvalidWebhookSignature,

    #[error("forbidden: {0}")]
    Forbidden(String),

    #[error("{resource} '{id}' was not found")]
    NotFound { resource: &'static str, id: String },

    #[error("conflict ({code}): {message}")]
    Conflict { code: &'static str, message: String },

    #[error("rate limit exceeded, retry after {retry_after_secs}s")]
    TooManyRequests { retry_after_secs: u64 },

    #[error("payment provider '{provider}' error: {message}")]
    PaymentProvider {
        provider: &'static str,
        message: String,
        retryable: bool,
    },

    #[error("database error")]
    Database(#[from] sqlx::Error),

    #[error("internal server error")]
    Internal(#[from] anyhow::Error),
}

impl AppError {
    pub fn validation(msg: impl Into<String>) -> Self {
        Self::Validation(msg.into())
    }

    pub fn unauthorized(msg: impl Into<String>) -> Self {
        Self::Unauthorized(msg.into())
    }

    pub fn forbidden(msg: impl Into<String>) -> Self {
        Self::Forbidden(msg.into())
    }

    pub fn not_found(resource: &'static str, id: impl Into<String>) -> Self {
        Self::NotFound {
            resource,
            id: id.into(),
        }
    }

    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::Conflict {
            code,
            message: message.into(),
        }
    }

    /// แยก transient error (client/worker สามารถ retry ได้) ออกจาก permanent error (บท 21 rust-advance)
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::TooManyRequests { .. } => true,
            Self::PaymentProvider { retryable, .. } => *retryable,
            Self::Database(err) => is_sqlite_transient(err),
            Self::Validation(_)
            | Self::Unauthorized(_)
            | Self::InvalidWebhookSignature
            | Self::Forbidden(_)
            | Self::NotFound { .. }
            | Self::Conflict { .. }
            | Self::Internal(_) => false,
        }
    }

    pub fn error_code(&self) -> &'static str {
        match self {
            Self::Validation(_) => "VALIDATION_ERROR",
            Self::Unauthorized(_) => "UNAUTHORIZED",
            Self::InvalidWebhookSignature => "INVALID_WEBHOOK_SIGNATURE",
            Self::Forbidden(_) => "FORBIDDEN",
            Self::NotFound { .. } => "NOT_FOUND",
            Self::Conflict { code, .. } => code,
            Self::TooManyRequests { .. } => "RATE_LIMIT_EXCEEDED",
            Self::PaymentProvider { .. } => "PAYMENT_PROVIDER_ERROR",
            Self::Database(_) => "DATABASE_ERROR",
            Self::Internal(_) => "INTERNAL_ERROR",
        }
    }

    pub fn status_code(&self) -> StatusCode {
        match self {
            Self::Validation(_) => StatusCode::BAD_REQUEST,
            Self::Unauthorized(_) | Self::InvalidWebhookSignature => StatusCode::UNAUTHORIZED,
            Self::Forbidden(_) => StatusCode::FORBIDDEN,
            Self::NotFound { .. } => StatusCode::NOT_FOUND,
            Self::Conflict { .. } => StatusCode::CONFLICT,
            Self::TooManyRequests { .. } => StatusCode::TOO_MANY_REQUESTS,
            Self::PaymentProvider { .. } => StatusCode::BAD_GATEWAY,
            Self::Database(err) if is_sqlite_transient(err) => StatusCode::SERVICE_UNAVAILABLE,
            Self::Database(_) | Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// ข้อความที่ปลอดภัยในการส่งกลับให้ client (ไม่เปิดเผย SQL หรือ stack trace ภายใน)
    pub fn public_message(&self) -> String {
        match self {
            Self::Validation(msg) | Self::Unauthorized(msg) | Self::Forbidden(msg) => msg.clone(),
            Self::InvalidWebhookSignature => "Invalid webhook HMAC signature".to_string(),
            Self::NotFound { resource, id } => format!("{resource} '{id}' not found"),
            Self::Conflict { message, .. } => message.clone(),
            Self::TooManyRequests { retry_after_secs } => {
                format!("Too many requests; retry after {retry_after_secs} seconds")
            }
            Self::PaymentProvider {
                provider, message, ..
            } => format!("Payment provider '{provider}' rejected request: {message}"),
            Self::Database(err) if is_sqlite_transient(err) => {
                "Database temporarily busy; please retry".to_string()
            }
            Self::Database(_) | Self::Internal(_) => "An internal server error occurred".to_string(),
        }
    }
}

fn is_sqlite_transient(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::PoolTimedOut => true,
        sqlx::Error::Database(db_err) => {
            matches!(db_err.code().as_deref(), Some("5" | "6" | "261" | "517"))
        }
        _ => false,
    }
}

/// โครงสร้าง JSON Error Response มาตรฐานทุก endpoint
#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

/// พิมพ์ Error Chain โดยไล่ตาม `std::error::Error::source()` (rust-advance Ch.21)
pub fn format_error_chain(err: &(dyn std::error::Error + 'static)) -> String {
    let mut out = format!("{err}");
    let mut current = err.source();
    let mut depth = 1usize;
    while let Some(cause) = current {
        let _ = write!(out, " | caused_by[{depth}]: {cause}");
        current = cause.source();
        depth += 1;
    }
    out
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = self.status_code();
        if status.is_server_error() {
            let chain = format_error_chain(&self);
            tracing::error!(
                error_code = self.error_code(),
                retryable = self.is_retryable(),
                error_chain = %chain,
                "request failed with server error"
            );
        } else {
            tracing::warn!(
                status = %status,
                error_code = self.error_code(),
                message = %self,
                "request rejected"
            );
        }

        let body = ErrorEnvelope {
            error: ErrorBody {
                code: self.error_code().to_string(),
                message: self.public_message(),
                retryable: self.is_retryable(),
            },
        };

        (status, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_retryable_classification() {
        assert!(AppError::TooManyRequests { retry_after_secs: 5 }.is_retryable());
        assert!(
            AppError::PaymentProvider {
                provider: "promptpay",
                message: "gateway timeout".into(),
                retryable: true,
            }
            .is_retryable()
        );
        assert!(!AppError::validation("bad input").is_retryable());
        assert!(!AppError::InvalidWebhookSignature.is_retryable());
        assert_eq!(
            AppError::InvalidWebhookSignature.status_code(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[test]
    fn test_internal_error_hides_details() {
        let err = AppError::Internal(anyhow::anyhow!("secret db password leaked"));
        assert!(!err.public_message().contains("password"));
        assert_eq!(err.status_code(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(format_error_chain(&err).contains("secret db password leaked"));
    }
}
