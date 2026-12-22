//! Local packed content blob store.
//!
//! Logical chunks are addressed by BLAKE3 content hash, but physical storage is
//! grouped into immutable blob files so many small artifacts do not become many
//! tiny files / open calls. A content root has no implicit catalog filename;
//! callers choose catalog paths explicitly, allowing multiple catalogs to share
//! a content root or to live in separate content roots (for example DLC).
//!
//! ```text
//! <content-root>/
//!   blobs/<blob-blake3-hex>.rblob
//!   <catalog-name>.rscat        # explicit, chosen by the caller
//! ```
//!
//! Each blob carries a sorted chunk index with `(offset, length)` ranges.
//! [`BlobStore::volume`] mounts the blobs as a read-only [`ContentVolume`]
//! using the canonical chunk locators (`chunks/<xx>/<hash>`) expected by
//! [`ChunkStore`](crate::ChunkStore), so runtime loading reads a byte range from
//! the open blob instead of opening one file per chunk.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::hash::BuildHasherDefault;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use hashbrown::HashMap as HashBrownMap;

use crate::blob_container::{BlobBuilder, ChunkLocation, read_blob_entries, read_file_range};
use crate::{
    AssetError, ChunkStore, ContentHash, ContentVolume, VolumeCapabilities, validate_locator,
};

type ChunkIndex = HashBrownMap<ContentHash, ChunkLocation, BuildHasherDefault<DefaultHasher>>;

/// Result of publishing one packed content blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobWrite {
    pub blob: ContentHash,
    pub chunk_count: usize,
}

/// Local packed content root containing `blobs/*.rblob`.
#[derive(Debug, Clone)]
pub struct BlobStore {
    root: PathBuf,
    chunks: Arc<RwLock<ChunkIndex>>,
}

impl BlobStore {
    /// Open (and create if needed) a content root and scan its existing blobs.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, AssetError> {
        let root = root.into();
        fs::create_dir_all(&root).map_err(|error| AssetError::Io {
            path: root.display().to_string(),
            message: error.to_string(),
        })?;
        let root = fs::canonicalize(&root).unwrap_or(root);
        let chunks = scan_blobs(&root.join("blobs"))?;
        Ok(Self {
            root,
            chunks: Arc::new(RwLock::new(chunks)),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn blobs_dir(&self) -> PathBuf {
        self.root.join("blobs")
    }

    pub fn blob_path(&self, blob: &ContentHash) -> PathBuf {
        self.blobs_dir().join(format!("{}.rblob", blob.to_hex()))
    }

    /// Physical blob, offset, and length currently holding `hash`.
    pub fn chunk_location(&self, hash: &ContentHash) -> Option<ChunkLocation> {
        self.chunks
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(hash)
            .copied()
    }

    /// Store one chunk in a packed blob; existing chunks are reused.
    pub fn write_chunk(&self, bytes: &[u8]) -> Result<ContentHash, AssetError> {
        let hash = ContentHash::hash(bytes);
        if self.contains_chunk(&hash)? {
            return Ok(hash);
        }
        let mut builder = BlobBuilder::new();
        builder.add_chunk(bytes);
        self.publish_blob(&builder)?;
        Ok(hash)
    }

    /// Package a batch of logical chunks into one blob.
    ///
    /// The caller is expected to pass chunks that are not already present so
    /// repeated cooks do not create redundant blobs.
    pub fn write_blob_chunks(&self, chunks: &[Vec<u8>]) -> Result<BlobWrite, AssetError> {
        if chunks.is_empty() {
            return Err(AssetError::InvalidBlobContainer(
                "cannot publish an empty blob".to_string(),
            ));
        }
        let mut builder = BlobBuilder::new();
        for chunk in chunks {
            builder.add_chunk(chunk);
        }
        self.publish_blob(&builder)
    }

    fn publish_blob(&self, builder: &BlobBuilder) -> Result<BlobWrite, AssetError> {
        let encoded = builder.encode()?;
        let path = self.blob_path(&encoded.id);
        let needs_write = match fs::read(&path) {
            Ok(existing) => ContentHash::hash(&existing) != encoded.id,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(error) => {
                return Err(AssetError::Io {
                    path: path.display().to_string(),
                    message: error.to_string(),
                });
            }
        };
        if needs_write {
            crate::atomic::write_atomic(&path, &encoded.bytes)?;
        }
        let mut index = self
            .chunks
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for entry in &encoded.entries {
            index.entry(entry.hash).or_insert(ChunkLocation {
                blob: encoded.id,
                offset: entry.offset,
                length: entry.length,
            });
        }
        Ok(BlobWrite {
            blob: encoded.id,
            chunk_count: encoded.entries.len(),
        })
    }

    pub fn contains_chunk(&self, hash: &ContentHash) -> Result<bool, AssetError> {
        Ok(self.chunk_location(hash).is_some())
    }

    pub fn read_chunk(&self, hash: &ContentHash) -> Result<Vec<u8>, AssetError> {
        let location = self
            .chunk_location(hash)
            .ok_or_else(|| AssetError::NotFound(ChunkStore::locator_for(hash)))?;
        let path = self.blob_path(&location.blob);
        let file = File::open(&path).map_err(|error| AssetError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })?;
        let length = usize::try_from(location.length).map_err(|_| AssetError::OutOfBounds {
            offset: location.offset,
            length: location.length,
            size: location.length,
        })?;
        let bytes = read_file_range(&file, &path, location.offset, length)?;
        let actual = ContentHash::hash(&bytes);
        if actual != *hash {
            return Err(AssetError::HashMismatch {
                expected: *hash,
                actual,
            });
        }
        Ok(bytes)
    }

    /// Read-only volume over the packed content blobs for mounting into
    /// [`ContentStore`](crate::ContentStore).
    pub fn volume(&self) -> Arc<dyn ContentVolume> {
        Arc::new(BlobVolume {
            root: self.root.clone(),
            chunks: Arc::clone(&self.chunks),
            files: Mutex::new(HashMap::new()),
        })
    }
}

fn scan_blobs(blobs: &Path) -> Result<ChunkIndex, AssetError> {
    let mut paths = Vec::new();
    let directory = match fs::read_dir(blobs) {
        Ok(directory) => directory,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ChunkIndex::default());
        }
        Err(error) => {
            return Err(AssetError::Io {
                path: blobs.display().to_string(),
                message: error.to_string(),
            });
        }
    };
    for entry in directory {
        let entry = entry.map_err(|error| AssetError::Io {
            path: blobs.display().to_string(),
            message: error.to_string(),
        })?;
        let path = entry.path();
        if path.is_file() && path.extension().and_then(OsStr::to_str) == Some("rblob") {
            paths.push(path);
        }
    }
    paths.sort();
    let mut chunks = ChunkIndex::default();
    for path in paths {
        let stem = path.file_stem().and_then(OsStr::to_str).ok_or_else(|| {
            AssetError::InvalidBlobContainer(format!("invalid blob filename '{}'", path.display()))
        })?;
        let blob = ContentHash::from_hex(stem).map_err(|_| {
            AssetError::InvalidBlobContainer(format!(
                "invalid blob id in filename '{}'",
                path.display()
            ))
        })?;
        for entry in read_blob_entries(&path)? {
            chunks.entry(entry.hash).or_insert(ChunkLocation {
                blob,
                offset: entry.offset,
                length: entry.length,
            });
        }
    }
    Ok(chunks)
}

#[derive(Debug)]
struct BlobVolume {
    root: PathBuf,
    chunks: Arc<RwLock<ChunkIndex>>,
    files: Mutex<HashMap<ContentHash, Arc<File>>>,
}

impl BlobVolume {
    fn blob_path(&self, blob: &ContentHash) -> PathBuf {
        self.root
            .join("blobs")
            .join(format!("{}.rblob", blob.to_hex()))
    }

    fn chunk_location(&self, locator: &str) -> Result<Option<ChunkLocation>, AssetError> {
        validate_locator(locator)?;
        let Some(hash) = chunk_hash_from_locator(locator) else {
            return Ok(None);
        };
        let index = self
            .chunks
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(index.get(&hash).copied())
    }

    fn require_location(&self, locator: &str) -> Result<ChunkLocation, AssetError> {
        self.chunk_location(locator)?
            .ok_or_else(|| AssetError::NotFound(locator.to_string()))
    }

    fn blob_file(&self, blob: &ContentHash) -> Result<(Arc<File>, PathBuf), AssetError> {
        let mut files = self
            .files
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(file) = files.get(blob) {
            let path = self.blob_path(blob);
            return Ok((Arc::clone(file), path));
        }
        let path = self.blob_path(blob);
        let file = File::open(&path).map_err(|error| AssetError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })?;
        let file = Arc::new(file);
        files.insert(*blob, Arc::clone(&file));
        Ok((file, path))
    }
}

impl ContentVolume for BlobVolume {
    fn capabilities(&self) -> VolumeCapabilities {
        VolumeCapabilities {
            random_access: true,
            streaming: true,
            writable: false,
        }
    }

    fn contains(&self, locator: &str) -> Result<bool, AssetError> {
        Ok(self.chunk_location(locator)?.is_some())
    }

    fn size(&self, locator: &str) -> Result<u64, AssetError> {
        Ok(self.require_location(locator)?.length)
    }

    fn read_range(&self, locator: &str, offset: u64, len: usize) -> Result<Vec<u8>, AssetError> {
        let location = self.require_location(locator)?;
        let end = offset
            .checked_add(len as u64)
            .ok_or(AssetError::OutOfBounds {
                offset,
                length: len as u64,
                size: location.length,
            })?;
        if end > location.length {
            return Err(AssetError::OutOfBounds {
                offset,
                length: len as u64,
                size: location.length,
            });
        }
        if len == 0 {
            return Ok(Vec::new());
        }
        let (file, path) = self.blob_file(&location.blob)?;
        let file_offset = location
            .offset
            .checked_add(offset)
            .ok_or_else(|| AssetError::InvalidBlobContainer("chunk offset overflow".into()))?;
        read_file_range(&file, &path, file_offset, len)
    }
}

fn chunk_hash_from_locator(locator: &str) -> Option<ContentHash> {
    let mut parts = locator.split('/');
    if parts.next()? != "chunks" {
        return None;
    }
    let shard = parts.next()?;
    let hex = parts.next()?;
    if parts.next().is_some() || shard.len() != 2 || hex.len() != 64 || !hex.starts_with(shard) {
        return None;
    }
    ContentHash::from_hex(hex).ok()
}
