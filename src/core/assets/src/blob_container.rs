//! Packed content-addressed blob container format used by [`BlobStore`](crate::BlobStore).
//!
//! Multiple logical chunks (identified by their BLAKE3 content hash) are stored
//! in one immutable blob file and addressed by `(blob, offset, length)` instead
//! of one filesystem file per chunk. Layout (all integers little-endian, format
//! version 1):
//!
//! ```text
//! [0..96]   header: magic "RSBLOB\0\0", version, header_size, flags,
//!           reserved, chunk_count, index_entry_size, index_offset,
//!           index_length, data_offset, file_length, index BLAKE3 hash
//! [index]   chunk_count entries sorted by content hash:
//!           content_hash [32], payload_offset u64, payload_length u64
//! [data]    16-byte aligned raw chunk payloads
//! ```
//!
//! The blob filename is the BLAKE3 hash of the complete blob bytes.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;

use crate::{AssetError, ContentHash};

/// Magic bytes of a packed content blob.
pub const BLOB_MAGIC: [u8; 8] = *b"RSBLOB\0\0";
/// Current content blob format version.
pub const BLOB_FORMAT_VERSION: u32 = 1;
/// Fixed header length of a content blob.
pub const BLOB_HEADER_LEN: u64 = 96;
/// Fixed size of one chunk index entry: 32-byte hash + offset + length.
pub const BLOB_INDEX_ENTRY_LEN: u64 = 48;
const BLOB_ALIGNMENT: u64 = 16;
const MAX_CHUNKS: u64 = 1_000_000;

/// Physical location of one logical chunk inside a content blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChunkLocation {
    pub blob: ContentHash,
    pub offset: u64,
    pub length: u64,
}

/// One chunk entry in a container index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobEntry {
    pub hash: ContentHash,
    pub offset: u64,
    pub length: u64,
}

/// Serialized immutable container ready to publish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedBlob {
    pub id: ContentHash,
    pub bytes: Vec<u8>,
    pub entries: Vec<BlobEntry>,
}

/// Builds a deterministic content blob from one or more logical chunks.
#[derive(Debug, Default)]
pub struct BlobBuilder {
    chunks: BTreeMap<ContentHash, Vec<u8>>,
}

impl BlobBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a chunk and return its content hash; identical chunks are deduplicated.
    pub fn add_chunk(&mut self, bytes: impl AsRef<[u8]>) -> ContentHash {
        let bytes = bytes.as_ref();
        let hash = ContentHash::hash(bytes);
        self.chunks.entry(hash).or_insert_with(|| bytes.to_vec());
        hash
    }

    pub fn contains(&self, hash: &ContentHash) -> bool {
        self.chunks.contains_key(hash)
    }

    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    /// Encode chunks in hash order into one deterministic container.
    pub fn encode(&self) -> Result<EncodedBlob, AssetError> {
        let count = self.chunks.len() as u64;
        if count > MAX_CHUNKS {
            return Err(invalid(format!(
                "blob declares {count} chunks, exceeding limit {MAX_CHUNKS}"
            )));
        }
        let index_offset = BLOB_HEADER_LEN;
        let index_length = count
            .checked_mul(BLOB_INDEX_ENTRY_LEN)
            .ok_or_else(|| invalid("blob index length overflow"))?;
        let data_offset = align_up(
            index_offset
                .checked_add(index_length)
                .ok_or_else(|| invalid("blob data offset overflow"))?,
            BLOB_ALIGNMENT,
        )?;
        let mut cursor = data_offset;
        let mut entries = Vec::with_capacity(self.chunks.len());
        for (hash, bytes) in &self.chunks {
            let offset = cursor;
            let length = bytes.len() as u64;
            entries.push(BlobEntry {
                hash: *hash,
                offset,
                length,
            });
            cursor = align_up(
                offset
                    .checked_add(length)
                    .ok_or_else(|| invalid("blob chunk offset overflow"))?,
                BLOB_ALIGNMENT,
            )?;
        }
        let file_length = cursor;
        let index_length_usize = usize::try_from(index_length)
            .map_err(|_| invalid("blob index length does not fit memory"))?;
        let mut index_bytes = Vec::with_capacity(index_length_usize);
        for entry in &entries {
            index_bytes.extend_from_slice(entry.hash.as_bytes());
            index_bytes.extend_from_slice(&entry.offset.to_le_bytes());
            index_bytes.extend_from_slice(&entry.length.to_le_bytes());
        }
        let index_hash = ContentHash::hash(&index_bytes);

        let mut header = [0u8; BLOB_HEADER_LEN as usize];
        header[0..8].copy_from_slice(&BLOB_MAGIC);
        header[8..12].copy_from_slice(&BLOB_FORMAT_VERSION.to_le_bytes());
        header[12..16].copy_from_slice(&(BLOB_HEADER_LEN as u32).to_le_bytes());
        // flags/reserved at 16..24 stay zero.
        header[24..28].copy_from_slice(&(count as u32).to_le_bytes());
        header[28..32].copy_from_slice(&(BLOB_INDEX_ENTRY_LEN as u32).to_le_bytes());
        header[32..40].copy_from_slice(&index_offset.to_le_bytes());
        header[40..48].copy_from_slice(&index_length.to_le_bytes());
        header[48..56].copy_from_slice(&data_offset.to_le_bytes());
        header[56..64].copy_from_slice(&file_length.to_le_bytes());
        header[64..96].copy_from_slice(index_hash.as_bytes());

        let file_length_usize = usize::try_from(file_length)
            .map_err(|_| invalid("blob file length does not fit memory"))?;
        let mut bytes = Vec::with_capacity(file_length_usize);
        bytes.extend_from_slice(&header);
        bytes.extend_from_slice(&index_bytes);
        bytes.resize(data_offset as usize, 0);
        for (entry, data) in entries.iter().zip(self.chunks.values()) {
            debug_assert_eq!(bytes.len() as u64, entry.offset);
            bytes.extend_from_slice(data);
            let aligned = align_up(bytes.len() as u64, BLOB_ALIGNMENT)?;
            bytes.resize(aligned as usize, 0);
        }
        debug_assert_eq!(bytes.len() as u64, file_length);
        let id = ContentHash::hash(&bytes);
        Ok(EncodedBlob { id, bytes, entries })
    }
}

/// Parse and validate a blob header/index without reading chunk payloads.
pub(crate) fn read_blob_entries(path: &Path) -> Result<Vec<BlobEntry>, AssetError> {
    let file = File::open(path).map_err(|error| AssetError::Io {
        path: path.display().to_string(),
        message: error.to_string(),
    })?;
    let file_length = file
        .metadata()
        .map_err(|error| AssetError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })?
        .len();
    if file_length < BLOB_HEADER_LEN {
        return Err(invalid("content blob is shorter than its header"));
    }
    let header = read_file_range(&file, path, 0, BLOB_HEADER_LEN as usize)?;
    if header[0..8] != BLOB_MAGIC {
        return Err(invalid("bad content blob magic"));
    }
    let version = read_u32(&header, 8);
    if version != BLOB_FORMAT_VERSION {
        return Err(invalid(format!(
            "unsupported content blob version {version}"
        )));
    }
    if read_u32(&header, 12) != BLOB_HEADER_LEN as u32 {
        return Err(invalid("invalid content blob header size"));
    }
    if read_u32(&header, 16) != 0 || read_u32(&header, 20) != 0 {
        return Err(invalid("unsupported content blob flags"));
    }
    let chunk_count = u64::from(read_u32(&header, 24));
    if chunk_count > MAX_CHUNKS {
        return Err(invalid(format!(
            "blob declares {chunk_count} chunks, exceeding limit {MAX_CHUNKS}"
        )));
    }
    if read_u32(&header, 28) != BLOB_INDEX_ENTRY_LEN as u32 {
        return Err(invalid("invalid content blob index entry size"));
    }
    let index_offset = read_u64(&header, 32);
    let index_length = read_u64(&header, 40);
    let data_offset = read_u64(&header, 48);
    let declared_length = read_u64(&header, 56);
    let expected_index_length = chunk_count
        .checked_mul(BLOB_INDEX_ENTRY_LEN)
        .ok_or_else(|| invalid("blob index length overflow"))?;
    if index_offset != BLOB_HEADER_LEN || index_length != expected_index_length {
        return Err(invalid("content blob index range is invalid"));
    }
    if declared_length != file_length {
        return Err(invalid(format!(
            "content blob length mismatch: header {declared_length}, actual {file_length}"
        )));
    }
    let expected_data_offset = align_up(
        index_offset
            .checked_add(index_length)
            .ok_or_else(|| invalid("blob data offset overflow"))?,
        BLOB_ALIGNMENT,
    )?;
    if data_offset != expected_data_offset || data_offset > file_length {
        return Err(invalid("content blob data offset is invalid"));
    }
    let index_bytes = read_file_range(&file, path, index_offset, index_length as usize)?;
    let expected_index_hash = ContentHash::from_bytes(
        header[64..96]
            .try_into()
            .expect("header slice 64..96 has 32 bytes"),
    );
    let actual_index_hash = ContentHash::hash(&index_bytes);
    if actual_index_hash != expected_index_hash {
        return Err(invalid("content blob index hash mismatch"));
    }
    let mut entries = Vec::with_capacity(chunk_count as usize);
    let mut previous_hash: Option<ContentHash> = None;
    for index in 0..chunk_count as usize {
        let base = index * BLOB_INDEX_ENTRY_LEN as usize;
        let hash = ContentHash::from_bytes(
            index_bytes[base..base + 32]
                .try_into()
                .expect("entry hash slice has 32 bytes"),
        );
        if let Some(previous) = previous_hash
            && hash <= previous
        {
            return Err(invalid("blob entries are not sorted by unique hash"));
        }
        previous_hash = Some(hash);
        let offset = read_u64(&index_bytes, base + 32);
        let length = read_u64(&index_bytes, base + 40);
        let end = offset
            .checked_add(length)
            .ok_or_else(|| invalid("blob chunk range overflow"))?;
        if offset < data_offset || !offset.is_multiple_of(BLOB_ALIGNMENT) || end > file_length {
            return Err(invalid("content blob chunk range is out of bounds"));
        }
        entries.push(BlobEntry {
            hash,
            offset,
            length,
        });
    }
    let mut ranges: Vec<(u64, u64)> = entries
        .iter()
        .filter(|entry| entry.length > 0)
        .map(|entry| (entry.offset, entry.offset + entry.length))
        .collect();
    ranges.sort_unstable();
    for pair in ranges.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(invalid("content blob chunk ranges overlap"));
        }
    }
    Ok(entries)
}

/// Read an exact byte subrange from an already-open file using positional reads.
pub(crate) fn read_file_range(
    file: &File,
    path: &Path,
    offset: u64,
    len: usize,
) -> Result<Vec<u8>, AssetError> {
    let mut output = vec![0u8; len];
    let mut filled = 0usize;
    let mut cursor = offset;
    while filled < len {
        let read =
            read_at_once(file, &mut output[filled..], cursor).map_err(|error| AssetError::Io {
                path: path.display().to_string(),
                message: error.to_string(),
            })?;
        if read == 0 {
            return Err(AssetError::Io {
                path: path.display().to_string(),
                message: format!(
                    "unexpected EOF while reading {} bytes at offset {offset}",
                    len
                ),
            });
        }
        filled += read;
        cursor = cursor
            .checked_add(read as u64)
            .ok_or_else(|| invalid("file range offset overflow"))?;
    }
    Ok(output)
}

#[cfg(unix)]
fn read_at_once(file: &File, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.read_at(buffer, offset)
}

#[cfg(windows)]
fn read_at_once(file: &File, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_read(buffer, offset)
}

#[cfg(not(any(unix, windows)))]
fn read_at_once(file: &File, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::io::{Read, Seek, SeekFrom};
    let mut cloned = file.try_clone()?;
    cloned.seek(SeekFrom::Start(offset))?;
    cloned.read(buffer)
}

fn align_up(value: u64, alignment: u64) -> Result<u64, AssetError> {
    value
        .checked_add(alignment - 1)
        .map(|value| value & !(alignment - 1))
        .ok_or_else(|| invalid("container alignment overflow"))
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        bytes[offset..offset + 4]
            .try_into()
            .expect("u32 slice has 4 bytes"),
    )
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(
        bytes[offset..offset + 8]
            .try_into()
            .expect("u64 slice has 8 bytes"),
    )
}

fn invalid(message: impl Into<String>) -> AssetError {
    AssetError::InvalidBlobContainer(message.into())
}
