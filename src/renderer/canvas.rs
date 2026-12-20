use std::{
    num::NonZero,
    sync::{LazyLock, Mutex, PoisonError},
    thread,
    time::Instant,
};

use super::{
    PrintNumber,
    encoder::encode_webp,
    pixels::{Point, RawCardImage},
    print::{TEXT_SIZE, draw_print_number, measure_print_number, ref_number_width},
};
use crate::error::{Error, Result};

const TEXT_PADDING_FROM_EDGE: i32 = 190;
const PADDING_BETWEEN_CARDS: u32 = 20;
const TEXT_PADDING_FROM_BOTTOM: i32 = 80;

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
) -> Result<Vec<u8>> {
    let start_canvas = Instant::now();

    // count the dimensions of our drop image
    let left_width = left_card.size.width;
    let right_width = right_card.size.width;

    let total_width = left_width
        .checked_add(right_width)
        .and_then(|w| w.checked_add(PADDING_BETWEEN_CARDS * 3))
        .ok_or_else(|| Error::Internal("canvas width overflow".to_string()))?;
    let max_card_height = left_card.size.height.max(right_card.size.height);
    let total_height = max_card_height
        .checked_add(PADDING_BETWEEN_CARDS * 2)
        .ok_or_else(|| Error::Internal("canvas height overflow".to_string()))?;

    // make sure buffer big enough for image (width * height * 4 bytes per pixel)
    let required_len = (total_width as usize)
        .checked_mul(total_height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| Error::Internal("canvas byte size overflow".to_string()))?;

    let pooled = DROP_POOL.lock().unwrap_or_else(PoisonError::into_inner).pop().unwrap_or_default();
    let (mut buffer, is_fresh) = BufferGuard::new(pooled, required_len);

    // count starting position for the left and right card.
    let left_card_x = PADDING_BETWEEN_CARDS;
    let right_card_x = left_width + PADDING_BETWEEN_CARDS * 2;
    let card_y = PADDING_BETWEEN_CARDS;

    // copy pixels from left and right card into buffer in a single pass.
    // reused buffers only zero the padding strips instead of memset-ing the whole canvas.
    copy_the_cards(
        &mut buffer[..required_len],
        left_card,
        right_card,
        total_width,
        left_card_x,
        right_card_x,
        card_y,
        !is_fresh,
    );

    let mut left_print_buf = [0u8; 4];
    let left_print = format_print_number(left_card_print.value(), &mut left_print_buf);

    let mut right_print_buf = [0u8; 4];
    let right_print = format_print_number(right_card_print.value(), &mut right_print_buf);

    let canvas_time = start_canvas.elapsed();
    let start_print = Instant::now();

    // count positions for text and draw it to the image
    let left_print_width = measure_print_number(left_print);
    let right_print_width = measure_print_number(right_print);

    let right_padding = TEXT_PADDING_FROM_EDGE - ref_number_width();

    let left_print_x = (left_card_x + left_width).cast_signed() - right_padding - left_print_width;
    let right_print_x =
        (right_card_x + right_width).cast_signed() - right_padding - right_print_width;
    let print_y = total_height.cast_signed() - TEXT_SIZE as i32 - TEXT_PADDING_FROM_BOTTOM;

    draw_print_number(
        total_width,
        total_height,
        &mut buffer[..required_len],
        left_print,
        Point::new(left_print_x, print_y),
    );
    draw_print_number(
        total_width,
        total_height,
        &mut buffer[..required_len],
        right_print,
        Point::new(right_print_x, print_y),
    );

    let print_time = start_print.elapsed();
    let start_encode = Instant::now();

    // encode final drop image to webp
    let result = encode_webp(total_width, total_height, &buffer[..required_len]);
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
#[allow(clippy::too_many_arguments)]
fn copy_the_cards(
    buffer: &mut [u8],
    left_card: &RawCardImage,
    right_card: &RawCardImage,
    total_width: u32,
    left_x: u32,
    right_x: u32,
    card_y: u32,
    clear_padding: bool,
) {
    let left_row_bytes = (left_card.size.width * 4) as usize;
    let right_row_bytes = (right_card.size.width * 4) as usize;
    let total_row_bytes = (total_width * 4) as usize;

    let left_x_offset = (left_x * 4) as usize;
    let right_x_offset = (right_x * 4) as usize;

    let common_height = (left_card.size.height.min(right_card.size.height)) as usize;
    let mut dest_offset = (card_y as usize) * total_row_bytes;
    let mut left_src = 0;
    let mut right_src = 0;

    if clear_padding {
        buffer[..dest_offset].fill(0);
    }

    for _ in 0..common_height {
        if clear_padding {
            buffer[dest_offset..dest_offset + left_x_offset].fill(0);
            buffer[dest_offset + left_x_offset + left_row_bytes..dest_offset + right_x_offset]
                .fill(0);
            buffer[dest_offset + right_x_offset + right_row_bytes..dest_offset + total_row_bytes]
                .fill(0);
        }

        buffer[dest_offset + left_x_offset..dest_offset + left_x_offset + left_row_bytes]
            .copy_from_slice(&left_card.pixels[left_src..left_src + left_row_bytes]);
        buffer[dest_offset + right_x_offset..dest_offset + right_x_offset + right_row_bytes]
            .copy_from_slice(&right_card.pixels[right_src..right_src + right_row_bytes]);

        dest_offset += total_row_bytes;
        left_src += left_row_bytes;
        right_src += right_row_bytes;
    }

    if left_card.size.height != right_card.size.height {
        let (src_pixels, x_offset, row_bytes, extra) =
            if left_card.size.height > right_card.size.height {
                (
                    &left_card.pixels[left_src..],
                    left_x_offset,
                    left_row_bytes,
                    (left_card.size.height - right_card.size.height) as usize,
                )
            } else {
                (
                    &right_card.pixels[right_src..],
                    right_x_offset,
                    right_row_bytes,
                    (right_card.size.height - left_card.size.height) as usize,
                )
            };

        for row in 0..extra {
            let src_offset = row * row_bytes;
            if clear_padding {
                buffer[dest_offset..dest_offset + x_offset].fill(0);
                buffer[dest_offset + x_offset + row_bytes..dest_offset + total_row_bytes].fill(0);
            }
            buffer[dest_offset + x_offset..dest_offset + x_offset + row_bytes]
                .copy_from_slice(&src_pixels[src_offset..src_offset + row_bytes]);
            dest_offset += total_row_bytes;
        }
    }

    if clear_padding {
        buffer[dest_offset..].fill(0);
    }
}

#[inline]
fn format_print_number(print_num: u16, buf: &mut [u8; 4]) -> &[u8] {
    let n = print_num.min(999);
    buf[0] = b'#';
    if n >= 100 {
        buf[1] = b'0' + (n / 100) as u8;
        buf[2] = b'0' + ((n / 10) % 10) as u8;
        buf[3] = b'0' + (n % 10) as u8;
        &buf[..4]
    } else if n >= 10 {
        buf[1] = b'0' + (n / 10) as u8;
        buf[2] = b'0' + (n % 10) as u8;
        &buf[..3]
    } else {
        buf[1] = b'0' + n as u8;
        &buf[..2]
    }
}

//============================================================================

static POOL_CAP: LazyLock<usize> =
    LazyLock::new(|| thread::available_parallelism().map_or(4, NonZero::get).min(MAX_POOL_BUFFERS));
static DROP_POOL: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
const MAX_POOL_BUFFERS: usize = 16;

struct BufferGuard {
    buffer: Vec<u8>,
}

impl BufferGuard {
    #[inline]
    fn new(mut buffer: Vec<u8>, required_len: usize) -> (Self, bool) {
        if buffer.len() == required_len {
            return (Self { buffer }, false);
        }
        buffer.clear();
        buffer.resize(required_len, 0);
        (Self { buffer }, true)
    }
}

impl Drop for BufferGuard {
    #[inline]
    fn drop(&mut self) {
        let buf = std::mem::take(&mut self.buffer);
        let mut pool = DROP_POOL.lock().unwrap_or_else(PoisonError::into_inner);
        if pool.len() < *POOL_CAP {
            pool.push(buf);
        }
    }
}

impl std::ops::Deref for BufferGuard {
    type Target = Vec<u8>;
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.buffer
    }
}

impl std::ops::DerefMut for BufferGuard {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.buffer
    }
}
