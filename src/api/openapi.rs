//! `OpenAPI` 3.1 Specification & Bearer JWT Security Scheme (`utoipa`).

use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::{Modify, OpenApi};

use crate::api::handlers::{auth, bookings, health, orders, payments, products};
use crate::domain::booking::{BookableResource, Booking, BookingStatus, TimeRange};
use crate::domain::ecommerce::{Order, OrderItem, OrderStatus, Product};
use crate::domain::ids::{
    BookingId, OrderId, OrderItemId, PaymentId, ProductId, ResourceId, UserId,
};
use crate::domain::money::CurrencyCode;
use crate::domain::payment::{
    Payment, PaymentMethod, PaymentStatus, PaymentTargetType, WebhookEventType, WebhookPayload,
};
use crate::domain::user::{UserProfile, UserRole};
use crate::error::{ErrorBody, ErrorEnvelope};
use crate::infra::metrics::MetricsSnapshot;
use crate::services::auth_service::{AuthResponse, LoginRequest, RegisterRequest};
use crate::services::booking_service::{
    CreateBookingRequest, CreateResourceRequest, OccupiedSlot, ResourceAvailabilityResponse,
};
use crate::services::ecommerce_service::{
    CreateOrderItemPayload, CreateOrderRequest, CreateProductRequest, ShipOrderRequest,
    UpdateProductRequest,
};
use crate::services::payment_service::{CreatePaymentIntentRequest, WebhookAckResponse};

pub struct SecurityAddon;

impl Modify for SecurityAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        if let Some(components) = openapi.components.as_mut() {
            components.add_security_scheme(
                "bearer_auth",
                SecurityScheme::Http(
                    HttpBuilder::new()
                        .scheme(HttpAuthScheme::Bearer)
                        .bearer_format("JWT")
                        .description(Some("Paste JWT access_token from /api/v1/auth/login"))
                        .build(),
                ),
            );
        }
    }
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Rust Production API — E-Commerce, Payment & Booking",
        version = "0.1.0",
        description = "Production-ready REST API built with Axum 0.8, SQLx (SQLite), Type-State Machines, Sharded Cache, Lock-Free Metrics, Argon2id + JWT RBAC, Idempotency Keys, and HMAC-SHA256 Signed Webhooks."
    ),
    modifiers(&SecurityAddon),
    paths(
        health::live,
        health::ready,
        health::metrics,
        auth::register,
        auth::login,
        auth::me,
        products::list_products,
        products::get_product,
        products::create_product,
        products::update_product,
        orders::create_order,
        orders::list_orders,
        orders::get_order,
        orders::ship_order,
        orders::complete_order,
        orders::cancel_order,
        bookings::list_resources,
        bookings::get_resource,
        bookings::create_resource,
        bookings::check_availability,
        bookings::create_booking,
        bookings::list_bookings,
        bookings::get_booking,
        bookings::check_in_booking,
        bookings::complete_booking,
        bookings::cancel_booking,
        payments::create_payment_intent,
        payments::list_payments,
        payments::get_payment,
        payments::receive_webhook,
        payments::refund_payment,
    ),
    components(schemas(
        ErrorEnvelope,
        ErrorBody,
        health::LivenessResponse,
        health::ReadinessResponse,
        MetricsSnapshot,
        UserId,
        ProductId,
        OrderId,
        OrderItemId,
        ResourceId,
        BookingId,
        PaymentId,
        CurrencyCode,
        UserRole,
        UserProfile,
        RegisterRequest,
        LoginRequest,
        AuthResponse,
        Product,
        Order,
        OrderItem,
        OrderStatus,
        CreateProductRequest,
        UpdateProductRequest,
        CreateOrderItemPayload,
        CreateOrderRequest,
        ShipOrderRequest,
        BookableResource,
        TimeRange,
        Booking,
        BookingStatus,
        CreateResourceRequest,
        CreateBookingRequest,
        OccupiedSlot,
        ResourceAvailabilityResponse,
        Payment,
        PaymentMethod,
        PaymentStatus,
        PaymentTargetType,
        WebhookPayload,
        WebhookEventType,
        CreatePaymentIntentRequest,
        WebhookAckResponse,
    )),
    tags(
        (name = "Observability", description = "Health probes & lock-free atomic metrics"),
        (name = "Auth", description = "Registration, Login (Argon2id + JWT) & RBAC profile"),
        (name = "E-Commerce", description = "Products catalog (16-shard cache) & atomic-stock Orders"),
        (name = "Booking", description = "Bookable resources, overlap-free slot holds & lifecycle"),
        (name = "Payments", description = "Unified PromptPay/Card/Wallet intents, HMAC webhooks & refunds")
    )
)]
pub struct ApiDoc;
