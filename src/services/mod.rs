//! Application Service Layer: Orchestrates Domain Logic, Transactions, Cache, Idempotency & Metrics.

pub mod auth_service;
pub mod booking_service;
pub mod ecommerce_service;
pub mod payment_service;

use chrono::{Duration, Utc};
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

use crate::domain::ids::UserId;
use crate::error::{AppError, AppResult};
use crate::infra::db::repositories::{IdempotencyRecord, IdempotencyRepository};
use crate::infra::metrics::ApiMetrics;

/// คำนวณ SHA-256 fingerprint ของ request body เพื่อจับการใช้ `Idempotency-Key` ซ้ำกับ payload คนละตัว
pub fn hash_request<T: Serialize>(payload: &T) -> AppResult<String> {
    let bytes = serde_json::to_vec(payload)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to serialize request hash: {e}")))?;
    let digest = Sha256::digest(&bytes);
    Ok(hex::encode(digest))
}

/// ผลลัพธ์จาก Idempotent Operation พร้อมบอกว่าเป็น replay จาก cache/ledger หรือสร้างใหม่
pub struct IdempotentOutcome<T> {
    pub value: T,
    pub replayed: bool,
}

/// ข้อมูลบริบทสำหรับ Idempotency Check
pub struct IdempotencyContext<'a> {
    pub key: Option<&'a str>,
    pub scope: &'a str,
    pub user_id: &'a UserId,
    pub status_code: u16,
}

/// รัน operation แบบ Idempotent เมื่อ client ส่ง header `Idempotency-Key` มา
pub async fn run_idempotent<Req, Resp, F, Fut>(
    repo: &dyn IdempotencyRepository,
    metrics: &ApiMetrics,
    ctx: IdempotencyContext<'_>,
    request: &Req,
    op: F,
) -> AppResult<IdempotentOutcome<Resp>>
where
    Req: Serialize,
    Resp: Serialize + DeserializeOwned,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = AppResult<Resp>>,
{
    let Some(raw_key) = ctx.key.map(str::trim).filter(|k| !k.is_empty()) else {
        let value = op().await?;
        return Ok(IdempotentOutcome {
            value,
            replayed: false,
        });
    };

    if raw_key.len() > 128 {
        return Err(AppError::validation(
            "Idempotency-Key must be at most 128 characters",
        ));
    }

    let req_hash = hash_request(request)?;

    if let Some(existing) = repo.get(raw_key, ctx.scope, ctx.user_id).await? {
        if existing.request_hash != req_hash {
            return Err(AppError::conflict(
                "IDEMPOTENCY_CONFLICT",
                "Idempotency-Key was already used with a different request payload",
            ));
        }
        let cached: Resp = serde_json::from_str(&existing.response_body).map_err(|e| {
            AppError::Internal(anyhow::anyhow!("corrupted idempotency response body: {e}"))
        })?;
        metrics.record_idempotency_replay();
        return Ok(IdempotentOutcome {
            value: cached,
            replayed: true,
        });
    }

    let value = op().await?;
    let response_body = serde_json::to_string(&value)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("serialize idempotency response: {e}")))?;

    repo.save(IdempotencyRecord {
        idempotency_key: raw_key.to_owned(),
        scope: ctx.scope.to_owned(),
        user_id: ctx.user_id.clone(),
        request_hash: req_hash,
        response_status: ctx.status_code,
        response_body,
        expires_at: Utc::now() + Duration::hours(24),
    })
    .await?;

    Ok(IdempotentOutcome {
        value,
        replayed: false,
    })
}
