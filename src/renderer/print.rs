use std::{array, sync::LazyLock};

use fontdue::{Font, FontSettings};

use super::pixels::Point;

pub(super) const TEXT_SIZE: f32 = 60.0;

// alpha (0..=255) and precomputed 255 - fg_a
#[derive(Clone, Copy)]
struct GlyphPixel {
    fg_a: u8,
    inv_a: u8,
}

struct Letter {
    width: u16,
    height: u16,
    advance_width: i16,
    offset_x: i16,
    offset_y: i16,
    ambient_shadow_pass: Box<[GlyphPixel]>,
    contact_shadow_pass: Box<[GlyphPixel]>,
    white_pass: Box<[GlyphPixel]>,
}

struct LetterSet {
    hash: Letter,
    digits: [Letter; 10],
    ref_width: i32,
}

/*
=============
LETTERS
=============
*/
static LETTERS: LazyLock<LetterSet> = LazyLock::new(|| {
    const AMBIENT_SHADOW_ALPHA: u32 = 90;
    const CONTACT_SHADOW_ALPHA: u32 = 190;

    let font_data = include_bytes!("../../assets/LexendDeca-Bold.ttf") as &[u8];
    let font =
        Font::from_bytes(font_data, FontSettings::default()).expect("could not load font file");
    // safe to unwrap because font is built in and won't change during runtime.
    let metrics = font.horizontal_line_metrics(TEXT_SIZE).expect("font should have line metrics");
    let ascent = metrics.ascent;

    let render_char = |c: char| -> Letter {
        let (glyph_metrics, coverage) = font.rasterize(c, TEXT_SIZE);

        let mut ambient_shadow_pass = Vec::with_capacity(coverage.len());
        let mut contact_shadow_pass = Vec::with_capacity(coverage.len());
        let mut white_pass = Vec::with_capacity(coverage.len());

        for &cov in &coverage {
            white_pass.push(GlyphPixel { fg_a: cov, inv_a: 255 - cov });

            let ambient_a = ((u32::from(cov) * AMBIENT_SHADOW_ALPHA) / 255) as u8;
            ambient_shadow_pass.push(GlyphPixel { fg_a: ambient_a, inv_a: 255 - ambient_a });

            let contact_a = ((u32::from(cov) * CONTACT_SHADOW_ALPHA) / 255) as u8;
            contact_shadow_pass.push(GlyphPixel { fg_a: contact_a, inv_a: 255 - contact_a });
        }

        Letter {
            width: glyph_metrics.width as u16,
            height: glyph_metrics.height as u16,
            advance_width: glyph_metrics.advance_width.round() as i16,
            offset_x: glyph_metrics.xmin as i16,
            offset_y: (ascent - glyph_metrics.ymin as f32 - glyph_metrics.height as f32).round()
                as i16,
            ambient_shadow_pass: ambient_shadow_pass.into_boxed_slice(),
            contact_shadow_pass: contact_shadow_pass.into_boxed_slice(),
            white_pass: white_pass.into_boxed_slice(),
        }
    };

    let hash = render_char('#');
    let digits = array::from_fn(|i| render_char((b'0' + i as u8) as char));
    // calculate the width of "#00" to use as a reference for spacing.
    let ref_width = i32::from(hash.advance_width) + i32::from(digits[0].advance_width) * 2;

    LetterSet { hash, digits, ref_width }
});

/*
=============
init_font
=============
*/
pub(super) fn init_font() {
    LazyLock::force(&LETTERS);
}

/*
=============
ref_number_width
=============
*/
#[inline]
pub(super) fn ref_number_width() -> i32 {
    LETTERS.ref_width
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PassKind {
    AmbientShadow,
    ContactShadow,
    Foreground,
}

/*
=============
draw_print_number
=============
*/
pub(super) fn draw_print_number(
    canvas_width: u32,
    canvas_height: u32,
    canvas_buf: &mut [u8],
    print_number: &[u8],
    pos: Point,
) {
    // draw the shadows first so they appear underneath the white text.
    draw_pass(
        canvas_width,
        canvas_height,
        canvas_buf,
        print_number,
        Point::new(pos.x + 2, pos.y + 2),
        PassKind::AmbientShadow,
    );

    draw_pass(
        canvas_width,
        canvas_height,
        canvas_buf,
        print_number,
        Point::new(pos.x + 1, pos.y + 1),
        PassKind::ContactShadow,
    );

    draw_pass(canvas_width, canvas_height, canvas_buf, print_number, pos, PassKind::Foreground);
}

struct ClippedGlyph {
    x_start: i32,
    y_start: i32,
    y_end: i32,
    width: usize,
    draw_x: i32,
    draw_y: i32,
}

// x_start < x_end is checked above ^^ so x_end - x_start is always positive
#[allow(clippy::cast_sign_loss)]
#[inline]
fn clip_glyph(
    letter: &Letter,
    pos: Point,
    canvas_width: i32,
    canvas_height: i32,
) -> Option<ClippedGlyph> {
    let letter_width = i32::from(letter.width);
    let letter_height = i32::from(letter.height);
    let draw_x = pos.x + i32::from(letter.offset_x);
    let draw_y = pos.y + i32::from(letter.offset_y);

    // clip the drawing area if it goes outside the canvas boundaries.
    let y_start = (-draw_y).max(0);
    let y_end = (canvas_height - draw_y).min(letter_height);
    if y_start >= y_end {
        return None;
    }

    let x_start = (-draw_x).max(0);
    let x_end = (canvas_width - draw_x).min(letter_width);
    if x_start >= x_end {
        return None;
    }

    Some(ClippedGlyph {
        x_start,
        y_start,
        y_end,
        width: (x_end - x_start) as usize,
        draw_x,
        draw_y,
    })
}

#[inline]
fn lookup_letter(b: u8) -> Option<&'static Letter> {
    match b {
        b'#' => Some(&LETTERS.hash),
        b'0'..=b'9' => Some(&LETTERS.digits[(b - b'0') as usize]),
        _ => None,
    }
}

// llvm turns constant / 255 into a multiply shift
#[inline]
const fn div255(value: u32) -> u8 {
    ((value + 127) / 255) as u8
}

#[inline]
fn blend_pixel<const IS_FOREGROUND: bool>(pixel: &mut [u8], glyph: GlyphPixel) {
    if glyph.fg_a == 0 {
        return;
    }

    if IS_FOREGROUND && glyph.fg_a == 255 {
        pixel.copy_from_slice(&[255, 255, 255, 255]);
        return;
    }

    let fg_a = u32::from(glyph.fg_a);
    let inv_a = u32::from(glyph.inv_a);

    let [r, g, b, a] = pixel else {
        return;
    };

    if IS_FOREGROUND {
        // result = background * (1 - alpha) + foreground * alpha (white = 255)
        let blend = |bg: u8| -> u8 { (fg_a + u32::from(div255(u32::from(bg) * inv_a))) as u8 };
        *r = blend(*r);
        *g = blend(*g);
        *b = blend(*b);
        *a = blend(*a);
    } else {
        // darken the background behind the shadow glyph.
        let darken = |bg: u8| -> u8 { div255(u32::from(bg) * inv_a) };
        *r = darken(*r);
        *g = darken(*g);
        *b = darken(*b);
        *a = (fg_a + u32::from(div255(u32::from(*a) * inv_a))) as u8;
    }
}

// clip_glyph guarantees y_start/x_start >= 0 and draw_y + y_start, draw_x + x_start >= 0
#[allow(clippy::cast_sign_loss)]
#[inline]
fn draw_glyph_rows<const IS_FOREGROUND: bool>(
    canvas_buf: &mut [u8],
    canvas_row_bytes: usize,
    glyph_pass: &[GlyphPixel],
    letter_w: usize,
    clip: &ClippedGlyph,
) {
    let row_count = (clip.y_end - clip.y_start) as usize;
    let canvas_start_row = (clip.draw_y + clip.y_start) as usize;
    let canvas_start_col = (clip.draw_x + clip.x_start) as usize;
    let span_bytes = clip.width * 4;

    let mut canvas_pixel_start = canvas_start_row * canvas_row_bytes + canvas_start_col * 4;
    let mut letter_pixel_start = (clip.y_start as usize) * letter_w + (clip.x_start as usize);

    for _ in 0..row_count {
        let target_pixels = &mut canvas_buf[canvas_pixel_start..canvas_pixel_start + span_bytes];
        let letter_row = &glyph_pass[letter_pixel_start..letter_pixel_start + clip.width];

        for (pixel, glyph) in target_pixels.chunks_exact_mut(4).zip(letter_row.iter()) {
            blend_pixel::<IS_FOREGROUND>(pixel, *glyph);
        }

        canvas_pixel_start += canvas_row_bytes;
        letter_pixel_start += letter_w;
    }
}

/*
=============
draw_pass
=============
*/
fn draw_pass(
    canvas_width: u32,
    canvas_height: u32,
    canvas_buf: &mut [u8],
    print_number: &[u8],
    mut pos: Point,
    pass_kind: PassKind,
) {
    // DropLayout caps canvas dimensions at 4096 so cast_signed cannot wrap
    let canvas_width_i32 = canvas_width.cast_signed();
    let canvas_height_i32 = canvas_height.cast_signed();
    let canvas_row_bytes = (canvas_width as usize) * 4;

    for &byte in print_number {
        let Some(letter) = lookup_letter(byte) else {
            continue;
        };

        let Some(clip) = clip_glyph(letter, pos, canvas_width_i32, canvas_height_i32) else {
            pos.x += i32::from(letter.advance_width);
            continue;
        };

        let letter_w = usize::from(letter.width);
        match pass_kind {
            PassKind::AmbientShadow => draw_glyph_rows::<false>(
                canvas_buf,
                canvas_row_bytes,
                &letter.ambient_shadow_pass,
                letter_w,
                &clip,
            ),
            PassKind::ContactShadow => draw_glyph_rows::<false>(
                canvas_buf,
                canvas_row_bytes,
                &letter.contact_shadow_pass,
                letter_w,
                &clip,
            ),
            PassKind::Foreground => draw_glyph_rows::<true>(
                canvas_buf,
                canvas_row_bytes,
                &letter.white_pass,
                letter_w,
                &clip,
            ),
        }

        pos.x += i32::from(letter.advance_width);
    }
}

/*
=============
measure_print_number

measures how much padding is needed for the card's print numbers.
=============
*/
#[inline]
pub(super) fn measure_print_number(print_number: &[u8]) -> i32 {
    print_number
        .iter()
        .copied()
        .filter_map(lookup_letter)
        .map(|letter| i32::from(letter.advance_width))
        .sum()
}
