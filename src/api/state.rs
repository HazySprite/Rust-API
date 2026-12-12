//! Shared Axum Application State (wires Repository Traits, Cache, Metrics, Payment Providers & Services).

use std::sync::Arc;
use std::time::Duration;

use sqlx::SqlitePool;

use crate::config::AppConfig;
use crate::domain::ecommerce::Product;
use crate::infra::auth::JwtManager;
use crate::infra::cache::{ShardedCache, ShardedRateLimiter};
use crate::infra::db::repositories::{
    BookingRepository, IdempotencyRepository, OrderRepository, PaymentRepository,
    ProductRepository, UserRepository,
};
use crate::infra::db::sqlite::SqliteStore;
use crate::infra::metrics::ApiMetrics;
use crate::infra::payment_gateway::PaymentProviderRegistry;
use crate::services::auth_service::AuthService;
use crate::services::booking_service::BookingService;
use crate::services::ecommerce_service::EcommerceService;
use crate::services::payment_service::PaymentService;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<AppConfig>,
    pub store: SqliteStore,
    pub auth: AuthService,
    pub ecommerce: EcommerceService,
    pub booking: BookingService,
    pub payment: PaymentService,
    pub metrics: Arc<ApiMetrics>,
    pub rate_limiter: Arc<ShardedRateLimiter<16>>,
}

impl AppState {
    pub fn from_pool(config: AppConfig, pool: SqlitePool) -> Self {
        let store = SqliteStore::new(pool);

        // Dependency Inversion: inject trait objects (`Arc<dyn ...Repository>`)
        let user_repo: Arc<dyn UserRepository> = Arc::new(store.clone());
        let product_repo: Arc<dyn ProductRepository> = Arc::new(store.clone());
        let order_repo: Arc<dyn OrderRepository> = Arc::new(store.clone());
        let booking_repo: Arc<dyn BookingRepository> = Arc::new(store.clone());
        let payment_repo: Arc<dyn PaymentRepository> = Arc::new(store.clone());
        let idempotency_repo: Arc<dyn IdempotencyRepository> = Arc::new(store.clone());

        let metrics = Arc::new(ApiMetrics::new());
        let product_cache = Arc::new(ShardedCache::<Product, 16>::new());
        let rate_limiter = Arc::new(ShardedRateLimiter::<16>::new(
            config.rate_limit_per_minute,
            Duration::from_secs(60),
        ));

        let jwt = JwtManager::new(&config.jwt_secret, config.jwt_ttl_secs);
        let providers = PaymentProviderRegistry::with_defaults(&config.promptpay_account);

        let auth = AuthService::new(user_repo, jwt);
        let ecommerce = EcommerceService::new(
            product_repo,
            Arc::clone(&order_repo),
            Arc::clone(&idempotency_repo),
            Arc::clone(&product_cache),
            Arc::clone(&metrics),
        );
        let booking = BookingService::new(
            Arc::clone(&booking_repo),
            Arc::clone(&idempotency_repo),
            Arc::clone(&metrics),
            config.booking_hold_ttl_secs,
        );
        let payment = PaymentService::new(
            payment_repo,
            order_repo,
            booking_repo,
            idempotency_repo,
            providers,
            product_cache,
            Arc::clone(&metrics),
            config.webhook_secret.clone(),
        );

        Self {
            config: Arc::new(config),
            store,
            auth,
            ecommerce,
            booking,
            payment,
            metrics,
            rate_limiter,
        }
    }
}
