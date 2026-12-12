//! Authentication & User Profile Service.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tracing::{info, instrument};
use utoipa::ToSchema;

use crate::domain::ids::UserId;
use crate::domain::sanitize::{normalize_email, sanitize_plain_text};
use crate::domain::user::{UserProfile, UserRole};
use crate::error::{AppError, AppResult};
use crate::infra::auth::{JwtManager, hash_password, verify_password};
use crate::infra::db::repositories::{CreateUserInput, UserRepository};

#[derive(Debug, Deserialize, ToSchema)]
pub struct RegisterRequest {
    #[schema(example = "alice@example.com")]
    pub email: String,
    #[schema(example = "Alice Somjai")]
    pub full_name: String,
    #[schema(example = "SuperSecret123!")]
    pub password: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct LoginRequest {
    #[schema(example = "alice@example.com")]
    pub email: String,
    #[schema(example = "SuperSecret123!")]
    pub password: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct AuthResponse {
    pub access_token: String,
    pub token_type: String,
    pub user: UserProfile,
}

#[derive(Clone)]
pub struct AuthService {
    users: Arc<dyn UserRepository>,
    jwt: JwtManager,
}

impl AuthService {
    pub fn new(users: Arc<dyn UserRepository>, jwt: JwtManager) -> Self {
        Self { users, jwt }
    }

    pub fn jwt(&self) -> &JwtManager {
        &self.jwt
    }

    #[instrument(skip(self, req), fields(email = %req.email))]
    pub async fn register(&self, req: RegisterRequest) -> AppResult<AuthResponse> {
        let email = normalize_email(&req.email)?.into_owned();
        let full_name = sanitize_plain_text(&req.full_name).into_owned();
        if full_name.is_empty() {
            return Err(AppError::validation("full_name cannot be empty"));
        }

        let password_hash = hash_password(req.password).await?;
        let user = self
            .users
            .create(CreateUserInput {
                id: UserId::new(),
                email,
                full_name,
                password_hash,
                role: UserRole::Customer,
            })
            .await?;

        let access_token = self.jwt.issue_token(&user.id, &user.email, user.role)?;
        info!(user_id = %user.id, role = %user.role, "new user registered");

        Ok(AuthResponse {
            access_token,
            token_type: "Bearer".to_string(),
            user: UserProfile::from(user),
        })
    }

    #[instrument(skip(self, req), fields(email = %req.email))]
    pub async fn login(&self, req: LoginRequest) -> AppResult<AuthResponse> {
        let email = normalize_email(&req.email)?;
        let Some(user) = self.users.find_by_email(email.as_ref()).await? else {
            return Err(AppError::unauthorized("invalid email or password"));
        };

        let ok = verify_password(req.password, user.password_hash.clone()).await?;
        if !ok {
            return Err(AppError::unauthorized("invalid email or password"));
        }

        let access_token = self.jwt.issue_token(&user.id, &user.email, user.role)?;
        info!(user_id = %user.id, role = %user.role, "user logged in");

        Ok(AuthResponse {
            access_token,
            token_type: "Bearer".to_string(),
            user: UserProfile::from(user),
        })
    }

    pub async fn get_profile(&self, user_id: &UserId) -> AppResult<UserProfile> {
        let user = self
            .users
            .find_by_id(user_id)
            .await?
            .ok_or_else(|| AppError::not_found("user", user_id.as_str()))?;
        Ok(UserProfile::from(user))
    }

    /// สร้างบัญชี Admin ตั้งต้นตอน boot ระบบ (ถ้าตั้งค่าใน `.env` และยังไม่มีใน DB)
    pub async fn seed_admin(&self, email: &str, password: &str) -> AppResult<UserProfile> {
        let normalized = normalize_email(email)?.into_owned();
        if let Some(existing) = self.users.find_by_email(&normalized).await? {
            return Ok(UserProfile::from(existing));
        }

        let password_hash = hash_password(password.to_owned()).await?;
        let user = self
            .users
            .create(CreateUserInput {
                id: UserId::new(),
                email: normalized,
                full_name: "System Administrator".to_string(),
                password_hash,
                role: UserRole::Admin,
            })
            .await?;

        info!(user_id = %user.id, email = %user.email, "seeded initial admin account");
        Ok(UserProfile::from(user))
    }
}
