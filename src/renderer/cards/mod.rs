mod assets;

use std::{
    collections::HashMap,
    fmt::{Debug, Formatter, Result as FmtResult},
    path::Path,
    sync::Arc,
};

pub(super) use assets::MAX_CARD_FILE_BYTES;
use assets::{read_card_webp, scan_cards_dir};

use crate::error::{Error, Result};

pub(super) struct CardFile {
    pub(super) path: Arc<Path>,
    pub(super) bytes: Vec<u8>,
}

pub struct CardLoader {
    file_index: HashMap<Arc<str>, Arc<Path>>,
}

impl Debug for CardLoader {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        f.debug_struct("CardLoader")
            .field("file_index_len", &self.file_index.len())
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

        Ok(Self { file_index })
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
