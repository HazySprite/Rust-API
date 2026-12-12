//! E-Commerce Order Handlers (`/api/v1/orders/*`).

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use serde::Deserialize;
use utoipa::IntoParams;

use crate::api::extractors::{
    AdminUser, AuthUser, IDEMPOTENCY_REPLAYED_HEADER, OptionalIdempotencyKey,
};
use crate::api::state::AppState;
use crate::domain::ecommerce::Order;
use crate::domain::ids::OrderId;
use crate::error::{AppResult, ErrorEnvelope};
use crate::services::ecommerce_service::{CreateOrderRequest, ShipOrderRequest};

#[derive(Debug, Deserialize, IntoParams)]
pub struct PaginationQuery {
    #[serde(default = "default_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

fn default_limit() -> i64 {
    20
}

#[utoipa::path(
    post,
    path = "/api/v1/orders",
    tag = "E-Commerce",
    security(("bearer_auth" = [])),
    params(("Idempotency-Key" = Option<String>, Header, description = "Optional idempotency key for safe retries")),
    request_body = CreateOrderRequest,
    responses(
        (status = 201, description = "Order created with atomic stock reservation", body = Order),
        (status = 200, description = "Idempotent replay of previously created order", body = Order),
        (status = 409, description = "Insufficient stock or idempotency conflict", body = ErrorEnvelope)
    )
)]
pub async fn create_order(
    State(state): State<AppState>,
    auth: AuthUser,
    OptionalIdempotencyKey(idem_key): OptionalIdempotencyKey,
    Json(payload): Json<CreateOrderRequest>,
) -> AppResult<(StatusCode, HeaderMap, Json<Order>)> {
    let outcome = state
        .ecommerce
        .create_order(&auth.user_id, payload, idem_key.as_deref())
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
    path = "/api/v1/orders",
    tag = "E-Commerce",
    security(("bearer_auth" = [])),
    params(PaginationQuery),
    responses((status = 200, description = "Orders visible to current user (all orders for Admin)", body = Vec<Order>))
)]
pub async fn list_orders(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(q): Query<PaginationQuery>,
) -> AppResult<Json<Vec<Order>>> {
    let orders = state
        .ecommerce
        .list_orders(&auth.user_id, auth.role, q.limit, q.offset)
        .await?;
    Ok(Json(orders))
}

#[utoipa::path(
    get,
    path = "/api/v1/orders/{id}",
    tag = "E-Commerce",
    security(("bearer_auth" = [])),
    params(("id" = String, Path, description = "Order ID (ord_...)")),
    responses(
        (status = 200, description = "Order details", body = Order),
        (status = 403, description = "Forbidden", body = ErrorEnvelope),
        (status = 404, description = "Not found", body = ErrorEnvelope)
    )
)]
pub async fn get_order(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> AppResult<Json<Order>> {
    let order = state
        .ecommerce
        .get_order(&OrderId::parse_raw(id), &auth.user_id, auth.role)
        .await?;
    Ok(Json(order))
}

#[utoipa::path(
    post,
    path = "/api/v1/orders/{id}/ship",
    tag = "E-Commerce",
    security(("bearer_auth" = [])),
    params(("id" = String, Path, description = "Order ID (ord_...)")),
    request_body = ShipOrderRequest,
    responses(
        (status = 200, description = "Order transitioned Paid -> Shipped (Admin only)", body = Order),
        (status = 409, description = "Invalid state transition", body = ErrorEnvelope)
    )
)]
pub async fn ship_order(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
    Json(payload): Json<ShipOrderRequest>,
) -> AppResult<Json<Order>> {
    let order = state
        .ecommerce
        .ship_order(&OrderId::parse_raw(id), payload)
        .await?;
    Ok(Json(order))
}

#[utoipa::path(
    post,
    path = "/api/v1/orders/{id}/complete",
    tag = "E-Commerce",
    security(("bearer_auth" = [])),
    params(("id" = String, Path, description = "Order ID (ord_...)")),
    responses(
        (status = 200, description = "Order transitioned Shipped -> Completed", body = Order),
        (status = 409, description = "Invalid state transition", body = ErrorEnvelope)
    )
)]
pub async fn complete_order(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> AppResult<Json<Order>> {
    let order = state
        .ecommerce
        .complete_order(&OrderId::parse_raw(id), &auth.user_id, auth.role)
        .await?;
    Ok(Json(order))
}

#[utoipa::path(
    post,
    path = "/api/v1/orders/{id}/cancel",
    tag = "E-Commerce",
    security(("bearer_auth" = [])),
    params(("id" = String, Path, description = "Order ID (ord_...)")),
    responses(
        (status = 200, description = "Unpaid order cancelled and stock restored atomically", body = Order),
        (status = 409, description = "Invalid state transition", body = ErrorEnvelope)
    )
)]
pub async fn cancel_order(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> AppResult<Json<Order>> {
    let order = state
        .ecommerce
        .cancel_order(&OrderId::parse_raw(id), &auth.user_id, auth.role)
        .await?;
    Ok(Json(order))
}
