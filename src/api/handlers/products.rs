//! E-Commerce Product Catalog Handlers (`/api/v1/products/*`).

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use utoipa::IntoParams;

use crate::api::extractors::AdminUser;
use crate::api::state::AppState;
use crate::domain::ecommerce::Product;
use crate::domain::ids::ProductId;
use crate::error::{AppResult, ErrorEnvelope};
use crate::infra::db::repositories::ProductFilter;
use crate::services::ecommerce_service::{CreateProductRequest, UpdateProductRequest};

#[derive(Debug, Deserialize, IntoParams)]
pub struct ListProductsQuery {
    pub category: Option<String>,
    pub search: Option<String>,
    #[serde(default)]
    pub include_inactive: bool,
    #[serde(default = "default_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

fn default_limit() -> i64 {
    20
}

#[utoipa::path(
    get,
    path = "/api/v1/products",
    tag = "E-Commerce",
    params(ListProductsQuery),
    responses((status = 200, description = "List of products", body = Vec<Product>))
)]
pub async fn list_products(
    State(state): State<AppState>,
    Query(q): Query<ListProductsQuery>,
) -> AppResult<Json<Vec<Product>>> {
    let products = state
        .ecommerce
        .list_products(ProductFilter {
            category: q.category,
            search: q.search,
            include_inactive: q.include_inactive,
            limit: q.limit,
            offset: q.offset,
        })
        .await?;
    Ok(Json(products))
}

#[utoipa::path(
    get,
    path = "/api/v1/products/{id}",
    tag = "E-Commerce",
    params(("id" = String, Path, description = "Product ID (prd_...)")),
    responses(
        (status = 200, description = "Product details (backed by 16-shard cache)", body = Product),
        (status = 404, description = "Product not found", body = ErrorEnvelope)
    )
)]
pub async fn get_product(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<Product>> {
    let product = state.ecommerce.get_product(&ProductId::parse_raw(id)).await?;
    Ok(Json(product))
}

#[utoipa::path(
    post,
    path = "/api/v1/products",
    tag = "E-Commerce",
    security(("bearer_auth" = [])),
    request_body = CreateProductRequest,
    responses(
        (status = 201, description = "Product created (Admin only)", body = Product),
        (status = 403, description = "Admin required", body = ErrorEnvelope),
        (status = 409, description = "Duplicate SKU", body = ErrorEnvelope)
    )
)]
pub async fn create_product(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(payload): Json<CreateProductRequest>,
) -> AppResult<(StatusCode, Json<Product>)> {
    let product = state.ecommerce.create_product(payload).await?;
    Ok((StatusCode::CREATED, Json(product)))
}

#[utoipa::path(
    patch,
    path = "/api/v1/products/{id}",
    tag = "E-Commerce",
    security(("bearer_auth" = [])),
    params(("id" = String, Path, description = "Product ID (prd_...)")),
    request_body = UpdateProductRequest,
    responses(
        (status = 200, description = "Product updated (Admin only)", body = Product),
        (status = 403, description = "Admin required", body = ErrorEnvelope),
        (status = 404, description = "Product not found", body = ErrorEnvelope)
    )
)]
pub async fn update_product(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
    Json(payload): Json<UpdateProductRequest>,
) -> AppResult<Json<Product>> {
    let updated = state
        .ecommerce
        .update_product(&ProductId::parse_raw(id), payload)
        .await?;
    Ok(Json(updated))
}
