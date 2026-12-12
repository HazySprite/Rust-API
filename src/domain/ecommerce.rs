//! E-Commerce Domain: Product, Order, `OrderItem` & Type-State `OrderFlow<State>`.
//!
//! นำ **Type-State Pattern** จาก `rust-advance` บท 03 มาใช้บังคับกฎธุรกิจจริงใน API:
//! `Draft -> PendingPayment -> Paid -> Shipped -> Completed`
//! - `OrderFlow<Draft>` ไม่สามารถเรียก `.ship()` หรือ `.mark_paid()` ได้ (Compile Error!)
//! - `OrderFlow<PendingPayment>` สามารถ `.mark_paid()` หรือ `.cancel()` เท่านั้น
//! - `OrderFlow<Paid>` สามารถ `.ship(tracking)` หรือ `.refund()` เท่านั้น
//! - ทุก transition consume `self` (by value) ป้องกันการใช้ state เก่าซ้ำ!

use std::fmt;
use std::marker::PhantomData;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::domain::ids::{OrderId, OrderItemId, ProductId, UserId};
use crate::domain::money::CurrencyCode;
use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Product {
    pub id: ProductId,
    pub sku: String,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub category: String,
    pub price_minor: i64,
    pub currency: CurrencyCode,
    pub stock_qty: i64,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrderStatus {
    PendingPayment,
    Paid,
    Shipped,
    Completed,
    Cancelled,
    Refunded,
}

impl OrderStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PendingPayment => "pending_payment",
            Self::Paid => "paid",
            Self::Shipped => "shipped",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Refunded => "refunded",
        }
    }
}

impl fmt::Display for OrderStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for OrderStatus {
    type Err = AppError;

    fn from_str(s: &str) -> AppResult<Self> {
        match s {
            "pending_payment" => Ok(Self::PendingPayment),
            "paid" => Ok(Self::Paid),
            "shipped" => Ok(Self::Shipped),
            "completed" => Ok(Self::Completed),
            "cancelled" => Ok(Self::Cancelled),
            "refunded" => Ok(Self::Refunded),
            other => Err(AppError::validation(format!("unknown order status '{other}'"))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct OrderItem {
    pub id: OrderItemId,
    pub order_id: OrderId,
    pub product_id: ProductId,
    pub product_name: String,
    pub unit_price_minor: i64,
    pub quantity: i64,
    pub line_total_minor: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Order {
    pub id: OrderId,
    pub user_id: UserId,
    pub status: OrderStatus,
    pub total_minor: i64,
    pub currency: CurrencyCode,
    pub shipping_address: String,
    pub tracking_code: Option<String>,
    pub notes: Option<String>,
    pub items: Vec<OrderItem>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// Type-State Machine for Order Lifecycle (0 bytes overhead via PhantomData!)
// ---------------------------------------------------------------------------

pub struct Draft;
pub struct PendingPayment;
pub struct Paid;
pub struct Shipped;
pub struct Completed;
pub struct Cancelled;
pub struct Refunded;

/// Type-State wrapper ที่รับประกันลำดับสถานะของ Order ตั้งแต่ตอน Compile Time
///
/// # ตัวอย่างลำดับที่ถูกต้อง (Doctest)
///
/// ```
/// use rust_api::domain::ecommerce::{OrderFlow, OrderItem};
/// use rust_api::domain::ids::{OrderId, OrderItemId, ProductId, UserId};
/// use rust_api::domain::money::CurrencyCode;
///
/// let order_id = OrderId::new();
/// let mut draft = OrderFlow::new_draft(
///     order_id.clone(),
///     UserId::new(),
///     CurrencyCode::Thb,
///     "123 Sukhumvit Rd, Bangkok",
///     None,
/// ).unwrap();
/// draft.add_item(OrderItem {
///     id: OrderItemId::new(),
///     order_id,
///     product_id: ProductId::new(),
///     product_name: "Rust Book".into(),
///     unit_price_minor: 120_000,
///     quantity: 1,
///     line_total_minor: 120_000,
/// }).unwrap();
///
/// let pending = draft.submit().unwrap();
/// let paid = pending.mark_paid(120_000).unwrap();
/// let shipped = paid.ship("TH-EMS-001").unwrap();
/// assert_eq!(shipped.into_order().tracking_code.as_deref(), Some("TH-EMS-001"));
/// ```
///
/// # พิสูจน์ว่าเรียก `.ship()` บน `Draft` ต้อง Compile ไม่ผ่าน! (`compile_fail`)
///
/// ```compile_fail
/// use rust_api::domain::ecommerce::OrderFlow;
/// use rust_api::domain::ids::{OrderId, UserId};
/// use rust_api::domain::money::CurrencyCode;
///
/// let draft = OrderFlow::new_draft(
///     OrderId::new(),
///     UserId::new(),
///     CurrencyCode::Thb,
///     "Bangkok",
///     None,
/// ).unwrap();
/// // Compile Error: method `ship` ไม่มีอยู่บน `OrderFlow<Draft>`!
/// let _ = draft.ship("TH-001");
/// ```
pub struct OrderFlow<State> {
    inner: Order,
    _state: PhantomData<State>,
}

impl<State> OrderFlow<State> {
    pub fn order(&self) -> &Order {
        &self.inner
    }

    pub fn into_order(self) -> Order {
        self.inner
    }

    fn transition<Next>(mut self, status: OrderStatus) -> OrderFlow<Next> {
        self.inner.status = status;
        self.inner.updated_at = Utc::now();
        OrderFlow {
            inner: self.inner,
            _state: PhantomData,
        }
    }
}

impl OrderFlow<Draft> {
    pub fn new_draft(
        id: OrderId,
        user_id: UserId,
        currency: CurrencyCode,
        shipping_address: impl Into<String>,
        notes: Option<String>,
    ) -> AppResult<Self> {
        let shipping_address = shipping_address.into();
        if shipping_address.trim().is_empty() {
            return Err(AppError::validation("shipping_address cannot be empty"));
        }
        let now = Utc::now();
        Ok(Self {
            inner: Order {
                id,
                user_id,
                status: OrderStatus::PendingPayment,
                total_minor: 0,
                currency,
                shipping_address: shipping_address.trim().to_string(),
                tracking_code: None,
                notes,
                items: Vec::new(),
                created_at: now,
                updated_at: now,
            },
            _state: PhantomData,
        })
    }

    pub fn add_item(&mut self, item: OrderItem) -> AppResult<()> {
        if item.quantity <= 0 {
            return Err(AppError::validation("item quantity must be > 0"));
        }
        self.inner.total_minor = self
            .inner
            .total_minor
            .checked_add(item.line_total_minor)
            .ok_or_else(|| AppError::validation("order total overflow"))?;
        self.inner.items.push(item);
        Ok(())
    }

    /// เปลี่ยน `Draft -> PendingPayment` (ห้ามสั่งซื้อที่ไม่มีสินค้าหรือยอดเป็น 0)
    pub fn submit(self) -> AppResult<OrderFlow<PendingPayment>> {
        if self.inner.items.is_empty() {
            return Err(AppError::validation("order must contain at least one item"));
        }
        if self.inner.total_minor <= 0 {
            return Err(AppError::validation("order total must be greater than zero"));
        }
        Ok(self.transition(OrderStatus::PendingPayment))
    }
}

impl OrderFlow<PendingPayment> {
    pub fn from_persisted(order: Order) -> AppResult<Self> {
        if order.status != OrderStatus::PendingPayment {
            return Err(AppError::conflict(
                "INVALID_STATE_TRANSITION",
                format!("expected order in 'pending_payment', found '{}'", order.status),
            ));
        }
        Ok(Self {
            inner: order,
            _state: PhantomData,
        })
    }

    pub fn mark_paid(self, paid_minor: i64) -> AppResult<OrderFlow<Paid>> {
        if paid_minor < self.inner.total_minor {
            return Err(AppError::conflict(
                "INSUFFICIENT_PAYMENT",
                format!(
                    "paid amount {} is less than order total {}",
                    paid_minor, self.inner.total_minor
                ),
            ));
        }
        Ok(self.transition(OrderStatus::Paid))
    }

    pub fn cancel(self) -> OrderFlow<Cancelled> {
        self.transition(OrderStatus::Cancelled)
    }
}

impl OrderFlow<Paid> {
    pub fn from_persisted(order: Order) -> AppResult<Self> {
        if order.status != OrderStatus::Paid {
            return Err(AppError::conflict(
                "INVALID_STATE_TRANSITION",
                format!("expected order in 'paid', found '{}'", order.status),
            ));
        }
        Ok(Self {
            inner: order,
            _state: PhantomData,
        })
    }

    pub fn ship(mut self, tracking_code: impl Into<String>) -> AppResult<OrderFlow<Shipped>> {
        let code = tracking_code.into();
        if code.trim().is_empty() {
            return Err(AppError::validation("tracking_code cannot be empty"));
        }
        self.inner.tracking_code = Some(code.trim().to_string());
        Ok(self.transition(OrderStatus::Shipped))
    }

    pub fn refund(self) -> OrderFlow<Refunded> {
        self.transition(OrderStatus::Refunded)
    }
}

impl OrderFlow<Shipped> {
    pub fn from_persisted(order: Order) -> AppResult<Self> {
        if order.status != OrderStatus::Shipped {
            return Err(AppError::conflict(
                "INVALID_STATE_TRANSITION",
                format!("expected order in 'shipped', found '{}'", order.status),
            ));
        }
        Ok(Self {
            inner: order,
            _state: PhantomData,
        })
    }

    pub fn complete(self) -> OrderFlow<Completed> {
        self.transition(OrderStatus::Completed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn test_order_flow_zero_overhead_and_valid_transitions() {
        assert_eq!(size_of::<OrderFlow<Draft>>(), size_of::<Order>());
        assert_eq!(size_of::<OrderFlow<Shipped>>(), size_of::<Order>());

        let order_id = OrderId::new();
        let mut draft = OrderFlow::new_draft(
            order_id.clone(),
            UserId::new(),
            CurrencyCode::Thb,
            "Bangkok",
            None,
        )
        .unwrap();
        assert!(draft.order().items.is_empty());

        draft
            .add_item(OrderItem {
                id: OrderItemId::new(),
                order_id,
                product_id: ProductId::new(),
                product_name: "Keyboard".into(),
                unit_price_minor: 350_000,
                quantity: 1,
                line_total_minor: 350_000,
            })
            .unwrap();

        let pending = draft.submit().unwrap();
        let paid = pending.mark_paid(350_000).unwrap();
        let shipped = paid.ship("TH-9988").unwrap();
        let completed = shipped.complete().into_order();

        assert_eq!(completed.status, OrderStatus::Completed);
        assert_eq!(completed.tracking_code.as_deref(), Some("TH-9988"));
    }

    #[test]
    fn test_cannot_submit_empty_order() {
        let draft = OrderFlow::new_draft(
            OrderId::new(),
            UserId::new(),
            CurrencyCode::Thb,
            "Bangkok",
            None,
        )
        .unwrap();
        assert!(draft.submit().is_err());
    }
}
