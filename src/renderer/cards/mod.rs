mod assets;

use std::{
    collections::HashMap,
    fmt::{Debug, Formatter, Result as FmtResult},
    path::Path,
    sync::Arc,
};

use assets::{decode_webp_bytes, read_card_webp, scan_cards_dir};
use tokio::sync::Semaphore;

use crate::{
    error::{Error, Result},
    renderer::pixels::RawCardImage,
};

pub(super) struct CardFile {
    pub(super) path: Arc<Path>,
    pub(super) bytes: Vec<u8>,
}

pub struct CardLoader {
    file_index: HashMap<Arc<str>, Arc<Path>>,
    decode_semaphore: Arc<Semaphore>,
    decode_permits: usize,
}

impl Debug for CardLoader {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        f.debug_struct("CardLoader")
            .field("file_index_len", &self.file_index.len())
            .field("decode_permits", &self.decode_permits)
            .finish_non_exhaustive()
    }
}

impl CardLoader {
    pub fn new(cards_directory: impl AsRef<Path>) -> Result<Self> {
        let cards_dir = cards_directory.as_ref();
        let file_index = Self::build_card_index(cards_dir);

        if file_index.is_empty() {
            return Err(Error::Internal(format!(
                "no cards found in '{}'..? pls check or set CARDS_DIR",
                cards_dir.display()
            )));
        }

        let decode_permits = (super::cpu_cores() / 2).max(1);

        Ok(Self {
            file_index,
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

    pub(super) async fn read_file(&self, name: &str) -> Result<CardFile> {
        let path = self
            .file_index
            .get(name)
            .map(Arc::clone)
            .ok_or_else(|| Error::CardNotFound(name.to_string()))?;

        let bytes = read_card_webp(&path).await?;
        Ok(CardFile { path, bytes })
    }

    pub async fn get(&self, name: &str) -> Result<RawCardImage> {
        let file = self.read_file(name).await?;
        self.decode_with_limit(file.path, file.bytes).await
    }

    async fn decode_with_limit(
        &self,
        path: Arc<Path>,
        file_bytes: Vec<u8>,
    ) -> Result<RawCardImage> {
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
    build_card_index

    makes a list of all image files in the folder
    we check this list first so we dont waste time looking for missing files.
    =============
    */
    fn build_card_index(cards_dir: &Path) -> HashMap<Arc<str>, Arc<Path>> {
        let mut index = HashMap::default();
        scan_cards_dir(cards_dir, cards_dir, &mut index);
        index.shrink_to_fit();
        index
    }
}
