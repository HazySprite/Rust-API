//! Booking Domain: `BookableResource`, `TimeRange` Overlap Algebra & Type-State `BookingFlow<State>`.
//!
//! - `TimeRange`: รับประกัน invariant `start_at < end_at` และมีฟังก์ชัน `overlaps(&self, other)`
//!   แบบ half-open interval `[start, end)` ทำให้การจอง 10:00–11:00 กับ 11:00–12:00 ต่อเนื่องกันได้โดยไม่ชน!
//! - `BookingFlow<State>`: Type-State Machine บังคับลำดับ
//!   `Held (TTL) -> Confirmed -> CheckedIn -> Completed` (หรือ `Held -> Expired` / `Cancelled`)

use std::fmt;
use std::marker::PhantomData;
use std::str::FromStr;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::domain::ids::{BookingId, ResourceId, UserId};
use crate::domain::money::CurrencyCode;
use crate::error::{AppError, AppResult};

/// ช่วงเวลาการจองแบบ Half-Open Interval `[start_at, end_at)` ที่ผ่านการตรวจสอบ invariant แล้ว
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeRange {
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
}

impl TimeRange {
    /// สร้างช่วงเวลาพร้อมตรวจเงื่อนไขธุรกิจ (ขั้นต่ำ 30 นาที, สูงสุด 30 วัน)
    pub fn new(start_at: DateTime<Utc>, end_at: DateTime<Utc>) -> AppResult<Self> {
        if start_at >= end_at {
            return Err(AppError::validation("start_at must be strictly before end_at"));
        }
        let duration = end_at - start_at;
        if duration < Duration::minutes(30) {
            return Err(AppError::validation("minimum booking duration is 30 minutes"));
        }
        if duration > Duration::days(30) {
            return Err(AppError::validation("maximum booking duration is 30 days"));
        }
        Ok(Self { start_at, end_at })
    }

    /// Half-open overlap check: `[a.start, a.end)` ชนกับ `[b.start, b.end)` ก็ต่อเมื่อ `a.start < b.end && b.start < a.end`
    pub fn overlaps(&self, other: &Self) -> bool {
        self.start_at < other.end_at && other.start_at < self.end_at
    }

    /// คำนวณจำนวนนาทีทั้งหมด
    pub fn duration_minutes(&self) -> i64 {
        (self.end_at - self.start_at).num_minutes()
    }

    /// คำนวณราคาตามอัตราต่อชั่วโมงแบบปัดขึ้นทุก 30 นาทีด้วย integer arithmetic (ไม่ใช้ float!)
    pub fn calculate_total_minor(&self, hourly_rate_minor: i64) -> AppResult<i64> {
        if hourly_rate_minor < 0 {
            return Err(AppError::validation("hourly_rate_minor cannot be negative"));
        }
        let minutes = self.duration_minutes();
        // คำนวณแบบสัดส่วน (hourly_rate_minor * minutes) / 60 ปัดขึ้น
        let wide = i128::from(hourly_rate_minor)
            .checked_mul(i128::from(minutes))
            .ok_or_else(|| AppError::validation("booking price calculation overflow"))?;
        let total = (wide + 59) / 60;
        i64::try_from(total).map_err(|_| AppError::validation("booking total exceeds i64"))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct BookableResource {
    pub id: ResourceId,
    pub code: String,
    pub name: String,
    pub resource_type: String,
    pub description: String,
    pub hourly_rate_minor: i64,
    pub currency: CurrencyCode,
    pub capacity: i64,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BookingStatus {
    Held,
    Confirmed,
    CheckedIn,
    Completed,
    Cancelled,
    Expired,
}

impl BookingStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Held => "held",
            Self::Confirmed => "confirmed",
            Self::CheckedIn => "checked_in",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
        }
    }

    /// สถานะที่ยังคงครอบครอง slot ของ resource อยู่
    pub const fn occupies_slot(self) -> bool {
        matches!(self, Self::Held | Self::Confirmed | Self::CheckedIn)
    }
}

impl fmt::Display for BookingStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for BookingStatus {
    type Err = AppError;

    fn from_str(s: &str) -> AppResult<Self> {
        match s {
            "held" => Ok(Self::Held),
            "confirmed" => Ok(Self::Confirmed),
            "checked_in" => Ok(Self::CheckedIn),
            "completed" => Ok(Self::Completed),
            "cancelled" => Ok(Self::Cancelled),
            "expired" => Ok(Self::Expired),
            other => Err(AppError::validation(format!("unknown booking status '{other}'"))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Booking {
    pub id: BookingId,
    pub resource_id: ResourceId,
    pub user_id: UserId,
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub guest_count: i64,
    pub status: BookingStatus,
    pub total_minor: i64,
    pub currency: CurrencyCode,
    pub hold_expires_at: Option<DateTime<Utc>>,
    pub notes: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// Type-State Machine for Booking Lifecycle
// ---------------------------------------------------------------------------

pub struct Held;
pub struct Confirmed;
pub struct CheckedIn;
pub struct Completed;
pub struct Cancelled;
pub struct Expired;

/// Type-State wrapper สำหรับวงจรชีวิตการจอง (0 bytes overhead)
///
/// # พิสูจน์ว่าเรียก `.check_in()` ตอนที่ยังเป็น `Held` (ยังไม่จ่ายเงิน) ต้อง Compile ไม่ผ่าน!
///
/// ```compile_fail
/// use chrono::{Duration, Utc};
/// use rust_api::domain::booking::{BookingFlow, TimeRange};
/// use rust_api::domain::ids::{ResourceId, UserId};
/// use rust_api::domain::money::CurrencyCode;
///
/// let start = Utc::now() + Duration::hours(2);
/// let range = TimeRange::new(start, start + Duration::hours(2)).unwrap();
/// let held = BookingFlow::new_hold(
///     ResourceId::new(),
///     UserId::new(),
///     range,
///     2,
///     50_000,
///     CurrencyCode::Thb,
///     900,
///     None,
/// ).unwrap();
/// // Compile Error! ห้าม check-in ก่อนจ่ายเงินยืนยัน (`Confirmed`)!
/// let _ = held.check_in();
/// ```
pub struct BookingFlow<State> {
    inner: Booking,
    _state: PhantomData<State>,
}

impl<State> BookingFlow<State> {
    pub fn booking(&self) -> &Booking {
        &self.inner
    }

    pub fn into_booking(self) -> Booking {
        self.inner
    }

    fn transition<Next>(mut self, status: BookingStatus) -> BookingFlow<Next> {
        self.inner.status = status;
        self.inner.updated_at = Utc::now();
        BookingFlow {
            inner: self.inner,
            _state: PhantomData,
        }
    }
}

impl BookingFlow<Held> {
    #[allow(clippy::too_many_arguments)]
    pub fn new_hold(
        resource_id: ResourceId,
        user_id: UserId,
        range: TimeRange,
        guest_count: i64,
        total_minor: i64,
        currency: CurrencyCode,
        hold_ttl_secs: i64,
        notes: Option<String>,
    ) -> AppResult<Self> {
        if guest_count <= 0 {
            return Err(AppError::validation("guest_count must be > 0"));
        }
        if total_minor < 0 {
            return Err(AppError::validation("total_minor cannot be negative"));
        }
        let now = Utc::now();
        Ok(Self {
            inner: Booking {
                id: BookingId::new(),
                resource_id,
                user_id,
                start_at: range.start_at,
                end_at: range.end_at,
                guest_count,
                status: BookingStatus::Held,
                total_minor,
                currency,
                hold_expires_at: Some(now + Duration::seconds(hold_ttl_secs)),
                notes,
                created_at: now,
                updated_at: now,
            },
            _state: PhantomData,
        })
    }

    pub fn from_persisted(booking: Booking) -> AppResult<Self> {
        if booking.status != BookingStatus::Held {
            return Err(AppError::conflict(
                "INVALID_STATE_TRANSITION",
                format!("expected booking in 'held', found '{}'", booking.status),
            ));
        }
        Ok(Self {
            inner: booking,
            _state: PhantomData,
        })
    }

    /// ยืนยันการจองหลังชำระเงิน (ต้องยังไม่หมดเวลา hold)
    pub fn confirm(mut self, now: DateTime<Utc>) -> AppResult<BookingFlow<Confirmed>> {
        if let Some(exp) = self.inner.hold_expires_at
            && now > exp
        {
            return Err(AppError::conflict(
                "BOOKING_HOLD_EXPIRED",
                "booking hold has expired; please create a new booking",
            ));
        }
        self.inner.hold_expires_at = None;
        Ok(self.transition(BookingStatus::Confirmed))
    }

    pub fn cancel(mut self) -> BookingFlow<Cancelled> {
        self.inner.hold_expires_at = None;
        self.transition(BookingStatus::Cancelled)
    }

    pub fn expire(mut self) -> BookingFlow<Expired> {
        self.inner.hold_expires_at = None;
        self.transition(BookingStatus::Expired)
    }
}

impl BookingFlow<Confirmed> {
    pub fn from_persisted(booking: Booking) -> AppResult<Self> {
        if booking.status != BookingStatus::Confirmed {
            return Err(AppError::conflict(
                "INVALID_STATE_TRANSITION",
                format!("expected booking in 'confirmed', found '{}'", booking.status),
            ));
        }
        Ok(Self {
            inner: booking,
            _state: PhantomData,
        })
    }

    pub fn check_in(self) -> BookingFlow<CheckedIn> {
        self.transition(BookingStatus::CheckedIn)
    }

    pub fn cancel(self) -> BookingFlow<Cancelled> {
        self.transition(BookingStatus::Cancelled)
    }
}

impl BookingFlow<CheckedIn> {
    pub fn from_persisted(booking: Booking) -> AppResult<Self> {
        if booking.status != BookingStatus::CheckedIn {
            return Err(AppError::conflict(
                "INVALID_STATE_TRANSITION",
                format!("expected booking in 'checked_in', found '{}'", booking.status),
            ));
        }
        Ok(Self {
            inner: booking,
            _state: PhantomData,
        })
    }

    pub fn complete(self) -> BookingFlow<Completed> {
        self.transition(BookingStatus::Completed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_time_range_overlap_and_pricing() {
        let base = Utc::now() + Duration::hours(1);
        let slot_a = TimeRange::new(base, base + Duration::hours(2)).unwrap();
        let slot_adjacent =
            TimeRange::new(base + Duration::hours(2), base + Duration::hours(3)).unwrap();
        let slot_overlap =
            TimeRange::new(base + Duration::hours(1), base + Duration::hours(3)).unwrap();

        assert!(!slot_a.overlaps(&slot_adjacent));
        assert!(slot_a.overlaps(&slot_overlap));
        assert!(slot_overlap.overlaps(&slot_a));

        // 2 hours @ 500.00 THB/hr (50_000 satang) = 1,000.00 THB (100_000 satang)
        assert_eq!(slot_a.calculate_total_minor(50_000).unwrap(), 100_000);
    }

    #[test]
    fn test_booking_flow_confirm_rejects_expired_hold() {
        let base = Utc::now() + Duration::hours(1);
        let range = TimeRange::new(base, base + Duration::hours(1)).unwrap();
        let held = BookingFlow::new_hold(
            ResourceId::new(),
            UserId::new(),
            range,
            1,
            50_000,
            CurrencyCode::Thb,
            60,
            None,
        )
        .unwrap();

        let after_expiry = Utc::now() + Duration::seconds(120);
        assert!(held.confirm(after_expiry).is_err());
    }
}
