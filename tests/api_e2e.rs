//! Full End-to-End HTTP Integration Tests against real in-memory SQLite + real migrations.
//!
//! ครอบคลุมครบทุก Production Scenario:
//! 1. Auth (Register, Login, `/me`) + RBAC (Customer โดน 403 เมื่อเรียก Admin endpoint)
//! 2. E-Commerce Lifecycle: Create Product -> Sharded Cache hit/miss -> Idempotent Order (replay + payload mismatch 409)
//!    -> Concurrent Oversell Race (2 buyers แย่งสินค้าชิ้นสุดท้าย: สำเร็จแค่ 1 คน!)
//!    -> `PromptPay` Payment Intent -> Signed HMAC Webhook -> Order Paid -> Admin Ship -> Complete
//!    -> Refund Flow + Stock Restoration + Cancel Unpaid Order + Stock Restoration
//! 3. Booking Lifecycle: Create Resource -> Check Availability -> Create Hold -> Overlap Conflict (409)
//!    -> Adjacent Slot Succeeds -> Card Payment Intent -> Signed HMAC Webhook -> Booking Confirmed
//!    -> Admin Check-In -> Complete -> Expired Hold Reaper releases slot automatically!
//! 4. Security: Tampered HMAC signature -> 401, Duplicate Webhook Event -> idempotently ignored
//! 5. Observability: `/health/live`, `/health/ready`, `/metrics`, `/api-docs/openapi.json`

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use rust_api::api::build_router;
use rust_api::api::state::AppState;
use rust_api::config::AppConfig;
use rust_api::infra::db::connect_test_sqlite;
use rust_api::infra::payment_gateway::sign_webhook_header;

const TEST_WEBHOOK_SECRET: &str = "whsec_e2e_test_secret_123456";

struct TestApp {
    router: Router,
    state: AppState,
    admin_token: String,
    alice_token: String,
    bob_token: String,
}

async fn setup_test_app() -> TestApp {
    let pool = connect_test_sqlite().await.expect("test sqlite init");
    let config = AppConfig::builder()
        .database_url("sqlite::memory:")
        .jwt_secret("test-jwt-secret-key-at-least-32-chars!!")
        .webhook_secret(TEST_WEBHOOK_SECRET)
        .booking_hold_ttl_secs(900)
        .rate_limit_per_minute(1000)
        .build()
        .expect("valid test config");

    let state = AppState::from_pool(config, pool);
    state
        .auth
        .seed_admin("admin@test.local", "AdminPass123!")
        .await
        .expect("seed admin");

    let router = build_router(state.clone());

    let (_, admin_login) = send_json(
        &router,
        Method::POST,
        "/api/v1/auth/login",
        None,
        None,
        Some(json!({
            "email": "admin@test.local",
            "password": "AdminPass123!"
        })),
    )
    .await;
    let admin_token = admin_login["access_token"].as_str().unwrap().to_string();

    let (status1, cust1) = send_json(
        &router,
        Method::POST,
        "/api/v1/auth/register",
        None,
        None,
        Some(json!({
            "email": "alice@test.local",
            "full_name": "Alice",
            "password": "UserPass123!"
        })),
    )
    .await;
    assert_eq!(status1, StatusCode::CREATED);
    let alice_token = cust1["access_token"].as_str().unwrap().to_string();

    let (status2, cust2) = send_json(
        &router,
        Method::POST,
        "/api/v1/auth/register",
        None,
        None,
        Some(json!({
            "email": "bob@test.local",
            "full_name": "Bob",
            "password": "UserPass123!"
        })),
    )
    .await;
    assert_eq!(status2, StatusCode::CREATED);
    let bob_token = cust2["access_token"].as_str().unwrap().to_string();

    TestApp {
        router,
        state,
        admin_token,
        alice_token,
        bob_token,
    }
}

async fn send_json(
    router: &Router,
    method: Method,
    uri: &str,
    bearer: Option<&str>,
    idem_key: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some(key) = idem_key {
        builder = builder.header("idempotency-key", key);
    }
    let req = if let Some(payload) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(payload.to_string()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };

    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    (status, json)
}

async fn send_signed_webhook(
    router: &Router,
    provider: &str,
    payload: &Value,
    secret: &str,
) -> (StatusCode, Value) {
    let raw = payload.to_string();
    let sig = sign_webhook_header(secret, Utc::now().timestamp(), raw.as_bytes());
    let req = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/v1/payments/webhooks/{provider}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-webhook-signature", sig)
        .body(Body::from(raw))
        .unwrap();

    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json: Value = serde_json::from_slice(&bytes).unwrap();
    (status, json)
}

#[tokio::test]
async fn e2e_auth_rbac_and_observability() {
    let app = setup_test_app().await;

    // Health & OpenAPI
    let (s, live) = send_json(&app.router, Method::GET, "/health/live", None, None, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(live["status"], "alive");

    let (s, ready) = send_json(&app.router, Method::GET, "/health/ready", None, None, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ready["database"], "ok");

    let (s, openapi) = send_json(
        &app.router,
        Method::GET,
        "/api-docs/openapi.json",
        None,
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(openapi["paths"]["/api/v1/orders"].is_object());

    // Authenticated /me
    let (s, me) = send_json(
        &app.router,
        Method::GET,
        "/api/v1/auth/me",
        Some(&app.alice_token),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(me["email"], "alice@test.local");
    assert_eq!(me["role"], "customer");

    // Customer trying to create product -> 403 FORBIDDEN!
    let (s, err) = send_json(
        &app.router,
        Method::POST,
        "/api/v1/products",
        Some(&app.alice_token),
        None,
        Some(json!({
            "sku": "HACK-1",
            "name": "Unauthorized Item",
            "price_minor": 1000,
            "stock_qty": 10
        })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(err["error"]["code"], "FORBIDDEN");
}

#[tokio::test]
async fn e2e_ecommerce_idempotency_concurrent_oversell_payment_ship_and_refund() {
    let app = setup_test_app().await;

    // 1. Admin creates product with stock = 3
    let (s, prod) = send_json(
        &app.router,
        Method::POST,
        "/api/v1/products",
        Some(&app.admin_token),
        None,
        Some(json!({
            "sku": "KB-RUST-75",
            "name": "Rust Edition Keyboard",
            "description": "Custom CNC mechanical keyboard",
            "category": "electronics",
            "price_minor": 350_000,
            "currency": "THB",
            "stock_qty": 3
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let product_id = prod["id"].as_str().unwrap().to_string();

    // Verify Sharded Cache Hit on GET /products/{id}
    let (s, _) = send_json(
        &app.router,
        Method::GET,
        &format!("/api/v1/products/{product_id}"),
        None,
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(app.state.metrics.snapshot().cache_hits >= 1);

    // 2. Customer creates Order (qty=1) with Idempotency-Key
    let order_payload = json!({
        "items": [{ "product_id": product_id, "quantity": 1 }],
        "shipping_address": "101 Silom Rd, Bangkok"
    });
    let (s, order1) = send_json(
        &app.router,
        Method::POST,
        "/api/v1/orders",
        Some(&app.alice_token),
        Some("idem-ord-001"),
        Some(order_payload.clone()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let order_id = order1["id"].as_str().unwrap().to_string();
    assert_eq!(order1["total_minor"], 350_000);
    assert_eq!(order1["status"], "pending_payment");

    // 2a. Idempotent replay with SAME payload -> 200 OK & SAME order_id (no double stock deduction!)
    let (s, replayed) = send_json(
        &app.router,
        Method::POST,
        "/api/v1/orders",
        Some(&app.alice_token),
        Some("idem-ord-001"),
        Some(order_payload),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(replayed["id"], order_id);

    // 2b. Reusing SAME Idempotency-Key with DIFFERENT payload -> 409 IDEMPOTENCY_CONFLICT!
    let (s, conflict) = send_json(
        &app.router,
        Method::POST,
        "/api/v1/orders",
        Some(&app.alice_token),
        Some("idem-ord-001"),
        Some(json!({
            "items": [{ "product_id": product_id, "quantity": 2 }],
            "shipping_address": "Different address"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(conflict["error"]["code"], "IDEMPOTENCY_CONFLICT");

    // Stock remaining should be 2. Let's race TWO concurrent buyers each requesting qty=2!
    let r1 = app.router.clone();
    let r2 = app.router.clone();
    let t1 = app.alice_token.clone();
    let t2 = app.bob_token.clone();
    let p1 = product_id.clone();
    let p2 = product_id.clone();

    let (res_a, res_b) = tokio::join!(
        async move {
            send_json(
                &r1,
                Method::POST,
                "/api/v1/orders",
                Some(&t1),
                None,
                Some(json!({
                    "items": [{ "product_id": p1, "quantity": 2 }],
                    "shipping_address": "Buyer A"
                })),
            )
            .await
        },
        async move {
            send_json(
                &r2,
                Method::POST,
                "/api/v1/orders",
                Some(&t2),
                None,
                Some(json!({
                    "items": [{ "product_id": p2, "quantity": 2 }],
                    "shipping_address": "Buyer B"
                })),
            )
            .await
        }
    );

    // Exactly ONE must succeed (201), and the other MUST get 409 INSUFFICIENT_STOCK!
    let statuses = [res_a.0, res_b.0];
    assert!(statuses.contains(&StatusCode::CREATED));
    assert!(statuses.contains(&StatusCode::CONFLICT));
    let (winner_order, winner_token, loser_body) = if res_a.0 == StatusCode::CREATED {
        (res_a.1, app.alice_token.clone(), res_b.1)
    } else {
        (res_b.1, app.bob_token.clone(), res_a.1)
    };
    assert_eq!(loser_body["error"]["code"], "INSUFFICIENT_STOCK");

    // 3. Cancel the winner's unpaid order -> restores 2 items back to stock!
    let winner_id = winner_order["id"].as_str().unwrap();
    let (s, cancelled) = send_json(
        &app.router,
        Method::POST,
        &format!("/api/v1/orders/{winner_id}/cancel"),
        Some(&winner_token),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(cancelled["status"], "cancelled");

    let (_, prod_after_cancel) = send_json(
        &app.router,
        Method::GET,
        &format!("/api/v1/products/{product_id}"),
        None,
        None,
        None,
    )
    .await;
    assert_eq!(prod_after_cancel["stock_qty"], 2);

    // 4. Attempting to ship unpaid order1 -> 409 INVALID_STATE_TRANSITION!
    let (s, ship_err) = send_json(
        &app.router,
        Method::POST,
        &format!("/api/v1/orders/{order_id}/ship"),
        Some(&app.admin_token),
        None,
        Some(json!({ "tracking_code": "TH-EARLY" })),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(ship_err["error"]["code"], "INVALID_STATE_TRANSITION");

    // 5. Pay order1 via PromptPay -> returns EMVCo QR payload!
    let (s, pay) = send_json(
        &app.router,
        Method::POST,
        "/api/v1/payments/intents",
        Some(&app.alice_token),
        Some("idem-pay-ord-1"),
        Some(json!({
            "target_type": "order",
            "target_id": order_id,
            "provider": "promptpay"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(pay["status"], "pending");
    assert_eq!(pay["amount_minor"], 350_000);
    assert!(pay["checkout_payload"]["qr_payload"].as_str().unwrap().contains("A000000677010111"));
    let provider_ref = pay["provider_ref"].as_str().unwrap().to_string();

    // 5a. Tampered webhook signature MUST be rejected with 401!
    let webhook_body = json!({
        "event_id": "evt_ord_001",
        "event_type": "payment.succeeded",
        "provider_ref": provider_ref
    });
    let (s, bad_sig) = send_signed_webhook(
        &app.router,
        "promptpay",
        &webhook_body,
        "wrong_webhook_secret",
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(bad_sig["error"]["code"], "INVALID_WEBHOOK_SIGNATURE");

    // 5b. Valid signed webhook settles payment AND marks order as PAID!
    let (s, ack) = send_signed_webhook(
        &app.router,
        "promptpay",
        &webhook_body,
        TEST_WEBHOOK_SECRET,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ack["duplicate_event"], false);
    assert_eq!(ack["payment_status"], "succeeded");

    // 5c. Replay same webhook event -> idempotently acknowledged with duplicate_event = true!
    let (s, dup_ack) = send_signed_webhook(
        &app.router,
        "promptpay",
        &webhook_body,
        TEST_WEBHOOK_SECRET,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(dup_ack["duplicate_event"], true);

    // 6. Admin ships PAID order -> Shipped -> Customer completes -> Completed!
    let (s, shipped) = send_json(
        &app.router,
        Method::POST,
        &format!("/api/v1/orders/{order_id}/ship"),
        Some(&app.admin_token),
        None,
        Some(json!({ "tracking_code": "TH-EMS-778899" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(shipped["status"], "shipped");
    assert_eq!(shipped["tracking_code"], "TH-EMS-778899");

    let (s, completed) = send_json(
        &app.router,
        Method::POST,
        &format!("/api/v1/orders/{order_id}/complete"),
        Some(&app.alice_token),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(completed["status"], "completed");

    // 7. Create another order, pay it, then REFUND -> order becomes refunded & stock restored!
    let (s, order2) = send_json(
        &app.router,
        Method::POST,
        "/api/v1/orders",
        Some(&app.alice_token),
        None,
        Some(json!({
            "items": [{ "product_id": product_id, "quantity": 1 }],
            "shipping_address": "Refund Test"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let refund_order_id = order2["id"].as_str().unwrap();

    let (s, pay2) = send_json(
        &app.router,
        Method::POST,
        "/api/v1/payments/intents",
        Some(&app.alice_token),
        None,
        Some(json!({
            "target_type": "order",
            "target_id": refund_order_id,
            "provider": "wallet"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let pay2_id = pay2["id"].as_str().unwrap();
    let pay2_ref = pay2["provider_ref"].as_str().unwrap();

    let (s, _) = send_signed_webhook(
        &app.router,
        "wallet",
        &json!({
            "event_id": "evt_ord_002",
            "event_type": "payment.succeeded",
            "provider_ref": pay2_ref
        }),
        TEST_WEBHOOK_SECRET,
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    let (s, refunded) = send_json(
        &app.router,
        Method::POST,
        &format!("/api/v1/payments/{pay2_id}/refund"),
        Some(&app.alice_token),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(refunded["status"], "refunded");

    let (_, order2_after) = send_json(
        &app.router,
        Method::GET,
        &format!("/api/v1/orders/{refund_order_id}"),
        Some(&app.alice_token),
        None,
        None,
    )
    .await;
    assert_eq!(order2_after["status"], "refunded");

    // Stock should be back to 2!
    let (_, prod_final) = send_json(
        &app.router,
        Method::GET,
        &format!("/api/v1/products/{product_id}"),
        None,
        None,
        None,
    )
    .await;
    assert_eq!(prod_final["stock_qty"], 2);
}

#[tokio::test]
async fn e2e_booking_overlap_prevention_card_payment_checkin_and_hold_reaper() {
    let app = setup_test_app().await;

    // 1. Admin creates a meeting room with capacity = 1, 600 THB/hr (60,000 satang)
    let (s, resource) = send_json(
        &app.router,
        Method::POST,
        "/api/v1/resources",
        Some(&app.admin_token),
        None,
        Some(json!({
            "code": "STUDIO-1",
            "name": "Podcast Studio 1",
            "resource_type": "studio",
            "hourly_rate_minor": 60000,
            "currency": "THB",
            "capacity": 1
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let res_id = resource["id"].as_str().unwrap().to_string();

    let start = Utc::now() + Duration::hours(24);
    let end = start + Duration::hours(2); // 2 hours -> 120,000 satang (1,200 THB)

    // 2. Customer 1 books [start, end)
    let (s, booking1) = send_json(
        &app.router,
        Method::POST,
        "/api/v1/bookings",
        Some(&app.alice_token),
        Some("idem-bkg-1"),
        Some(json!({
            "resource_id": res_id,
            "start_at": start,
            "end_at": end,
            "guest_count": 1
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(booking1["status"], "held");
    assert_eq!(booking1["total_minor"], 120_000);
    let booking1_id = booking1["id"].as_str().unwrap().to_string();

    // 3. Customer 2 tries overlapping slot [start+1h, end+1h) -> 409 SLOT_CONFLICT!
    let (s, conflict) = send_json(
        &app.router,
        Method::POST,
        "/api/v1/bookings",
        Some(&app.bob_token),
        None,
        Some(json!({
            "resource_id": res_id,
            "start_at": start + Duration::hours(1),
            "end_at": end + Duration::hours(1),
            "guest_count": 1
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(conflict["error"]["code"], "SLOT_CONFLICT");

    // 4. Customer 2 books adjacent slot [end, end+1h) -> 201 CREATED (half-open interval!)
    let (s, booking2) = send_json(
        &app.router,
        Method::POST,
        "/api/v1/bookings",
        Some(&app.bob_token),
        None,
        Some(json!({
            "resource_id": res_id,
            "start_at": end,
            "end_at": end + Duration::hours(1),
            "guest_count": 1
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(booking2["total_minor"], 60_000);

    // 5. Admin cannot check-in an unpaid (Held) booking!
    let (s, err) = send_json(
        &app.router,
        Method::POST,
        &format!("/api/v1/bookings/{booking1_id}/check-in"),
        Some(&app.admin_token),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(err["error"]["code"], "INVALID_STATE_TRANSITION");

    // 6. Pay booking1 via Credit Card + Signed Webhook -> Confirmed!
    let (s, pay) = send_json(
        &app.router,
        Method::POST,
        "/api/v1/payments/intents",
        Some(&app.alice_token),
        None,
        Some(json!({
            "target_type": "booking",
            "target_id": booking1_id,
            "provider": "card",
            "card_token": "tok_visa_4242"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(pay["fee_minor"], 3_300); // 2.75% of 120,000 satang
    let provider_ref = pay["provider_ref"].as_str().unwrap();

    let (s, ack) = send_signed_webhook(
        &app.router,
        "card",
        &json!({
            "event_id": "evt_bkg_001",
            "event_type": "payment.succeeded",
            "provider_ref": provider_ref
        }),
        TEST_WEBHOOK_SECRET,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ack["payment_status"], "succeeded");

    // Verify booking1 is now Confirmed -> Admin checks in -> Completes!
    let (s, checked_in) = send_json(
        &app.router,
        Method::POST,
        &format!("/api/v1/bookings/{booking1_id}/check-in"),
        Some(&app.admin_token),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(checked_in["status"], "checked_in");

    let (s, done) = send_json(
        &app.router,
        Method::POST,
        &format!("/api/v1/bookings/{booking1_id}/complete"),
        Some(&app.admin_token),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(done["status"], "completed");

    // 7. Test Hold Expiration Reaper on booking2: force its hold_expires_at into the past and reap!
    let booking2_id = booking2["id"].as_str().unwrap();
    let past = (Utc::now() - Duration::minutes(5))
        .to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
    sqlx::query("UPDATE bookings SET hold_expires_at = ?1 WHERE id = ?2")
        .bind(past)
        .bind(booking2_id)
        .execute(app.state.store.pool())
        .await
        .unwrap();

    let reaped = app.state.booking.reap_expired_holds().await.unwrap();
    assert_eq!(reaped, 1);

    let (_, b2_after) = send_json(
        &app.router,
        Method::GET,
        &format!("/api/v1/bookings/{booking2_id}"),
        Some(&app.bob_token),
        None,
        None,
    )
    .await;
    assert_eq!(b2_after["status"], "expired");

    // Now customer 1 can book that exact previously-held slot `[end, end+1h)`!
    let (s, rebooked) = send_json(
        &app.router,
        Method::POST,
        "/api/v1/bookings",
        Some(&app.alice_token),
        None,
        Some(json!({
            "resource_id": res_id,
            "start_at": end,
            "end_at": end + Duration::hours(1),
            "guest_count": 1
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(rebooked["status"], "held");

    // Verify /metrics captured all activity!
    let (s, metrics) = send_json(&app.router, Method::GET, "/metrics", None, None, None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(metrics["http_requests_total"].as_u64().unwrap() >= 10);
    assert_eq!(metrics["bookings_expired_reaped"], 1);
    assert_eq!(metrics["payments_succeeded"], 1);
}
