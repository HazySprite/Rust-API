//! Binary Entrypoint: Tracing, Config, SQLite Migrations, Admin Seed, Background Reaper & Graceful Shutdown.

use std::time::Duration;

use anyhow::Context;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::info;
use tracing_subscriber::EnvFilter;

use rust_api::api::build_router;
use rust_api::api::state::AppState;
use rust_api::config::AppConfig;
use rust_api::infra::db::{connect_sqlite, run_migrations};
use rust_api::spawn_booking_hold_reaper;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing();

    let config = AppConfig::from_env().context("failed to load application configuration")?;
    let addr = config.socket_addr().context("invalid bind address")?;

    info!(
        database_url = %config.database_url,
        bind_addr = %addr,
        "starting rust-api server"
    );

    let pool = connect_sqlite(&config.database_url, config.db_max_connections)
        .await
        .context("failed to connect to SQLite database")?;
    run_migrations(&pool)
        .await
        .context("failed to execute database migrations")?;

    let state = AppState::from_pool(config.clone(), pool);

    // Optional initial admin seed from env
    if let (Some(email), Some(password)) = (
        config.seed_admin_email.as_deref(),
        config.seed_admin_password.as_deref(),
    ) {
        state
            .auth
            .seed_admin(email, password)
            .await
            .context("failed to seed initial admin user")?;
    }

    // Background worker สำหรับหมดอายุ booking hold ที่ไม่ชำระเงินตามเวลา
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let reaper_handle = spawn_booking_hold_reaper(
        state.booking.clone(),
        Duration::from_secs(config.reaper_interval_secs.max(1)),
        shutdown_rx,
    );

    let router = build_router(state);
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("failed to bind TCP listener on {addr}"))?;

    info!(
        url = %format!("http://{addr}"),
        swagger_ui = %format!("http://{addr}/swagger-ui"),
        "rust-api is listening and ready"
    );

    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("HTTP server exited with error")?;

    let _ = shutdown_tx.send(true);
    let _ = reaper_handle.await;
    info!("rust-api stopped gracefully");
    Ok(())
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("rust_api=info,tower_http=info,sqlx=warn"));

    let use_json = std::env::var("LOG_FORMAT").is_ok_and(|v| v.eq_ignore_ascii_case("json"));

    if use_json {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .json()
            .with_target(true)
            .init();
    } else {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_target(true)
            .init();
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => info!("received Ctrl+C (SIGINT), initiating graceful shutdown"),
        () = terminate => info!("received SIGTERM, initiating graceful shutdown"),
    }
}
