use std::{sync::Arc, time::Instant};

use axum::{
    Json,
    extract::{Query, State},
    http::{StatusCode, header},
    response::IntoResponse,
};
use serde::Deserialize;
use serde_json::json;

use crate::{
    error::{Error, Result},
    metrics::{ImageBytes, RenderDurationMs},
    renderer::{CardRenderer, PrintNumber},
};

#[derive(Debug, Deserialize)]
pub struct RenderRequest {
    pub left: String,
    pub right: String,
    pub left_print: Option<u32>,
    pub right_print: Option<u32>,
}

/*
=============
handle_render_drop
=============
*/
#[tracing::instrument(skip(renderer), fields(left = %request.left, right = %request.right, left_print = request.left_print.unwrap_or(1), right_print = request.right_print.unwrap_or(1)))]
pub async fn handle_render_drop(
    State(renderer): State<Arc<CardRenderer>>,
    Query(request): Query<RenderRequest>,
) -> Result<impl IntoResponse> {
    let left = request.left.trim();
    let right = request.right.trim();

    if left.is_empty() {
        return Err(Error::BadRequest("left card name cannot be empty".to_string()));
    }
    if right.is_empty() {
        return Err(Error::BadRequest("right card name cannot be empty".to_string()));
    }

    let left_print = PrintNumber::new(request.left_print.unwrap_or(1));
    let right_print = PrintNumber::new(request.right_print.unwrap_or(1));

    let start = Instant::now();

    let image_data = match renderer.render_drop(left, right, left_print, right_print).await {
        Ok(data) => data,
        Err(err) => {
            renderer.stats.record_failure();
            // treat timeouts as warnings (system load issues) but other failures as debug info.
            if matches!(err, Error::Timeout) {
                tracing::warn!(
                    "render timed out\n      left: {}\n      right: {}",
                    left,
                    right
                );
            } else {
                tracing::debug!(
                    "render failed\n      left: {}\n      right: {}\n      reason: {}",
                    left,
                    right,
                    err
                );
            }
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
    let failed = renderer.stats.failed_renders();
    let total_bytes = renderer.stats.total_image_bytes();
    let total_time_ms = renderer.stats.total_render_time_ms();

    let avg_render_time_ms =
        if successful > 0 { total_time_ms as f64 / successful as f64 } else { 0.0 };

    let avg_file_size_bytes =
        if successful > 0 { total_bytes as f64 / successful as f64 } else { 0.0 };

    let json_resp = Json(json!({
        "service": { "name": "sumi", "version": env!("CARGO_PKG_VERSION"), "uptime_seconds": uptime },
        "stats": {
            "successful_renders": successful,
            "failed_renders": failed,
            "total_image_data_sent_bytes": total_bytes,
            "average_render_time_ms": avg_render_time_ms,
            "average_file_size_bytes": avg_file_size_bytes
        }
    }));

    (StatusCode::OK, json_resp).into_response()
}
