//! Custom Axum Extractors: `AuthUser` (JWT), `AdminUser` (RBAC), and `OptionalIdempotencyKey`.
//!
//! ใช้ Type System บังคับสิทธิ์การเข้าถึงตั้งแต่ระดับ function signature ของ handler!
//! ถ้า handler รับ `AdminUser` -> ไม่มีทางรันโค้ดข้างในได้หาก token ไม่ใช่ `admin`

use std::future::Future;

use axum::extract::FromRequestParts;
use axum::http::header::{AUTHORIZATION, HeaderName};
use axum::http::request::Parts;

use crate::api::state::AppState;
use crate::domain::ids::UserId;
use crate::domain::user::UserRole;
use crate::error::AppError;

pub static IDEMPOTENCY_KEY_HEADER: HeaderName = HeaderName::from_static("idempotency-key");
pub static IDEMPOTENCY_REPLAYED_HEADER: HeaderName =
    HeaderName::from_static("x-idempotency-replayed");

/// Authenticated caller extracted from `Authorization: Bearer <jwt>`
#[derive(Debug, Clone)]
pub struct AuthUser {
    pub user_id: UserId,
    pub email: String,
    pub role: UserRole,
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        let result = (|| {
            let header_val = parts
                .headers
                .get(AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| AppError::unauthorized("missing Authorization header"))?;

            let token = header_val
                .strip_prefix("Bearer ")
                .or_else(|| header_val.strip_prefix("bearer "))
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .ok_or_else(|| {
                    AppError::unauthorized("expected 'Authorization: Bearer <token>'")
                })?;

            let claims = state.auth.jwt().verify_token(token)?;
            Ok(Self {
                user_id: claims.sub,
                email: claims.email,
                role: claims.role,
            })
        })();
        std::future::ready(result)
    }
}

/// Admin-only extractor (RBAC Guard at the Axum extractor boundary)
#[derive(Debug, Clone)]
pub struct AdminUser(pub AuthUser);

impl FromRequestParts<AppState> for AdminUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let user = AuthUser::from_request_parts(parts, state).await?;
        if !user.role.is_admin() {
            return Err(AppError::forbidden("admin privileges required"));
        }
        Ok(Self(user))
    }
}

/// Optional `Idempotency-Key` request header extractor
#[derive(Debug, Clone)]
pub struct OptionalIdempotencyKey(pub Option<String>);

impl FromRequestParts<AppState> for OptionalIdempotencyKey {
    type Rejection = std::convert::Infallible;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &AppState,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        let key = parts
            .headers
            .get(&IDEMPOTENCY_KEY_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        std::future::ready(Ok(Self(key)))
    }
}
