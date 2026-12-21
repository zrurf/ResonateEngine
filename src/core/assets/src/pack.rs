//! Single-file read-only content pack container.
//!
//! Layout (all integers little-endian, version 1):
//!
//! ```text
//! [0..96]   header: magic "RSPK", version, flags, reserved,
//!           manifest_offset/len, index_offset/len, payload_offset,
//!           file_length, manifest BLAKE3 hash
//! [manifest] canonical JSON PackManifest
//! [index]    entry_count u32, then sorted entries:
//!            locator_len u16, locator UTF-8, content hash [32],
//!            payload_offset u64, payload_length u64
//! [payload]  16-byte aligned chunk payloads
//! ```
//!
//! The container stores chunks verified by [`ChunkStore`] and can be mounted as
//! a [`ContentVolume`] for random-access reads.

use parking_lot::Mutex;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{AssetError, ContentHash, ContentVolume, VolumeCapabilities, validate_locator};

type FastHashMap<K, V> = hashbrown::HashMap<
    K,
    V,
    std::hash::BuildHasherDefault<std::collections::hash_map::DefaultHasher>,
>;

const MAGIC: &[u8; 4] = b"RSPK";
const FORMAT_VERSION: u32 = 1;
const HEADER_LEN: u64 = 96;
const ALIGNMENT: u64 = 16;

/// Canonical manifest stored in a pack file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackManifest {
    pub format_version: u32,
    pub pack_type: String,
    pub id: String,
    pub version: String,
    #[serde(default)]
    pub tags: BTreeMap<String, String>,
}

impl PackManifest {
    pub fn new(
        pack_type: impl Into<String>,
        id: impl Into<String>,
        version: impl Into<String>,
    ) -> Self {
        Self {
            format_version: FORMAT_VERSION,
            pack_type: pack_type.into(),
            id: id.into(),
            version: version.into(),
            tags: BTreeMap::new(),
        }
    }

    pub fn with_tag(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.tags.insert(key.into(), value.into());
        self
    }
}

/// Builder that writes a deterministic single-file pack.
#[derive(Debug, Clone)]
pub struct PackBuilder {
    manifest: PackManifest,
    chunks: BTreeMap<String, Vec<u8>>,
}

impl PackBuilder {
    pub fn new(manifest: PackManifest) -> Self {
        Self {
            manifest,
            chunks: BTreeMap::new(),
        }
    }

    /// Add a chunk under a canonical locator; duplicate locators are rejected.
    pub fn add_chunk(
        &mut self,
        locator: impl Into<String>,
        bytes: impl Into<Vec<u8>>,
    ) -> Result<(), AssetError> {
        let locator = locator.into();
        validate_locator(&locator)?;
        if self.chunks.contains_key(&locator) {
            return Err(AssetError::InvalidPack(format!(
                "duplicate pack locator '{locator}'"
            )));
        }
        self.chunks.insert(locator, bytes.into());
        Ok(())
    }

    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// Serialize the complete pack to bytes.
    pub fn to_bytes(&self) -> Result<Vec<u8>, AssetError> {
        if self.manifest.format_version != FORMAT_VERSION {
            return Err(AssetError::InvalidPack(format!(
                "unsupported pack manifest version {}",
                self.manifest.format_version
            )));
        }
        let manifest_bytes = serde_json::to_vec(&self.manifest)
            .map_err(|error| AssetError::InvalidPack(format!("manifest encode failed: {error}")))?;
        let manifest_hash = ContentHash::hash(&manifest_bytes);
        let index_len: u64 = 4 + self
            .chunks
            .keys()
            .try_fold(0u64, |total, locator| {
                let len = u16::try_from(locator.len()).ok()?;
                total.checked_add(2 + u64::from(len) + 32 + 8 + 8)
            })
            .ok_or_else(|| AssetError::InvalidPack("pack index too large".to_string()))?;
        let manifest_offset = HEADER_LEN;
        let manifest_length = manifest_bytes.len() as u64;
        let index_offset = manifest_offset
            .checked_add(manifest_length)
            .ok_or_else(|| AssetError::InvalidPack("pack offset overflow".to_string()))?;
        let payload_offset = align_up(
            index_offset
                .checked_add(index_len)
                .ok_or_else(|| AssetError::InvalidPack("pack offset overflow".to_string()))?,
            ALIGNMENT,
        );
        let mut entries = Vec::with_capacity(self.chunks.len());
        let mut payloads: BTreeMap<ContentHash, (u64, u64)> = BTreeMap::new();
        let mut cursor = payload_offset;
        for (locator, bytes) in &self.chunks {
            let hash = ContentHash::hash(bytes);
            let (offset, length) = if let Some(&payload) = payloads.get(&hash) {
                payload
            } else {
                let offset = align_up(cursor, ALIGNMENT);
                let length = bytes.len() as u64;
                let next = offset
                    .checked_add(length)
                    .ok_or_else(|| AssetError::InvalidPack("pack payload overflow".to_string()))?;
                payloads.insert(hash, (offset, length));
                cursor = next;
                (offset, length)
            };
            entries.push(IndexEntry {
                locator: locator.clone(),
                hash,
                offset,
                length,
            });
        }
        let file_length = cursor;
        let mut output = Vec::with_capacity(file_length as usize);
        let mut header = [0u8; HEADER_LEN as usize];
        header[0..4].copy_from_slice(MAGIC);
        header[4..8].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
        header[16..24].copy_from_slice(&manifest_offset.to_le_bytes());
        header[24..32].copy_from_slice(&manifest_length.to_le_bytes());
        header[32..40].copy_from_slice(&index_offset.to_le_bytes());
        header[40..48].copy_from_slice(&index_len.to_le_bytes());
        header[48..56].copy_from_slice(&payload_offset.to_le_bytes());
        header[56..64].copy_from_slice(&file_length.to_le_bytes());
        header[64..96].copy_from_slice(manifest_hash.as_bytes());
        output.extend_from_slice(&header);
        output.extend_from_slice(&manifest_bytes);
        output.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for entry in &entries {
            let locator_bytes = entry.locator.as_bytes();
            output.extend_from_slice(&(locator_bytes.len() as u16).to_le_bytes());
            output.extend_from_slice(locator_bytes);
            output.extend_from_slice(entry.hash.as_bytes());
            output.extend_from_slice(&entry.offset.to_le_bytes());
            output.extend_from_slice(&entry.length.to_le_bytes());
        }
        output.resize(payload_offset as usize, 0);
        let mut written_offsets = BTreeSet::new();
        for entry in &entries {
            if !written_offsets.insert(entry.offset) {
                continue;
            }
            output.resize(entry.offset as usize, 0);
            output.extend_from_slice(&self.chunks[&entry.locator]);
        }
        Ok(output)
    }

    /// Write the pack to `path`, replacing an existing file.
    pub fn write_to_path(&self, path: impl AsRef<Path>) -> Result<(), AssetError> {
        let path = path.as_ref();
        let bytes = self.to_bytes()?;
        std::fs::write(path, bytes).map_err(|error| AssetError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })
    }
}

/// Opened read-only pack file implementing [`ContentVolume`].
#[derive(Debug)]
pub struct Pack {
    path: PathBuf,
    file: Mutex<File>,
    manifest: PackManifest,
    chunks: FastHashMap<String, IndexEntry>,
    locators: Vec<String>,
    file_length: u64,
}

#[derive(Debug, Clone)]
struct IndexEntry {
    locator: String,
    hash: ContentHash,
    offset: u64,
    length: u64,
}

impl Pack {
    /// Open and structurally validate a pack file.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, AssetError> {
        let path = path.as_ref();
        let io_error = |error: std::io::Error| AssetError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        };
        let mut file = File::open(path).map_err(io_error)?;
        let file_length = file.metadata().map_err(io_error)?.len();
        if file_length < HEADER_LEN {
            return Err(AssetError::InvalidPack(
                "pack file is shorter than header".to_string(),
            ));
        }
        let mut header = [0u8; HEADER_LEN as usize];
        file.read_exact(&mut header).map_err(io_error)?;
        if &header[0..4] != MAGIC {
            return Err(AssetError::InvalidPack("bad pack magic".to_string()));
        }
        let version = read_u32(&header, 4);
        if version != FORMAT_VERSION {
            return Err(AssetError::InvalidPack(format!(
                "unsupported pack version {version}"
            )));
        }
        let flags = read_u32(&header, 8);
        let reserved = read_u32(&header, 12);
        if flags != 0 || reserved != 0 {
            return Err(AssetError::InvalidPack(
                "unsupported pack flags".to_string(),
            ));
        }
        let manifest_offset = read_u64(&header, 16);
        let manifest_length = read_u64(&header, 24);
        let index_offset = read_u64(&header, 32);
        let index_length = read_u64(&header, 40);
        let payload_offset = read_u64(&header, 48);
        let declared_length = read_u64(&header, 56);
        if declared_length != file_length {
            return Err(AssetError::InvalidPack(format!(
                "pack file length mismatch: header {declared_length}, actual {file_length}"
            )));
        }
        let manifest_end = range_end(manifest_offset, manifest_length, file_length, "manifest")?;
        let index_end = range_end(index_offset, index_length, file_length, "index")?;
        if manifest_offset < HEADER_LEN || manifest_end > index_offset || index_end > payload_offset
        {
            return Err(AssetError::InvalidPack(
                "pack sections are overlapping or out of order".to_string(),
            ));
        }
        if payload_offset > file_length {
            return Err(AssetError::InvalidPack(
                "pack payload offset is out of bounds".to_string(),
            ));
        }

        let mut manifest_bytes = vec![0u8; manifest_length as usize];
        file.seek(SeekFrom::Start(manifest_offset))
            .map_err(io_error)?;
        file.read_exact(&mut manifest_bytes).map_err(io_error)?;
        let expected_manifest_hash = ContentHash::from_bytes(
            header[64..96]
                .try_into()
                .expect("manifest hash header slice has 32 bytes"),
        );
        let actual_manifest_hash = ContentHash::hash(&manifest_bytes);
        if actual_manifest_hash != expected_manifest_hash {
            return Err(AssetError::InvalidPack(format!(
                "manifest hash mismatch: expected {expected_manifest_hash}, got {actual_manifest_hash}"
            )));
        }
        let manifest: PackManifest = serde_json::from_slice(&manifest_bytes)
            .map_err(|error| AssetError::InvalidPack(format!("invalid manifest: {error}")))?;
        if manifest.format_version != FORMAT_VERSION {
            return Err(AssetError::InvalidPack(format!(
                "unsupported manifest version {}",
                manifest.format_version
            )));
        }

        let mut index_bytes = vec![0u8; index_length as usize];
        file.seek(SeekFrom::Start(index_offset)).map_err(io_error)?;
        file.read_exact(&mut index_bytes).map_err(io_error)?;
        let (chunks, locators) = parse_index(&index_bytes, payload_offset, file_length)?;

        Ok(Self {
            path: path.to_path_buf(),
            file: Mutex::new(file),
            manifest,
            chunks,
            locators,
            file_length,
        })
    }

    pub fn manifest(&self) -> &PackManifest {
        &self.manifest
    }

    pub fn file_length(&self) -> u64 {
        self.file_length
    }

    pub fn locators(&self) -> impl Iterator<Item = &str> {
        self.locators.iter().map(String::as_str)
    }

    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// Number of distinct payload ranges stored in the pack (deduplicated chunks share one).
    pub fn payload_count(&self) -> usize {
        let mut ranges: Vec<(u64, u64)> = self
            .chunks
            .values()
            .map(|entry| (entry.offset, entry.length))
            .collect();
        ranges.sort_unstable();
        ranges.dedup();
        ranges.len()
    }

    /// Verify one chunk's payload hash.
    pub fn verify_chunk(&self, locator: &str) -> Result<ContentHash, AssetError> {
        let entry = self.entry(locator)?;
        let bytes = self.read_entry(entry, 0, entry.length as usize)?;
        let actual = ContentHash::hash(&bytes);
        if actual != entry.hash {
            return Err(AssetError::HashMismatch {
                expected: entry.hash,
                actual,
            });
        }
        Ok(actual)
    }

    /// Verify every indexed chunk payload against its declared BLAKE3 hash.
    pub fn verify_all(&self) -> Result<(), AssetError> {
        for locator in &self.locators {
            self.verify_chunk(locator)?;
        }
        Ok(())
    }

    fn entry(&self, locator: &str) -> Result<&IndexEntry, AssetError> {
        validate_locator(locator)?;
        self.chunks
            .get(locator)
            .ok_or_else(|| AssetError::NotFound(locator.to_string()))
    }

    fn read_entry(
        &self,
        entry: &IndexEntry,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>, AssetError> {
        let end = offset
            .checked_add(len as u64)
            .ok_or(AssetError::OutOfBounds {
                offset,
                length: len as u64,
                size: entry.length,
            })?;
        if end > entry.length {
            return Err(AssetError::OutOfBounds {
                offset,
                length: len as u64,
                size: entry.length,
            });
        }
        let mut bytes = vec![0u8; len];
        if len > 0 {
            let mut file = self.file.lock();
            file.seek(SeekFrom::Start(entry.offset + offset))
                .map_err(|error| self.io_error(error))?;
            file.read_exact(&mut bytes)
                .map_err(|error| self.io_error(error))?;
        }
        Ok(bytes)
    }

    fn io_error(&self, error: std::io::Error) -> AssetError {
        AssetError::Io {
            path: self.path.display().to_string(),
            message: error.to_string(),
        }
    }
}

impl ContentVolume for Pack {
    fn capabilities(&self) -> VolumeCapabilities {
        VolumeCapabilities {
            random_access: true,
            streaming: false,
            writable: false,
        }
    }

    fn contains(&self, locator: &str) -> Result<bool, AssetError> {
        validate_locator(locator)?;
        Ok(self.chunks.contains_key(locator))
    }

    fn size(&self, locator: &str) -> Result<u64, AssetError> {
        Ok(self.entry(locator)?.length)
    }

    fn read_range(&self, locator: &str, offset: u64, len: usize) -> Result<Vec<u8>, AssetError> {
        let entry = self.entry(locator)?;
        self.read_entry(entry, offset, len)
    }
}

fn parse_index(
    bytes: &[u8],
    payload_offset: u64,
    file_length: u64,
) -> Result<(FastHashMap<String, IndexEntry>, Vec<String>), AssetError> {
    if bytes.len() < 4 {
        return Err(AssetError::InvalidPack("truncated pack index".to_string()));
    }
    let count = read_u32(bytes, 0) as usize;
    let minimum_entry = 2 + 1 + 32 + 8 + 8;
    if count > (bytes.len() - 4) / minimum_entry {
        return Err(AssetError::InvalidPack(
            "pack index entry count exceeds section size".to_string(),
        ));
    }
    let mut cursor = 4usize;
    let mut chunks = FastHashMap::default();
    let mut locators = Vec::with_capacity(count);
    let mut previous: Option<String> = None;
    for _ in 0..count {
        if cursor + 2 > bytes.len() {
            return Err(AssetError::InvalidPack(
                "truncated pack index entry".to_string(),
            ));
        }
        let locator_len = u16::from_le_bytes([bytes[cursor], bytes[cursor + 1]]) as usize;
        cursor += 2;
        let fixed_len = locator_len
            .checked_add(32 + 8 + 8)
            .ok_or_else(|| AssetError::InvalidPack("pack index entry overflow".to_string()))?;
        if cursor + fixed_len > bytes.len() {
            return Err(AssetError::InvalidPack(
                "truncated pack index entry".to_string(),
            ));
        }
        let locator = std::str::from_utf8(&bytes[cursor..cursor + locator_len])
            .map_err(|_| AssetError::InvalidPack("pack locator is not UTF-8".to_string()))?
            .to_string();
        cursor += locator_len;
        validate_locator(&locator)?;
        if let Some(previous) = &previous
            && *previous >= locator
        {
            return Err(AssetError::InvalidPack(
                "pack index locators are not strictly sorted".to_string(),
            ));
        }
        let hash = ContentHash::from_bytes(
            bytes[cursor..cursor + 32]
                .try_into()
                .expect("hash slice has 32 bytes"),
        );
        cursor += 32;
        let offset = read_u64(bytes, cursor);
        cursor += 8;
        let length = read_u64(bytes, cursor);
        cursor += 8;
        let end = offset
            .checked_add(length)
            .ok_or_else(|| AssetError::InvalidPack("pack chunk range overflow".to_string()))?;
        if offset < payload_offset || end > file_length {
            return Err(AssetError::InvalidPack(format!(
                "pack chunk '{locator}' payload is out of bounds"
            )));
        }
        previous = Some(locator.clone());
        locators.push(locator.clone());
        chunks.insert(
            locator.clone(),
            IndexEntry {
                locator,
                hash,
                offset,
                length,
            },
        );
    }
    if cursor != bytes.len() {
        return Err(AssetError::InvalidPack(
            "trailing bytes in pack index".to_string(),
        ));
    }
    validate_payload_ranges(&chunks)?;
    Ok((chunks, locators))
}

fn validate_payload_ranges(chunks: &FastHashMap<String, IndexEntry>) -> Result<(), AssetError> {
    let mut ranges: Vec<(u64, u64, ContentHash)> = chunks
        .values()
        .map(|entry| (entry.offset, entry.length, entry.hash))
        .collect();
    ranges.sort_by_key(|(offset, length, _)| (*offset, *length));
    let mut unique: Vec<(u64, u64, ContentHash)> = Vec::with_capacity(ranges.len());
    for range in ranges {
        if let Some(last) = unique.last()
            && last.0 == range.0
            && last.1 == range.1
        {
            if last.2 != range.2 {
                return Err(AssetError::InvalidPack(
                    "pack entries sharing a payload range disagree on content hash".to_string(),
                ));
            }
            continue;
        }
        unique.push(range);
    }
    for pair in unique.windows(2) {
        let (offset, length, _) = pair[0];
        let next_offset = pair[1].0;
        if offset
            .checked_add(length)
            .is_none_or(|end| end > next_offset)
        {
            return Err(AssetError::InvalidPack(
                "pack chunk payload ranges overlap".to_string(),
            ));
        }
    }
    Ok(())
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("u32 slice"))
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().expect("u64 slice"))
}

fn range_end(offset: u64, length: u64, file_length: u64, label: &str) -> Result<u64, AssetError> {
    let end = offset
        .checked_add(length)
        .ok_or_else(|| AssetError::InvalidPack(format!("pack {label} range overflow")))?;
    if end > file_length {
        return Err(AssetError::InvalidPack(format!(
            "pack {label} is out of bounds"
        )));
    }
    Ok(end)
}

fn align_up(value: u64, alignment: u64) -> u64 {
    value.next_multiple_of(alignment)
}
