//! Auth Handlers: Register, Login & Profile (`/api/v1/auth/*`).

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;

use crate::api::extractors::AuthUser;
use crate::api::state::AppState;
use crate::domain::user::UserProfile;
use crate::error::{AppResult, ErrorEnvelope};
use crate::services::auth_service::{AuthResponse, LoginRequest, RegisterRequest};

#[utoipa::path(
    post,
    path = "/api/v1/auth/register",
    tag = "Auth",
    request_body = RegisterRequest,
    responses(
        (status = 201, description = "User registered and JWT issued", body = AuthResponse),
        (status = 400, description = "Validation error", body = ErrorEnvelope),
        (status = 409, description = "Email already exists", body = ErrorEnvelope)
    )
)]
pub async fn register(
    State(state): State<AppState>,
    Json(payload): Json<RegisterRequest>,
) -> AppResult<(StatusCode, Json<AuthResponse>)> {
    let resp = state.auth.register(payload).await?;
    Ok((StatusCode::CREATED, Json(resp)))
}

#[utoipa::path(
    post,
    path = "/api/v1/auth/login",
    tag = "Auth",
    request_body = LoginRequest,
    responses(
        (status = 200, description = "Authenticated and JWT issued", body = AuthResponse),
        (status = 401, description = "Invalid credentials", body = ErrorEnvelope)
    )
)]
pub async fn login(
    State(state): State<AppState>,
    Json(payload): Json<LoginRequest>,
) -> AppResult<Json<AuthResponse>> {
    let resp = state.auth.login(payload).await?;
    Ok(Json(resp))
}

#[utoipa::path(
    get,
    path = "/api/v1/auth/me",
    tag = "Auth",
    security(("bearer_auth" = [])),
    responses(
        (status = 200, description = "Current authenticated user profile", body = UserProfile),
        (status = 401, description = "Unauthorized", body = ErrorEnvelope)
    )
)]
pub async fn me(
    State(state): State<AppState>,
    auth: AuthUser,
) -> AppResult<Json<UserProfile>> {
    let profile = state.auth.get_profile(&auth.user_id).await?;
    Ok(Json(profile))
}
