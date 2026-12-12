//! Custom Axum Middleware: Sharded Rate Limiting + Lock-Free HTTP Metrics & Peak Latency CAS.

use std::time::Instant;

use axum::extract::{Request, State};
use axum::http::HeaderValue;
use axum::http::header::RETRY_AFTER;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::api::state::AppState;
use crate::error::AppError;

pub async fn metrics_and_rate_limit(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let start = Instant::now();
    let path = req.uri().path();
    let bypass_rate_limit = path.starts_with("/health")
        || path == "/metrics"
        || path.starts_with("/swagger-ui")
        || path.starts_with("/api-docs");

    let mut remaining_header: Option<HeaderValue> = None;

    if !bypass_rate_limit {
        let client_key = extract_client_key(&req);
        match state.rate_limiter.check_and_record(&client_key) {
            Ok(remaining) => {
                remaining_header = HeaderValue::from_str(&remaining.to_string()).ok();
            }
            Err(retry_after_secs) => {
                let latency_us = u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX);
                state.metrics.record_http_request(429, latency_us);

                let mut resp = AppError::TooManyRequests { retry_after_secs }.into_response();
                if let Ok(val) = HeaderValue::from_str(&retry_after_secs.to_string()) {
                    resp.headers_mut().insert(RETRY_AFTER, val);
                }
                return resp;
            }
        }
    }

    let mut response = next.run(req).await;
    let latency_us = u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX);
    state
        .metrics
        .record_http_request(response.status().as_u16(), latency_us);

    if let Some(val) = remaining_header {
        response
            .headers_mut()
            .insert("x-ratelimit-remaining", val);
    }
    response
}

fn extract_client_key(req: &Request) -> String {
    if let Some(forwarded) = req
        .headers()
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return forwarded.to_owned();
    }
    if let Some(real_ip) = req
        .headers()
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return real_ip.to_owned();
    }
    "local".to_owned()
}
