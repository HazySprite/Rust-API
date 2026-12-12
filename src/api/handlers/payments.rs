//! Unified Payment & HMAC-SHA256 Webhook Handlers (`/api/v1/payments/*`).

use std::str::FromStr;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};

use crate::api::extractors::{AuthUser, IDEMPOTENCY_REPLAYED_HEADER, OptionalIdempotencyKey};
use crate::api::handlers::orders::PaginationQuery;
use crate::api::state::AppState;
use crate::domain::ids::PaymentId;
use crate::domain::payment::{Payment, PaymentMethod, WebhookPayload};
use crate::error::{AppError, AppResult, ErrorEnvelope};
use crate::services::payment_service::{CreatePaymentIntentRequest, WebhookAckResponse};

#[utoipa::path(
    post,
    path = "/api/v1/payments/intents",
    tag = "Payments",
    security(("bearer_auth" = [])),
    params(("Idempotency-Key" = Option<String>, Header, description = "Optional idempotency key")),
    request_body = CreatePaymentIntentRequest,
    responses(
        (status = 201, description = "Payment intent created with PromptPay QR / Card / Wallet checkout payload", body = Payment),
        (status = 200, description = "Idempotent replay", body = Payment),
        (status = 409, description = "Target not payable or hold expired", body = ErrorEnvelope)
    )
)]
pub async fn create_payment_intent(
    State(state): State<AppState>,
    auth: AuthUser,
    OptionalIdempotencyKey(idem_key): OptionalIdempotencyKey,
    Json(payload): Json<CreatePaymentIntentRequest>,
) -> AppResult<(StatusCode, HeaderMap, Json<Payment>)> {
    let outcome = state
        .payment
        .create_intent(&auth.user_id, auth.role, payload, idem_key.as_deref())
        .await?;

    let mut headers = HeaderMap::new();
    let status = if outcome.replayed {
        headers.insert(
            IDEMPOTENCY_REPLAYED_HEADER.clone(),
            HeaderValue::from_static("true"),
        );
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((status, headers, Json(outcome.value)))
}

#[utoipa::path(
    get,
    path = "/api/v1/payments",
    tag = "Payments",
    security(("bearer_auth" = [])),
    params(PaginationQuery),
    responses((status = 200, description = "List of payments for current user", body = Vec<Payment>))
)]
pub async fn list_payments(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(q): Query<PaginationQuery>,
) -> AppResult<Json<Vec<Payment>>> {
    let list = state
        .payment
        .list_my_payments(&auth.user_id, q.limit, q.offset)
        .await?;
    Ok(Json(list))
}

#[utoipa::path(
    get,
    path = "/api/v1/payments/{id}",
    tag = "Payments",
    security(("bearer_auth" = [])),
    params(("id" = String, Path, description = "Payment ID (pay_...)")),
    responses(
        (status = 200, description = "Payment details", body = Payment),
        (status = 403, description = "Forbidden", body = ErrorEnvelope),
        (status = 404, description = "Not found", body = ErrorEnvelope)
    )
)]
pub async fn get_payment(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> AppResult<Json<Payment>> {
    let payment = state
        .payment
        .get_payment(&PaymentId::parse_raw(id), &auth.user_id, auth.role)
        .await?;
    Ok(Json(payment))
}

#[utoipa::path(
    post,
    path = "/api/v1/payments/webhooks/{provider}",
    tag = "Payments",
    params(
        ("provider" = String, Path, description = "Payment provider: promptpay | card | wallet"),
        ("X-Webhook-Signature" = String, Header, description = "HMAC-SHA256 signature: t=<unix_ts>,v1=<hex>")
    ),
    request_body = WebhookPayload,
    responses(
        (status = 200, description = "Webhook verified and settled idempotently", body = WebhookAckResponse),
        (status = 401, description = "Invalid HMAC signature or expired timestamp", body = ErrorEnvelope)
    )
)]
pub async fn receive_webhook(
    State(state): State<AppState>,
    Path(provider_raw): Path<String>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> AppResult<Json<WebhookAckResponse>> {
    let provider = PaymentMethod::from_str(&provider_raw)?;
    let sig_header = headers
        .get("x-webhook-signature")
        .and_then(|v| v.to_str().ok())
        .ok_or(AppError::InvalidWebhookSignature)?;

    let ack = state
        .payment
        .process_webhook(provider, sig_header, &raw_body)
        .await?;
    Ok(Json(ack))
}

#[utoipa::path(
    post,
    path = "/api/v1/payments/{id}/refund",
    tag = "Payments",
    security(("bearer_auth" = [])),
    params(("id" = String, Path, description = "Payment ID (pay_...)")),
    responses(
        (status = 200, description = "Payment refunded; linked Order stock restored or Booking cancelled", body = Payment),
        (status = 409, description = "Payment cannot be refunded in current state", body = ErrorEnvelope)
    )
)]
pub async fn refund_payment(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> AppResult<Json<Payment>> {
    let payment = state
        .payment
        .refund_payment(&PaymentId::parse_raw(id), &auth.user_id, auth.role)
        .await?;
    Ok(Json(payment))
}
