//! Booking Service: Bookable Resources, Availability Check, Atomic Holds & Background Reaper.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tracing::{info, instrument};
use utoipa::ToSchema;

use crate::domain::booking::{BookableResource, Booking, BookingStatus, TimeRange};
use crate::domain::ids::{BookingId, ResourceId, UserId};
use crate::domain::money::CurrencyCode;
use crate::domain::sanitize::sanitize_plain_text;
use crate::domain::user::UserRole;
use crate::error::{AppError, AppResult};
use crate::infra::db::repositories::{
    BookingRepository, CreateBookingCommand, CreateResourceInput, IdempotencyRepository,
};
use crate::infra::metrics::ApiMetrics;
use crate::services::{IdempotencyContext, IdempotentOutcome, run_idempotent};

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateResourceRequest {
    #[schema(example = "CONF-A")]
    pub code: String,
    #[schema(example = "Executive Conference Room A")]
    pub name: String,
    #[schema(example = "meeting_room")]
    pub resource_type: String,
    #[serde(default)]
    #[schema(example = "4K projector, whiteboard, fiber Wi-Fi")]
    pub description: String,
    /// อัตราค่าบริการต่อชั่วโมงในหน่วยย่อย (เช่น 80000 = 800.00 THB/hr)
    #[schema(example = 80_000)]
    pub hourly_rate_minor: i64,
    #[serde(default)]
    pub currency: CurrencyCode,
    #[serde(default = "default_capacity")]
    #[schema(example = 1)]
    pub capacity: i64,
}

fn default_capacity() -> i64 {
    1
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct CreateBookingRequest {
    pub resource_id: ResourceId,
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    #[serde(default = "default_guests")]
    #[schema(example = 1)]
    pub guest_count: i64,
    pub notes: Option<String>,
}

fn default_guests() -> i64 {
    1
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct OccupiedSlot {
    pub booking_id: BookingId,
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub guest_count: i64,
    pub status: BookingStatus,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ResourceAvailabilityResponse {
    pub resource: BookableResource,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub max_occupied_guests: i64,
    pub remaining_capacity: i64,
    pub is_available: bool,
    pub occupied_slots: Vec<OccupiedSlot>,
}

#[derive(Clone)]
pub struct BookingService {
    bookings: Arc<dyn BookingRepository>,
    idempotency: Arc<dyn IdempotencyRepository>,
    metrics: Arc<ApiMetrics>,
    hold_ttl_secs: i64,
}

impl BookingService {
    pub fn new(
        bookings: Arc<dyn BookingRepository>,
        idempotency: Arc<dyn IdempotencyRepository>,
        metrics: Arc<ApiMetrics>,
        hold_ttl_secs: i64,
    ) -> Self {
        Self {
            bookings,
            idempotency,
            metrics,
            hold_ttl_secs,
        }
    }

    pub async fn create_resource(&self, req: CreateResourceRequest) -> AppResult<BookableResource> {
        let code = req.code.trim().to_ascii_uppercase();
        if code.is_empty() {
            return Err(AppError::validation("resource code cannot be empty"));
        }
        let name = sanitize_plain_text(&req.name).into_owned();
        if name.is_empty() {
            return Err(AppError::validation("resource name cannot be empty"));
        }
        let resource_type = req.resource_type.trim().to_ascii_lowercase();
        if resource_type.is_empty() {
            return Err(AppError::validation("resource_type cannot be empty"));
        }
        if req.hourly_rate_minor < 0 {
            return Err(AppError::validation("hourly_rate_minor cannot be negative"));
        }
        if req.capacity <= 0 {
            return Err(AppError::validation("capacity must be > 0"));
        }

        let resource = self
            .bookings
            .create_resource(CreateResourceInput {
                id: ResourceId::new(),
                code,
                name,
                resource_type,
                description: sanitize_plain_text(&req.description).into_owned(),
                hourly_rate_minor: req.hourly_rate_minor,
                currency: req.currency,
                capacity: req.capacity,
            })
            .await?;

        info!(resource_id = %resource.id, code = %resource.code, "created bookable resource");
        Ok(resource)
    }

    pub async fn get_resource(&self, id: &ResourceId) -> AppResult<BookableResource> {
        self.bookings
            .find_resource_by_id(id)
            .await?
            .ok_or_else(|| AppError::not_found("resource", id.as_str()))
    }

    pub async fn list_resources(
        &self,
        resource_type: Option<String>,
        limit: i64,
        offset: i64,
    ) -> AppResult<Vec<BookableResource>> {
        self.bookings
            .list_resources(resource_type, limit, offset)
            .await
    }

    pub async fn check_availability(
        &self,
        resource_id: &ResourceId,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> AppResult<ResourceAvailabilityResponse> {
        if from >= to {
            return Err(AppError::validation("'from' must be strictly before 'to'"));
        }
        let resource = self.get_resource(resource_id).await?;
        let active = self
            .bookings
            .list_active_overlapping(resource_id, from, to)
            .await?;

        let max_occupied_guests: i64 = active.iter().map(|b| b.guest_count).sum();
        let remaining_capacity = (resource.capacity - max_occupied_guests).max(0);
        let occupied_slots = active
            .into_iter()
            .map(|b| OccupiedSlot {
                booking_id: b.id,
                start_at: b.start_at,
                end_at: b.end_at,
                guest_count: b.guest_count,
                status: b.status,
            })
            .collect();

        Ok(ResourceAvailabilityResponse {
            resource,
            from,
            to,
            max_occupied_guests,
            remaining_capacity,
            is_available: remaining_capacity > 0,
            occupied_slots,
        })
    }

    #[instrument(skip(self, req), fields(user_id = %user_id, resource_id = %req.resource_id))]
    pub async fn create_booking(
        &self,
        user_id: &UserId,
        req: CreateBookingRequest,
        idempotency_key: Option<&str>,
    ) -> AppResult<IdempotentOutcome<Booking>> {
        let range = TimeRange::new(req.start_at, req.end_at)?;
        if req.start_at < Utc::now() - chrono::Duration::minutes(1) {
            return Err(AppError::validation("cannot create a booking in the past"));
        }
        if req.guest_count <= 0 {
            return Err(AppError::validation("guest_count must be >= 1"));
        }

        let notes = req.notes.as_deref().map(|n| sanitize_plain_text(n).into_owned());
        let resource_id = req.resource_id.clone();
        let guest_count = req.guest_count;

        run_idempotent(
            self.idempotency.as_ref(),
            self.metrics.as_ref(),
            IdempotencyContext {
                key: idempotency_key,
                scope: "create_booking",
                user_id,
                status_code: 201,
            },
            &req,
            || async {
                let booking = self
                    .bookings
                    .create_hold_atomic(CreateBookingCommand {
                        resource_id,
                        user_id: user_id.clone(),
                        range,
                        guest_count,
                        hold_ttl_secs: self.hold_ttl_secs,
                        notes,
                    })
                    .await?;
                self.metrics.record_booking_created();
                info!(
                    booking_id = %booking.id,
                    resource_id = %booking.resource_id,
                    total_minor = booking.total_minor,
                    "created booking hold"
                );
                Ok(booking)
            },
        )
        .await
    }

    pub async fn get_booking(
        &self,
        booking_id: &BookingId,
        actor_id: &UserId,
        actor_role: UserRole,
    ) -> AppResult<Booking> {
        let booking = self
            .bookings
            .find_booking_by_id(booking_id)
            .await?
            .ok_or_else(|| AppError::not_found("booking", booking_id.as_str()))?;

        if !actor_role.is_admin() && booking.user_id != *actor_id {
            return Err(AppError::forbidden("you do not have access to this booking"));
        }
        Ok(booking)
    }

    pub async fn list_bookings(
        &self,
        actor_id: &UserId,
        actor_role: UserRole,
        limit: i64,
        offset: i64,
    ) -> AppResult<Vec<Booking>> {
        if actor_role.is_admin() {
            self.bookings.list_all_bookings(limit, offset).await
        } else {
            self.bookings
                .list_bookings_by_user(actor_id, limit, offset)
                .await
        }
    }

    pub async fn check_in(&self, booking_id: &BookingId) -> AppResult<Booking> {
        let booking = self
            .bookings
            .transition_booking(booking_id, BookingStatus::CheckedIn)
            .await?;
        info!(booking_id = %booking.id, "booking checked in");
        Ok(booking)
    }

    pub async fn complete(&self, booking_id: &BookingId) -> AppResult<Booking> {
        let booking = self
            .bookings
            .transition_booking(booking_id, BookingStatus::Completed)
            .await?;
        info!(booking_id = %booking.id, "booking completed");
        Ok(booking)
    }

    pub async fn cancel(
        &self,
        booking_id: &BookingId,
        actor_id: &UserId,
        actor_role: UserRole,
    ) -> AppResult<Booking> {
        let _ = self.get_booking(booking_id, actor_id, actor_role).await?;
        let booking = self
            .bookings
            .transition_booking(booking_id, BookingStatus::Cancelled)
            .await?;
        info!(booking_id = %booking.id, "booking cancelled");
        Ok(booking)
    }

    /// ถูกเรียกโดย Background Tokio Reaper เพื่อปล่อย slot ที่หมดเวลา hold อัตโนมัติ
    pub async fn reap_expired_holds(&self) -> AppResult<u64> {
        let reaped = self.bookings.expire_stale_holds(Utc::now()).await?;
        if reaped > 0 {
            self.metrics.record_bookings_reaped(reaped);
            info!(reaped, "expired stale booking holds");
        }
        Ok(reaped)
    }
}
