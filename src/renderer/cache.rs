use std::{
    collections::HashMap,
    fmt::{Debug, Formatter, Result as FmtResult},
    fs,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
};

use crate::{
    error::{Error, Result},
    renderer::pixels::{CARD_HEIGHT, CARD_WIDTH, RawCardImage, Size},
};

const MAX_CARD_CACHE_BYTES: usize = 256 * 1024 * 1024;

struct CacheEntry {
    image: Arc<RawCardImage>,
    bytes: usize,
    last_used: u64,
}

struct DecodedCache {
    entries: HashMap<Arc<str>, CacheEntry>,
    used_bytes: usize,
    tick: u64,
}

impl DecodedCache {
    fn get(&mut self, name: &str) -> Option<Arc<RawCardImage>> {
        let entry = self.entries.get_mut(name)?;
        self.tick = self.tick.wrapping_add(1);
        entry.last_used = self.tick;
        Some(Arc::clone(&entry.image))
    }

    fn insert(&mut self, key: Arc<str>, image: &Arc<RawCardImage>) {
        let bytes = image.pixels.len();
        if bytes > MAX_CARD_CACHE_BYTES || self.entries.contains_key(key.as_ref()) {
            return;
        }

        while self.used_bytes.saturating_add(bytes) > MAX_CARD_CACHE_BYTES {
            let Some(evict_key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| Arc::clone(k))
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&evict_key) {
                self.used_bytes = self.used_bytes.saturating_sub(removed.bytes);
            }
        }

        self.tick = self.tick.wrapping_add(1);
        self.used_bytes = self.used_bytes.saturating_add(bytes);
        self.entries
            .insert(key, CacheEntry { image: Arc::clone(image), bytes, last_used: self.tick });
    }
}

// lazy file index + bounded 256 MiB LRU cache for decoded cards
// cold cards decode from disk on first hit, hot cards stay in memory
pub struct CardCache {
    file_index: Arc<HashMap<Arc<str>, Arc<Path>>>,
    decoded: Mutex<DecodedCache>,
}

impl Debug for CardCache {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        f.debug_struct("CardCache")
            .field("file_index_len", &self.file_index.len())
            .finish_non_exhaustive()
    }
}

impl CardCache {
    // sets up the cache and finds all webp card images
    pub fn new(cards_directory: impl AsRef<Path>) -> Result<Self> {
        let file_index = Self::build_card_list(cards_directory.as_ref());

        if file_index.is_empty() {
            return Err(Error::Internal(
                "no cards found..? pls check or set path".to_string(),
            ));
        }

        Ok(Self {
            file_index: Arc::new(file_index),
            decoded: Mutex::new(DecodedCache {
                entries: HashMap::default(),
                used_bytes: 0,
                tick: 0,
            }),
        })
    }

    // gets decoded card image from cache index.
    // serves hot cards from bounded memory cache and decodes misses from disk.
    pub async fn get(&self, name: &str) -> Result<Arc<RawCardImage>> {
        let (key, path) = self
            .file_index
            .get_key_value(name)
            .map(|(k, p)| (Arc::clone(k), Arc::clone(p)))
            .ok_or_else(|| Error::CardNotFound(name.to_string()))?;

        if let Some(image) = self.decoded.lock().unwrap_or_else(PoisonError::into_inner).get(name) {
            return Ok(image);
        }

        // if two requests miss the same cold card at once, both decode and the second skips insert
        let image = tokio::task::spawn_blocking(move || decode_card_from_disk(&path))
            .await
            .map_err(|e| Error::Internal(format!("task panicked: {e}")))??;

        if image.pixels.len() <= MAX_CARD_CACHE_BYTES {
            self.decoded.lock().unwrap_or_else(PoisonError::into_inner).insert(key, &image);
        }

        Ok(image)
    }

    /*
    =============
    build_card_list

    makes a list of all image files in the folder
    we check this list first so we dont waste time looking for missing files.
    =============
    */
    fn build_card_list(cards_dir: &Path) -> HashMap<Arc<str>, Arc<Path>> {
        let mut index = HashMap::default();
        scan_cards_dir(cards_dir, cards_dir, &mut index);
        index.shrink_to_fit();
        index
    }
}

fn scan_cards_dir(base_dir: &Path, dir: &Path, index: &mut HashMap<Arc<str>, Arc<Path>>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();

        if path.is_dir() {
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
            let name = rel_path.with_extension("").to_string_lossy().replace('\\', "/");
            index.insert(name.into(), path.into());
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

/*
=============
decode_card_from_disk

helper to read and decode a webp card from disk.
=============
*/
fn decode_card_from_disk(path: &Path) -> Result<Arc<RawCardImage>> {
    let file_bytes = fs::read(path).map_err(|e| {
        Error::Internal(format!("failed to open file '{}': {e}", path.display()))
    })?;

    if !file_bytes.starts_with(b"RIFF") || file_bytes.get(8..12) != Some(b"WEBP") {
        tracing::warn!("rejected '{}' (only webp supported)", path.display());
        return Err(Error::Internal(format!("'{}' is not a webp", path.display())));
    }

    let (mut pixels, width, height) = webpx::decode_rgba(&file_bytes).map_err(|e| {
        Error::Internal(format!("failed to decode webp for '{}': {e:?}", path.display()))
    })?;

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

    let image = RawCardImage { size: Size::new(width, height), pixels: pixels.into_boxed_slice() };

    Ok(Arc::new(image))
}
