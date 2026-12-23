use std::fmt::{Debug, Formatter, Result as FmtResult};

use crate::error::{Error, Result};

pub const CARD_WIDTH: u32 = 725;
pub const CARD_HEIGHT: u32 = 1040;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    #[inline]
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

impl Size {
    #[inline]
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
}

// pixels uncompressed rgba image
// this will act as a container that will replace our previous image::RgbaImage
#[derive(Clone, PartialEq, Eq)]
pub struct RawCardImage {
    size: Size,
    pixels: Box<[u8]>,
}

impl RawCardImage {
    pub fn try_new(size: Size, pixels: Box<[u8]>) -> Result<Self> {
        let expected_len = (size.width as usize)
            .checked_mul(size.height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| Error::Internal("image byte size overflow".to_string()))?;

        if pixels.len() != expected_len {
            return Err(Error::Internal(format!(
                "decoded rgba buffer length mismatch: got {}, expected {expected_len} for {}x{}",
                pixels.len(),
                size.width,
                size.height
            )));
        }

        Ok(Self { size, pixels })
    }

    #[inline]
    pub const fn size(&self) -> Size {
        self.size
    }

    #[inline]
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
}

impl Debug for RawCardImage {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        f.debug_struct("RawCardImage")
            .field("width", &self.size.width)
            .field("height", &self.size.height)
            .field("pixels_len", &self.pixels.len())
            .finish()
    }
}
