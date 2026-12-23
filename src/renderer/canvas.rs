use std::{
    num::NonZero,
    sync::{LazyLock, Mutex, PoisonError},
    thread,
    time::Instant,
};

use super::{
    PrintNumber,
    encoder::{CancelFlag, encode_webp},
    pixels::{Point, RawCardImage},
    print::{TEXT_SIZE, draw_print_number, measure_print_number, ref_number_width},
};
use crate::error::{Error, Result};

// layout offsets in pixels
const TEXT_PADDING_FROM_EDGE: i32 = 190;
const PADDING_BETWEEN_CARDS: u32 = 20;
const TEXT_PADDING_FROM_BOTTOM: i32 = 80;

const MAX_CANVAS_DIMENSION: u32 = 4096;

struct DropLayout {
    width: u32,
    height: u32,
    byte_len: usize,
    left_x: u32,
    right_x: u32,
    card_y: u32,
}

impl DropLayout {
    fn for_cards(left_card: &RawCardImage, right_card: &RawCardImage) -> Result<Self> {
        let left_size = left_card.size();
        let right_size = right_card.size();
        let width = left_size
            .width
            .checked_add(right_size.width)
            .and_then(|w| w.checked_add(PADDING_BETWEEN_CARDS * 3))
            .ok_or_else(|| Error::Internal("canvas width overflow".to_string()))?;
        let height = left_size
            .height
            .max(right_size.height)
            .checked_add(PADDING_BETWEEN_CARDS * 2)
            .ok_or_else(|| Error::Internal("canvas height overflow".to_string()))?;
        if width > MAX_CANVAS_DIMENSION || height > MAX_CANVAS_DIMENSION {
            return Err(Error::Internal(format!(
                "canvas dimensions {width}x{height} exceed limit ({MAX_CANVAS_DIMENSION})"
            )));
        }
        let byte_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| Error::Internal("canvas byte size overflow".to_string()))?;

        Ok(Self {
            width,
            height,
            byte_len,
            left_x: PADDING_BETWEEN_CARDS,
            // cannot overflow because the width check above already succeeded
            right_x: left_size.width + PADDING_BETWEEN_CARDS * 2,
            card_y: PADDING_BETWEEN_CARDS,
        })
    }
}

/*
=============
create_drop_image

combine two card images and add print numbers = drop image
we manually copy pixel rows from the card images. this is much faster
than creating a new blank image and using a library to paste the card images to it.
=============
*/
pub(super) fn create_drop_image(
    left_card: &RawCardImage,
    right_card: &RawCardImage,
    left_card_print: PrintNumber,
    right_card_print: PrintNumber,
    cancel: CancelFlag,
) -> Result<Vec<u8>> {
    let start_canvas = Instant::now();

    let layout = DropLayout::for_cards(left_card, right_card)?;
    let mut canvas = BufferGuard::acquire(layout.byte_len);

    // copy pixels from left and right card into buffer in a single pass.
    // reused buffers only zero the padding strips instead of memset-ing the whole canvas.
    copy_the_cards(&mut canvas, left_card, right_card, &layout);

    let mut left_print_buf = [0u8; 4];
    let left_print = format_print_number(left_card_print, &mut left_print_buf);

    let mut right_print_buf = [0u8; 4];
    let right_print = format_print_number(right_card_print, &mut right_print_buf);

    let canvas_time = start_canvas.elapsed();
    let start_print = Instant::now();

    let left_print_width = measure_print_number(left_print);
    let right_print_width = measure_print_number(right_print);

    let right_padding = TEXT_PADDING_FROM_EDGE - ref_number_width();

    let left_print_x =
        (layout.left_x + left_card.size().width).cast_signed() - right_padding - left_print_width;
    let right_print_x = (layout.right_x + right_card.size().width).cast_signed()
        - right_padding
        - right_print_width;
    let print_y = layout.height.cast_signed() - TEXT_SIZE as i32 - TEXT_PADDING_FROM_BOTTOM;

    draw_print_number(
        layout.width,
        layout.height,
        canvas.as_mut_slice(),
        left_print,
        Point::new(left_print_x, print_y),
    );
    draw_print_number(
        layout.width,
        layout.height,
        canvas.as_mut_slice(),
        right_print,
        Point::new(right_print_x, print_y),
    );

    let print_time = start_print.elapsed();
    let start_encode = Instant::now();

    let result = encode_webp(layout.width, layout.height, canvas.as_slice(), cancel);
    let encode_time = start_encode.elapsed();

    tracing::debug!(
        "spent: paste={:.2}ms, font={:.2}ms, [encode={:.3}ms]",
        canvas_time.as_secs_f64() * 1000.0,
        print_time.as_secs_f64() * 1000.0,
        encode_time.as_secs_f64() * 1000.0
    );

    result
}

/*
=============
copy_the_cards

copies both cards into the canvas in a single go.
since we write both cards to the destination row while it is cached in the CPU -
it'll avoid sweeping through the big boy buffer twice and will mitigate cache misses.
=============
*/
#[inline]
fn copy_the_cards(
    canvas: &mut BufferGuard,
    left_card: &RawCardImage,
    right_card: &RawCardImage,
    layout: &DropLayout,
) {
    let clear_padding = canvas.needs_padding_clear();
    let buffer = canvas.as_mut_slice();
    let left_size = left_card.size();
    let right_size = right_card.size();
    let left_row_bytes = (left_size.width as usize) * 4;
    let right_row_bytes = (right_size.width as usize) * 4;
    let total_row_bytes = (layout.width as usize) * 4;

    let left_x_offset = (layout.left_x as usize) * 4;
    let right_x_offset = (layout.right_x as usize) * 4;

    let common_height = (left_size.height.min(right_size.height)) as usize;
    let mut dest_offset = (layout.card_y as usize) * total_row_bytes;
    let mut left_src = 0;
    let mut right_src = 0;

    if clear_padding {
        buffer[..dest_offset].fill(0);
    }

    let left_start = left_x_offset;
    let left_end = left_start + left_row_bytes;
    let right_start = right_x_offset;
    let right_end = right_start + right_row_bytes;

    let common_bytes = common_height * total_row_bytes;
    let common_dest = &mut buffer[dest_offset..dest_offset + common_bytes];

    if clear_padding {
        copy_common_rows::<true>(
            common_dest,
            total_row_bytes,
            left_card.pixels(),
            left_row_bytes,
            left_start,
            left_end,
            right_card.pixels(),
            right_row_bytes,
            right_start,
            right_end,
        );
    } else {
        copy_common_rows::<false>(
            common_dest,
            total_row_bytes,
            left_card.pixels(),
            left_row_bytes,
            left_start,
            left_end,
            right_card.pixels(),
            right_row_bytes,
            right_start,
            right_end,
        );
    }

    dest_offset += common_bytes;
    left_src += common_height * left_row_bytes;
    right_src += common_height * right_row_bytes;

    if left_size.height != right_size.height {
        let (src_pixels, x_offset, row_bytes, extra_rows) = if left_size.height > right_size.height
        {
            (
                &left_card.pixels()[left_src..],
                left_x_offset,
                left_row_bytes,
                (left_size.height - right_size.height) as usize,
            )
        } else {
            (
                &right_card.pixels()[right_src..],
                right_x_offset,
                right_row_bytes,
                (right_size.height - left_size.height) as usize,
            )
        };

        let extra_bytes = extra_rows * total_row_bytes;
        let extra_dest = &mut buffer[dest_offset..dest_offset + extra_bytes];
        if clear_padding {
            copy_extra_rows::<true>(extra_dest, total_row_bytes, src_pixels, x_offset, row_bytes);
        } else {
            copy_extra_rows::<false>(extra_dest, total_row_bytes, src_pixels, x_offset, row_bytes);
        }
        dest_offset += extra_bytes;
    }

    if clear_padding {
        buffer[dest_offset..].fill(0);
    }
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn copy_common_rows<const CLEAR_PADDING: bool>(
    dest: &mut [u8],
    total_row_bytes: usize,
    left_pixels: &[u8],
    left_row_bytes: usize,
    left_start: usize,
    left_end: usize,
    right_pixels: &[u8],
    right_row_bytes: usize,
    right_start: usize,
    right_end: usize,
) {
    let mut left_src = 0;
    let mut right_src = 0;
    for row in dest.chunks_exact_mut(total_row_bytes) {
        if CLEAR_PADDING {
            row[..left_start].fill(0);
            row[left_end..right_start].fill(0);
            row[right_end..].fill(0);
        }

        row[left_start..left_end]
            .copy_from_slice(&left_pixels[left_src..left_src + left_row_bytes]);
        row[right_start..right_end]
            .copy_from_slice(&right_pixels[right_src..right_src + right_row_bytes]);

        left_src += left_row_bytes;
        right_src += right_row_bytes;
    }
}

#[inline]
fn copy_extra_rows<const CLEAR_PADDING: bool>(
    dest: &mut [u8],
    total_row_bytes: usize,
    src_pixels: &[u8],
    x_offset: usize,
    row_bytes: usize,
) {
    let mut src_start = 0;
    let x_end = x_offset + row_bytes;
    for row in dest.chunks_exact_mut(total_row_bytes) {
        if CLEAR_PADDING {
            row[..x_offset].fill(0);
            row[x_end..].fill(0);
        }
        row[x_offset..x_end].copy_from_slice(&src_pixels[src_start..src_start + row_bytes]);
        src_start += row_bytes;
    }
}

#[inline]
fn format_print_number(print_num: PrintNumber, buf: &mut [u8; 4]) -> &[u8] {
    let digits = print_num.value();
    buf[0] = b'#';
    if digits >= 100 {
        buf[1] = b'0' + (digits / 100) as u8;
        buf[2] = b'0' + ((digits / 10) % 10) as u8;
        buf[3] = b'0' + (digits % 10) as u8;
        &buf[..4]
    } else if digits >= 10 {
        buf[1] = b'0' + (digits / 10) as u8;
        buf[2] = b'0' + (digits % 10) as u8;
        &buf[..3]
    } else {
        buf[1] = b'0' + digits as u8;
        &buf[..2]
    }
}

//============================================================================

static POOL_CAP: LazyLock<usize> =
    LazyLock::new(|| thread::available_parallelism().map_or(4, NonZero::get).min(MAX_POOL_BUFFERS));
static DROP_POOL: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
const MAX_POOL_BUFFERS: usize = 16;
const MAX_POOLED_BUFFER_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BufferState {
    Fresh,
    Reused,
}

struct BufferGuard {
    buffer: Vec<u8>,
    state: BufferState,
}

impl BufferGuard {
    #[inline]
    fn acquire(required_len: usize) -> Self {
        let mut buffer =
            DROP_POOL.lock().unwrap_or_else(PoisonError::into_inner).pop().unwrap_or_default();
        if buffer.len() == required_len {
            return Self { buffer, state: BufferState::Reused };
        }
        buffer.clear();
        buffer.resize(required_len, 0);
        Self { buffer, state: BufferState::Fresh }
    }

    #[inline]
    fn needs_padding_clear(&self) -> bool {
        self.state == BufferState::Reused
    }

    #[inline]
    fn as_slice(&self) -> &[u8] {
        &self.buffer
    }

    #[inline]
    fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.buffer
    }
}

impl Drop for BufferGuard {
    #[inline]
    fn drop(&mut self) {
        let buf = std::mem::take(&mut self.buffer);
        let mut pool = DROP_POOL.lock().unwrap_or_else(PoisonError::into_inner);
        if pool.len() < *POOL_CAP && buf.capacity() <= MAX_POOLED_BUFFER_BYTES {
            pool.push(buf);
        }
    }
}
