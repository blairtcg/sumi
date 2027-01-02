use std::{
    env,
    ffi::{c_int, c_void},
    mem::MaybeUninit,
    slice,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use enough::{Stop, StopReason};
use libwebp_sys::{
    WEBP_ENCODER_ABI_VERSION, WebPConfig, WebPConfigInitInternal, WebPEncode, WebPImageHint,
    WebPPicture, WebPPictureFree, WebPPictureImportRGBA, WebPPictureInit, WebPPreset,
    WebPValidateConfig,
};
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

    #[inline]
    fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

impl Stop for CancelFlag {
    fn check(&self) -> std::result::Result<(), StopReason> {
        if self.is_cancelled() { Err(StopReason::TimedOut) } else { Ok(()) }
    }
}

// Q92 M0 seg4 aq100 af0
const WEBP_QUALITY: f32 = 92.0;
const WEBP_SPEED: u8 = 0;
const WEBP_ALPHA_QUALITY: u8 = 100;
// keep 0 as our cpu_semaphore already runs one render per core
const WEBP_THREAD_LEVEL: u8 = 0;
const WEBP_SEGMENTS: u8 = 4;
const INITIAL_OUTPUT_CAP: usize = 384 * 1024;
const VP8_ENC_ERROR_USER_ABORT: i32 = 10;

pub(super) fn use_yuv_encode() -> bool {
    static USE_YUV: OnceLock<bool> = OnceLock::new();
    *USE_YUV.get_or_init(|| {
        !env::var("ENCODE_MODE").is_ok_and(|v| v.eq_ignore_ascii_case("argb"))
    })
}

struct PictureGuard {
    inner: WebPPicture,
}

impl PictureGuard {
    fn new() -> Result<Self> {
        let mut pic = MaybeUninit::<WebPPicture>::zeroed();
        // SAFETY: libwebp initializes the documented fields of a zeroed struct
        // so reserved padding stays zeroed.
        let ok = unsafe { WebPPictureInit(pic.as_mut_ptr()) };
        if !ok {
            return Err(Error::EncodeError("WebPPictureInit failed".to_string()));
        }
        // SAFETY: WebPPictureInit returned true and initialized all fields.
        Ok(Self { inner: unsafe { pic.assume_init() } })
    }
}

impl Drop for PictureGuard {
    fn drop(&mut self) {
        // SAFETY: `self.inner` was initialized by WebPPictureInit in `new`.
        unsafe { WebPPictureFree(&mut self.inner) };
    }
}

extern "C" fn vec_writer(data: *const u8, data_size: usize, picture: *const WebPPicture) -> c_int {
    if data_size == 0 {
        return 1;
    }
    if data.is_null() || picture.is_null() {
        return 0;
    }
    // SAFETY: `custom_ptr` points to the live `&mut Vec<u8>` created in
    // `encode_webp_yuv`, and `libwebp` passes a valid `data[..data_size]`.
    let out = unsafe { &mut *(*picture).custom_ptr.cast::<Vec<u8>>() };
    if out.try_reserve(data_size).is_err() {
        return 0;
    }
    let chunk = unsafe { slice::from_raw_parts(data, data_size) };
    out.extend_from_slice(chunk);
    1
}

extern "C" fn cancel_progress_hook(_percent: c_int, picture: *const WebPPicture) -> c_int {
    if picture.is_null() {
        return 1;
    }
    // SAFETY: `user_data` points to the live `&CancelFlag` created in
    // `encode_webp_yuv`; `is_cancelled` is a lock-free atomic load and cannot panic.
    let cancel = unsafe { &*(*picture).user_data.cast::<CancelFlag>() };
    i32::from(!cancel.is_cancelled())
}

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
    if use_yuv_encode() {
        encode_webp_yuv(width, height, pixel_data, &cancel)
    } else {
        encode_webp_argb(width, height, pixel_data, cancel)
    }
}

fn encode_webp_argb(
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

fn encode_webp_yuv(
    width: u32,
    height: u32,
    pixel_data: &[u8],
    cancel: &CancelFlag,
) -> Result<Vec<u8>> {
    let w_i32 = i32::try_from(width)
        .map_err(|_| Error::EncodeError("canvas width exceeds i32::MAX".to_string()))?;
    let h_i32 = i32::try_from(height)
        .map_err(|_| Error::EncodeError("canvas height exceeds i32::MAX".to_string()))?;
    let stride_usize = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| Error::EncodeError("canvas stride overflow".to_string()))?;
    let stride_i32 = i32::try_from(stride_usize)
        .map_err(|_| Error::EncodeError("canvas stride exceeds i32::MAX".to_string()))?;
    let expected_len = stride_usize
        .checked_mul(height as usize)
        .ok_or_else(|| Error::EncodeError("canvas size overflow".to_string()))?;
    if pixel_data.len() < expected_len {
        return Err(Error::EncodeError("canvas buffer smaller than dimensions".to_string()));
    }

    let mut cfg = MaybeUninit::<WebPConfig>::zeroed();
    // SAFETY: zeroed init ensures reserved padding stays initialized.
    let init_ok = unsafe {
        WebPConfigInitInternal(
            cfg.as_mut_ptr(),
            WebPPreset::WEBP_PRESET_PICTURE,
            WEBP_QUALITY,
            WEBP_ENCODER_ABI_VERSION as i32,
        )
    };
    if init_ok == 0 {
        return Err(Error::EncodeError("WebPConfigInitInternal failed".to_string()));
    }
    // SAFETY: WebPConfigInitInternal returned non-zero.
    let mut cfg = unsafe { cfg.assume_init() };
    cfg.image_hint = WebPImageHint::WEBP_HINT_PICTURE;
    cfg.method = i32::from(WEBP_SPEED);
    cfg.thread_level = i32::from(WEBP_THREAD_LEVEL);
    cfg.alpha_compression = 1;
    cfg.alpha_quality = i32::from(WEBP_ALPHA_QUALITY);
    cfg.alpha_filtering = 0;
    cfg.autofilter = 0;
    cfg.preprocessing = 0;
    cfg.low_memory = 0;
    cfg.pass = 1;
    cfg.exact = 0;
    cfg.partitions = 0;
    cfg.segments = i32::from(WEBP_SEGMENTS);

    // SAFETY: `cfg` is fully initialized above.
    if unsafe { WebPValidateConfig(&cfg) } == 0 {
        return Err(Error::EncodeError("WebPValidateConfig failed".to_string()));
    }

    let mut pic = PictureGuard::new()?;
    pic.inner.width = w_i32;
    pic.inner.height = h_i32;
    // skip libwebp redundant 6+ MB ARGB copy and R<->B byte swap by importing straight to YUVA.
    pic.inner.use_argb = 0;

    // SAFETY: `pixel_data` length >= `stride * height` was checked above.
    let import_ok = unsafe { WebPPictureImportRGBA(&mut pic.inner, pixel_data.as_ptr(), stride_i32) };
    if import_ok == 0 {
        return Err(Error::EncodeError("WebPPictureImportRGBA failed".to_string()));
    }

    let mut out = Vec::with_capacity(INITIAL_OUTPUT_CAP);
    pic.inner.writer = Some(vec_writer);
    pic.inner.custom_ptr = (&raw mut out).cast::<c_void>();
    pic.inner.progress_hook = Some(cancel_progress_hook);
    pic.inner.user_data = (&raw const *cancel).cast::<c_void>().cast_mut();

    // SAFETY: `cfg`, `pic`, `out`, and `cancel` remain valid for the duration of WebPEncode.
    let encode_ok = unsafe { WebPEncode(&cfg, &mut pic.inner) };
    if encode_ok == 0 {
        let code = pic.inner.error_code as i32;
        if code == VP8_ENC_ERROR_USER_ABORT && cancel.is_cancelled() {
            return Err(Error::EncodeError("encoding aborted".to_string()));
        }
        return Err(Error::EncodeError(format!("libwebp encode failed (code {code})")));
    }

    Ok(out)
}
