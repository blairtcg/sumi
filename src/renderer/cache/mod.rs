mod assets;
mod lru;

use std::{
    collections::HashMap,
    fmt::{Debug, Formatter, Result as FmtResult},
    num::NonZero,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    thread,
};

use assets::{decode_webp_bytes, read_validated_webp, scan_cards_dir};
use lru::DecodedCache;
use tokio::sync::{Notify, Semaphore};

use crate::{
    error::{Error, Result},
    renderer::pixels::RawCardImage,
};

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
            decoded: Mutex::new(DecodedCache::new()),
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

    // requests share one disk read and webp decode.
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
        drop(in_flight);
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
