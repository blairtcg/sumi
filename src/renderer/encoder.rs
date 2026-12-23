use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use enough::{Stop, StopReason};
use webpx::{AlphaFilter, EncoderConfig, ImageHint, Preset};

use crate::error::{Error, Result};

#[derive(Clone, Debug)]
pub(super) struct CancelFlag(Arc<AtomicBool>);

impl CancelFlag {
    pub(super) fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    pub(super) fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Stop for CancelFlag {
    fn check(&self) -> std::result::Result<(), StopReason> {
        if self.0.load(Ordering::Relaxed) { Err(StopReason::TimedOut) } else { Ok(()) }
    }
}

// Q92 M0 seg4 aq100 af0
const WEBP_QUALITY: f32 = 92.0;
const WEBP_SPEED: u8 = 0;
const WEBP_ALPHA_QUALITY: u8 = 100;
// keep 0 as our cpu_semaphore already runs one render per core
const WEBP_THREAD_LEVEL: u8 = 0;
const WEBP_SEGMENTS: u8 = 4;

/*
=============
encode_webp

encodes the raw canvas RGBA pixels into a compressed webp image for Blair.
https://docs.rs/webpx/latest/webpx/struct.EncoderConfig.html
=============
*/
pub(super) fn encode_webp(
    width: u32,
    height: u32,
    pixel_data: &[u8],
    cancel: CancelFlag,
) -> Result<Vec<u8>> {
    let settings = EncoderConfig::new()
        // picture and photo is same here, icon/text bloats size
        .preset(Preset::Picture)
        // hints made zero difference
        .hint(ImageHint::Picture)
        .quality(WEBP_QUALITY)
        .method(WEBP_SPEED)
        .thread_level(WEBP_THREAD_LEVEL)
        .alpha_compression(true)
        .alpha_quality(WEBP_ALPHA_QUALITY)
        // same amount of bytes to Fast, ~18-29 ms faster
        .alpha_filter(AlphaFilter::None)
        // true takes ~379 ms for no real gain
        .autofilter(false)
        .preprocessing(0)
        .low_memory(false)
        // pass(2) saves ~0.4 KB for +5 ms
        .pass(1)
        .exact(false)
        // partitions >= 2 add ~27 ms for identical bytes
        .partitions(0)
        // cuts ~55 KB vs segments(1) at Q92 M0
        .segments(WEBP_SEGMENTS);

    settings
        .encode_rgba(pixel_data, width, height, cancel)
        .map_err(|error| Error::EncodeError(error.to_string()))
}
