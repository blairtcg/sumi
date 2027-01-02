use std::{collections::HashMap, fs, path::Path, sync::Arc};

use crate::error::{Error, Result};

pub(in crate::renderer) const MAX_CARD_FILE_BYTES: u64 = 16 * 1024 * 1024;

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
