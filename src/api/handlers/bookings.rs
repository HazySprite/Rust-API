//! Booking & Bookable Resources Handlers (`/api/v1/resources/*`, `/api/v1/bookings/*`).

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use utoipa::IntoParams;

use crate::api::extractors::{
    AdminUser, AuthUser, IDEMPOTENCY_REPLAYED_HEADER, OptionalIdempotencyKey,
};
use crate::api::handlers::orders::PaginationQuery;
use crate::api::state::AppState;
use crate::domain::booking::{BookableResource, Booking};
use crate::domain::ids::{BookingId, ResourceId};
use crate::error::{AppResult, ErrorEnvelope};
use crate::services::booking_service::{
    CreateBookingRequest, CreateResourceRequest, ResourceAvailabilityResponse,
};

#[derive(Debug, Deserialize, IntoParams)]
pub struct ListResourcesQuery {
    pub resource_type: Option<String>,
    #[serde(default = "default_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

fn default_limit() -> i64 {
    20
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct AvailabilityQuery {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
}

#[utoipa::path(
    get,
    path = "/api/v1/resources",
    tag = "Booking",
    params(ListResourcesQuery),
    responses((status = 200, description = "List of bookable resources", body = Vec<BookableResource>))
)]
pub async fn list_resources(
    State(state): State<AppState>,
    Query(q): Query<ListResourcesQuery>,
) -> AppResult<Json<Vec<BookableResource>>> {
    let items = state
        .booking
        .list_resources(q.resource_type, q.limit, q.offset)
        .await?;
    Ok(Json(items))
}

#[utoipa::path(
    get,
    path = "/api/v1/resources/{id}",
    tag = "Booking",
    params(("id" = String, Path, description = "Resource ID (res_...)")),
    responses(
        (status = 200, description = "Bookable resource details", body = BookableResource),
        (status = 404, description = "Not found", body = ErrorEnvelope)
    )
)]
pub async fn get_resource(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<BookableResource>> {
    let item = state
        .booking
        .get_resource(&ResourceId::parse_raw(id))
        .await?;
    Ok(Json(item))
}

#[utoipa::path(
    post,
    path = "/api/v1/resources",
    tag = "Booking",
    security(("bearer_auth" = [])),
    request_body = CreateResourceRequest,
    responses(
        (status = 201, description = "Bookable resource created (Admin only)", body = BookableResource),
        (status = 403, description = "Admin required", body = ErrorEnvelope),
        (status = 409, description = "Duplicate resource code", body = ErrorEnvelope)
    )
)]
pub async fn create_resource(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(payload): Json<CreateResourceRequest>,
) -> AppResult<(StatusCode, Json<BookableResource>)> {
    let item = state.booking.create_resource(payload).await?;
    Ok((StatusCode::CREATED, Json(item)))
}

#[utoipa::path(
    get,
    path = "/api/v1/resources/{id}/availability",
    tag = "Booking",
    params(
        ("id" = String, Path, description = "Resource ID (res_...)"),
        AvailabilityQuery
    ),
    responses(
        (status = 200, description = "Occupied slots and remaining capacity", body = ResourceAvailabilityResponse),
        (status = 400, description = "Invalid time window", body = ErrorEnvelope),
        (status = 404, description = "Resource not found", body = ErrorEnvelope)
    )
)]
pub async fn check_availability(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<AvailabilityQuery>,
) -> AppResult<Json<ResourceAvailabilityResponse>> {
    let resp = state
        .booking
        .check_availability(&ResourceId::parse_raw(id), q.from, q.to)
        .await?;
    Ok(Json(resp))
}

#[utoipa::path(
    post,
    path = "/api/v1/bookings",
    tag = "Booking",
    security(("bearer_auth" = [])),
    params(("Idempotency-Key" = Option<String>, Header, description = "Optional idempotency key")),
    request_body = CreateBookingRequest,
    responses(
        (status = 201, description = "Booking hold created with TTL", body = Booking),
        (status = 200, description = "Idempotent replay", body = Booking),
        (status = 409, description = "Slot conflict or idempotency conflict", body = ErrorEnvelope)
    )
)]
pub async fn create_booking(
    State(state): State<AppState>,
    auth: AuthUser,
    OptionalIdempotencyKey(idem_key): OptionalIdempotencyKey,
    Json(payload): Json<CreateBookingRequest>,
) -> AppResult<(StatusCode, HeaderMap, Json<Booking>)> {
    let outcome = state
        .booking
        .create_booking(&auth.user_id, payload, idem_key.as_deref())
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
    path = "/api/v1/bookings",
    tag = "Booking",
    security(("bearer_auth" = [])),
    params(PaginationQuery),
    responses((status = 200, description = "Bookings visible to current user (all for Admin)", body = Vec<Booking>))
)]
pub async fn list_bookings(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(q): Query<PaginationQuery>,
) -> AppResult<Json<Vec<Booking>>> {
    let bookings = state
        .booking
        .list_bookings(&auth.user_id, auth.role, q.limit, q.offset)
        .await?;
    Ok(Json(bookings))
}

#[utoipa::path(
    get,
    path = "/api/v1/bookings/{id}",
    tag = "Booking",
    security(("bearer_auth" = [])),
    params(("id" = String, Path, description = "Booking ID (bkg_...)")),
    responses(
        (status = 200, description = "Booking details", body = Booking),
        (status = 403, description = "Forbidden", body = ErrorEnvelope),
        (status = 404, description = "Not found", body = ErrorEnvelope)
    )
)]
pub async fn get_booking(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> AppResult<Json<Booking>> {
    let booking = state
        .booking
        .get_booking(&BookingId::parse_raw(id), &auth.user_id, auth.role)
        .await?;
    Ok(Json(booking))
}

#[utoipa::path(
    post,
    path = "/api/v1/bookings/{id}/check-in",
    tag = "Booking",
    security(("bearer_auth" = [])),
    params(("id" = String, Path, description = "Booking ID (bkg_...)")),
    responses(
        (status = 200, description = "Booking transitioned Confirmed -> CheckedIn (Admin only)", body = Booking),
        (status = 409, description = "Invalid state transition", body = ErrorEnvelope)
    )
)]
pub async fn check_in_booking(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> AppResult<Json<Booking>> {
    let booking = state.booking.check_in(&BookingId::parse_raw(id)).await?;
    Ok(Json(booking))
}

#[utoipa::path(
    post,
    path = "/api/v1/bookings/{id}/complete",
    tag = "Booking",
    security(("bearer_auth" = [])),
    params(("id" = String, Path, description = "Booking ID (bkg_...)")),
    responses(
        (status = 200, description = "Booking transitioned CheckedIn -> Completed (Admin only)", body = Booking),
        (status = 409, description = "Invalid state transition", body = ErrorEnvelope)
    )
)]
pub async fn complete_booking(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> AppResult<Json<Booking>> {
    let booking = state.booking.complete(&BookingId::parse_raw(id)).await?;
    Ok(Json(booking))
}

#[utoipa::path(
    post,
    path = "/api/v1/bookings/{id}/cancel",
    tag = "Booking",
    security(("bearer_auth" = [])),
    params(("id" = String, Path, description = "Booking ID (bkg_...)")),
    responses(
        (status = 200, description = "Booking cancelled and slot released", body = Booking),
        (status = 409, description = "Invalid state transition", body = ErrorEnvelope)
    )
)]
pub async fn cancel_booking(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> AppResult<Json<Booking>> {
    let booking = state
        .booking
        .cancel(&BookingId::parse_raw(id), &auth.user_id, auth.role)
        .await?;
    Ok(Json(booking))
}
