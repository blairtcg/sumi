use std::{
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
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
    if name.bytes().any(|b| b.is_ascii_control()) {
        return Err(Error::BadRequest(format!("{field} card name contains invalid characters")));
    }
    Ok(())
}

const OVERLOAD_LOG_INTERVAL: Duration = Duration::from_secs(5);

struct OverloadLog {
    last_logged: Option<Instant>,
    dropped: u64,
}

static OVERLOAD_LOG: Mutex<OverloadLog> =
    Mutex::new(OverloadLog { last_logged: None, dropped: 0 });

fn log_overloaded() {
    let mut log = OVERLOAD_LOG.lock().unwrap_or_else(PoisonError::into_inner);
    log.dropped += 1;

    if log.last_logged.is_some_and(|t| t.elapsed() < OVERLOAD_LOG_INTERVAL) {
        return;
    }

    let dropped = std::mem::take(&mut log.dropped);
    log.last_logged = Some(Instant::now());
    drop(log);

    tracing::warn!(
        "overloaded: rejected {dropped} requests (throttled every {}s)",
        OVERLOAD_LOG_INTERVAL.as_secs()
    );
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

fn parse_print_number(field: &str, card: &str, raw: Option<u32>) -> PrintNumber {
    let value = raw.unwrap_or_else(|| u32::from(PrintNumber::MIN));
    if !(u32::from(PrintNumber::MIN)..=u32::from(PrintNumber::MAX)).contains(&value) {
        tracing::warn!(
            "{field} print {value} for '{card}' outside {}..={}, clamping",
            PrintNumber::MIN,
            PrintNumber::MAX
        );
    }
    // clamp prints to 1..=999 instead of returning 400
    PrintNumber::new(value)
}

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

    let left_print = parse_print_number("left", left, request.left_print);
    let right_print = parse_print_number("right", right, request.right_print);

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
    renderer.stats.record_success(
        ImageBytes(image_data.len() as u64),
        RenderDurationMs(elapsed.as_millis() as u64),
    );

    Ok((StatusCode::OK, [(header::CONTENT_TYPE, "image/webp")], image_data).into_response())
}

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
