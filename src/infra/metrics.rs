//! Lock-Free Cache-Padded Metrics (rust-advance Ch.08, 15, 16, 25).
//!
//! - `#[repr(align(64))] struct CachePaddedAtomic(AtomicU64)`: ป้องกัน False Sharing บน CPU Cache Line
//! - ใช้ `Ordering::Relaxed` สำหรับ independent counters (throughput สูงสุด)
//! - ใช้ CAS Loop (`compare_exchange_weak`) อัปเดต `peak_request_latency_us` แบบ Lock-Free!

use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use utoipa::ToSchema;

/// แยกแต่ละ `AtomicU64` ให้อยู่คนละ 64-byte CPU Cache Line (ป้องกัน False Sharing)
#[repr(align(64))]
struct CachePaddedAtomic(AtomicU64);

impl CachePaddedAtomic {
    const fn new(val: u64) -> Self {
        Self(AtomicU64::new(val))
    }

    #[inline]
    fn inc(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    fn add(&self, n: u64) {
        self.0.fetch_add(n, Ordering::Relaxed);
    }

    #[inline]
    fn load(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }

    /// Lock-free atomic max ด้วย CAS loop (`compare_exchange_weak` — เหมาะกับ ARM/Apple Silicon!)
    #[inline]
    fn update_max(&self, candidate: u64) {
        let mut current = self.0.load(Ordering::Relaxed);
        while candidate > current {
            match self.0.compare_exchange_weak(
                current,
                candidate,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => current = actual,
            }
        }
    }
}

pub struct ApiMetrics {
    http_requests_total: CachePaddedAtomic,
    http_errors_4xx: CachePaddedAtomic,
    http_errors_5xx: CachePaddedAtomic,
    peak_request_latency_us: CachePaddedAtomic,
    cache_hits: CachePaddedAtomic,
    cache_misses: CachePaddedAtomic,
    orders_created: CachePaddedAtomic,
    bookings_created: CachePaddedAtomic,
    bookings_expired_reaped: CachePaddedAtomic,
    payments_created: CachePaddedAtomic,
    payments_succeeded: CachePaddedAtomic,
    payments_failed: CachePaddedAtomic,
    payments_refunded: CachePaddedAtomic,
    idempotency_replays: CachePaddedAtomic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct MetricsSnapshot {
    pub http_requests_total: u64,
    pub http_errors_4xx: u64,
    pub http_errors_5xx: u64,
    pub peak_request_latency_us: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub orders_created: u64,
    pub bookings_created: u64,
    pub bookings_expired_reaped: u64,
    pub payments_created: u64,
    pub payments_succeeded: u64,
    pub payments_failed: u64,
    pub payments_refunded: u64,
    pub idempotency_replays: u64,
}

impl ApiMetrics {
    pub const fn new() -> Self {
        Self {
            http_requests_total: CachePaddedAtomic::new(0),
            http_errors_4xx: CachePaddedAtomic::new(0),
            http_errors_5xx: CachePaddedAtomic::new(0),
            peak_request_latency_us: CachePaddedAtomic::new(0),
            cache_hits: CachePaddedAtomic::new(0),
            cache_misses: CachePaddedAtomic::new(0),
            orders_created: CachePaddedAtomic::new(0),
            bookings_created: CachePaddedAtomic::new(0),
            bookings_expired_reaped: CachePaddedAtomic::new(0),
            payments_created: CachePaddedAtomic::new(0),
            payments_succeeded: CachePaddedAtomic::new(0),
            payments_failed: CachePaddedAtomic::new(0),
            payments_refunded: CachePaddedAtomic::new(0),
            idempotency_replays: CachePaddedAtomic::new(0),
        }
    }

    pub fn record_http_request(&self, status_code: u16, latency_us: u64) {
        self.http_requests_total.inc();
        if (400..500).contains(&status_code) {
            self.http_errors_4xx.inc();
        } else if status_code >= 500 {
            self.http_errors_5xx.inc();
        }
        self.peak_request_latency_us.update_max(latency_us);
    }

    pub fn record_cache_hit(&self) {
        self.cache_hits.inc();
    }

    pub fn record_cache_miss(&self) {
        self.cache_misses.inc();
    }

    pub fn record_order_created(&self) {
        self.orders_created.inc();
    }

    pub fn record_booking_created(&self) {
        self.bookings_created.inc();
    }

    pub fn record_bookings_reaped(&self, count: u64) {
        self.bookings_expired_reaped.add(count);
    }

    pub fn record_payment_created(&self) {
        self.payments_created.inc();
    }

    pub fn record_payment_succeeded(&self) {
        self.payments_succeeded.inc();
    }

    pub fn record_payment_failed(&self) {
        self.payments_failed.inc();
    }

    pub fn record_payment_refunded(&self) {
        self.payments_refunded.inc();
    }

    pub fn record_idempotency_replay(&self) {
        self.idempotency_replays.inc();
    }

    pub fn snapshot(&self) -> MetricsSnapshot {
        MetricsSnapshot {
            http_requests_total: self.http_requests_total.load(),
            http_errors_4xx: self.http_errors_4xx.load(),
            http_errors_5xx: self.http_errors_5xx.load(),
            peak_request_latency_us: self.peak_request_latency_us.0.load(Ordering::Acquire),
            cache_hits: self.cache_hits.load(),
            cache_misses: self.cache_misses.load(),
            orders_created: self.orders_created.load(),
            bookings_created: self.bookings_created.load(),
            bookings_expired_reaped: self.bookings_expired_reaped.load(),
            payments_created: self.payments_created.load(),
            payments_succeeded: self.payments_succeeded.load(),
            payments_failed: self.payments_failed.load(),
            payments_refunded: self.payments_refunded.load(),
            idempotency_replays: self.idempotency_replays.load(),
        }
    }
}

impl Default for ApiMetrics {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::align_of;

    #[test]
    fn test_cache_line_alignment_and_concurrent_peak_cas() {
        assert_eq!(align_of::<CachePaddedAtomic>(), 64);

        let metrics = ApiMetrics::new();
        std::thread::scope(|s| {
            for t in 0..4_u64 {
                let m = &metrics;
                s.spawn(move || {
                    for i in 1..=250_u64 {
                        m.record_http_request(200, t * 1_000 + i);
                    }
                });
            }
        });

        let snap = metrics.snapshot();
        assert_eq!(snap.http_requests_total, 1_000);
        assert_eq!(snap.peak_request_latency_us, 3_250);
    }
}
