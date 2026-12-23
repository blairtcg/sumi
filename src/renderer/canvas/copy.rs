use super::{DropLayout, pool::BufferGuard};
use crate::renderer::pixels::RawCardImage;

/*
=============
copy_the_cards

copies both cards into the canvas in a single go.
since we write both cards to the destination row while it is cached in the CPU -
it'll avoid sweeping through the big boy buffer twice and will mitigate cache misses.
=============
*/
#[inline]
pub(super) fn copy_the_cards(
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
