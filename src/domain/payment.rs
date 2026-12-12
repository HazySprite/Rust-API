//! Unified Payment Domain (supports BOTH E-Commerce Orders and Bookings!).
//!
//! - `PaymentMethod`: Enum Dispatch สำหรับ closed set ของช่องทางชำระเงิน + อัตราค่าธรรมเนียม (bps)
//! - `PaymentFlow<State>`: Type-State Machine (`Pending -> Succeeded -> Refunded`, หรือ `Pending -> Failed`)
//! - `PaymentTarget`: Sum type แยกชัดเจนระหว่างการจ่ายให้ Order กับ Booking

use std::fmt;
use std::marker::PhantomData;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::domain::ids::{BookingId, OrderId, PaymentId, UserId};
use crate::domain::money::CurrencyCode;
use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PaymentTargetType {
    Order,
    Booking,
}

impl PaymentTargetType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Order => "order",
            Self::Booking => "booking",
        }
    }
}

impl fmt::Display for PaymentTargetType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PaymentTargetType {
    type Err = AppError;

    fn from_str(s: &str) -> AppResult<Self> {
        match s {
            "order" => Ok(Self::Order),
            "booking" => Ok(Self::Booking),
            other => Err(AppError::validation(format!(
                "unknown payment target_type '{other}'"
            ))),
        }
    }
}

/// Typed Payment Target ป้องกันการสับสนระหว่าง `OrderId` และ `BookingId`
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaymentTarget {
    Order(OrderId),
    Booking(BookingId),
}

impl PaymentTarget {
    pub fn from_parts(target_type: PaymentTargetType, raw_id: String) -> Self {
        match target_type {
            PaymentTargetType::Order => Self::Order(OrderId::parse_raw(raw_id)),
            PaymentTargetType::Booking => Self::Booking(BookingId::parse_raw(raw_id)),
        }
    }

    pub const fn target_type(&self) -> PaymentTargetType {
        match self {
            Self::Order(_) => PaymentTargetType::Order,
            Self::Booking(_) => PaymentTargetType::Booking,
        }
    }

    pub fn target_id(&self) -> &str {
        match self {
            Self::Order(id) => id.as_str(),
            Self::Booking(id) => id.as_str(),
        }
    }
}

/// ช่องทางชำระเงิน (Closed-set Enum Dispatch — rust-advance Ch.22!)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PaymentMethod {
    Promptpay,
    Card,
    Wallet,
}

impl PaymentMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Promptpay => "promptpay",
            Self::Card => "card",
            Self::Wallet => "wallet",
        }
    }

    /// ค่าธรรมเนียม gateway เป็น basis points (1 bps = 0.01%)
    /// - `PromptPay`: 0.75% (75 bps)
    /// - Card: 2.75% (275 bps)
    /// - Wallet: 0% (0 bps)
    pub const fn fee_bps(self) -> u32 {
        match self {
            Self::Promptpay => 75,
            Self::Card => 275,
            Self::Wallet => 0,
        }
    }
}

impl fmt::Display for PaymentMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PaymentMethod {
    type Err = AppError;

    fn from_str(s: &str) -> AppResult<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "promptpay" => Ok(Self::Promptpay),
            "card" => Ok(Self::Card),
            "wallet" => Ok(Self::Wallet),
            other => Err(AppError::validation(format!(
                "unsupported payment provider '{other}' (supported: promptpay, card, wallet)"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PaymentStatus {
    Pending,
    Succeeded,
    Failed,
    Refunded,
}

impl PaymentStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Refunded => "refunded",
        }
    }
}

impl fmt::Display for PaymentStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PaymentStatus {
    type Err = AppError;

    fn from_str(s: &str) -> AppResult<Self> {
        match s {
            "pending" => Ok(Self::Pending),
            "succeeded" => Ok(Self::Succeeded),
            "failed" => Ok(Self::Failed),
            "refunded" => Ok(Self::Refunded),
            other => Err(AppError::validation(format!("unknown payment status '{other}'"))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Payment {
    pub id: PaymentId,
    pub user_id: UserId,
    pub target_type: PaymentTargetType,
    pub target_id: String,
    pub provider: PaymentMethod,
    pub provider_ref: String,
    pub amount_minor: i64,
    pub fee_minor: i64,
    pub currency: CurrencyCode,
    pub status: PaymentStatus,
    pub checkout_payload: serde_json::Value,
    pub failure_reason: Option<String>,
    pub paid_at: Option<DateTime<Utc>>,
    pub refunded_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// Type-State Machine for Payment Lifecycle
// ---------------------------------------------------------------------------

pub struct Pending;
pub struct Succeeded;
pub struct Failed;
pub struct Refunded;

/// Type-State wrapper สำหรับ Payment (`Pending -> Succeeded -> Refunded` หรือ `Pending -> Failed`)
///
/// ```compile_fail
/// use rust_api::domain::payment::{PaymentFlow, Pending};
///
/// fn invalid_refund(p: PaymentFlow<Pending>) {
///     // Compile Error! ห้าม refund payment ที่ยังเป็น Pending!
///     let _ = p.refund();
/// }
/// ```
pub struct PaymentFlow<State> {
    inner: Payment,
    _state: PhantomData<State>,
}

impl<State> PaymentFlow<State> {
    pub fn payment(&self) -> &Payment {
        &self.inner
    }

    pub fn into_payment(self) -> Payment {
        self.inner
    }

    fn transition<Next>(mut self, status: PaymentStatus) -> PaymentFlow<Next> {
        self.inner.status = status;
        self.inner.updated_at = Utc::now();
        PaymentFlow {
            inner: self.inner,
            _state: PhantomData,
        }
    }
}

impl PaymentFlow<Pending> {
    pub fn from_persisted(payment: Payment) -> AppResult<Self> {
        if payment.status != PaymentStatus::Pending {
            return Err(AppError::conflict(
                "INVALID_STATE_TRANSITION",
                format!("expected payment in 'pending', found '{}'", payment.status),
            ));
        }
        Ok(Self {
            inner: payment,
            _state: PhantomData,
        })
    }

    pub fn mark_succeeded(mut self) -> PaymentFlow<Succeeded> {
        self.inner.paid_at = Some(Utc::now());
        self.inner.failure_reason = None;
        self.transition(PaymentStatus::Succeeded)
    }

    pub fn mark_failed(mut self, reason: impl Into<String>) -> PaymentFlow<Failed> {
        self.inner.failure_reason = Some(reason.into());
        self.transition(PaymentStatus::Failed)
    }
}

impl PaymentFlow<Succeeded> {
    pub fn from_persisted(payment: Payment) -> AppResult<Self> {
        if payment.status != PaymentStatus::Succeeded {
            return Err(AppError::conflict(
                "INVALID_STATE_TRANSITION",
                format!("expected payment in 'succeeded', found '{}'", payment.status),
            ));
        }
        Ok(Self {
            inner: payment,
            _state: PhantomData,
        })
    }

    pub fn refund(mut self) -> PaymentFlow<Refunded> {
        self.inner.refunded_at = Some(Utc::now());
        self.transition(PaymentStatus::Refunded)
    }
}

/// Webhook Event Payload ที่ส่งจาก Payment Provider (ต้องตรวจ HMAC-SHA256 ก่อน parse)
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct WebhookPayload {
    /// Unique event ID จาก gateway สำหรับทำ idempotent deduplication
    pub event_id: String,
    /// `payment.succeeded` หรือ `payment.failed`
    pub event_type: WebhookEventType,
    pub provider_ref: String,
    pub failure_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum WebhookEventType {
    #[serde(rename = "payment.succeeded")]
    PaymentSucceeded,
    #[serde(rename = "payment.failed")]
    PaymentFailed,
}

impl WebhookEventType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PaymentSucceeded => "payment.succeeded",
            Self::PaymentFailed => "payment.failed",
        }
    }
}
