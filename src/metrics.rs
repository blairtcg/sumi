use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use crate::error::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageBytes(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderDurationMs(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ErrorCounts {
    pub bad_requests: u64,
    pub not_found: u64,
    pub overloaded: u64,
    pub timeouts: u64,
    pub internal_errors: u64,
}

impl ErrorCounts {
    pub const fn total(self) -> u64 {
        self.bad_requests + self.not_found + self.overloaded + self.timeouts + self.internal_errors
    }
}

#[derive(Default, Debug)]
pub struct Metrics {
    successful_renders: AtomicU64,
    bad_requests: AtomicU64,
    not_found: AtomicU64,
    overloaded: AtomicU64,
    timeouts: AtomicU64,
    internal_errors: AtomicU64,
    total_image_bytes: AtomicU64,
    total_render_time_ms: AtomicU64,
}

impl Metrics {
    // relaxed ordering is enough for independent stats counters
    #[inline]
    pub fn record_success(&self, bytes: ImageBytes, render_time: RenderDurationMs) {
        self.successful_renders.fetch_add(1, Ordering::Relaxed);
        self.total_image_bytes.fetch_add(bytes.0, Ordering::Relaxed);
        self.total_render_time_ms.fetch_add(render_time.0, Ordering::Relaxed);
    }

    #[inline]
    pub fn record_error(&self, err: &Error) {
        let counter = match err {
            Error::BadRequest(_) => &self.bad_requests,
            Error::CardNotFound(_) => &self.not_found,
            Error::Overloaded => &self.overloaded,
            Error::Timeout => &self.timeouts,
            Error::Internal(_) | Error::EncodeError(_) => &self.internal_errors,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn successful_renders(&self) -> u64 {
        self.successful_renders.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn error_counts(&self) -> ErrorCounts {
        ErrorCounts {
            bad_requests: self.bad_requests.load(Ordering::Relaxed),
            not_found: self.not_found.load(Ordering::Relaxed),
            overloaded: self.overloaded.load(Ordering::Relaxed),
            timeouts: self.timeouts.load(Ordering::Relaxed),
            internal_errors: self.internal_errors.load(Ordering::Relaxed),
        }
    }

    #[inline]
    pub fn total_image_bytes(&self) -> u64 {
        self.total_image_bytes.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn total_render_time_ms(&self) -> u64 {
        self.total_render_time_ms.load(Ordering::Relaxed)
    }
}
