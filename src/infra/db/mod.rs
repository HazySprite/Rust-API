//! Database Infrastructure: SQLite Pool, Embedded Migrations & Repository Traits.
//!
//! ทุก Repository แยกเป็น `async_trait` ใน `repositories.rs` เพื่อรองรับการสลับ backend
//! (เช่น SQLite -> PostgreSQL) โดยไม่ต้องแก้ business logic ใน `services/`

pub mod repositories;
pub mod sqlite;

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

use crate::error::{AppError, AppResult};

/// สร้าง `SqlitePool` พร้อมตั้งค่า production-safe:
/// - `foreign_keys = ON`
/// - `busy_timeout = 5s` (รองรับ concurrent writers โดยไม่ fail ทันที)
/// - `WAL mode` (สำหรับ file-based DB เพื่อให้ readers & writer ทำงานขนานกันได้!)
/// - สร้างโฟลเดอร์เก็บไฟล์ `.db` ให้อัตโนมัติถ้ายังไม่มี
pub async fn connect_sqlite(database_url: &str, max_connections: u32) -> AppResult<SqlitePool> {
    ensure_sqlite_parent_dir(database_url)?;

    let is_memory = database_url.contains(":memory:") || database_url.contains("mode=memory");

    let mut opts = SqliteConnectOptions::from_str(database_url)
        .map_err(|e| AppError::validation(format!("invalid DATABASE_URL: {e}")))?
        .create_if_missing(true)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(5));

    if !is_memory {
        opts = opts
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal);
    }

    let pool = SqlitePoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(10))
        .connect_with(opts)
        .await?;

    Ok(pool)
}

/// รัน SQL migrations ที่ฝังไว้ใน binary ด้วย `sqlx::migrate!`
pub async fn run_migrations(pool: &SqlitePool) -> AppResult<()> {
    sqlx::migrate!("./migrations")
        .run(pool)
        .await
        .map_err(|e| AppError::Internal(anyhow::anyhow!("database migration failed: {e}")))?;
    Ok(())
}

/// สร้าง SQLite DB ใน RAM ที่รองรับหลาย connection พร้อมกัน (สำหรับ E2E & Concurrency Tests!)
pub async fn connect_test_sqlite() -> AppResult<SqlitePool> {
    let unique = uuid::Uuid::new_v4().simple();
    let url = format!("sqlite:file:test_{unique}?mode=memory&cache=shared");
    let pool = connect_sqlite(&url, 4).await?;
    run_migrations(&pool).await?;
    Ok(pool)
}

fn ensure_sqlite_parent_dir(database_url: &str) -> AppResult<()> {
    if database_url.contains(":memory:") || database_url.contains("mode=memory") {
        return Ok(());
    }
    let stripped = database_url
        .strip_prefix("sqlite://")
        .or_else(|| database_url.strip_prefix("sqlite:"))
        .unwrap_or(database_url);
    let path_only = stripped.split('?').next().unwrap_or(stripped);
    if path_only.is_empty() || path_only == ":memory:" {
        return Ok(());
    }
    if let Some(parent) = Path::new(path_only).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| {
            AppError::Internal(anyhow::anyhow!(
                "failed to create database directory '{}': {e}",
                parent.display()
            ))
        })?;
    }
    Ok(())
}
