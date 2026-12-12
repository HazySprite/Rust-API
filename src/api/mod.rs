//! Axum Router Assembly, OpenAPI/Swagger UI & Production Tower Middleware Stack.

pub mod extractors;
pub mod handlers;
pub mod middleware;
pub mod openapi;
pub mod state;

use axum::http::header::HeaderName;
use axum::http::StatusCode;
use axum::middleware::from_fn_with_state;
use axum::routing::{get, post};
use axum::Router;
use tower_http::cors::{Any, CorsLayer};
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer};
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;
use utoipa::OpenApi;
use utoipa_swagger_ui::SwaggerUi;

use crate::api::handlers::{auth, bookings, health, orders, payments, products};
use crate::api::middleware::metrics_and_rate_limit;
use crate::api::openapi::ApiDoc;
use crate::api::state::AppState;

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024; // 2 MiB

/// สร้าง Axum `Router` เต็มรูปแบบพร้อม Swagger UI และ production middleware layers
pub fn build_router(state: AppState) -> Router {
    let request_id_header = HeaderName::from_static("x-request-id");
    let timeout = state.config.request_timeout();

    let api_v1 = Router::new()
        // Auth & RBAC
        .route("/auth/register", post(auth::register))
        .route("/auth/login", post(auth::login))
        .route("/auth/me", get(auth::me))
        // E-Commerce: Products
        .route("/products", get(products::list_products).post(products::create_product))
        .route("/products/{id}", get(products::get_product).patch(products::update_product))
        // E-Commerce: Orders
        .route("/orders", post(orders::create_order).get(orders::list_orders))
        .route("/orders/{id}", get(orders::get_order))
        .route("/orders/{id}/ship", post(orders::ship_order))
        .route("/orders/{id}/complete", post(orders::complete_order))
        .route("/orders/{id}/cancel", post(orders::cancel_order))
        // Booking: Resources & Availability
        .route("/resources", get(bookings::list_resources).post(bookings::create_resource))
        .route("/resources/{id}", get(bookings::get_resource))
        .route("/resources/{id}/availability", get(bookings::check_availability))
        // Booking: Holds & Lifecycle
        .route("/bookings", post(bookings::create_booking).get(bookings::list_bookings))
        .route("/bookings/{id}", get(bookings::get_booking))
        .route("/bookings/{id}/check-in", post(bookings::check_in_booking))
        .route("/bookings/{id}/complete", post(bookings::complete_booking))
        .route("/bookings/{id}/cancel", post(bookings::cancel_booking))
        // Unified Payments & HMAC Webhooks
        .route("/payments/intents", post(payments::create_payment_intent))
        .route("/payments", get(payments::list_payments))
        .route("/payments/{id}", get(payments::get_payment))
        .route("/payments/{id}/refund", post(payments::refund_payment))
        .route("/payments/webhooks/{provider}", post(payments::receive_webhook));

    Router::new()
        // Observability
        .route("/health/live", get(health::live))
        .route("/health/ready", get(health::ready))
        .route("/metrics", get(health::metrics))
        // API v1
        .nest("/api/v1", api_v1)
        // Interactive Swagger UI + OpenAPI JSON
        .merge(SwaggerUi::new("/swagger-ui").url("/api-docs/openapi.json", ApiDoc::openapi()))
        // Custom Rate-Limiter + Lock-Free Latency Metrics
        .layer(from_fn_with_state(state.clone(), metrics_and_rate_limit))
        // Production Tower Middleware Stack
        .layer(RequestBodyLimitLayer::new(MAX_BODY_BYTES))
        .layer(TimeoutLayer::with_status_code(StatusCode::REQUEST_TIMEOUT, timeout))
        .layer(TraceLayer::new_for_http())
        .layer(PropagateRequestIdLayer::new(request_id_header.clone()))
        .layer(SetRequestIdLayer::new(request_id_header, MakeRequestUuid))
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(Any)
                .allow_headers(Any),
        )
        .with_state(state)
}
