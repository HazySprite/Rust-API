//! SQLite Production Implementation of all Repository Traits.
//!
//! ใช้ ACID Transactions + Strict RFC3339 Microsecond Timestamps + Type-State Validation:
//! - Order creation หักสต็อกแบบ atomic (`WHERE id = ? AND stock_qty >= ?`) ป้องกัน oversell 100%
//! - Booking creation ปล่อย expired holds ก่อน แล้วตรวจ capacity overlap ใน transaction เดียว
//! - Webhook settlement ทำ deduplication + อัปเดต Payment + Order/Booking พร้อมกันใน transaction เดียว

use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use sqlx::{FromRow, SqlitePool};
use tokio::sync::Mutex;

use crate::domain::booking::{BookableResource, Booking, BookingFlow, BookingStatus, Confirmed, Held, CheckedIn};
use crate::domain::ecommerce::{Order, OrderFlow, OrderItem, OrderStatus, Paid, PendingPayment, Product, Shipped};
use crate::domain::ids::{BookingId, OrderId, OrderItemId, PaymentId, ProductId, ResourceId, UserId};
use crate::domain::money::{CurrencyCode, checked_line_total};
use crate::domain::payment::{
    Payment, PaymentFlow, PaymentMethod, PaymentStatus, PaymentTargetType, Pending, Succeeded,
    WebhookEventType,
};
use crate::domain::user::{User, UserRole};
use crate::error::{AppError, AppResult};
use crate::infra::db::repositories::{
    BookingRepository, CreateBookingCommand, CreateOrderCommand, CreateProductInput,
    CreateResourceInput, CreateUserInput, IdempotencyRecord, IdempotencyRepository,
    OrderRepository, PaymentRepository, ProductFilter, ProductRepository, UpdateProductInput,
    UserRepository, WebhookSettlementResult,
};

/// ฟอร์แมต UTC timestamp ให้มีความยาวคงที่ระดับ microsecond เสมอ (`YYYY-MM-DDTHH:MM:SS.ffffffZ`)
/// เพื่อให้ SQLite `<` / `>` comparison บนคอลัมน์ TEXT ตรงกับลำดับเวลาจริง 100%!
pub fn fmt_ts(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Micros, true)
}

fn parse_ts(raw: &str) -> AppResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| AppError::Internal(anyhow::anyhow!("corrupted timestamp '{raw}': {e}")))
}

fn map_sqlite_unique_err(err: sqlx::Error, code: &'static str, msg: &str) -> AppError {
    if let sqlx::Error::Database(ref db_err) = err
        && (db_err.is_unique_violation()
            || db_err.message().contains("UNIQUE constraint failed"))
    {
        return AppError::conflict(code, msg);
    }
    AppError::Database(err)
}

/// Unified SQLite Store ที่ implement ครบทุก Repository trait
#[derive(Clone)]
pub struct SqliteStore {
    pool: SqlitePool,
    /// Serialize write transactions ภายในโปรเซสเพื่อป้องกัน `SQLITE_BUSY` ตอน upgrade deferred lock
    /// ในขณะที่ read queries ทำงานขนานกันได้เต็มที่ผ่าน WAL mode!
    write_gate: Arc<Mutex<()>>,
}

impl SqliteStore {
    pub fn new(pool: SqlitePool) -> Self {
        Self {
            pool,
            write_gate: Arc::new(Mutex::new(())),
        }
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub async fn ping(&self) -> AppResult<()> {
        sqlx::query_scalar::<_, i64>("SELECT 1")
            .fetch_one(&self.pool)
            .await?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Internal SQLx Row Structs
// ---------------------------------------------------------------------------

#[derive(FromRow)]
struct UserRow {
    id: String,
    email: String,
    full_name: String,
    password_hash: String,
    role: String,
    created_at: String,
    updated_at: String,
}

impl TryFrom<UserRow> for User {
    type Error = AppError;

    fn try_from(r: UserRow) -> AppResult<Self> {
        Ok(Self {
            id: UserId::parse_raw(r.id),
            email: r.email,
            full_name: r.full_name,
            password_hash: r.password_hash,
            role: UserRole::from_str(&r.role)?,
            created_at: parse_ts(&r.created_at)?,
            updated_at: parse_ts(&r.updated_at)?,
        })
    }
}

#[derive(FromRow)]
struct ProductRow {
    id: String,
    sku: String,
    name: String,
    slug: String,
    description: String,
    category: String,
    price_minor: i64,
    currency: String,
    stock_qty: i64,
    is_active: i64,
    created_at: String,
    updated_at: String,
}

impl TryFrom<ProductRow> for Product {
    type Error = AppError;

    fn try_from(r: ProductRow) -> AppResult<Self> {
        Ok(Self {
            id: ProductId::parse_raw(r.id),
            sku: r.sku,
            name: r.name,
            slug: r.slug,
            description: r.description,
            category: r.category,
            price_minor: r.price_minor,
            currency: CurrencyCode::from_str(&r.currency)?,
            stock_qty: r.stock_qty,
            is_active: r.is_active != 0,
            created_at: parse_ts(&r.created_at)?,
            updated_at: parse_ts(&r.updated_at)?,
        })
    }
}

#[derive(FromRow)]
struct OrderRow {
    id: String,
    user_id: String,
    status: String,
    total_minor: i64,
    currency: String,
    shipping_address: String,
    tracking_code: Option<String>,
    notes: Option<String>,
    created_at: String,
    updated_at: String,
}

#[derive(FromRow)]
struct OrderItemRow {
    id: String,
    order_id: String,
    product_id: String,
    product_name: String,
    unit_price_minor: i64,
    quantity: i64,
    line_total_minor: i64,
}

impl From<OrderItemRow> for OrderItem {
    fn from(r: OrderItemRow) -> Self {
        Self {
            id: OrderItemId::parse_raw(r.id),
            order_id: OrderId::parse_raw(r.order_id),
            product_id: ProductId::parse_raw(r.product_id),
            product_name: r.product_name,
            unit_price_minor: r.unit_price_minor,
            quantity: r.quantity,
            line_total_minor: r.line_total_minor,
        }
    }
}

impl OrderRow {
    fn into_order(self, items: Vec<OrderItem>) -> AppResult<Order> {
        Ok(Order {
            id: OrderId::parse_raw(self.id),
            user_id: UserId::parse_raw(self.user_id),
            status: OrderStatus::from_str(&self.status)?,
            total_minor: self.total_minor,
            currency: CurrencyCode::from_str(&self.currency)?,
            shipping_address: self.shipping_address,
            tracking_code: self.tracking_code,
            notes: self.notes,
            items,
            created_at: parse_ts(&self.created_at)?,
            updated_at: parse_ts(&self.updated_at)?,
        })
    }
}

#[derive(FromRow)]
struct ResourceRow {
    id: String,
    code: String,
    name: String,
    resource_type: String,
    description: String,
    hourly_rate_minor: i64,
    currency: String,
    capacity: i64,
    is_active: i64,
    created_at: String,
    updated_at: String,
}

impl TryFrom<ResourceRow> for BookableResource {
    type Error = AppError;

    fn try_from(r: ResourceRow) -> AppResult<Self> {
        Ok(Self {
            id: ResourceId::parse_raw(r.id),
            code: r.code,
            name: r.name,
            resource_type: r.resource_type,
            description: r.description,
            hourly_rate_minor: r.hourly_rate_minor,
            currency: CurrencyCode::from_str(&r.currency)?,
            capacity: r.capacity,
            is_active: r.is_active != 0,
            created_at: parse_ts(&r.created_at)?,
            updated_at: parse_ts(&r.updated_at)?,
        })
    }
}

#[derive(FromRow)]
struct BookingRow {
    id: String,
    resource_id: String,
    user_id: String,
    start_at: String,
    end_at: String,
    guest_count: i64,
    status: String,
    total_minor: i64,
    currency: String,
    hold_expires_at: Option<String>,
    notes: Option<String>,
    created_at: String,
    updated_at: String,
}

impl TryFrom<BookingRow> for Booking {
    type Error = AppError;

    fn try_from(r: BookingRow) -> AppResult<Self> {
        Ok(Self {
            id: BookingId::parse_raw(r.id),
            resource_id: ResourceId::parse_raw(r.resource_id),
            user_id: UserId::parse_raw(r.user_id),
            start_at: parse_ts(&r.start_at)?,
            end_at: parse_ts(&r.end_at)?,
            guest_count: r.guest_count,
            status: BookingStatus::from_str(&r.status)?,
            total_minor: r.total_minor,
            currency: CurrencyCode::from_str(&r.currency)?,
            hold_expires_at: r.hold_expires_at.as_deref().map(parse_ts).transpose()?,
            notes: r.notes,
            created_at: parse_ts(&r.created_at)?,
            updated_at: parse_ts(&r.updated_at)?,
        })
    }
}

#[derive(FromRow)]
struct PaymentRow {
    id: String,
    user_id: String,
    target_type: String,
    target_id: String,
    provider: String,
    provider_ref: String,
    amount_minor: i64,
    fee_minor: i64,
    currency: String,
    status: String,
    checkout_payload: String,
    failure_reason: Option<String>,
    paid_at: Option<String>,
    refunded_at: Option<String>,
    created_at: String,
    updated_at: String,
}

impl TryFrom<PaymentRow> for Payment {
    type Error = AppError;

    fn try_from(r: PaymentRow) -> AppResult<Self> {
        let checkout_payload: serde_json::Value = serde_json::from_str(&r.checkout_payload)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("corrupted checkout_payload: {e}")))?;
        Ok(Self {
            id: PaymentId::parse_raw(r.id),
            user_id: UserId::parse_raw(r.user_id),
            target_type: PaymentTargetType::from_str(&r.target_type)?,
            target_id: r.target_id,
            provider: PaymentMethod::from_str(&r.provider)?,
            provider_ref: r.provider_ref,
            amount_minor: r.amount_minor,
            fee_minor: r.fee_minor,
            currency: CurrencyCode::from_str(&r.currency)?,
            status: PaymentStatus::from_str(&r.status)?,
            checkout_payload,
            failure_reason: r.failure_reason,
            paid_at: r.paid_at.as_deref().map(parse_ts).transpose()?,
            refunded_at: r.refunded_at.as_deref().map(parse_ts).transpose()?,
            created_at: parse_ts(&r.created_at)?,
            updated_at: parse_ts(&r.updated_at)?,
        })
    }
}

#[derive(FromRow)]
struct IdempotencyRow {
    idempotency_key: String,
    scope: String,
    user_id: String,
    request_hash: String,
    response_status: i64,
    response_body: String,
    expires_at: String,
}

// ---------------------------------------------------------------------------
// 1. UserRepository
// ---------------------------------------------------------------------------

#[async_trait]
impl UserRepository for SqliteStore {
    async fn create(&self, input: CreateUserInput) -> AppResult<User> {
        let _guard = self.write_gate.lock().await;
        let now = Utc::now();
        let now_s = fmt_ts(now);

        sqlx::query(
            r"
            INSERT INTO users (id, email, full_name, password_hash, role, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ",
        )
        .bind(input.id.as_str())
        .bind(&input.email)
        .bind(&input.full_name)
        .bind(&input.password_hash)
        .bind(input.role.as_str())
        .bind(&now_s)
        .bind(&now_s)
        .execute(&self.pool)
        .await
        .map_err(|e| {
            map_sqlite_unique_err(e, "EMAIL_ALREADY_EXISTS", "email is already registered")
        })?;

        Ok(User {
            id: input.id,
            email: input.email,
            full_name: input.full_name,
            password_hash: input.password_hash,
            role: input.role,
            created_at: now,
            updated_at: now,
        })
    }

    async fn find_by_email(&self, email: &str) -> AppResult<Option<User>> {
        let row = sqlx::query_as::<_, UserRow>(
            "SELECT id, email, full_name, password_hash, role, created_at, updated_at FROM users WHERE email = ?1",
        )
        .bind(email)
        .fetch_optional(&self.pool)
        .await?;
        row.map(User::try_from).transpose()
    }

    async fn find_by_id(&self, id: &UserId) -> AppResult<Option<User>> {
        let row = sqlx::query_as::<_, UserRow>(
            "SELECT id, email, full_name, password_hash, role, created_at, updated_at FROM users WHERE id = ?1",
        )
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.map(User::try_from).transpose()
    }
}

// ---------------------------------------------------------------------------
// 2. ProductRepository
// ---------------------------------------------------------------------------

#[async_trait]
impl ProductRepository for SqliteStore {
    async fn create(&self, input: CreateProductInput) -> AppResult<Product> {
        let _guard = self.write_gate.lock().await;
        let now = Utc::now();
        let now_s = fmt_ts(now);

        sqlx::query(
            r"
            INSERT INTO products
                (id, sku, name, slug, description, category, price_minor, currency, stock_qty, is_active, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10, ?11)
            ",
        )
        .bind(input.id.as_str())
        .bind(&input.sku)
        .bind(&input.name)
        .bind(&input.slug)
        .bind(&input.description)
        .bind(&input.category)
        .bind(input.price_minor)
        .bind(input.currency.as_str())
        .bind(input.stock_qty)
        .bind(&now_s)
        .bind(&now_s)
        .execute(&self.pool)
        .await
        .map_err(|e| {
            map_sqlite_unique_err(e, "PRODUCT_CONFLICT", "product SKU or slug already exists")
        })?;

        Ok(Product {
            id: input.id,
            sku: input.sku,
            name: input.name,
            slug: input.slug,
            description: input.description,
            category: input.category,
            price_minor: input.price_minor,
            currency: input.currency,
            stock_qty: input.stock_qty,
            is_active: true,
            created_at: now,
            updated_at: now,
        })
    }

    async fn update(&self, id: &ProductId, input: UpdateProductInput) -> AppResult<Product> {
        let _guard = self.write_gate.lock().await;
        let mut current = ProductRepository::find_by_id(self, id)
            .await?
            .ok_or_else(|| AppError::not_found("product", id.as_str()))?;

        if let Some(name) = input.name {
            current.name = name;
        }
        if let Some(description) = input.description {
            current.description = description;
        }
        if let Some(category) = input.category {
            current.category = category;
        }
        if let Some(price_minor) = input.price_minor {
            current.price_minor = price_minor;
        }
        if let Some(stock_qty) = input.stock_qty {
            current.stock_qty = stock_qty;
        }
        if let Some(is_active) = input.is_active {
            current.is_active = is_active;
        }
        current.updated_at = Utc::now();

        sqlx::query(
            r"
            UPDATE products
            SET name = ?1, description = ?2, category = ?3, price_minor = ?4,
                stock_qty = ?5, is_active = ?6, updated_at = ?7
            WHERE id = ?8
            ",
        )
        .bind(&current.name)
        .bind(&current.description)
        .bind(&current.category)
        .bind(current.price_minor)
        .bind(current.stock_qty)
        .bind(i64::from(current.is_active))
        .bind(fmt_ts(current.updated_at))
        .bind(id.as_str())
        .execute(&self.pool)
        .await?;

        Ok(current)
    }

    async fn find_by_id(&self, id: &ProductId) -> AppResult<Option<Product>> {
        let row = sqlx::query_as::<_, ProductRow>(
            r"
            SELECT id, sku, name, slug, description, category, price_minor, currency,
                   stock_qty, is_active, created_at, updated_at
            FROM products WHERE id = ?1
            ",
        )
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.map(Product::try_from).transpose()
    }

    async fn list(&self, filter: ProductFilter) -> AppResult<Vec<Product>> {
        let limit = filter.limit.clamp(1, 100);
        let offset = filter.offset.max(0);
        let search_pattern = filter
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("%{}%", s.to_ascii_lowercase()));

        let rows = sqlx::query_as::<_, ProductRow>(
            r"
            SELECT id, sku, name, slug, description, category, price_minor, currency,
                   stock_qty, is_active, created_at, updated_at
            FROM products
            WHERE (?1 = 1 OR is_active = 1)
              AND (?2 IS NULL OR category = ?2)
              AND (?3 IS NULL OR LOWER(name) LIKE ?3 OR LOWER(sku) LIKE ?3 OR LOWER(description) LIKE ?3)
            ORDER BY created_at DESC
            LIMIT ?4 OFFSET ?5
            ",
        )
        .bind(i64::from(filter.include_inactive))
        .bind(filter.category.as_deref())
        .bind(search_pattern.as_deref())
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter().map(Product::try_from).collect()
    }
}

// ---------------------------------------------------------------------------
// 3. OrderRepository
// ---------------------------------------------------------------------------

impl SqliteStore {
    async fn load_order_items_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        order_id: &OrderId,
    ) -> AppResult<Vec<OrderItem>> {
        let rows = sqlx::query_as::<_, OrderItemRow>(
            r"
            SELECT id, order_id, product_id, product_name, unit_price_minor, quantity, line_total_minor
            FROM order_items WHERE order_id = ?1 ORDER BY id ASC
            ",
        )
        .bind(order_id.as_str())
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows.into_iter().map(OrderItem::from).collect())
    }

    async fn load_order_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        order_id: &OrderId,
    ) -> AppResult<Option<Order>> {
        let Some(row) = sqlx::query_as::<_, OrderRow>(
            r"
            SELECT id, user_id, status, total_minor, currency, shipping_address,
                   tracking_code, notes, created_at, updated_at
            FROM orders WHERE id = ?1
            ",
        )
        .bind(order_id.as_str())
        .fetch_optional(&mut **tx)
        .await?
        else {
            return Ok(None);
        };
        let items = Self::load_order_items_tx(tx, order_id).await?;
        Ok(Some(row.into_order(items)?))
    }

    async fn hydrate_orders(&self, rows: Vec<OrderRow>) -> AppResult<Vec<Order>> {
        let mut orders = Vec::with_capacity(rows.len());
        for row in rows {
            let oid = OrderId::parse_raw(row.id.clone());
            let items = sqlx::query_as::<_, OrderItemRow>(
                r"
                SELECT id, order_id, product_id, product_name, unit_price_minor, quantity, line_total_minor
                FROM order_items WHERE order_id = ?1 ORDER BY id ASC
                ",
            )
            .bind(oid.as_str())
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(OrderItem::from)
            .collect();
            orders.push(row.into_order(items)?);
        }
        Ok(orders)
    }
}

#[async_trait]
impl OrderRepository for SqliteStore {
    async fn create_order_atomic(&self, cmd: CreateOrderCommand) -> AppResult<Order> {
        if cmd.items.is_empty() {
            return Err(AppError::validation("order must contain at least one item"));
        }

        // รวมสินค้าที่ product_id ซ้ำกันในคำสั่งซื้อเดียว (BTreeMap เพื่อให้ลำดับ deterministic ป้องกัน deadlock!)
        let mut merged: BTreeMap<ProductId, u32> = BTreeMap::new();
        for item in cmd.items {
            if item.quantity == 0 {
                return Err(AppError::validation("item quantity must be >= 1"));
            }
            let entry = merged.entry(item.product_id).or_insert(0);
            *entry = entry
                .checked_add(item.quantity)
                .ok_or_else(|| AppError::validation("item quantity overflow"))?;
        }

        let _guard = self.write_gate.lock().await;
        let mut tx = self.pool.begin().await?;
        let now_s = fmt_ts(Utc::now());

        let mut order_currency: Option<CurrencyCode> = None;
        let mut built_items: Vec<OrderItem> = Vec::with_capacity(merged.len());

        for (product_id, qty) in &merged {
            let prod_row = sqlx::query_as::<_, ProductRow>(
                r"
                SELECT id, sku, name, slug, description, category, price_minor, currency,
                       stock_qty, is_active, created_at, updated_at
                FROM products WHERE id = ?1
                ",
            )
            .bind(product_id.as_str())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| AppError::not_found("product", product_id.as_str()))?;

            let product = Product::try_from(prod_row)?;
            if !product.is_active {
                return Err(AppError::conflict(
                    "PRODUCT_INACTIVE",
                    format!("product '{}' is not available for purchase", product.name),
                ));
            }

            if let Some(curr) = order_currency {
                if curr != product.currency {
                    return Err(AppError::validation(
                        "all items in a single order must share the same currency",
                    ));
                }
            } else {
                order_currency = Some(product.currency);
            }

            // Atomic Conditional Stock Deduction: ไม่มีทางติดลบหรือ oversell!
            let updated = sqlx::query(
                r"
                UPDATE products
                SET stock_qty = stock_qty - ?1, updated_at = ?2
                WHERE id = ?3 AND stock_qty >= ?1 AND is_active = 1
                ",
            )
            .bind(i64::from(*qty))
            .bind(&now_s)
            .bind(product_id.as_str())
            .execute(&mut *tx)
            .await?;

            if updated.rows_affected() != 1 {
                return Err(AppError::conflict(
                    "INSUFFICIENT_STOCK",
                    format!(
                        "insufficient stock for product '{}' (requested {}, available {})",
                        product.name, qty, product.stock_qty
                    ),
                ));
            }

            let line_total_minor =
                checked_line_total(product.price_minor, *qty, product.currency)?;

            built_items.push(OrderItem {
                id: OrderItemId::new(),
                order_id: cmd.order_id.clone(),
                product_id: product.id,
                product_name: product.name,
                unit_price_minor: product.price_minor,
                quantity: i64::from(*qty),
                line_total_minor,
            });
        }

        let currency = order_currency.unwrap_or(CurrencyCode::Thb);
        let mut draft = OrderFlow::new_draft(
            cmd.order_id,
            cmd.user_id,
            currency,
            cmd.shipping_address,
            cmd.notes,
        )?;
        for item in built_items {
            draft.add_item(item)?;
        }
        // ใช้ Type-State Machine ยืนยันความถูกต้องก่อน persist!
        let order = draft.submit()?.into_order();

        sqlx::query(
            r"
            INSERT INTO orders
                (id, user_id, status, total_minor, currency, shipping_address, tracking_code, notes, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
            ",
        )
        .bind(order.id.as_str())
        .bind(order.user_id.as_str())
        .bind(order.status.as_str())
        .bind(order.total_minor)
        .bind(order.currency.as_str())
        .bind(&order.shipping_address)
        .bind(order.tracking_code.as_deref())
        .bind(order.notes.as_deref())
        .bind(fmt_ts(order.created_at))
        .bind(fmt_ts(order.updated_at))
        .execute(&mut *tx)
        .await?;

        for item in &order.items {
            sqlx::query(
                r"
                INSERT INTO order_items
                    (id, order_id, product_id, product_name, unit_price_minor, quantity, line_total_minor)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                ",
            )
            .bind(item.id.as_str())
            .bind(item.order_id.as_str())
            .bind(item.product_id.as_str())
            .bind(&item.product_name)
            .bind(item.unit_price_minor)
            .bind(item.quantity)
            .bind(item.line_total_minor)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(order)
    }

    async fn find_by_id(&self, id: &OrderId) -> AppResult<Option<Order>> {
        let Some(row) = sqlx::query_as::<_, OrderRow>(
            r"
            SELECT id, user_id, status, total_minor, currency, shipping_address,
                   tracking_code, notes, created_at, updated_at
            FROM orders WHERE id = ?1
            ",
        )
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        let mut orders = self.hydrate_orders(vec![row]).await?;
        Ok(orders.pop())
    }

    async fn list_by_user(&self, user_id: &UserId, limit: i64, offset: i64) -> AppResult<Vec<Order>> {
        let rows = sqlx::query_as::<_, OrderRow>(
            r"
            SELECT id, user_id, status, total_minor, currency, shipping_address,
                   tracking_code, notes, created_at, updated_at
            FROM orders WHERE user_id = ?1
            ORDER BY created_at DESC LIMIT ?2 OFFSET ?3
            ",
        )
        .bind(user_id.as_str())
        .bind(limit.clamp(1, 100))
        .bind(offset.max(0))
        .fetch_all(&self.pool)
        .await?;
        self.hydrate_orders(rows).await
    }

    async fn list_all(&self, limit: i64, offset: i64) -> AppResult<Vec<Order>> {
        let rows = sqlx::query_as::<_, OrderRow>(
            r"
            SELECT id, user_id, status, total_minor, currency, shipping_address,
                   tracking_code, notes, created_at, updated_at
            FROM orders
            ORDER BY created_at DESC LIMIT ?1 OFFSET ?2
            ",
        )
        .bind(limit.clamp(1, 100))
        .bind(offset.max(0))
        .fetch_all(&self.pool)
        .await?;
        self.hydrate_orders(rows).await
    }

    async fn ship_order(&self, id: &OrderId, tracking_code: String) -> AppResult<Order> {
        let _guard = self.write_gate.lock().await;
        let mut tx = self.pool.begin().await?;
        let existing = Self::load_order_tx(&mut tx, id)
            .await?
            .ok_or_else(|| AppError::not_found("order", id.as_str()))?;

        // Enforce Type-State transition: Paid -> Shipped
        let shipped = OrderFlow::<Paid>::from_persisted(existing)?
            .ship(tracking_code)?
            .into_order();

        sqlx::query(
            "UPDATE orders SET status = ?1, tracking_code = ?2, updated_at = ?3 WHERE id = ?4",
        )
        .bind(shipped.status.as_str())
        .bind(shipped.tracking_code.as_deref())
        .bind(fmt_ts(shipped.updated_at))
        .bind(id.as_str())
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(shipped)
    }

    async fn complete_order(&self, id: &OrderId) -> AppResult<Order> {
        let _guard = self.write_gate.lock().await;
        let mut tx = self.pool.begin().await?;
        let existing = Self::load_order_tx(&mut tx, id)
            .await?
            .ok_or_else(|| AppError::not_found("order", id.as_str()))?;

        // Enforce Type-State transition: Shipped -> Completed
        let completed = OrderFlow::<Shipped>::from_persisted(existing)?
            .complete()
            .into_order();

        sqlx::query("UPDATE orders SET status = ?1, updated_at = ?2 WHERE id = ?3")
            .bind(completed.status.as_str())
            .bind(fmt_ts(completed.updated_at))
            .bind(id.as_str())
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok(completed)
    }

    async fn cancel_and_restore_stock(&self, id: &OrderId) -> AppResult<Order> {
        let _guard = self.write_gate.lock().await;
        let mut tx = self.pool.begin().await?;
        let existing = Self::load_order_tx(&mut tx, id)
            .await?
            .ok_or_else(|| AppError::not_found("order", id.as_str()))?;

        // Enforce Type-State transition: PendingPayment -> Cancelled
        let cancelled = OrderFlow::<PendingPayment>::from_persisted(existing)?
            .cancel()
            .into_order();
        let now_s = fmt_ts(cancelled.updated_at);

        sqlx::query("UPDATE orders SET status = ?1, updated_at = ?2 WHERE id = ?3")
            .bind(cancelled.status.as_str())
            .bind(&now_s)
            .bind(id.as_str())
            .execute(&mut *tx)
            .await?;

        // คืนสต็อกสินค้ากลับทั้งหมดภายใน transaction เดียวกัน
        for item in &cancelled.items {
            sqlx::query(
                "UPDATE products SET stock_qty = stock_qty + ?1, updated_at = ?2 WHERE id = ?3",
            )
            .bind(item.quantity)
            .bind(&now_s)
            .bind(item.product_id.as_str())
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(cancelled)
    }
}

// ---------------------------------------------------------------------------
// 4. BookingRepository
// ---------------------------------------------------------------------------

#[async_trait]
impl BookingRepository for SqliteStore {
    async fn create_resource(&self, input: CreateResourceInput) -> AppResult<BookableResource> {
        let _guard = self.write_gate.lock().await;
        let now = Utc::now();
        let now_s = fmt_ts(now);

        sqlx::query(
            r"
            INSERT INTO bookable_resources
                (id, code, name, resource_type, description, hourly_rate_minor, currency, capacity, is_active, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9, ?10)
            ",
        )
        .bind(input.id.as_str())
        .bind(&input.code)
        .bind(&input.name)
        .bind(&input.resource_type)
        .bind(&input.description)
        .bind(input.hourly_rate_minor)
        .bind(input.currency.as_str())
        .bind(input.capacity)
        .bind(&now_s)
        .bind(&now_s)
        .execute(&self.pool)
        .await
        .map_err(|e| {
            map_sqlite_unique_err(e, "RESOURCE_CONFLICT", "resource code already exists")
        })?;

        Ok(BookableResource {
            id: input.id,
            code: input.code,
            name: input.name,
            resource_type: input.resource_type,
            description: input.description,
            hourly_rate_minor: input.hourly_rate_minor,
            currency: input.currency,
            capacity: input.capacity,
            is_active: true,
            created_at: now,
            updated_at: now,
        })
    }

    async fn find_resource_by_id(&self, id: &ResourceId) -> AppResult<Option<BookableResource>> {
        let row = sqlx::query_as::<_, ResourceRow>(
            r"
            SELECT id, code, name, resource_type, description, hourly_rate_minor,
                   currency, capacity, is_active, created_at, updated_at
            FROM bookable_resources WHERE id = ?1
            ",
        )
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.map(BookableResource::try_from).transpose()
    }

    async fn list_resources(
        &self,
        resource_type: Option<String>,
        limit: i64,
        offset: i64,
    ) -> AppResult<Vec<BookableResource>> {
        let rows = sqlx::query_as::<_, ResourceRow>(
            r"
            SELECT id, code, name, resource_type, description, hourly_rate_minor,
                   currency, capacity, is_active, created_at, updated_at
            FROM bookable_resources
            WHERE is_active = 1
              AND (?1 IS NULL OR resource_type = ?1)
            ORDER BY created_at DESC LIMIT ?2 OFFSET ?3
            ",
        )
        .bind(resource_type.as_deref())
        .bind(limit.clamp(1, 100))
        .bind(offset.max(0))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(BookableResource::try_from).collect()
    }

    async fn list_active_overlapping(
        &self,
        resource_id: &ResourceId,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> AppResult<Vec<Booking>> {
        let now_s = fmt_ts(Utc::now());
        let rows = sqlx::query_as::<_, BookingRow>(
            r"
            SELECT id, resource_id, user_id, start_at, end_at, guest_count, status,
                   total_minor, currency, hold_expires_at, notes, created_at, updated_at
            FROM bookings
            WHERE resource_id = ?1
              AND status IN ('held', 'confirmed', 'checked_in')
              AND (status != 'held' OR hold_expires_at IS NULL OR hold_expires_at > ?2)
              AND start_at < ?3 AND end_at > ?4
            ORDER BY start_at ASC
            ",
        )
        .bind(resource_id.as_str())
        .bind(&now_s)
        .bind(fmt_ts(to))
        .bind(fmt_ts(from))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(Booking::try_from).collect()
    }

    async fn create_hold_atomic(&self, cmd: CreateBookingCommand) -> AppResult<Booking> {
        let _guard = self.write_gate.lock().await;
        let mut tx = self.pool.begin().await?;
        let now = Utc::now();
        let now_s = fmt_ts(now);

        // 1. ปล่อย hold ที่หมดอายุแล้วของ resource นี้ทันที
        sqlx::query(
            r"
            UPDATE bookings
            SET status = 'expired', hold_expires_at = NULL, updated_at = ?1
            WHERE resource_id = ?2 AND status = 'held' AND hold_expires_at IS NOT NULL AND hold_expires_at <= ?1
            ",
        )
        .bind(&now_s)
        .bind(cmd.resource_id.as_str())
        .execute(&mut *tx)
        .await?;

        // 2. โหลดข้อมูล resource
        let res_row = sqlx::query_as::<_, ResourceRow>(
            r"
            SELECT id, code, name, resource_type, description, hourly_rate_minor,
                   currency, capacity, is_active, created_at, updated_at
            FROM bookable_resources WHERE id = ?1
            ",
        )
        .bind(cmd.resource_id.as_str())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AppError::not_found("resource", cmd.resource_id.as_str()))?;

        let resource = BookableResource::try_from(res_row)?;
        if !resource.is_active {
            return Err(AppError::conflict(
                "RESOURCE_INACTIVE",
                format!("resource '{}' is not open for booking", resource.name),
            ));
        }

        // 3. ตรวจ overlap และ capacity ในช่วง `[start_at, end_at)`
        let occupied: i64 = sqlx::query_scalar(
            r"
            SELECT COALESCE(SUM(guest_count), 0)
            FROM bookings
            WHERE resource_id = ?1
              AND status IN ('held', 'confirmed', 'checked_in')
              AND start_at < ?2 AND end_at > ?3
            ",
        )
        .bind(cmd.resource_id.as_str())
        .bind(fmt_ts(cmd.range.end_at))
        .bind(fmt_ts(cmd.range.start_at))
        .fetch_one(&mut *tx)
        .await?;

        if occupied + cmd.guest_count > resource.capacity {
            return Err(AppError::conflict(
                "SLOT_CONFLICT",
                format!(
                    "time slot unavailable for '{}' (occupied {}/{}, requested {})",
                    resource.name, occupied, resource.capacity, cmd.guest_count
                ),
            ));
        }

        // 4. คำนวณราคาด้วย integer arithmetic และสร้างผ่าน Type-State `BookingFlow<Held>`
        let slot_total_minor = cmd.range.calculate_total_minor(resource.hourly_rate_minor)?;
        let total_minor = slot_total_minor
            .checked_mul(cmd.guest_count)
            .ok_or_else(|| AppError::validation("booking total overflow"))?;

        let booking = BookingFlow::<Held>::new_hold(
            cmd.resource_id,
            cmd.user_id,
            cmd.range,
            cmd.guest_count,
            total_minor,
            resource.currency,
            cmd.hold_ttl_secs,
            cmd.notes,
        )?
        .into_booking();

        sqlx::query(
            r"
            INSERT INTO bookings
                (id, resource_id, user_id, start_at, end_at, guest_count, status,
                 total_minor, currency, hold_expires_at, notes, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
            ",
        )
        .bind(booking.id.as_str())
        .bind(booking.resource_id.as_str())
        .bind(booking.user_id.as_str())
        .bind(fmt_ts(booking.start_at))
        .bind(fmt_ts(booking.end_at))
        .bind(booking.guest_count)
        .bind(booking.status.as_str())
        .bind(booking.total_minor)
        .bind(booking.currency.as_str())
        .bind(booking.hold_expires_at.map(fmt_ts))
        .bind(booking.notes.as_deref())
        .bind(fmt_ts(booking.created_at))
        .bind(fmt_ts(booking.updated_at))
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(booking)
    }

    async fn find_booking_by_id(&self, id: &BookingId) -> AppResult<Option<Booking>> {
        let row = sqlx::query_as::<_, BookingRow>(
            r"
            SELECT id, resource_id, user_id, start_at, end_at, guest_count, status,
                   total_minor, currency, hold_expires_at, notes, created_at, updated_at
            FROM bookings WHERE id = ?1
            ",
        )
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.map(Booking::try_from).transpose()
    }

    async fn list_bookings_by_user(
        &self,
        user_id: &UserId,
        limit: i64,
        offset: i64,
    ) -> AppResult<Vec<Booking>> {
        let rows = sqlx::query_as::<_, BookingRow>(
            r"
            SELECT id, resource_id, user_id, start_at, end_at, guest_count, status,
                   total_minor, currency, hold_expires_at, notes, created_at, updated_at
            FROM bookings WHERE user_id = ?1
            ORDER BY created_at DESC LIMIT ?2 OFFSET ?3
            ",
        )
        .bind(user_id.as_str())
        .bind(limit.clamp(1, 100))
        .bind(offset.max(0))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(Booking::try_from).collect()
    }

    async fn list_all_bookings(&self, limit: i64, offset: i64) -> AppResult<Vec<Booking>> {
        let rows = sqlx::query_as::<_, BookingRow>(
            r"
            SELECT id, resource_id, user_id, start_at, end_at, guest_count, status,
                   total_minor, currency, hold_expires_at, notes, created_at, updated_at
            FROM bookings
            ORDER BY created_at DESC LIMIT ?1 OFFSET ?2
            ",
        )
        .bind(limit.clamp(1, 100))
        .bind(offset.max(0))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(Booking::try_from).collect()
    }

    async fn transition_booking(
        &self,
        id: &BookingId,
        target_status: BookingStatus,
    ) -> AppResult<Booking> {
        let _guard = self.write_gate.lock().await;
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query_as::<_, BookingRow>(
            r"
            SELECT id, resource_id, user_id, start_at, end_at, guest_count, status,
                   total_minor, currency, hold_expires_at, notes, created_at, updated_at
            FROM bookings WHERE id = ?1
            ",
        )
        .bind(id.as_str())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AppError::not_found("booking", id.as_str()))?;
        let existing = Booking::try_from(row)?;

        // Enforce Type-State Machine transition!
        let next = match (existing.status, target_status) {
            (BookingStatus::Confirmed, BookingStatus::CheckedIn) => {
                BookingFlow::<Confirmed>::from_persisted(existing)?
                    .check_in()
                    .into_booking()
            }
            (BookingStatus::CheckedIn, BookingStatus::Completed) => {
                BookingFlow::<CheckedIn>::from_persisted(existing)?
                    .complete()
                    .into_booking()
            }
            (BookingStatus::Held, BookingStatus::Cancelled) => {
                BookingFlow::<Held>::from_persisted(existing)?
                    .cancel()
                    .into_booking()
            }
            (BookingStatus::Confirmed, BookingStatus::Cancelled) => {
                BookingFlow::<Confirmed>::from_persisted(existing)?
                    .cancel()
                    .into_booking()
            }
            (from, to) => {
                return Err(AppError::conflict(
                    "INVALID_STATE_TRANSITION",
                    format!("cannot transition booking from '{from}' to '{to}'"),
                ));
            }
        };

        sqlx::query(
            "UPDATE bookings SET status = ?1, hold_expires_at = ?2, updated_at = ?3 WHERE id = ?4",
        )
        .bind(next.status.as_str())
        .bind(next.hold_expires_at.map(fmt_ts))
        .bind(fmt_ts(next.updated_at))
        .bind(id.as_str())
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(next)
    }

    async fn expire_stale_holds(&self, now: DateTime<Utc>) -> AppResult<u64> {
        let _guard = self.write_gate.lock().await;
        let now_s = fmt_ts(now);
        let res = sqlx::query(
            r"
            UPDATE bookings
            SET status = 'expired', hold_expires_at = NULL, updated_at = ?1
            WHERE status = 'held' AND hold_expires_at IS NOT NULL AND hold_expires_at <= ?1
            ",
        )
        .bind(&now_s)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }
}

// ---------------------------------------------------------------------------
// 5. PaymentRepository
// ---------------------------------------------------------------------------

#[async_trait]
impl PaymentRepository for SqliteStore {
    async fn create(&self, payment: Payment) -> AppResult<Payment> {
        let _guard = self.write_gate.lock().await;
        let payload_str = serde_json::to_string(&payment.checkout_payload)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("serialize checkout_payload: {e}")))?;

        sqlx::query(
            r"
            INSERT INTO payments
                (id, user_id, target_type, target_id, provider, provider_ref, amount_minor,
                 fee_minor, currency, status, checkout_payload, failure_reason, paid_at,
                 refunded_at, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
            ",
        )
        .bind(payment.id.as_str())
        .bind(payment.user_id.as_str())
        .bind(payment.target_type.as_str())
        .bind(&payment.target_id)
        .bind(payment.provider.as_str())
        .bind(&payment.provider_ref)
        .bind(payment.amount_minor)
        .bind(payment.fee_minor)
        .bind(payment.currency.as_str())
        .bind(payment.status.as_str())
        .bind(&payload_str)
        .bind(payment.failure_reason.as_deref())
        .bind(payment.paid_at.map(fmt_ts))
        .bind(payment.refunded_at.map(fmt_ts))
        .bind(fmt_ts(payment.created_at))
        .bind(fmt_ts(payment.updated_at))
        .execute(&self.pool)
        .await?;

        Ok(payment)
    }

    async fn find_by_id(&self, id: &PaymentId) -> AppResult<Option<Payment>> {
        let row = sqlx::query_as::<_, PaymentRow>(
            r"
            SELECT id, user_id, target_type, target_id, provider, provider_ref, amount_minor,
                   fee_minor, currency, status, checkout_payload, failure_reason, paid_at,
                   refunded_at, created_at, updated_at
            FROM payments WHERE id = ?1
            ",
        )
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.map(Payment::try_from).transpose()
    }

    async fn find_by_provider_ref(&self, provider_ref: &str) -> AppResult<Option<Payment>> {
        let row = sqlx::query_as::<_, PaymentRow>(
            r"
            SELECT id, user_id, target_type, target_id, provider, provider_ref, amount_minor,
                   fee_minor, currency, status, checkout_payload, failure_reason, paid_at,
                   refunded_at, created_at, updated_at
            FROM payments WHERE provider_ref = ?1
            ",
        )
        .bind(provider_ref)
        .fetch_optional(&self.pool)
        .await?;
        row.map(Payment::try_from).transpose()
    }

    async fn list_by_user(
        &self,
        user_id: &UserId,
        limit: i64,
        offset: i64,
    ) -> AppResult<Vec<Payment>> {
        let rows = sqlx::query_as::<_, PaymentRow>(
            r"
            SELECT id, user_id, target_type, target_id, provider, provider_ref, amount_minor,
                   fee_minor, currency, status, checkout_payload, failure_reason, paid_at,
                   refunded_at, created_at, updated_at
            FROM payments WHERE user_id = ?1
            ORDER BY created_at DESC LIMIT ?2 OFFSET ?3
            ",
        )
        .bind(user_id.as_str())
        .bind(limit.clamp(1, 100))
        .bind(offset.max(0))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(Payment::try_from).collect()
    }

    async fn settle_webhook_atomic(
        &self,
        event_id: &str,
        provider: PaymentMethod,
        provider_ref: &str,
        event_type: WebhookEventType,
        failure_reason: Option<String>,
    ) -> AppResult<WebhookSettlementResult> {
        let _guard = self.write_gate.lock().await;
        let mut tx = self.pool.begin().await?;
        let now = Utc::now();
        let now_s = fmt_ts(now);

        // 1. ตรวจ Webhook Event Deduplication (Replay-safe Idempotency!)
        let already_processed: Option<String> = sqlx::query_scalar(
            "SELECT payment_id FROM webhook_events WHERE event_id = ?1",
        )
        .bind(event_id)
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(existing_payment_id) = already_processed {
            let row = sqlx::query_as::<_, PaymentRow>(
                r"
                SELECT id, user_id, target_type, target_id, provider, provider_ref, amount_minor,
                       fee_minor, currency, status, checkout_payload, failure_reason, paid_at,
                       refunded_at, created_at, updated_at
                FROM payments WHERE id = ?1
                ",
            )
            .bind(&existing_payment_id)
            .fetch_one(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(WebhookSettlementResult {
                payment: Payment::try_from(row)?,
                duplicate_event: true,
            });
        }

        // 2. โหลด Payment จาก `provider_ref`
        let pay_row = sqlx::query_as::<_, PaymentRow>(
            r"
            SELECT id, user_id, target_type, target_id, provider, provider_ref, amount_minor,
                   fee_minor, currency, status, checkout_payload, failure_reason, paid_at,
                   refunded_at, created_at, updated_at
            FROM payments WHERE provider_ref = ?1
            ",
        )
        .bind(provider_ref)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AppError::not_found("payment", provider_ref))?;
        let payment = Payment::try_from(pay_row)?;

        if payment.provider != provider {
            return Err(AppError::validation(format!(
                "webhook provider '{provider}' does not match payment provider '{}'",
                payment.provider
            )));
        }

        // บันทึก event_id ลง ledger ภายใน transaction เดียวกัน
        sqlx::query(
            r"
            INSERT INTO webhook_events (event_id, provider, payment_id, event_type, processed_at)
            VALUES (?1, ?2, ?3, ?4, ?5)
            ",
        )
        .bind(event_id)
        .bind(provider.as_str())
        .bind(payment.id.as_str())
        .bind(event_type.as_str())
        .bind(&now_s)
        .execute(&mut *tx)
        .await?;

        // 3. รัน Type-State Transition บน Payment และ Target (Order หรือ Booking)
        let pending_flow = PaymentFlow::<Pending>::from_persisted(payment)?;

        let updated_payment = match event_type {
            WebhookEventType::PaymentSucceeded => {
                let succeeded = pending_flow.mark_succeeded().into_payment();

                sqlx::query(
                    r"
                    UPDATE payments
                    SET status = ?1, failure_reason = NULL, paid_at = ?2, updated_at = ?3
                    WHERE id = ?4
                    ",
                )
                .bind(succeeded.status.as_str())
                .bind(succeeded.paid_at.map(fmt_ts))
                .bind(fmt_ts(succeeded.updated_at))
                .bind(succeeded.id.as_str())
                .execute(&mut *tx)
                .await?;

                match succeeded.target_type {
                    PaymentTargetType::Order => {
                        let oid = OrderId::parse_raw(succeeded.target_id.clone());
                        let order = Self::load_order_tx(&mut tx, &oid)
                            .await?
                            .ok_or_else(|| AppError::not_found("order", oid.as_str()))?;
                        let paid_order = OrderFlow::<PendingPayment>::from_persisted(order)?
                            .mark_paid(succeeded.amount_minor)?
                            .into_order();

                        sqlx::query("UPDATE orders SET status = ?1, updated_at = ?2 WHERE id = ?3")
                            .bind(paid_order.status.as_str())
                            .bind(fmt_ts(paid_order.updated_at))
                            .bind(oid.as_str())
                            .execute(&mut *tx)
                            .await?;
                    }
                    PaymentTargetType::Booking => {
                        let bid = BookingId::parse_raw(succeeded.target_id.clone());
                        let row = sqlx::query_as::<_, BookingRow>(
                            r"
                            SELECT id, resource_id, user_id, start_at, end_at, guest_count, status,
                                   total_minor, currency, hold_expires_at, notes, created_at, updated_at
                            FROM bookings WHERE id = ?1
                            ",
                        )
                        .bind(bid.as_str())
                        .fetch_optional(&mut *tx)
                        .await?
                        .ok_or_else(|| AppError::not_found("booking", bid.as_str()))?;
                        let booking = Booking::try_from(row)?;
                        let confirmed = BookingFlow::<Held>::from_persisted(booking)?
                            .confirm(now)?
                            .into_booking();

                        sqlx::query(
                            "UPDATE bookings SET status = ?1, hold_expires_at = NULL, updated_at = ?2 WHERE id = ?3",
                        )
                        .bind(confirmed.status.as_str())
                        .bind(fmt_ts(confirmed.updated_at))
                        .bind(bid.as_str())
                        .execute(&mut *tx)
                        .await?;
                    }
                }

                succeeded
            }
            WebhookEventType::PaymentFailed => {
                let reason = failure_reason.unwrap_or_else(|| "payment declined by provider".into());
                let failed = pending_flow.mark_failed(reason).into_payment();

                sqlx::query(
                    "UPDATE payments SET status = ?1, failure_reason = ?2, updated_at = ?3 WHERE id = ?4",
                )
                .bind(failed.status.as_str())
                .bind(failed.failure_reason.as_deref())
                .bind(fmt_ts(failed.updated_at))
                .bind(failed.id.as_str())
                .execute(&mut *tx)
                .await?;

                failed
            }
        };

        tx.commit().await?;
        Ok(WebhookSettlementResult {
            payment: updated_payment,
            duplicate_event: false,
        })
    }

    async fn refund_atomic(&self, payment_id: &PaymentId) -> AppResult<Payment> {
        let _guard = self.write_gate.lock().await;
        let mut tx = self.pool.begin().await?;

        let pay_row = sqlx::query_as::<_, PaymentRow>(
            r"
            SELECT id, user_id, target_type, target_id, provider, provider_ref, amount_minor,
                   fee_minor, currency, status, checkout_payload, failure_reason, paid_at,
                   refunded_at, created_at, updated_at
            FROM payments WHERE id = ?1
            ",
        )
        .bind(payment_id.as_str())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AppError::not_found("payment", payment_id.as_str()))?;
        let payment = Payment::try_from(pay_row)?;

        // Enforce Type-State: Succeeded -> Refunded
        let refunded = PaymentFlow::<Succeeded>::from_persisted(payment)?
            .refund()
            .into_payment();
        let now_s = fmt_ts(refunded.updated_at);

        sqlx::query(
            "UPDATE payments SET status = ?1, refunded_at = ?2, updated_at = ?3 WHERE id = ?4",
        )
        .bind(refunded.status.as_str())
        .bind(refunded.refunded_at.map(fmt_ts))
        .bind(&now_s)
        .bind(payment_id.as_str())
        .execute(&mut *tx)
        .await?;

        match refunded.target_type {
            PaymentTargetType::Order => {
                let oid = OrderId::parse_raw(refunded.target_id.clone());
                if let Some(order) = Self::load_order_tx(&mut tx, &oid).await? {
                    let refunded_order = OrderFlow::<Paid>::from_persisted(order)?
                        .refund()
                        .into_order();
                    sqlx::query("UPDATE orders SET status = ?1, updated_at = ?2 WHERE id = ?3")
                        .bind(refunded_order.status.as_str())
                        .bind(&now_s)
                        .bind(oid.as_str())
                        .execute(&mut *tx)
                        .await?;

                    // คืนสต็อกสินค้าเมื่อ refund สำเร็จ
                    for item in &refunded_order.items {
                        sqlx::query(
                            "UPDATE products SET stock_qty = stock_qty + ?1, updated_at = ?2 WHERE id = ?3",
                        )
                        .bind(item.quantity)
                        .bind(&now_s)
                        .bind(item.product_id.as_str())
                        .execute(&mut *tx)
                        .await?;
                    }
                }
            }
            PaymentTargetType::Booking => {
                let bid = BookingId::parse_raw(refunded.target_id.clone());
                let row = sqlx::query_as::<_, BookingRow>(
                    r"
                    SELECT id, resource_id, user_id, start_at, end_at, guest_count, status,
                           total_minor, currency, hold_expires_at, notes, created_at, updated_at
                    FROM bookings WHERE id = ?1
                    ",
                )
                .bind(bid.as_str())
                .fetch_optional(&mut *tx)
                .await?;
                if let Some(row) = row {
                    let booking = Booking::try_from(row)?;
                    let cancelled = BookingFlow::<Confirmed>::from_persisted(booking)?
                        .cancel()
                        .into_booking();
                    sqlx::query("UPDATE bookings SET status = ?1, updated_at = ?2 WHERE id = ?3")
                        .bind(cancelled.status.as_str())
                        .bind(&now_s)
                        .bind(bid.as_str())
                        .execute(&mut *tx)
                        .await?;
                }
            }
        }

        tx.commit().await?;
        Ok(refunded)
    }
}

// ---------------------------------------------------------------------------
// 6. IdempotencyRepository
// ---------------------------------------------------------------------------

#[async_trait]
impl IdempotencyRepository for SqliteStore {
    async fn get(
        &self,
        key: &str,
        scope: &str,
        user_id: &UserId,
    ) -> AppResult<Option<IdempotencyRecord>> {
        let now_s = fmt_ts(Utc::now());
        let row = sqlx::query_as::<_, IdempotencyRow>(
            r"
            SELECT idempotency_key, scope, user_id, request_hash, response_status, response_body, expires_at
            FROM idempotency_keys
            WHERE idempotency_key = ?1 AND scope = ?2 AND user_id = ?3 AND expires_at > ?4
            ",
        )
        .bind(key)
        .bind(scope)
        .bind(user_id.as_str())
        .bind(&now_s)
        .fetch_optional(&self.pool)
        .await?;

        let Some(r) = row else {
            return Ok(None);
        };
        Ok(Some(IdempotencyRecord {
            idempotency_key: r.idempotency_key,
            scope: r.scope,
            user_id: UserId::parse_raw(r.user_id),
            request_hash: r.request_hash,
            response_status: u16::try_from(r.response_status).unwrap_or(200),
            response_body: r.response_body,
            expires_at: parse_ts(&r.expires_at)?,
        }))
    }

    async fn save(&self, record: IdempotencyRecord) -> AppResult<()> {
        let _guard = self.write_gate.lock().await;
        let now_s = fmt_ts(Utc::now());
        sqlx::query(
            r"
            INSERT OR REPLACE INTO idempotency_keys
                (idempotency_key, scope, user_id, request_hash, response_status, response_body, created_at, expires_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            ",
        )
        .bind(&record.idempotency_key)
        .bind(&record.scope)
        .bind(record.user_id.as_str())
        .bind(&record.request_hash)
        .bind(i64::from(record.response_status))
        .bind(&record.response_body)
        .bind(&now_s)
        .bind(fmt_ts(record.expires_at))
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
