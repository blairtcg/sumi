mod pool;

use std::{env, path::Path, sync::OnceLock, time::Instant};

use pool::BufferGuard;

use crate::{
    error::{Error, Result},
    renderer::{
        PrintNumber,
        cards::MAX_CARD_FILE_BYTES,
        encoder::{CancelFlag, encode_webp},
        pixels::{CARD_HEIGHT, CARD_WIDTH, Point, Size},
        print::{TEXT_SIZE, draw_print_number, measure_print_number, ref_number_width},
    },
};

// layout offsets in pixels
const PRINT_RIGHT_MARGIN: i32 = 190;
const PADDING_BETWEEN_CARDS: u32 = 20;
const PRINT_BOTTOM_MARGIN: i32 = 80;

const MAX_CANVAS_DIMENSION: u32 = 4096;
const MAX_CARD_WIDTH: u32 = (MAX_CANVAS_DIMENSION - PADDING_BETWEEN_CARDS * 3) / 2;
const MAX_CARD_HEIGHT: u32 = MAX_CANVAS_DIMENSION - PADDING_BETWEEN_CARDS * 2;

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
    fn for_cards(left_size: Size, right_size: Size) -> Result<Self> {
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

fn card_limits() -> webpx::Limits {
    webpx::Limits::default()
        .with_max_input_bytes(MAX_CARD_FILE_BYTES)
        .with_max_width(MAX_CARD_WIDTH)
        .with_max_height(MAX_CARD_HEIGHT)
}

fn parse_card_header<'a>(path: &Path, bytes: &'a [u8]) -> Result<(webpx::Decoder<'a>, Size)> {
    let decoder = webpx::Decoder::new(bytes)
        .map_err(|e| Error::Internal(format!("invalid webp for '{}': {e:?}", path.display())))?;
    let info = decoder.info();
    let (width, height) = (info.width, info.height);
    if width == 0 || height == 0 {
        return Err(Error::Internal(format!(
            "card '{}' decoded empty dimensions {width}x{height}",
            path.display()
        )));
    }
    if width > MAX_CARD_WIDTH || height > MAX_CARD_HEIGHT {
        return Err(Error::Internal(format!(
            "card '{}' dimensions {width}x{height} exceed limit \
             ({MAX_CARD_WIDTH}x{MAX_CARD_HEIGHT})",
            path.display()
        )));
    }
    // still render cards with the wrong size, just warn so bad exports get caught
    if width != CARD_WIDTH || height != CARD_HEIGHT {
        tracing::warn!(
            "card '{}' dimension is {width}x{height} (expected {CARD_WIDTH}x{CARD_HEIGHT})",
            path.display()
        );
    }
    Ok((decoder, Size::new(width, height)))
}

fn clear_padding_strips(buffer: &mut [u8], left_size: Size, right_size: Size, layout: &DropLayout) {
    let total_row_bytes = (layout.width as usize) * 4;
    let left_start = (layout.left_x as usize) * 4;
    let left_end = left_start + (left_size.width as usize) * 4;
    let right_start = (layout.right_x as usize) * 4;
    let right_end = right_start + (right_size.width as usize) * 4;

    let mut offset = (layout.card_y as usize) * total_row_bytes;
    buffer[..offset].fill(0);

    let common_height = left_size.height.min(right_size.height) as usize;
    let common_bytes = common_height * total_row_bytes;
    for row in buffer[offset..offset + common_bytes].chunks_exact_mut(total_row_bytes) {
        row[..left_start].fill(0);
        row[left_end..right_start].fill(0);
        row[right_end..].fill(0);
    }
    offset += common_bytes;

    if left_size.height != right_size.height {
        let (x_start, x_end, extra_rows) = if left_size.height > right_size.height {
            (left_start, left_end, (left_size.height - right_size.height) as usize)
        } else {
            (right_start, right_end, (right_size.height - left_size.height) as usize)
        };
        let extra_bytes = extra_rows * total_row_bytes;
        for row in buffer[offset..offset + extra_bytes].chunks_exact_mut(total_row_bytes) {
            row[..x_start].fill(0);
            row[x_end..].fill(0);
        }
        offset += extra_bytes;
    }

    buffer[offset..].fill(0);
    debug_assert_eq!(offset + (layout.card_y as usize) * total_row_bytes, buffer.len());
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClearTransparentMode {
    Scalar,
    U32,
    Off,
}

fn clear_transparent_mode() -> ClearTransparentMode {
    static MODE: OnceLock<ClearTransparentMode> = OnceLock::new();
    *MODE.get_or_init(|| match env::var("CLEAR_TRANSPARENT").as_deref() {
        Ok(v) if v.eq_ignore_ascii_case("u32") => ClearTransparentMode::U32,
        Ok(v) if v.eq_ignore_ascii_case("off") => ClearTransparentMode::Off,
        _ => ClearTransparentMode::Scalar,
    })
}

pub(in crate::renderer) fn clear_transparent_label() -> &'static str {
    match clear_transparent_mode() {
        ClearTransparentMode::Scalar => "scalar",
        ClearTransparentMode::U32 => "u32",
        ClearTransparentMode::Off => "off",
    }
}

fn clear_transparent_row_scalar(row: &mut [u8]) {
    for px in row.chunks_exact_mut(4) {
        if px[3] == 0 {
            px.fill(0);
        }
    }
}

fn clear_transparent_row_u32(row: &mut [u8]) {
    for px in row.chunks_exact_mut(4) {
        let word = u32::from_ne_bytes([px[0], px[1], px[2], px[3]]);
        let mask = u32::from(px[3] != 0).wrapping_neg();
        px.copy_from_slice(&(word & mask).to_ne_bytes());
    }
}

fn decode_card_into(
    path: &Path,
    decoder: webpx::Decoder<'_>,
    canvas: &mut [u8],
    card_x: u32,
    card_y: u32,
    canvas_width: u32,
) -> Result<()> {
    let stride = canvas_width * 4;
    let stride_usize = stride as usize;
    let start = (card_y as usize) * stride_usize + (card_x as usize) * 4;
    let (dw, dh) = decoder
        .config(webpx::DecoderConfig::default().limits(card_limits()))
        .decode_rgba_into(&mut canvas[start..], stride)
        .map_err(|e| {
            Error::Internal(format!("failed to decode webp for '{}': {e:?}", path.display()))
        })?;

    let mode = clear_transparent_mode();
    if mode != ClearTransparentMode::Off {
        let row_bytes = (dw as usize) * 4;
        for row in 0..dh as usize {
            let row_start = start + row * stride_usize;
            let row_slice = &mut canvas[row_start..row_start + row_bytes];
            match mode {
                ClearTransparentMode::Scalar => clear_transparent_row_scalar(row_slice),
                ClearTransparentMode::U32 => clear_transparent_row_u32(row_slice),
                ClearTransparentMode::Off => {}
            }
        }
    }

    Ok(())
}

/*
=============
create_drop_image

decodes both webp cards straight into the pooled canvas buffer and adds print numbers.
=============
*/
pub(in crate::renderer) fn create_drop_image(
    left_path: &Path,
    left_bytes: &[u8],
    right_path: &Path,
    right_bytes: &[u8],
    left_card_print: PrintNumber,
    right_card_print: PrintNumber,
    cancel: CancelFlag,
) -> Result<Vec<u8>> {
    let start_canvas = Instant::now();

    let (left_decoder, left_size) = parse_card_header(left_path, left_bytes)?;
    let (right_decoder, right_size) = parse_card_header(right_path, right_bytes)?;
    let layout = DropLayout::for_cards(left_size, right_size)?;
    let mut canvas = BufferGuard::acquire(layout.byte_len);

    // reused buffers only zero the padding strips instead of memset ing the whole canvas
    if canvas.needs_padding_clear() {
        clear_padding_strips(canvas.as_mut_slice(), left_size, right_size, &layout);
    }

    decode_card_into(
        left_path,
        left_decoder,
        canvas.as_mut_slice(),
        layout.left_x,
        layout.card_y,
        layout.width,
    )?;
    decode_card_into(
        right_path,
        right_decoder,
        canvas.as_mut_slice(),
        layout.right_x,
        layout.card_y,
        layout.width,
    )?;

    let canvas_time = start_canvas.elapsed();
    let start_print = Instant::now();

    let mut left_print_buf = [0u8; 4];
    let left_print = format_print_number(left_card_print, &mut left_print_buf);

    let mut right_print_buf = [0u8; 4];
    let right_print = format_print_number(right_card_print, &mut right_print_buf);

    let left_print_width = measure_print_number(left_print);
    let right_print_width = measure_print_number(right_print);

    let right_padding = PRINT_RIGHT_MARGIN - ref_number_width();

    let left_print_x =
        (layout.left_x + left_size.width).cast_signed() - right_padding - left_print_width;
    let right_print_x =
        (layout.right_x + right_size.width).cast_signed() - right_padding - right_print_width;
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

    let result = encode_webp(layout.width, layout.height, canvas.as_slice(), &cancel);
    let encode_time = start_encode.elapsed();

    tracing::debug!(
        "spent: decode={:.2}ms, font={:.2}ms, [encode={:.3}ms]",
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
