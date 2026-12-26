use std::{collections::HashMap, fs, path::Path, sync::Arc};

use crate::{
    error::{Error, Result},
    renderer::pixels::{CARD_HEIGHT, CARD_WIDTH, RawCardImage, Size},
};

const MAX_CARD_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_CARD_DIMENSION: u32 = 4096;

pub(super) fn scan_cards_dir(
    base_dir: &Path,
    dir: &Path,
    index: &mut HashMap<Arc<str>, Arc<Path>>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }

        let path = entry.path();

        if file_type.is_dir() {
            scan_cards_dir(base_dir, &path, index);
            continue;
        }

        let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
            continue;
        };

        if ext.eq_ignore_ascii_case("webp") {
            let Ok(rel_path) = path.strip_prefix(base_dir) else {
                continue;
            };
            let name: Arc<str> =
                rel_path.with_extension("").to_string_lossy().replace('\\', "/").into();
            let path_arc: Arc<Path> = path.into();
            if let Some(prev) = index.insert(Arc::clone(&name), Arc::clone(&path_arc)) {
                tracing::warn!(
                    "duplicate card stem '{}' ('{}' overrides '{}')",
                    name,
                    path_arc.display(),
                    prev.display()
                );
            }
            continue;
        }

        if ext.eq_ignore_ascii_case("png")
            || ext.eq_ignore_ascii_case("jpg")
            || ext.eq_ignore_ascii_case("jpeg")
        {
            tracing::warn!("ignored '{}' (only webp supported)", path.display());
        }
    }
}

pub(super) async fn read_validated_webp(path: &Path) -> Result<Vec<u8>> {
    let file_len = tokio::fs::metadata(path)
        .await
        .map_err(|e| Error::Internal(format!("failed to stat file '{}': {e}", path.display())))?
        .len();
    if file_len > MAX_CARD_FILE_BYTES {
        return Err(Error::Internal(format!(
            "card '{}' exceeds max file size ({file_len} > {MAX_CARD_FILE_BYTES} bytes)",
            path.display()
        )));
    }

    let file_bytes = tokio::fs::read(path)
        .await
        .map_err(|e| Error::Internal(format!("failed to open file '{}': {e}", path.display())))?;

    let Some((width, height)) = parse_webp_dimensions(&file_bytes) else {
        tracing::warn!("rejected '{}' (invalid or unsupported webp)", path.display());
        return Err(Error::Internal(format!("'{}' is not a valid webp", path.display())));
    };
    if width == 0 || height == 0 || width > MAX_CARD_DIMENSION || height > MAX_CARD_DIMENSION {
        return Err(Error::Internal(format!(
            "card '{}' header dimensions {width}x{height} exceed limit ({MAX_CARD_DIMENSION})",
            path.display()
        )));
    }

    Ok(file_bytes)
}

fn parse_webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 16 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }

    match &bytes[12..16] {
        // extended webp
        b"VP8X" if bytes.len() >= 30 => {
            let w = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]) + 1;
            let h = u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]) + 1;
            Some((w, h))
        }
        // lossless webp
        b"VP8L" if bytes.len() >= 25 && bytes[20] == 0x2f => {
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            Some((w, h))
        }
        // lossy webp
        b"VP8 " if bytes.len() >= 30 && bytes[23..26] == [0x9d, 0x01, 0x2a] => {
            let w = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF);
            let h = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF);
            Some((w, h))
        }
        _ => None,
    }
}

/*
=============
decode_webp_bytes
=============
*/
pub(super) fn decode_webp_bytes(path: &Path, file_bytes: &[u8]) -> Result<Arc<RawCardImage>> {
    let (mut pixels, width, height) = webpx::decode_rgba(file_bytes).map_err(|e| {
        Error::Internal(format!("failed to decode webp for '{}': {e:?}", path.display()))
    })?;

    // recheck actual size in case the header lied
    if width == 0 || height == 0 || width > MAX_CARD_DIMENSION || height > MAX_CARD_DIMENSION {
        return Err(Error::Internal(format!(
            "card '{}' decoded dimensions {width}x{height} exceed limit ({MAX_CARD_DIMENSION})",
            path.display()
        )));
    }

    // if the pixel is fully transparent, zero out the rgb
    // webpx compresses transparent borders into runs of zeroes for free
    for px in pixels.chunks_exact_mut(4) {
        if px[3] == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        }
    }

    if width != CARD_WIDTH || height != CARD_HEIGHT {
        tracing::warn!(
            "card '{}' dimension is {}x{} (expected {CARD_WIDTH}x{CARD_HEIGHT})",
            path.display(),
            width,
            height
        );
    }

    let image = RawCardImage::try_new(Size::new(width, height), pixels.into_boxed_slice())?;

    Ok(Arc::new(image))
}
