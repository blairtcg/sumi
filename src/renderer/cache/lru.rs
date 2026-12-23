use std::{collections::HashMap, sync::Arc};

use crate::renderer::pixels::RawCardImage;

// ~85 decoded 725x1040 rgba cards (~3 MiB each)
const MAX_CARD_CACHE_BYTES: usize = 256 * 1024 * 1024;

struct CacheEntry {
    image: Arc<RawCardImage>,
    bytes: usize,
    last_used_tick: u64,
}

pub(super) struct DecodedCache {
    entries: HashMap<Arc<str>, CacheEntry>,
    used_bytes: usize,
    tick: u64,
}

impl DecodedCache {
    pub(super) fn new() -> Self {
        Self { entries: HashMap::default(), used_bytes: 0, tick: 0 }
    }

    pub(super) fn get(&mut self, name: &str) -> Option<Arc<RawCardImage>> {
        let entry = self.entries.get_mut(name)?;
        self.tick = self.tick.wrapping_add(1);
        entry.last_used_tick = self.tick;
        Some(Arc::clone(&entry.image))
    }

    pub(super) fn insert(&mut self, key: Arc<str>, image: &Arc<RawCardImage>) {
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
