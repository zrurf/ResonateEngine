//! Deterministic binary catalog snapshot encoding.
//!
//! The catalog file is a small self-delimiting binary envelope around
//! [`AssetCatalog`](crate::AssetCatalog) metadata (not cooked asset payloads).
//! All integers are little-endian; chunk hashes are raw 32-byte BLAKE3 values.

use std::fs;
use std::path::Path;

use crate::{
    AssetCatalog, AssetDependency, AssetDependencyKind, AssetError, AssetId, AssetRecord,
    CatalogCompatibility, ContentHash, validate_kind_id,
};

/// Magic bytes of a serialized catalog snapshot.
pub const CATALOG_MAGIC: [u8; 8] = *b"RSCAT\0\0\0";
/// Current catalog file format version.
pub const CATALOG_FORMAT_VERSION: u32 = 1;

const MAX_STRING_BYTES: usize = 1024 * 1024;
const MAX_RECORDS: usize = 1_000_000;
const MAX_COLLECTION_ITEMS: usize = 1_000_000;

/// Owned catalog snapshot used for persistence and generation replacement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogFile {
    pub generation: u64,
    pub compatibility: CatalogCompatibility,
    pub records: Vec<AssetRecord>,
}

impl CatalogFile {
    pub fn from_catalog(catalog: &AssetCatalog) -> Self {
        Self {
            generation: catalog.generation(),
            compatibility: catalog.compatibility().clone(),
            records: catalog.iter().cloned().collect(),
        }
    }

    pub fn to_catalog(&self) -> AssetCatalog {
        let mut catalog =
            AssetCatalog::with_compatibility(self.generation, self.compatibility.clone());
        for record in &self.records {
            catalog.insert(record.clone());
        }
        catalog
    }

    pub fn encode(&self) -> Result<Vec<u8>, AssetError> {
        let mut records = self.records.clone();
        records.sort_by_key(|record| record.id);
        for pair in records.windows(2) {
            if pair[0].id == pair[1].id {
                return Err(AssetError::InvalidCatalog(format!(
                    "catalog contains duplicate asset id {}",
                    pair[0].id
                )));
            }
        }
        if records.len() > MAX_RECORDS {
            return Err(AssetError::InvalidCatalog(format!(
                "catalog contains {} records, exceeding limit {MAX_RECORDS}",
                records.len()
            )));
        }
        let mut writer = Writer::new();
        writer.bytes(&CATALOG_MAGIC);
        writer.u32(CATALOG_FORMAT_VERSION);
        writer.u64(self.generation);
        writer.u32(self.compatibility.format_version);
        writer.optional_string(self.compatibility.engine_version.as_deref())?;
        writer.optional_string(self.compatibility.target_platform.as_deref())?;
        writer.u32(records.len() as u32);
        for record in &records {
            writer.u64(record.id.0);
            validate_kind_id(&record.kind)?;
            writer.string(&record.kind)?;
            validate_kind_id(&record.format)?;
            writer.string(&record.format)?;
            writer.u32(record.format_version);
            writer.u64(record.size_hint);
            if record.chunks.len() > MAX_COLLECTION_ITEMS {
                return Err(AssetError::InvalidCatalog(format!(
                    "asset {} declares too many chunks",
                    record.id.0
                )));
            }
            writer.u32(record.chunks.len() as u32);
            for chunk in &record.chunks {
                writer.bytes(chunk.as_bytes());
            }
            if record.dependencies.len() > MAX_COLLECTION_ITEMS {
                return Err(AssetError::InvalidCatalog(format!(
                    "asset {} declares too many dependencies",
                    record.id.0
                )));
            }
            writer.u32(record.dependencies.len() as u32);
            for dependency in &record.dependencies {
                writer.u64(dependency.asset_id.0);
                writer.u8(match dependency.kind {
                    AssetDependencyKind::Strong => 0,
                    AssetDependencyKind::Optional => 1,
                    AssetDependencyKind::Weak => 2,
                });
            }
        }
        let checksum = blake3::hash(&writer.bytes);
        writer.bytes(checksum.as_bytes());
        Ok(writer.bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, AssetError> {
        if bytes.len() < 32 {
            return Err(AssetError::InvalidCatalog(
                "catalog file is truncated".to_string(),
            ));
        }
        let body_len = bytes.len() - 32;
        let (body, checksum) = bytes.split_at(body_len);
        let expected = blake3::hash(body);
        if expected.as_bytes() != checksum {
            return Err(AssetError::InvalidCatalog(
                "catalog checksum mismatch".to_string(),
            ));
        }
        let mut reader = Reader::new(body);
        let magic = reader.bytes(8)?;
        if magic != CATALOG_MAGIC {
            return Err(AssetError::InvalidCatalog("bad catalog magic".to_string()));
        }
        let format_version = reader.u32()?;
        if format_version != CATALOG_FORMAT_VERSION {
            return Err(AssetError::InvalidCatalog(format!(
                "unsupported catalog format version {format_version}"
            )));
        }
        let generation = reader.u64()?;
        let compatibility_format_version = reader.u32()?;
        let engine_version = reader.optional_string()?;
        let target_platform = reader.optional_string()?;
        let record_count = reader.u32()? as usize;
        if record_count > MAX_RECORDS {
            return Err(AssetError::InvalidCatalog(format!(
                "catalog declares {record_count} records, exceeding limit {MAX_RECORDS}"
            )));
        }
        let mut records = Vec::with_capacity(record_count.min(4096));
        let mut previous_id: Option<AssetId> = None;
        for _ in 0..record_count {
            let id = AssetId(reader.u64()?);
            if let Some(previous) = previous_id
                && id <= previous
            {
                return Err(AssetError::InvalidCatalog(
                    "catalog records are not sorted by unique asset id".to_string(),
                ));
            }
            previous_id = Some(id);
            let kind = reader.string()?;
            validate_kind_id(&kind)
                .map_err(|error| AssetError::InvalidCatalog(error.to_string()))?;
            let format = reader.string()?;
            validate_kind_id(&format)
                .map_err(|error| AssetError::InvalidCatalog(error.to_string()))?;
            let format_version = reader.u32()?;
            let size_hint = reader.u64()?;
            let chunk_count = reader.u32()? as usize;
            if chunk_count > MAX_COLLECTION_ITEMS {
                return Err(AssetError::InvalidCatalog(format!(
                    "asset {} declares too many chunks",
                    id.0
                )));
            }
            let mut chunks = Vec::with_capacity(chunk_count.min(64));
            for _ in 0..chunk_count {
                let hash_bytes: [u8; 32] = reader
                    .bytes(32)?
                    .try_into()
                    .expect("bytes(32) returns 32 bytes");
                chunks.push(ContentHash::from_bytes(hash_bytes));
            }
            let dependency_count = reader.u32()? as usize;
            if dependency_count > MAX_COLLECTION_ITEMS {
                return Err(AssetError::InvalidCatalog(format!(
                    "asset {} declares too many dependencies",
                    id.0
                )));
            }
            let mut dependencies = Vec::with_capacity(dependency_count.min(64));
            for _ in 0..dependency_count {
                let asset_id = AssetId(reader.u64()?);
                let kind = match reader.u8()? {
                    0 => AssetDependencyKind::Strong,
                    1 => AssetDependencyKind::Optional,
                    2 => AssetDependencyKind::Weak,
                    value => {
                        return Err(AssetError::InvalidCatalog(format!(
                            "invalid dependency kind code {value}"
                        )));
                    }
                };
                dependencies.push(AssetDependency { asset_id, kind });
            }
            records.push(AssetRecord {
                id,
                kind,
                format,
                format_version,
                chunks,
                size_hint,
                dependencies,
            });
        }
        reader.finish()?;
        Ok(Self {
            generation,
            compatibility: CatalogCompatibility {
                format_version: compatibility_format_version,
                engine_version,
                target_platform,
            },
            records,
        })
    }

    pub fn write_to_path(&self, path: impl AsRef<Path>) -> Result<(), AssetError> {
        let bytes = self.encode()?;
        crate::atomic::write_atomic(path.as_ref(), &bytes)
    }

    pub fn read_from_path(path: impl AsRef<Path>) -> Result<Self, AssetError> {
        let path = path.as_ref();
        let bytes = fs::read(path).map_err(|error| AssetError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })?;
        Self::decode(&bytes)
    }
}

struct Writer {
    bytes: Vec<u8>,
}

impl Writer {
    fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    fn bytes(&mut self, value: &[u8]) {
        self.bytes.extend_from_slice(value);
    }

    fn u8(&mut self, value: u8) {
        self.bytes.push(value);
    }

    fn u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn string(&mut self, value: &str) -> Result<(), AssetError> {
        if value.len() > MAX_STRING_BYTES {
            return Err(AssetError::InvalidCatalog(format!(
                "catalog string length {} exceeds limit {MAX_STRING_BYTES}",
                value.len()
            )));
        }
        self.u32(value.len() as u32);
        self.bytes(value.as_bytes());
        Ok(())
    }

    fn optional_string(&mut self, value: Option<&str>) -> Result<(), AssetError> {
        match value {
            Some(text) => {
                self.u8(1);
                self.string(text)?;
            }
            None => self.u8(0),
        }
        Ok(())
    }
}

struct Reader<'a> {
    data: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, offset: 0 }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], AssetError> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or_else(|| AssetError::InvalidCatalog("catalog offset overflow".to_string()))?;
        if end > self.data.len() {
            return Err(AssetError::InvalidCatalog(format!(
                "catalog truncated: need {len} bytes at offset {}",
                self.offset
            )));
        }
        let slice = &self.data[self.offset..end];
        self.offset = end;
        Ok(slice)
    }

    fn bytes(&mut self, len: usize) -> Result<&'a [u8], AssetError> {
        self.take(len)
    }

    fn u8(&mut self) -> Result<u8, AssetError> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, AssetError> {
        Ok(u32::from_le_bytes(
            self.take(4)?
                .try_into()
                .expect("take(4) returns four bytes"),
        ))
    }

    fn u64(&mut self) -> Result<u64, AssetError> {
        Ok(u64::from_le_bytes(
            self.take(8)?
                .try_into()
                .expect("take(8) returns eight bytes"),
        ))
    }

    fn string(&mut self) -> Result<String, AssetError> {
        let length = self.u32()? as usize;
        if length > MAX_STRING_BYTES {
            return Err(AssetError::InvalidCatalog(format!(
                "catalog string length {length} exceeds limit {MAX_STRING_BYTES}"
            )));
        }
        let bytes = self.bytes(length)?;
        String::from_utf8(bytes.to_vec())
            .map_err(|error| AssetError::InvalidCatalog(format!("invalid UTF-8 string: {error}")))
    }

    fn optional_string(&mut self) -> Result<Option<String>, AssetError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.string()?)),
            value => Err(AssetError::InvalidCatalog(format!(
                "invalid optional string flag {value}"
            ))),
        }
    }

    fn finish(&self) -> Result<(), AssetError> {
        if self.offset == self.data.len() {
            Ok(())
        } else {
            Err(AssetError::InvalidCatalog(format!(
                "catalog has {} trailing bytes",
                self.data.len() - self.offset
            )))
        }
    }
}
