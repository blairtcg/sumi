use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use axum::{
    Json,
    extract::{Query, State},
    http::{StatusCode, header},
    response::IntoResponse,
};
use serde::{Deserialize, Serialize};

use crate::{
    error::{Error, Result},
    metrics::{ErrorCounts, ImageBytes, RenderDurationMs},
    renderer::{CardRenderer, PrintNumber},
};

#[derive(Serialize)]
struct MetricsResponse {
    service: ServiceInfo,
    stats: StatsInfo,
}

#[derive(Serialize)]
struct ServiceInfo {
    name: &'static str,
    version: &'static str,
    uptime_seconds: u64,
}

#[derive(Serialize)]
struct StatsInfo {
    successful_renders: u64,
    failed_renders: u64,
    errors: ErrorCounts,
    total_image_data_sent_bytes: u64,
    average_render_time_ms: f64,
    average_file_size_bytes: f64,
}

#[derive(Debug, Deserialize)]
pub struct RenderRequest {
    pub left: String,
    pub right: String,
    pub left_print: Option<u32>,
    pub right_print: Option<u32>,
}

const MAX_CARD_NAME_BYTES: usize = 128;

fn validate_card_name(field: &str, name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(Error::BadRequest(format!("{field} card name cannot be empty")));
    }
    if name.len() > MAX_CARD_NAME_BYTES {
        return Err(Error::BadRequest(format!(
            "{field} card name exceeds {MAX_CARD_NAME_BYTES} bytes"
        )));
    }
    if name.bytes().any(|b| b.is_ascii_control()) || name.contains("..") || name.contains('\\') {
        return Err(Error::BadRequest(format!("{field} card name contains invalid characters")));
    }
    Ok(())
}

const OVERLOAD_LOG_INTERVAL_SECS: u64 = 5;
static LOG_EPOCH: OnceLock<Instant> = OnceLock::new();
// u64::MAX means "never logged yet" so the first overload event logs right away
static LAST_OVERLOAD_LOG_SEC: AtomicU64 = AtomicU64::new(u64::MAX);
static OVERLOADED_DROPPED: AtomicU64 = AtomicU64::new(0);

fn log_overloaded() {
    OVERLOADED_DROPPED.fetch_add(1, Ordering::Relaxed);
    let now_sec = LOG_EPOCH.get_or_init(Instant::now).elapsed().as_secs();
    let last_sec = LAST_OVERLOAD_LOG_SEC.load(Ordering::Relaxed);
    let due =
        last_sec == u64::MAX || now_sec.saturating_sub(last_sec) >= OVERLOAD_LOG_INTERVAL_SECS;

    if due
        && LAST_OVERLOAD_LOG_SEC
            .compare_exchange(last_sec, now_sec, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    {
        let dropped = OVERLOADED_DROPPED.swap(0, Ordering::Relaxed);
        tracing::warn!(
            "overloaded: rejected {dropped} requests (throttled every {OVERLOAD_LOG_INTERVAL_SECS}s)"
        );
    }
}

fn log_render_error(left: &str, right: &str, err: &Error) {
    match err {
        Error::Internal(_) | Error::EncodeError(_) => {
            tracing::error!(
                "render failed\n      left: {left}\n      right: {right}\n      reason: {err}"
            );
        }
        Error::Timeout => {
            tracing::warn!("render timed out\n      left: {left}\n      right: {right}");
        }
        Error::Overloaded => {
            log_overloaded();
        }
        Error::CardNotFound(_) | Error::BadRequest(_) => {
            tracing::debug!(
                "render failed\n      left: {left}\n      right: {right}\n      reason: {err}"
            );
        }
    }
}

/*
=============
handle_render_drop
=============
*/
pub async fn handle_render_drop(
    State(renderer): State<Arc<CardRenderer>>,
    Query(request): Query<RenderRequest>,
) -> Result<impl IntoResponse> {
    let left = request.left.trim();
    let right = request.right.trim();

    if let Err(err) =
        validate_card_name("left", left).and_then(|()| validate_card_name("right", right))
    {
        renderer.stats.record_error(&err);
        log_render_error(left, right, &err);
        return Err(err);
    }

    let left_print = PrintNumber::new(request.left_print.unwrap_or(1));
    let right_print = PrintNumber::new(request.right_print.unwrap_or(1));

    let start = Instant::now();

    let image_data = match renderer.render_drop(left, right, left_print, right_print).await {
        Ok(data) => data,
        Err(err) => {
            renderer.stats.record_error(&err);
            log_render_error(left, right, &err);
            return Err(err);
        }
    };

    let elapsed = start.elapsed();
    let bytes_sent = image_data.len();
    let image_bytes = bytes_sent as u64;
    let render_ms = elapsed.as_millis() as u64;

    renderer.stats.record_success(ImageBytes(image_bytes), RenderDurationMs(render_ms));

    Ok((StatusCode::OK, [(header::CONTENT_TYPE, "image/webp")], image_data).into_response())
}

/*
=============
handle_metrics
=============
*/
#[allow(clippy::unused_async)]
pub async fn handle_metrics(State(renderer): State<Arc<CardRenderer>>) -> impl IntoResponse {
    let uptime = renderer.start_time.elapsed().as_secs();
    let successful = renderer.stats.successful_renders();
    let errors = renderer.stats.error_counts();
    let total_bytes = renderer.stats.total_image_bytes();
    let total_time_ms = renderer.stats.total_render_time_ms();

    let avg_render_time_ms =
        if successful > 0 { total_time_ms as f64 / successful as f64 } else { 0.0 };

    let avg_file_size_bytes =
        if successful > 0 { total_bytes as f64 / successful as f64 } else { 0.0 };

    let json_resp = Json(MetricsResponse {
        service: ServiceInfo {
            name: "sumi",
            version: env!("CARGO_PKG_VERSION"),
            uptime_seconds: uptime,
        },
        stats: StatsInfo {
            successful_renders: successful,
            failed_renders: errors.total(),
            errors,
            total_image_data_sent_bytes: total_bytes,
            average_render_time_ms: avg_render_time_ms,
            average_file_size_bytes: avg_file_size_bytes,
        },
    });

    (StatusCode::OK, json_resp).into_response()
}
