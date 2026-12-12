//! Authentication Infrastructure: Argon2id Password Hashing + HS256 JWT.
//!
//! - รัน Argon2id บน `tokio::task::spawn_blocking` เพื่อไม่ block Tokio async worker threads (rust-101 Ch.21)
//! - ออกและตรวจสอบ JWT ด้วย `jsonwebtoken` พร้อม role claim สำหรับ RBAC

use argon2::password_hash::{PasswordHash, PasswordHasher as _, PasswordVerifier, SaltString};
use argon2::Argon2;
use chrono::{Duration, Utc};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use rand_core::OsRng;
use serde::{Deserialize, Serialize};

use crate::domain::ids::UserId;
use crate::domain::user::UserRole;
use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenClaims {
    pub sub: UserId,
    pub email: String,
    pub role: UserRole,
    pub iat: usize,
    pub exp: usize,
}

#[derive(Clone)]
pub struct JwtManager {
    encoding_key: EncodingKey,
    decoding_key: DecodingKey,
    ttl_secs: i64,
}

impl JwtManager {
    pub fn new(secret: &str, ttl_secs: i64) -> Self {
        Self {
            encoding_key: EncodingKey::from_secret(secret.as_bytes()),
            decoding_key: DecodingKey::from_secret(secret.as_bytes()),
            ttl_secs,
        }
    }

    pub fn issue_token(&self, user_id: &UserId, email: &str, role: UserRole) -> AppResult<String> {
        let now = Utc::now();
        let exp = now + Duration::seconds(self.ttl_secs);

        let claims = TokenClaims {
            sub: user_id.clone(),
            email: email.to_owned(),
            role,
            iat: usize::try_from(now.timestamp()).unwrap_or(0),
            exp: usize::try_from(exp.timestamp()).unwrap_or(0),
        };

        encode(&Header::new(Algorithm::HS256), &claims, &self.encoding_key)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to encode JWT: {e}")))
    }

    pub fn verify_token(&self, token: &str) -> AppResult<TokenClaims> {
        let mut validation = Validation::new(Algorithm::HS256);
        validation.validate_exp = true;

        decode::<TokenClaims>(token, &self.decoding_key, &validation)
            .map(|data| data.claims)
            .map_err(|_| AppError::unauthorized("invalid or expired bearer token"))
    }
}

/// แฮชรหัสผ่านด้วย Argon2id บน blocking thread pool เพื่อไม่ให้ขวาง Tokio async reactor
pub async fn hash_password(password: String) -> AppResult<String> {
    if password.len() < 8 {
        return Err(AppError::validation(
            "password must be at least 8 characters long",
        ));
    }
    tokio::task::spawn_blocking(move || {
        let salt = SaltString::generate(&mut OsRng);
        Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map(|h| h.to_string())
            .map_err(|e| AppError::Internal(anyhow::anyhow!("argon2 hash error: {e}")))
    })
    .await
    .map_err(|e| AppError::Internal(anyhow::anyhow!("password hash task failed: {e}")))?
}

/// ตรวจสอบรหัสผ่านด้วย Argon2id บน blocking thread pool
pub async fn verify_password(password: String, password_hash: String) -> AppResult<bool> {
    tokio::task::spawn_blocking(move || {
        let parsed = PasswordHash::new(&password_hash)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("corrupted password hash: {e}")))?;
        Ok(Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok())
    })
    .await
    .map_err(|e| AppError::Internal(anyhow::anyhow!("password verify task failed: {e}")))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_argon2_and_jwt_roundtrip() {
        let hash = hash_password("StrongPass123!".into()).await.unwrap();
        assert!(verify_password("StrongPass123!".into(), hash.clone()).await.unwrap());
        assert!(!verify_password("WrongPass123!".into(), hash).await.unwrap());

        let jwt = JwtManager::new("test-secret-key-at-least-16-bytes", 3600);
        let uid = UserId::new();
        let token = jwt.issue_token(&uid, "a@b.com", UserRole::Admin).unwrap();
        let claims = jwt.verify_token(&token).unwrap();
        assert_eq!(claims.sub, uid);
        assert_eq!(claims.role, UserRole::Admin);
    }
}
