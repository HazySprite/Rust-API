//! E-Commerce Service: Catalog (with Sharded Cache) + Orders (Idempotent + Atomic Stock).

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tracing::{info, instrument};
use utoipa::ToSchema;

use crate::domain::ecommerce::{Order, Product};
use crate::domain::ids::{OrderId, ProductId, UserId};
use crate::domain::money::CurrencyCode;
use crate::domain::sanitize::{sanitize_plain_text, slugify};
use crate::domain::user::UserRole;
use crate::error::{AppError, AppResult};
use crate::infra::cache::ShardedCache;
use crate::infra::db::repositories::{
    CreateOrderCommand, CreateProductInput, IdempotencyRepository, OrderItemRequest,
    OrderRepository, ProductFilter, ProductRepository, UpdateProductInput,
};
use crate::infra::metrics::ApiMetrics;
use crate::services::{IdempotencyContext, IdempotentOutcome, run_idempotent};

const PRODUCT_CACHE_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateProductRequest {
    #[schema(example = "KB-MECH-001")]
    pub sku: String,
    #[schema(example = "Mechanical Keyboard 75%")]
    pub name: String,
    #[serde(default)]
    #[schema(example = "Hot-swappable mechanical keyboard with Thai/EN keycaps")]
    pub description: String,
    #[serde(default = "default_category")]
    #[schema(example = "electronics")]
    pub category: String,
    /// ราคาในหน่วยย่อย (เช่น 350000 = 3,500.00 THB)
    #[schema(example = 350_000)]
    pub price_minor: i64,
    #[serde(default)]
    pub currency: CurrencyCode,
    #[schema(example = 25)]
    pub stock_qty: i64,
}

fn default_category() -> String {
    "general".to_string()
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateProductRequest {
    pub name: Option<String>,
    pub description: Option<String>,
    pub category: Option<String>,
    pub price_minor: Option<i64>,
    pub stock_qty: Option<i64>,
    pub is_active: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct CreateOrderItemPayload {
    pub product_id: ProductId,
    #[schema(example = 1)]
    pub quantity: u32,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct CreateOrderRequest {
    pub items: Vec<CreateOrderItemPayload>,
    #[schema(example = "99 Rama IX Rd, Huai Khwang, Bangkok 10310")]
    pub shipping_address: String,
    pub notes: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct ShipOrderRequest {
    #[schema(example = "TH-EMS-20260001")]
    pub tracking_code: String,
}

#[derive(Clone)]
pub struct EcommerceService {
    products: Arc<dyn ProductRepository>,
    orders: Arc<dyn OrderRepository>,
    idempotency: Arc<dyn IdempotencyRepository>,
    product_cache: Arc<ShardedCache<Product, 16>>,
    metrics: Arc<ApiMetrics>,
}

impl EcommerceService {
    pub fn new(
        products: Arc<dyn ProductRepository>,
        orders: Arc<dyn OrderRepository>,
        idempotency: Arc<dyn IdempotencyRepository>,
        product_cache: Arc<ShardedCache<Product, 16>>,
        metrics: Arc<ApiMetrics>,
    ) -> Self {
        Self {
            products,
            orders,
            idempotency,
            product_cache,
            metrics,
        }
    }

    #[instrument(skip(self, req), fields(sku = %req.sku))]
    pub async fn create_product(&self, req: CreateProductRequest) -> AppResult<Product> {
        let sku = req.sku.trim().to_ascii_uppercase();
        if sku.is_empty() {
            return Err(AppError::validation("sku cannot be empty"));
        }
        let name = sanitize_plain_text(&req.name).into_owned();
        if name.is_empty() {
            return Err(AppError::validation("product name cannot be empty"));
        }
        if req.price_minor < 0 {
            return Err(AppError::validation("price_minor cannot be negative"));
        }
        if req.stock_qty < 0 {
            return Err(AppError::validation("stock_qty cannot be negative"));
        }

        let mut slug = slugify(&name).into_owned();
        if slug.is_empty() {
            slug = sku.to_ascii_lowercase();
        }
        let product_id = ProductId::new();
        let unique_slug = format!("{slug}-{}", &product_id.as_str()[product_id.as_str().len().saturating_sub(6)..]);

        let product = self
            .products
            .create(CreateProductInput {
                id: product_id,
                sku,
                name,
                slug: unique_slug,
                description: sanitize_plain_text(&req.description).into_owned(),
                category: req.category.trim().to_ascii_lowercase(),
                price_minor: req.price_minor,
                currency: req.currency,
                stock_qty: req.stock_qty,
            })
            .await?;

        self.product_cache
            .set(product.id.as_str().to_owned(), product.clone(), PRODUCT_CACHE_TTL);
        info!(product_id = %product.id, sku = %product.sku, "created product");
        Ok(product)
    }

    pub async fn update_product(
        &self,
        id: &ProductId,
        req: UpdateProductRequest,
    ) -> AppResult<Product> {
        if let Some(price) = req.price_minor
            && price < 0
        {
            return Err(AppError::validation("price_minor cannot be negative"));
        }
        if let Some(stock) = req.stock_qty
            && stock < 0
        {
            return Err(AppError::validation("stock_qty cannot be negative"));
        }

        let updated = self
            .products
            .update(
                id,
                UpdateProductInput {
                    name: req.name.map(|s| sanitize_plain_text(&s).into_owned()),
                    description: req.description.map(|s| sanitize_plain_text(&s).into_owned()),
                    category: req.category.map(|s| s.trim().to_ascii_lowercase()),
                    price_minor: req.price_minor,
                    stock_qty: req.stock_qty,
                    is_active: req.is_active,
                },
            )
            .await?;

        self.product_cache.invalidate(id.as_str());
        Ok(updated)
    }

    /// อ่านข้อมูลสินค้าผ่าน 16-Shard Concurrent Cache พร้อมบันทึก cache hit/miss metrics!
    pub async fn get_product(&self, id: &ProductId) -> AppResult<Product> {
        if let Some(cached) = self.product_cache.get(id.as_str()) {
            self.metrics.record_cache_hit();
            return Ok(cached);
        }
        self.metrics.record_cache_miss();

        let product = self
            .products
            .find_by_id(id)
            .await?
            .ok_or_else(|| AppError::not_found("product", id.as_str()))?;

        self.product_cache
            .set(id.as_str().to_owned(), product.clone(), PRODUCT_CACHE_TTL);
        Ok(product)
    }

    pub async fn list_products(&self, filter: ProductFilter) -> AppResult<Vec<Product>> {
        self.products.list(filter).await
    }

    #[instrument(skip(self, req), fields(user_id = %user_id))]
    pub async fn create_order(
        &self,
        user_id: &UserId,
        req: CreateOrderRequest,
        idempotency_key: Option<&str>,
    ) -> AppResult<IdempotentOutcome<Order>> {
        let shipping_address = sanitize_plain_text(&req.shipping_address).into_owned();
        if shipping_address.is_empty() {
            return Err(AppError::validation("shipping_address cannot be empty"));
        }
        if req.items.is_empty() {
            return Err(AppError::validation("order must contain at least one item"));
        }

        let notes = req.notes.as_deref().map(|n| sanitize_plain_text(n).into_owned());
        let affected_ids: Vec<ProductId> = req.items.iter().map(|i| i.product_id.clone()).collect();
        let items: Vec<OrderItemRequest> = req
            .items
            .iter()
            .map(|i| OrderItemRequest {
                product_id: i.product_id.clone(),
                quantity: i.quantity,
            })
            .collect();

        let outcome = run_idempotent(
            self.idempotency.as_ref(),
            self.metrics.as_ref(),
            IdempotencyContext {
                key: idempotency_key,
                scope: "create_order",
                user_id,
                status_code: 201,
            },
            &req,
            || async {
                let order = self
                    .orders
                    .create_order_atomic(CreateOrderCommand {
                        order_id: OrderId::new(),
                        user_id: user_id.clone(),
                        shipping_address,
                        notes,
                        items,
                    })
                    .await?;

                for pid in &affected_ids {
                    self.product_cache.invalidate(pid.as_str());
                }
                self.metrics.record_order_created();
                info!(order_id = %order.id, total_minor = order.total_minor, "created order");
                Ok(order)
            },
        )
        .await?;

        Ok(outcome)
    }

    pub async fn get_order(
        &self,
        order_id: &OrderId,
        actor_id: &UserId,
        actor_role: UserRole,
    ) -> AppResult<Order> {
        let order = self
            .orders
            .find_by_id(order_id)
            .await?
            .ok_or_else(|| AppError::not_found("order", order_id.as_str()))?;

        if !actor_role.is_admin() && order.user_id != *actor_id {
            return Err(AppError::forbidden("you do not have access to this order"));
        }
        Ok(order)
    }

    pub async fn list_orders(
        &self,
        actor_id: &UserId,
        actor_role: UserRole,
        limit: i64,
        offset: i64,
    ) -> AppResult<Vec<Order>> {
        if actor_role.is_admin() {
            self.orders.list_all(limit, offset).await
        } else {
            self.orders.list_by_user(actor_id, limit, offset).await
        }
    }

    pub async fn ship_order(&self, order_id: &OrderId, req: ShipOrderRequest) -> AppResult<Order> {
        let tracking = sanitize_plain_text(&req.tracking_code).into_owned();
        let order = self.orders.ship_order(order_id, tracking).await?;
        info!(order_id = %order.id, tracking = ?order.tracking_code, "order shipped");
        Ok(order)
    }

    pub async fn complete_order(
        &self,
        order_id: &OrderId,
        actor_id: &UserId,
        actor_role: UserRole,
    ) -> AppResult<Order> {
        let _ = self.get_order(order_id, actor_id, actor_role).await?;
        let order = self.orders.complete_order(order_id).await?;
        info!(order_id = %order.id, "order completed");
        Ok(order)
    }

    pub async fn cancel_order(
        &self,
        order_id: &OrderId,
        actor_id: &UserId,
        actor_role: UserRole,
    ) -> AppResult<Order> {
        let _ = self.get_order(order_id, actor_id, actor_role).await?;
        let cancelled = self.orders.cancel_and_restore_stock(order_id).await?;
        for item in &cancelled.items {
            self.product_cache.invalidate(item.product_id.as_str());
        }
        info!(order_id = %cancelled.id, "order cancelled and stock restored");
        Ok(cancelled)
    }
}
