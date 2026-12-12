//! Health Probes & Lock-Free Metrics Endpoints.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::Serialize;
use utoipa::ToSchema;

use crate::api::state::AppState;
use crate::infra::metrics::MetricsSnapshot;

#[derive(Debug, Serialize, ToSchema)]
pub struct LivenessResponse {
    pub status: &'static str,
    pub service: &'static str,
    pub version: &'static str,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ReadinessResponse {
    pub status: &'static str,
    pub database: &'static str,
}

#[utoipa::path(
    get,
    path = "/health/live",
    tag = "Observability",
    responses((status = 200, description = "Service process is alive", body = LivenessResponse))
)]
pub async fn live() -> Json<LivenessResponse> {
    Json(LivenessResponse {
        status: "alive",
        service: "rust-api",
        version: env!("CARGO_PKG_VERSION"),
    })
}

#[utoipa::path(
    get,
    path = "/health/ready",
    tag = "Observability",
    responses(
        (status = 200, description = "Service and SQLite pool are ready", body = ReadinessResponse),
        (status = 503, description = "Database unavailable", body = ReadinessResponse)
    )
)]
pub async fn ready(State(state): State<AppState>) -> (StatusCode, Json<ReadinessResponse>) {
    match state.store.ping().await {
        Ok(()) => (
            StatusCode::OK,
            Json(ReadinessResponse {
                status: "ready",
                database: "ok",
            }),
        ),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ReadinessResponse {
                status: "degraded",
                database: "unreachable",
            }),
        ),
    }
}

#[utoipa::path(
    get,
    path = "/metrics",
    tag = "Observability",
    responses((status = 200, description = "Lock-free cache-padded atomic metrics snapshot", body = MetricsSnapshot))
)]
pub async fn metrics(State(state): State<AppState>) -> Json<MetricsSnapshot> {
    Json(state.metrics.snapshot())
}
