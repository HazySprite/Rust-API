//! Unified Payment Service (handles E-Commerce Orders + Bookings + HMAC Webhooks + Refunds).

use std::sync::Arc;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tracing::{info, instrument};
use utoipa::ToSchema;

use crate::domain::booking::BookingStatus;
use crate::domain::ecommerce::{OrderStatus, Product};
use crate::domain::ids::{BookingId, OrderId, PaymentId, UserId};
use crate::domain::payment::{
    Payment, PaymentMethod, PaymentStatus, PaymentTargetType, WebhookEventType, WebhookPayload,
};
use crate::domain::user::UserRole;
use crate::error::{AppError, AppResult};
use crate::infra::cache::ShardedCache;
use crate::infra::db::repositories::{
    BookingRepository, IdempotencyRepository, OrderRepository, PaymentRepository,
};
use crate::infra::metrics::ApiMetrics;
use crate::infra::payment_gateway::{
    PaymentProviderRegistry, ProviderIntentRequest, verify_webhook_signature,
};
use crate::services::{IdempotencyContext, IdempotentOutcome, run_idempotent};

const WEBHOOK_MAX_SKEW_SECS: i64 = 300;

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct CreatePaymentIntentRequest {
    pub target_type: PaymentTargetType,
    #[schema(example = "ord_0195...")]
    pub target_id: String,
    pub provider: PaymentMethod,
    /// ใช้เมื่อเลือก `provider = "card"` (เช่น `"tok_visa_4242"`)
    pub card_token: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct WebhookAckResponse {
    pub received: bool,
    pub duplicate_event: bool,
    pub payment_id: PaymentId,
    pub payment_status: PaymentStatus,
}

#[derive(Clone)]
pub struct PaymentService {
    payments: Arc<dyn PaymentRepository>,
    orders: Arc<dyn OrderRepository>,
    bookings: Arc<dyn BookingRepository>,
    idempotency: Arc<dyn IdempotencyRepository>,
    providers: PaymentProviderRegistry,
    product_cache: Arc<ShardedCache<Product, 16>>,
    metrics: Arc<ApiMetrics>,
    webhook_secret: String,
}

impl PaymentService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        payments: Arc<dyn PaymentRepository>,
        orders: Arc<dyn OrderRepository>,
        bookings: Arc<dyn BookingRepository>,
        idempotency: Arc<dyn IdempotencyRepository>,
        providers: PaymentProviderRegistry,
        product_cache: Arc<ShardedCache<Product, 16>>,
        metrics: Arc<ApiMetrics>,
        webhook_secret: String,
    ) -> Self {
        Self {
            payments,
            orders,
            bookings,
            idempotency,
            providers,
            product_cache,
            metrics,
            webhook_secret,
        }
    }

    pub fn webhook_secret(&self) -> &str {
        &self.webhook_secret
    }

    /// สร้าง Payment Intent ให้กับ Order หรือ Booking โดยดึงยอดเงินจาก DB เท่านั้น (ไม่เชื่อยอดจาก client!)
    #[instrument(skip(self, req), fields(user_id = %actor_id, target_type = %req.target_type, target_id = %req.target_id))]
    pub async fn create_intent(
        &self,
        actor_id: &UserId,
        actor_role: UserRole,
        req: CreatePaymentIntentRequest,
        idempotency_key: Option<&str>,
    ) -> AppResult<IdempotentOutcome<Payment>> {
        let target_type = req.target_type;
        let target_id = req.target_id.trim().to_owned();
        let method = req.provider;
        let card_token = req.card_token.clone();

        run_idempotent(
            self.idempotency.as_ref(),
            self.metrics.as_ref(),
            IdempotencyContext {
                key: idempotency_key,
                scope: "create_payment_intent",
                user_id: actor_id,
                status_code: 201,
            },
            &req,
            || async {
                let (owner_id, amount_minor, currency, description) = match target_type {
                    PaymentTargetType::Order => {
                        let oid = OrderId::parse_raw(target_id.clone());
                        let order = self
                            .orders
                            .find_by_id(&oid)
                            .await?
                            .ok_or_else(|| AppError::not_found("order", oid.as_str()))?;
                        if !actor_role.is_admin() && order.user_id != *actor_id {
                            return Err(AppError::forbidden(
                                "you do not have permission to pay for this order",
                            ));
                        }
                        if order.status != OrderStatus::PendingPayment {
                            return Err(AppError::conflict(
                                "INVALID_STATE_TRANSITION",
                                format!("order '{}' is in status '{}', cannot pay", order.id, order.status),
                            ));
                        }
                        (
                            order.user_id,
                            order.total_minor,
                            order.currency,
                            format!("Payment for order {}", order.id),
                        )
                    }
                    PaymentTargetType::Booking => {
                        let bid = BookingId::parse_raw(target_id.clone());
                        let booking = self
                            .bookings
                            .find_booking_by_id(&bid)
                            .await?
                            .ok_or_else(|| AppError::not_found("booking", bid.as_str()))?;
                        if !actor_role.is_admin() && booking.user_id != *actor_id {
                            return Err(AppError::forbidden(
                                "you do not have permission to pay for this booking",
                            ));
                        }
                        if booking.status != BookingStatus::Held {
                            return Err(AppError::conflict(
                                "INVALID_STATE_TRANSITION",
                                format!(
                                    "booking '{}' is in status '{}', cannot pay",
                                    booking.id, booking.status
                                ),
                            ));
                        }
                        if let Some(exp) = booking.hold_expires_at
                            && Utc::now() > exp
                        {
                            return Err(AppError::conflict(
                                "BOOKING_HOLD_EXPIRED",
                                "booking hold has expired; please book again",
                            ));
                        }
                        (
                            booking.user_id,
                            booking.total_minor,
                            booking.currency,
                            format!("Payment for booking {}", booking.id),
                        )
                    }
                };

                if amount_minor <= 0 {
                    return Err(AppError::validation("payable amount must be greater than 0"));
                }

                let payment_id = PaymentId::new();
                let provider = self.providers.get(method)?;
                let gateway_resp = provider
                    .create_intent(&ProviderIntentRequest {
                        payment_id: payment_id.clone(),
                        amount_minor,
                        currency,
                        description,
                        card_token,
                    })
                    .await?;

                let now = Utc::now();
                let payment = Payment {
                    id: payment_id,
                    user_id: owner_id,
                    target_type,
                    target_id,
                    provider: method,
                    provider_ref: gateway_resp.provider_ref,
                    amount_minor,
                    fee_minor: gateway_resp.fee_minor,
                    currency,
                    status: PaymentStatus::Pending,
                    checkout_payload: gateway_resp.checkout_payload,
                    failure_reason: None,
                    paid_at: None,
                    refunded_at: None,
                    created_at: now,
                    updated_at: now,
                };

                let saved = self.payments.create(payment).await?;
                self.metrics.record_payment_created();
                info!(
                    payment_id = %saved.id,
                    provider = %saved.provider,
                    provider_ref = %saved.provider_ref,
                    amount_minor = saved.amount_minor,
                    "created payment intent"
                );
                Ok(saved)
            },
        )
        .await
    }

    pub async fn get_payment(
        &self,
        payment_id: &PaymentId,
        actor_id: &UserId,
        actor_role: UserRole,
    ) -> AppResult<Payment> {
        let payment = self
            .payments
            .find_by_id(payment_id)
            .await?
            .ok_or_else(|| AppError::not_found("payment", payment_id.as_str()))?;

        if !actor_role.is_admin() && payment.user_id != *actor_id {
            return Err(AppError::forbidden("you do not have access to this payment"));
        }
        Ok(payment)
    }

    pub async fn list_my_payments(
        &self,
        user_id: &UserId,
        limit: i64,
        offset: i64,
    ) -> AppResult<Vec<Payment>> {
        self.payments.list_by_user(user_id, limit, offset).await
    }

    /// ตรวจ HMAC-SHA256 Webhook Signature + Replay Window + Settle แบบ ACID Idempotent!
    #[instrument(skip(self, signature_header, raw_body), fields(provider = %provider))]
    pub async fn process_webhook(
        &self,
        provider: PaymentMethod,
        signature_header: &str,
        raw_body: &[u8],
    ) -> AppResult<WebhookAckResponse> {
        verify_webhook_signature(
            &self.webhook_secret,
            signature_header,
            raw_body,
            Utc::now().timestamp(),
            WEBHOOK_MAX_SKEW_SECS,
        )?;

        let payload: WebhookPayload = serde_json::from_slice(raw_body)
            .map_err(|e| AppError::validation(format!("invalid webhook JSON body: {e}")))?;

        if payload.event_id.trim().is_empty() || payload.provider_ref.trim().is_empty() {
            return Err(AppError::validation(
                "webhook event_id and provider_ref are required",
            ));
        }

        let settled = self
            .payments
            .settle_webhook_atomic(
                payload.event_id.trim(),
                provider,
                payload.provider_ref.trim(),
                payload.event_type,
                payload.failure_reason,
            )
            .await?;

        if settled.duplicate_event {
            info!(
                event_id = %payload.event_id,
                payment_id = %settled.payment.id,
                "duplicate webhook event ignored idempotently"
            );
        } else {
            match payload.event_type {
                WebhookEventType::PaymentSucceeded => self.metrics.record_payment_succeeded(),
                WebhookEventType::PaymentFailed => self.metrics.record_payment_failed(),
            }
            info!(
                event_id = %payload.event_id,
                payment_id = %settled.payment.id,
                status = %settled.payment.status,
                "webhook settled payment"
            );
        }

        Ok(WebhookAckResponse {
            received: true,
            duplicate_event: settled.duplicate_event,
            payment_id: settled.payment.id,
            payment_status: settled.payment.status,
        })
    }

    /// คืนเงิน (Refund) ผ่าน `PaymentProvider` + คืนสต็อก Order หรือยกเลิก Booking ใน Transaction เดียว
    #[instrument(skip(self), fields(payment_id = %payment_id, actor_id = %actor_id))]
    pub async fn refund_payment(
        &self,
        payment_id: &PaymentId,
        actor_id: &UserId,
        actor_role: UserRole,
    ) -> AppResult<Payment> {
        let existing = self.get_payment(payment_id, actor_id, actor_role).await?;
        if existing.status != PaymentStatus::Succeeded {
            return Err(AppError::conflict(
                "INVALID_STATE_TRANSITION",
                format!(
                    "only succeeded payments can be refunded (current status: '{}')",
                    existing.status
                ),
            ));
        }

        // เรียก Payment Provider API ก่อนบันทึกสถานะคืนเงิน
        let provider = self.providers.get(existing.provider)?;
        let refund_resp = provider
            .refund(&existing.provider_ref, existing.amount_minor, existing.currency)
            .await?;

        let refunded = self.payments.refund_atomic(payment_id).await?;
        if refunded.target_type == PaymentTargetType::Order {
            // ล้าง product cache เพราะสต็อกสินค้าถูกคืนกลับแล้ว
            self.product_cache.clear();
        }
        self.metrics.record_payment_refunded();

        info!(
            payment_id = %refunded.id,
            refund_ref = %refund_resp.refund_ref,
            "payment refunded"
        );
        Ok(refunded)
    }
}
