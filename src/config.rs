//! Typed Configuration + Type-State Config Builder (rust-101 Ch.29, 32 + rust-advance Ch.03).
//!
//! บังคับให้ required fields (`database_url`, `jwt_secret`) ต้องถูกตั้งค่าก่อนเรียก `.build()`
//! ในระดับ compile time ผ่าน Zero-Sized Marker Types (`Missing` / `Provided`)

use std::env;
use std::marker::PhantomData;
use std::net::SocketAddr;
use std::time::Duration;

use crate::error::{AppError, AppResult};

/// Marker types สำหรับ Type-State Config Builder (0 bytes overhead!)
pub struct Missing;
pub struct Provided;

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub host: String,
    pub port: u16,
    pub database_url: String,
    pub db_max_connections: u32,
    pub jwt_secret: String,
    pub jwt_ttl_secs: i64,
    pub webhook_secret: String,
    pub promptpay_account: String,
    pub booking_hold_ttl_secs: i64,
    pub reaper_interval_secs: u64,
    pub rate_limit_per_minute: u64,
    pub request_timeout_secs: u64,
    pub seed_admin_email: Option<String>,
    pub seed_admin_password: Option<String>,
}

impl AppConfig {
    /// สร้าง Type-State Builder ที่บังคับให้ใส่ทั้ง `database_url` และ `jwt_secret` ก่อน `.build()`
    pub fn builder() -> AppConfigBuilder<Missing, Missing> {
        AppConfigBuilder {
            host: "0.0.0.0".to_string(),
            port: 3000,
            database_url: None,
            db_max_connections: 10,
            jwt_secret: None,
            jwt_ttl_secs: 86_400,
            webhook_secret: "whsec_dev_secret_key".to_string(),
            promptpay_account: "0812345678".to_string(),
            booking_hold_ttl_secs: 900,
            reaper_interval_secs: 30,
            rate_limit_per_minute: 120,
            request_timeout_secs: 15,
            seed_admin_email: None,
            seed_admin_password: None,
            _db: PhantomData,
            _jwt: PhantomData,
        }
    }

    /// โหลดการตั้งค่าจาก `.env` และ environment variables
    pub fn from_env() -> AppResult<Self> {
        let _ = dotenvy::dotenv();

        let host = env::var("APP_HOST").unwrap_or_else(|_| "0.0.0.0".to_string());
        let port = parse_env("APP_PORT", 3000u16)?;
        let database_url = env::var("DATABASE_URL")
            .unwrap_or_else(|_| "sqlite://data/rust_api.db?mode=rwc".to_string());
        let db_max_connections = parse_env("DB_MAX_CONNECTIONS", 10u32)?;
        let jwt_secret = env::var("JWT_SECRET")
            .unwrap_or_else(|_| "dev-super-secret-change-me-in-production-32bytes".to_string());
        let jwt_ttl_secs = parse_env("JWT_TTL_SECONDS", 86_400i64)?;
        let webhook_secret = env::var("WEBHOOK_SECRET")
            .unwrap_or_else(|_| "whsec_dev_change_me_in_production".to_string());
        let promptpay_account =
            env::var("PROMPTPAY_ACCOUNT").unwrap_or_else(|_| "0812345678".to_string());
        let booking_hold_ttl_secs = parse_env("BOOKING_HOLD_TTL_SECONDS", 900i64)?;
        let reaper_interval_secs = parse_env("REAPER_INTERVAL_SECONDS", 30u64)?;
        let rate_limit_per_minute = parse_env("RATE_LIMIT_PER_MINUTE", 120u64)?;
        let request_timeout_secs = parse_env("REQUEST_TIMEOUT_SECONDS", 15u64)?;

        let seed_admin_email = env::var("SEED_ADMIN_EMAIL")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let seed_admin_password = env::var("SEED_ADMIN_PASSWORD")
            .ok()
            .filter(|s| !s.trim().is_empty());

        Self::builder()
            .host(host)
            .port(port)
            .database_url(database_url)
            .db_max_connections(db_max_connections)
            .jwt_secret(jwt_secret)
            .jwt_ttl_secs(jwt_ttl_secs)
            .webhook_secret(webhook_secret)
            .promptpay_account(promptpay_account)
            .booking_hold_ttl_secs(booking_hold_ttl_secs)
            .reaper_interval_secs(reaper_interval_secs)
            .rate_limit_per_minute(rate_limit_per_minute)
            .request_timeout_secs(request_timeout_secs)
            .seed_admin(seed_admin_email, seed_admin_password)
            .build()
    }

    pub fn socket_addr(&self) -> AppResult<SocketAddr> {
        format!("{}:{}", self.host, self.port)
            .parse::<SocketAddr>()
            .map_err(|e| AppError::validation(format!("invalid APP_HOST/APP_PORT: {e}")))
    }

    pub fn request_timeout(&self) -> Duration {
        Duration::from_secs(self.request_timeout_secs)
    }
}

/// Type-State Builder สำหรับ `AppConfig`
///
/// # Compile-Fail Guarantee (rust-advance Ch.03 & Ch.24)
///
/// ```compile_fail
/// use rust_api::config::AppConfig;
///
/// // ต้อง compile ไม่ผ่านเพราะยังไม่ได้ตั้งค่า `database_url` และ `jwt_secret`!
/// let _ = AppConfig::builder().port(8080).build();
/// ```
#[must_use]
pub struct AppConfigBuilder<DbState, JwtState> {
    host: String,
    port: u16,
    database_url: Option<String>,
    db_max_connections: u32,
    jwt_secret: Option<String>,
    jwt_ttl_secs: i64,
    webhook_secret: String,
    promptpay_account: String,
    booking_hold_ttl_secs: i64,
    reaper_interval_secs: u64,
    rate_limit_per_minute: u64,
    request_timeout_secs: u64,
    seed_admin_email: Option<String>,
    seed_admin_password: Option<String>,
    _db: PhantomData<DbState>,
    _jwt: PhantomData<JwtState>,
}

impl<JwtState> AppConfigBuilder<Missing, JwtState> {
    pub fn database_url(self, url: impl Into<String>) -> AppConfigBuilder<Provided, JwtState> {
        AppConfigBuilder {
            host: self.host,
            port: self.port,
            database_url: Some(url.into()),
            db_max_connections: self.db_max_connections,
            jwt_secret: self.jwt_secret,
            jwt_ttl_secs: self.jwt_ttl_secs,
            webhook_secret: self.webhook_secret,
            promptpay_account: self.promptpay_account,
            booking_hold_ttl_secs: self.booking_hold_ttl_secs,
            reaper_interval_secs: self.reaper_interval_secs,
            rate_limit_per_minute: self.rate_limit_per_minute,
            request_timeout_secs: self.request_timeout_secs,
            seed_admin_email: self.seed_admin_email,
            seed_admin_password: self.seed_admin_password,
            _db: PhantomData,
            _jwt: PhantomData,
        }
    }
}

impl<DbState> AppConfigBuilder<DbState, Missing> {
    pub fn jwt_secret(self, secret: impl Into<String>) -> AppConfigBuilder<DbState, Provided> {
        AppConfigBuilder {
            host: self.host,
            port: self.port,
            database_url: self.database_url,
            db_max_connections: self.db_max_connections,
            jwt_secret: Some(secret.into()),
            jwt_ttl_secs: self.jwt_ttl_secs,
            webhook_secret: self.webhook_secret,
            promptpay_account: self.promptpay_account,
            booking_hold_ttl_secs: self.booking_hold_ttl_secs,
            reaper_interval_secs: self.reaper_interval_secs,
            rate_limit_per_minute: self.rate_limit_per_minute,
            request_timeout_secs: self.request_timeout_secs,
            seed_admin_email: self.seed_admin_email,
            seed_admin_password: self.seed_admin_password,
            _db: PhantomData,
            _jwt: PhantomData,
        }
    }
}

impl<DbState, JwtState> AppConfigBuilder<DbState, JwtState> {
    pub fn host(mut self, host: impl Into<String>) -> Self {
        self.host = host.into();
        self
    }

    pub fn port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    pub fn db_max_connections(mut self, max: u32) -> Self {
        self.db_max_connections = max;
        self
    }

    pub fn jwt_ttl_secs(mut self, secs: i64) -> Self {
        self.jwt_ttl_secs = secs;
        self
    }

    pub fn webhook_secret(mut self, secret: impl Into<String>) -> Self {
        self.webhook_secret = secret.into();
        self
    }

    pub fn promptpay_account(mut self, account: impl Into<String>) -> Self {
        self.promptpay_account = account.into();
        self
    }

    pub fn booking_hold_ttl_secs(mut self, secs: i64) -> Self {
        self.booking_hold_ttl_secs = secs;
        self
    }

    pub fn reaper_interval_secs(mut self, secs: u64) -> Self {
        self.reaper_interval_secs = secs;
        self
    }

    pub fn rate_limit_per_minute(mut self, limit: u64) -> Self {
        self.rate_limit_per_minute = limit;
        self
    }

    pub fn request_timeout_secs(mut self, secs: u64) -> Self {
        self.request_timeout_secs = secs;
        self
    }

    pub fn seed_admin(mut self, email: Option<String>, password: Option<String>) -> Self {
        self.seed_admin_email = email;
        self.seed_admin_password = password;
        self
    }
}

impl AppConfigBuilder<Provided, Provided> {
    pub fn build(self) -> AppResult<AppConfig> {
        let database_url = self
            .database_url
            .expect("type-state guarantees database_url is provided");
        let jwt_secret = self
            .jwt_secret
            .expect("type-state guarantees jwt_secret is provided");

        if jwt_secret.len() < 16 {
            return Err(AppError::validation(
                "JWT_SECRET must be at least 16 characters",
            ));
        }
        if self.webhook_secret.len() < 12 {
            return Err(AppError::validation(
                "WEBHOOK_SECRET must be at least 12 characters",
            ));
        }
        if self.db_max_connections == 0 {
            return Err(AppError::validation("DB_MAX_CONNECTIONS must be > 0"));
        }
        if self.booking_hold_ttl_secs <= 0 {
            return Err(AppError::validation("BOOKING_HOLD_TTL_SECONDS must be > 0"));
        }

        Ok(AppConfig {
            host: self.host,
            port: self.port,
            database_url,
            db_max_connections: self.db_max_connections,
            jwt_secret,
            jwt_ttl_secs: self.jwt_ttl_secs,
            webhook_secret: self.webhook_secret,
            promptpay_account: self.promptpay_account,
            booking_hold_ttl_secs: self.booking_hold_ttl_secs,
            reaper_interval_secs: self.reaper_interval_secs,
            rate_limit_per_minute: self.rate_limit_per_minute,
            request_timeout_secs: self.request_timeout_secs,
            seed_admin_email: self.seed_admin_email,
            seed_admin_password: self.seed_admin_password,
        })
    }
}

fn parse_env<T: std::str::FromStr>(key: &str, default: T) -> AppResult<T>
where
    T::Err: std::fmt::Display,
{
    match env::var(key) {
        Ok(raw) if !raw.trim().is_empty() => raw
            .trim()
            .parse::<T>()
            .map_err(|e| AppError::validation(format!("invalid env {key}='{raw}': {e}"))),
        _ => Ok(default),
    }
}
