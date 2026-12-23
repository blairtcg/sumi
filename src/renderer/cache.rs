use std::{
    collections::HashMap,
    fmt::{Debug, Formatter, Result as FmtResult},
    fs,
    num::NonZero,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    thread,
};

use tokio::sync::{Notify, Semaphore};

use crate::{
    error::{Error, Result},
    renderer::pixels::{CARD_HEIGHT, CARD_WIDTH, RawCardImage, Size},
};

// ~85 decoded 725x1040 rgba cards (~3 MiB each)
const MAX_CARD_CACHE_BYTES: usize = 256 * 1024 * 1024;
const MAX_CARD_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_CARD_DIMENSION: u32 = 4096;

struct CacheEntry {
    image: Arc<RawCardImage>,
    bytes: usize,
    last_used_tick: u64,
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
        entry.last_used_tick = self.tick;
        Some(Arc::clone(&entry.image))
    }

    fn insert(&mut self, key: Arc<str>, image: &Arc<RawCardImage>) {
        let bytes = image.pixels().len();
        if bytes > MAX_CARD_CACHE_BYTES {
            tracing::warn!(
                "skipping cache insert for '{key}' ({bytes} > {MAX_CARD_CACHE_BYTES} bytes)"
            );
            return;
        }
        if self.entries.contains_key(key.as_ref()) {
            return;
        }

        while self.used_bytes.saturating_add(bytes) > MAX_CARD_CACHE_BYTES {
            let Some(evict_key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used_tick)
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
            .insert(key, CacheEntry { image: Arc::clone(image), bytes, last_used_tick: self.tick });
    }
}

enum Flight {
    Leader(Arc<Notify>),
    Follower(Arc<Notify>),
}

struct InFlightGuard<'a> {
    in_flight: &'a Mutex<HashMap<Arc<str>, Arc<Notify>>>,
    key: Arc<str>,
    notify: Arc<Notify>,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.in_flight.lock().unwrap_or_else(PoisonError::into_inner).remove(self.key.as_ref());
        self.notify.notify_waiters();
    }
}

// lazy file index + bounded 256 MiB LRU cache for decoded cards
// cold cards decode from disk on first hit, hot cards stay in memory
pub struct CardCache {
    file_index: Arc<HashMap<Arc<str>, Arc<Path>>>,
    decoded: Mutex<DecodedCache>,
    in_flight: Mutex<HashMap<Arc<str>, Arc<Notify>>>,
    decode_semaphore: Arc<Semaphore>,
    decode_permits: usize,
}

impl Debug for CardCache {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        f.debug_struct("CardCache")
            .field("file_index_len", &self.file_index.len())
            .field("decode_permits", &self.decode_permits)
            .finish_non_exhaustive()
    }
}

impl CardCache {
    // sets up the cache and finds all webp card images
    pub fn new(cards_directory: impl AsRef<Path>) -> Result<Self> {
        let cores = thread::available_parallelism().map_or(4, NonZero::get);
        Self::with_decode_permits(cards_directory, (cores / 2).max(1))
    }

    pub(super) fn with_decode_permits(
        cards_directory: impl AsRef<Path>,
        decode_permits: usize,
    ) -> Result<Self> {
        let file_index = Self::build_card_list(cards_directory.as_ref());

        if file_index.is_empty() {
            return Err(Error::Internal("no cards found..? pls check or set path".to_string()));
        }

        let decode_permits = decode_permits.max(1);

        Ok(Self {
            file_index: Arc::new(file_index),
            decoded: Mutex::new(DecodedCache {
                entries: HashMap::default(),
                used_bytes: 0,
                tick: 0,
            }),
            in_flight: Mutex::new(HashMap::default()),
            decode_semaphore: Arc::new(Semaphore::new(decode_permits)),
            decode_permits,
        })
    }

    pub(super) async fn wait_for_decodes(&self) {
        let active_decodes =
            self.decode_permits.saturating_sub(self.decode_semaphore.available_permits());
        if active_decodes > 0 {
            tracing::info!("finishing {} active card decodes..", active_decodes);
        }
        let _permits = self.decode_semaphore.acquire_many(self.decode_permits as u32).await;
    }

    // hot cards come straight from memory; cold misses coalesce per key
    // so concurrent requests share one disk read and WebP decode.
    pub async fn get(&self, name: &str) -> Result<Arc<RawCardImage>> {
        let (key, path) = self
            .file_index
            .get_key_value(name)
            .map(|(k, p)| (Arc::clone(k), Arc::clone(p)))
            .ok_or_else(|| Error::CardNotFound(name.to_string()))?;

        loop {
            if let Some(image) = self.get_cached(name) {
                return Ok(image);
            }

            let notify = match self.begin_or_join_flight(name, &key) {
                Flight::Follower(notify) => {
                    self.wait_for_flight(name, notify).await;
                    continue;
                }
                Flight::Leader(notify) => notify,
            };
            let _guard =
                InFlightGuard { in_flight: &self.in_flight, key: Arc::clone(&key), notify };

            // previous leader may have inserted between our first check and claiming flight
            if let Some(image) = self.get_cached(name) {
                return Ok(image);
            }

            // read from disk before taking a decode slot so I/O never blocks WebP decoding
            let file_bytes = read_validated_webp(&path).await?;
            let image = self.decode_with_limit(Arc::clone(&path), file_bytes).await?;

            // insert before _guard drops so woken followers hit the hot cache
            self.insert_cached(key, &image);
            return Ok(image);
        }
    }

    fn get_cached(&self, name: &str) -> Option<Arc<RawCardImage>> {
        self.decoded.lock().unwrap_or_else(PoisonError::into_inner).get(name)
    }

    fn insert_cached(&self, key: Arc<str>, image: &Arc<RawCardImage>) {
        self.decoded.lock().unwrap_or_else(PoisonError::into_inner).insert(key, image);
    }

    fn begin_or_join_flight(&self, name: &str, key: &Arc<str>) -> Flight {
        let mut in_flight = self.in_flight.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(notify) = in_flight.get(name) {
            return Flight::Follower(Arc::clone(notify));
        }

        let notify = Arc::new(Notify::new());
        in_flight.insert(Arc::clone(key), Arc::clone(&notify));
        Flight::Leader(notify)
    }

    async fn wait_for_flight(&self, name: &str, notify: Arc<Notify>) {
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        // re-check after enabling so we never miss a wakeup if the leader just finished
        let still_running = self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)
            .is_some_and(|n| Arc::ptr_eq(n, &notify));

        if still_running {
            notified.await;
        }
    }

    async fn decode_with_limit(
        &self,
        path: Arc<Path>,
        file_bytes: Vec<u8>,
    ) -> Result<Arc<RawCardImage>> {
        let permit = self
            .decode_semaphore
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::Internal("decode semaphore died".to_string()))?;

        tokio::task::spawn_blocking(move || {
            // keep permit inside spawn_blocking so shutdown waits for the running decode
            let _permit = permit;
            decode_webp_bytes(&path, &file_bytes)
        })
        .await
        .map_err(|e| Error::Internal(format!("task panicked: {e}")))?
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

async fn read_validated_webp(path: &Path) -> Result<Vec<u8>> {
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
        // Extended WebP: 24-bit LE width-1 at 24..27, height-1 at 27..30
        b"VP8X" if bytes.len() >= 30 => {
            let w = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]) + 1;
            let h = u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]) + 1;
            Some((w, h))
        }
        // Lossless WebP: 0x2f signature at 20, 14-bit width-1 and height-1 packed at 21..25
        b"VP8L" if bytes.len() >= 25 && bytes[20] == 0x2f => {
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            Some((w, h))
        }
        // Lossy WebP: frame start code at 23..26, 14-bit width at 26..28, height at 28..30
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
fn decode_webp_bytes(path: &Path, file_bytes: &[u8]) -> Result<Arc<RawCardImage>> {
    let (mut pixels, width, height) = webpx::decode_rgba(file_bytes).map_err(|e| {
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

    let image = RawCardImage::try_new(Size::new(width, height), pixels.into_boxed_slice())?;

    Ok(Arc::new(image))
}
