//! # `rust-api` — Production E-Commerce, Payment & Booking API
//!
//! นำองค์ความรู้ทั้งหมดจาก **`rust-101`** และ **`rust-advance`** มาประกอบเป็นระบบ Production REST API:
//!
//! - **Type-State Machines & `PhantomData`** (`domain::ecommerce`, `domain::booking`, `domain::payment`, `config`):
//!   ป้องกัน state transition ผิดลำดับและ config ไม่ครบตั้งแต่ตอน compile พร้อม `compile_fail` doctests!
//! - **Sealed Traits & Compile-Time Currency Safety** (`domain::money`):
//!   `Money<Thb>` / `Money<Usd>` (`#[repr(transparent)]`, 0 bytes overhead, integer satang/cents)
//! - **Declarative Macro Newtype IDs & Zero-Copy `Borrow<str>` / `Cow`** (`domain::ids`, `domain::sanitize`)
//! - **Const Generics, Const Eval & Sharded Concurrent Storage** (`infra::cache`, `infra::payment_gateway`):
//!   16-shard `RwLock` cache + rate limiter + compile-time CRC-16 lookup table สำหรับ `PromptPay` QR!
//! - **Lock-Free Cache-Padded Metrics** (`infra::metrics`):
//!   `#[repr(align(64))]` + CAS loop วัด peak request latency แบบไม่ล็อก!
//! - **Dynamic Dispatch Plugin Registry** (`infra::payment_gateway`):
//!   `Arc<dyn PaymentProvider>` รองรับ `PromptPay` / Card / Wallet + HMAC-SHA256 webhook verification!
//! - **Clean Repository Traits + ACID SQLite Transactions** (`infra::db`):
//!   ป้องกัน overselling และ double-booking ด้วย atomic SQL transactions และพร้อมสลับเป็น PostgreSQL!

pub mod api;
pub mod config;
pub mod domain;
pub mod error;
pub mod infra;
pub mod services;

use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{error, info};

use crate::services::booking_service::BookingService;

/// Background Tokio Worker คอยปล่อย Booking Holds ที่หมดอายุอัตโนมัติ (หยุดอย่างสง่างามเมื่อได้รับ shutdown signal)
pub fn spawn_booking_hold_reaper(
    booking_service: BookingService,
    interval: Duration,
    mut shutdown_rx: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    if let Err(err) = booking_service.reap_expired_holds().await {
                        error!(error = %err, "booking hold reaper tick failed");
                    }
                }
                res = shutdown_rx.changed() => {
                    if res.is_err() || *shutdown_rx.borrow() {
                        info!("booking hold reaper shutting down cleanly");
                        break;
                    }
                }
            }
        }
    })
}
