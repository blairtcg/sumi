mod copy;
mod pool;

use std::time::Instant;

use copy::copy_cards;
use pool::BufferGuard;

use crate::{
    error::{Error, Result},
    renderer::{
        PrintNumber,
        encoder::{CancelFlag, encode_webp},
        pixels::{CARD_HEIGHT, CARD_WIDTH, Point, RawCardImage},
        print::{TEXT_SIZE, draw_print_number, measure_print_number, ref_number_width},
    },
};

// layout offsets in pixels
const PRINT_RIGHT_MARGIN: i32 = 190;
const PADDING_BETWEEN_CARDS: u32 = 20;
const PRINT_BOTTOM_MARGIN: i32 = 80;

const MAX_CANVAS_DIMENSION: u32 = 4096;
pub(in crate::renderer) const MAX_CARD_WIDTH: u32 =
    (MAX_CANVAS_DIMENSION - PADDING_BETWEEN_CARDS * 3) / 2;
pub(in crate::renderer) const MAX_CARD_HEIGHT: u32 =
    MAX_CANVAS_DIMENSION - PADDING_BETWEEN_CARDS * 2;

const _: () = {
    assert!(MAX_CANVAS_DIMENSION <= i32::MAX.cast_unsigned());
    assert!(MAX_CARD_WIDTH >= CARD_WIDTH);
    assert!(MAX_CARD_HEIGHT >= CARD_HEIGHT);
    assert!(PrintNumber::MIN >= 1);
    assert!(PrintNumber::MAX <= 999);
};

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
pub(in crate::renderer) fn create_drop_image(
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
    // reused buffers only zero the padding strips instead of memset ing the whole canvas.
    copy_cards(&mut canvas, left_card, right_card, &layout);

    let mut left_print_buf = [0u8; 4];
    let left_print = format_print_number(left_card_print, &mut left_print_buf);

    let mut right_print_buf = [0u8; 4];
    let right_print = format_print_number(right_card_print, &mut right_print_buf);

    let canvas_time = start_canvas.elapsed();
    let start_print = Instant::now();

    let left_print_width = measure_print_number(left_print);
    let right_print_width = measure_print_number(right_print);

    let right_padding = PRINT_RIGHT_MARGIN - ref_number_width();

    let left_print_x =
        (layout.left_x + left_card.size().width).cast_signed() - right_padding - left_print_width;
    let right_print_x = (layout.right_x + right_card.size().width).cast_signed()
        - right_padding
        - right_print_width;
    let print_y = layout.height.cast_signed() - TEXT_SIZE as i32 - PRINT_BOTTOM_MARGIN;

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
