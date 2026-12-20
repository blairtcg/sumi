use std::fmt::{Debug, Formatter, Result as FmtResult};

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
    pub size: Size,
    pub pixels: Box<[u8]>,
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
