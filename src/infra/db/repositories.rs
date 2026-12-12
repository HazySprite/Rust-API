//! Repository Trait Definitions (Dependency Inversion — Swappable SQLite / PostgreSQL).

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use crate::domain::booking::{BookableResource, Booking, BookingStatus, TimeRange};
use crate::domain::ecommerce::{Order, Product};
use crate::domain::ids::{BookingId, OrderId, PaymentId, ProductId, ResourceId, UserId};
use crate::domain::money::CurrencyCode;
use crate::domain::payment::{Payment, PaymentMethod, WebhookEventType};
use crate::domain::user::{User, UserRole};
use crate::error::AppResult;

#[derive(Debug, Clone)]
pub struct CreateUserInput {
    pub id: UserId,
    pub email: String,
    pub full_name: String,
    pub password_hash: String,
    pub role: UserRole,
}

#[derive(Debug, Clone)]
pub struct CreateProductInput {
    pub id: ProductId,
    pub sku: String,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub category: String,
    pub price_minor: i64,
    pub currency: CurrencyCode,
    pub stock_qty: i64,
}

#[derive(Debug, Clone, Default)]
pub struct UpdateProductInput {
    pub name: Option<String>,
    pub description: Option<String>,
    pub category: Option<String>,
    pub price_minor: Option<i64>,
    pub stock_qty: Option<i64>,
    pub is_active: Option<bool>,
}

#[derive(Debug, Clone, Default)]
pub struct ProductFilter {
    pub category: Option<String>,
    pub search: Option<String>,
    pub include_inactive: bool,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Clone)]
pub struct OrderItemRequest {
    pub product_id: ProductId,
    pub quantity: u32,
}

#[derive(Debug, Clone)]
pub struct CreateOrderCommand {
    pub order_id: OrderId,
    pub user_id: UserId,
    pub shipping_address: String,
    pub notes: Option<String>,
    pub items: Vec<OrderItemRequest>,
}

#[derive(Debug, Clone)]
pub struct CreateResourceInput {
    pub id: ResourceId,
    pub code: String,
    pub name: String,
    pub resource_type: String,
    pub description: String,
    pub hourly_rate_minor: i64,
    pub currency: CurrencyCode,
    pub capacity: i64,
}

#[derive(Debug, Clone)]
pub struct CreateBookingCommand {
    pub resource_id: ResourceId,
    pub user_id: UserId,
    pub range: TimeRange,
    pub guest_count: i64,
    pub hold_ttl_secs: i64,
    pub notes: Option<String>,
}

#[derive(Debug, Clone)]
pub struct IdempotencyRecord {
    pub idempotency_key: String,
    pub scope: String,
    pub user_id: UserId,
    pub request_hash: String,
    pub response_status: u16,
    pub response_body: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct WebhookSettlementResult {
    pub payment: Payment,
    /// `true` ถ้า event นี้ถูกประมวลผลไปแล้วก่อนหน้า (idempotent replay)
    pub duplicate_event: bool,
}

#[async_trait]
pub trait UserRepository: Send + Sync {
    async fn create(&self, input: CreateUserInput) -> AppResult<User>;
    async fn find_by_email(&self, email: &str) -> AppResult<Option<User>>;
    async fn find_by_id(&self, id: &UserId) -> AppResult<Option<User>>;
}

#[async_trait]
pub trait ProductRepository: Send + Sync {
    async fn create(&self, input: CreateProductInput) -> AppResult<Product>;
    async fn update(&self, id: &ProductId, input: UpdateProductInput) -> AppResult<Product>;
    async fn find_by_id(&self, id: &ProductId) -> AppResult<Option<Product>>;
    async fn list(&self, filter: ProductFilter) -> AppResult<Vec<Product>>;
}

#[async_trait]
pub trait OrderRepository: Send + Sync {
    /// ACID Transaction: ตรวจสต็อก + หักสต็อกแบบ atomic + สร้าง Order & Items
    async fn create_order_atomic(&self, cmd: CreateOrderCommand) -> AppResult<Order>;
    async fn find_by_id(&self, id: &OrderId) -> AppResult<Option<Order>>;
    async fn list_by_user(&self, user_id: &UserId, limit: i64, offset: i64) -> AppResult<Vec<Order>>;
    async fn list_all(&self, limit: i64, offset: i64) -> AppResult<Vec<Order>>;
    async fn ship_order(&self, id: &OrderId, tracking_code: String) -> AppResult<Order>;
    async fn complete_order(&self, id: &OrderId) -> AppResult<Order>;
    /// ACID Transaction: ยกเลิก Order ที่ยังไม่จ่ายเงิน + คืนสต็อกสินค้ากลับทั้งหมด
    async fn cancel_and_restore_stock(&self, id: &OrderId) -> AppResult<Order>;
}

#[async_trait]
pub trait BookingRepository: Send + Sync {
    async fn create_resource(&self, input: CreateResourceInput) -> AppResult<BookableResource>;
    async fn find_resource_by_id(&self, id: &ResourceId) -> AppResult<Option<BookableResource>>;
    async fn list_resources(
        &self,
        resource_type: Option<String>,
        limit: i64,
        offset: i64,
    ) -> AppResult<Vec<BookableResource>>;
    async fn list_active_overlapping(
        &self,
        resource_id: &ResourceId,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> AppResult<Vec<Booking>>;
    /// ACID Transaction: ปล่อย expired holds + ตรวจ capacity overlap + สร้าง Held booking
    async fn create_hold_atomic(&self, cmd: CreateBookingCommand) -> AppResult<Booking>;
    async fn find_booking_by_id(&self, id: &BookingId) -> AppResult<Option<Booking>>;
    async fn list_bookings_by_user(
        &self,
        user_id: &UserId,
        limit: i64,
        offset: i64,
    ) -> AppResult<Vec<Booking>>;
    async fn list_all_bookings(&self, limit: i64, offset: i64) -> AppResult<Vec<Booking>>;
    async fn transition_booking(
        &self,
        id: &BookingId,
        target_status: BookingStatus,
    ) -> AppResult<Booking>;
    /// Background Reaper: ปิด booking ที่สถานะ `held` และเกินเวลา `hold_expires_at`
    async fn expire_stale_holds(&self, now: DateTime<Utc>) -> AppResult<u64>;
}

#[async_trait]
pub trait PaymentRepository: Send + Sync {
    async fn create(&self, payment: Payment) -> AppResult<Payment>;
    async fn find_by_id(&self, id: &PaymentId) -> AppResult<Option<Payment>>;
    async fn find_by_provider_ref(&self, provider_ref: &str) -> AppResult<Option<Payment>>;
    async fn list_by_user(
        &self,
        user_id: &UserId,
        limit: i64,
        offset: i64,
    ) -> AppResult<Vec<Payment>>;
    /// ACID Transaction: Deduplicate webhook event + อัปเดต Payment + อัปเดต Order/Booking ที่ผูกไว้!
    async fn settle_webhook_atomic(
        &self,
        event_id: &str,
        provider: PaymentMethod,
        provider_ref: &str,
        event_type: WebhookEventType,
        failure_reason: Option<String>,
    ) -> AppResult<WebhookSettlementResult>;
    /// ACID Transaction: Refund Payment + คืนสต็อก (Order) หรือยกเลิก Booking ที่ผูกไว้!
    async fn refund_atomic(&self, payment_id: &PaymentId) -> AppResult<Payment>;
}

#[async_trait]
pub trait IdempotencyRepository: Send + Sync {
    async fn get(
        &self,
        key: &str,
        scope: &str,
        user_id: &UserId,
    ) -> AppResult<Option<IdempotencyRecord>>;
    async fn save(&self, record: IdempotencyRecord) -> AppResult<()>;
}
