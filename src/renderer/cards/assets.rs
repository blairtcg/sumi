use std::{collections::HashMap, fs, path::Path, sync::Arc};

use crate::{
    error::{Error, Result},
    renderer::{
        canvas::{MAX_CARD_HEIGHT, MAX_CARD_WIDTH},
        pixels::{CARD_HEIGHT, CARD_WIDTH, RawCardImage, Size},
    },
};

const MAX_CARD_FILE_BYTES: u64 = 16 * 1024 * 1024;

pub(super) fn scan_cards_dir(
    base_dir: &Path,
    dir: &Path,
    index: &mut HashMap<Arc<str>, Arc<Path>>,
) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            tracing::warn!("failed to read cards dir '{}': {e}", dir.display());
            return;
        }
    };

    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        // skip symlinks so a bad link cant loop forever or leave CARDS_DIR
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

pub(super) async fn read_card_webp(path: &Path) -> Result<Vec<u8>> {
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

    tokio::fs::read(path)
        .await
        .map_err(|e| Error::Internal(format!("failed to open file '{}': {e}", path.display())))
}

pub(super) fn decode_webp_bytes(path: &Path, file_bytes: &[u8]) -> Result<RawCardImage> {
    let limits = webpx::Limits::default()
        .with_max_input_bytes(MAX_CARD_FILE_BYTES)
        .with_max_width(MAX_CARD_WIDTH)
        .with_max_height(MAX_CARD_HEIGHT);
    let (mut pixels, width, height) = webpx::Decoder::new(file_bytes)
        .and_then(|dec| {
            dec.config(webpx::DecoderConfig::default().limits(limits)).decode_rgba_raw()
        })
        .map_err(|e| {
            Error::Internal(format!("failed to decode webp for '{}': {e:?}", path.display()))
        })?;

    // webpx::Limits apply max width/height, only guard against zero
    if width == 0 || height == 0 {
        return Err(Error::Internal(format!(
            "card '{}' decoded empty dimensions {width}x{height}",
            path.display()
        )));
    }

    // if the pixel is fully transparent, zero out the rgb
    // webpx compresses transparent borders into runs of zeroes for free
    for px in pixels.chunks_exact_mut(4) {
        if px[3] == 0 {
            px.fill(0);
        }
    }

    // still render cards with the wrong size, for now warn it so we catch any wrong cards being used
    if width != CARD_WIDTH || height != CARD_HEIGHT {
        tracing::warn!(
            "card '{}' dimension is {}x{} (expected {CARD_WIDTH}x{CARD_HEIGHT})",
            path.display(),
            width,
            height
        );
    }

    RawCardImage::try_new(Size::new(width, height), pixels)
}
