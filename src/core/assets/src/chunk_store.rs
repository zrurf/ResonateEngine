use std::sync::Arc;

use crate::{AssetError, ContentHash, ContentVolume};

/// Read-only content-addressed chunk store over a content volume.
#[derive(Clone)]
pub struct ChunkStore {
    volume: Arc<dyn ContentVolume>,
}

impl std::fmt::Debug for ChunkStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChunkStore").finish_non_exhaustive()
    }
}

impl ChunkStore {
    pub fn new(volume: Arc<dyn ContentVolume>) -> Self {
        Self { volume }
    }

    pub fn volume(&self) -> &Arc<dyn ContentVolume> {
        &self.volume
    }

    /// Canonical chunk locator derived from a content hash.
    pub fn locator_for(hash: &ContentHash) -> String {
        let hex = hash.to_hex();
        format!("chunks/{}/{}", &hex[..2], hex)
    }

    pub fn contains(&self, hash: &ContentHash) -> Result<bool, AssetError> {
        self.volume.contains(&Self::locator_for(hash))
    }

    /// Read a full chunk and verify its BLAKE3 content hash.
    pub fn read_chunk(&self, hash: &ContentHash) -> Result<Vec<u8>, AssetError> {
        let locator = Self::locator_for(hash);
        let bytes = self.volume.read_all(&locator)?;
        let actual = ContentHash::hash(&bytes);
        if actual != *hash {
            return Err(AssetError::HashMismatch {
                expected: *hash,
                actual,
            });
        }
        Ok(bytes)
    }

    /// Read a byte range of a verified chunk.
    pub fn read_chunk_range(
        &self,
        hash: &ContentHash,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>, AssetError> {
        let bytes = self.read_chunk(hash)?;
        let size = bytes.len() as u64;
        let end = offset
            .checked_add(len as u64)
            .ok_or(AssetError::OutOfBounds {
                offset,
                length: len as u64,
                size,
            })?;
        if end > size {
            return Err(AssetError::OutOfBounds {
                offset,
                length: len as u64,
                size,
            });
        }
        Ok(bytes[offset as usize..end as usize].to_vec())
    }
}
