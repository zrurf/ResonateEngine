use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::AssetError;

/// Declared capabilities of a read-only content volume backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VolumeCapabilities {
    pub random_access: bool,
    pub streaming: bool,
    pub writable: bool,
}

/// Read-only asset filesystem abstraction.
///
/// Volume methods are synchronous backend calls; higher-level loading schedules
/// them on the engine's IO workers. `locator` values are canonical `/`-relative
/// paths within the volume and never contain `..`, absolute roots, or `\\`.
pub trait ContentVolume: Send + Sync {
    fn capabilities(&self) -> VolumeCapabilities;

    fn contains(&self, locator: &str) -> Result<bool, AssetError>;

    fn size(&self, locator: &str) -> Result<u64, AssetError>;

    fn read_range(&self, locator: &str, offset: u64, len: usize) -> Result<Vec<u8>, AssetError>;

    fn read_all(&self, locator: &str) -> Result<Vec<u8>, AssetError> {
        let size = self.size(locator)?;
        let length = usize::try_from(size).map_err(|_| AssetError::OutOfBounds {
            offset: 0,
            length: size,
            size,
        })?;
        self.read_range(locator, 0, length)
    }
}

/// Validate a canonical volume locator (relative POSIX-style path).
pub fn validate_locator(locator: &str) -> Result<(), AssetError> {
    if locator.is_empty()
        || locator.starts_with('/')
        || locator.ends_with('/')
        || locator.contains('\\')
        || locator.contains('\0')
    {
        return Err(AssetError::InvalidLocator(locator.to_string()));
    }
    for segment in locator.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." || segment.contains(':') {
            return Err(AssetError::InvalidLocator(locator.to_string()));
        }
    }
    Ok(())
}

/// In-memory read-only volume for tests and small generated content.
#[derive(Debug, Clone, Default)]
pub struct MemoryVolume {
    files: BTreeMap<String, Arc<[u8]>>,
}

impl MemoryVolume {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(
        &mut self,
        locator: impl Into<String>,
        bytes: impl Into<Arc<[u8]>>,
    ) -> Result<(), AssetError> {
        let locator = locator.into();
        validate_locator(&locator)?;
        self.files.insert(locator, bytes.into());
        Ok(())
    }

    pub fn locators(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }
}

impl ContentVolume for MemoryVolume {
    fn capabilities(&self) -> VolumeCapabilities {
        VolumeCapabilities {
            random_access: true,
            streaming: false,
            writable: false,
        }
    }

    fn contains(&self, locator: &str) -> Result<bool, AssetError> {
        validate_locator(locator)?;
        Ok(self.files.contains_key(locator))
    }

    fn size(&self, locator: &str) -> Result<u64, AssetError> {
        validate_locator(locator)?;
        let bytes = self
            .files
            .get(locator)
            .ok_or_else(|| AssetError::NotFound(locator.to_string()))?;
        Ok(bytes.len() as u64)
    }

    fn read_range(&self, locator: &str, offset: u64, len: usize) -> Result<Vec<u8>, AssetError> {
        validate_locator(locator)?;
        let bytes = self
            .files
            .get(locator)
            .ok_or_else(|| AssetError::NotFound(locator.to_string()))?;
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

/// Raw directory volume reading files from a filesystem root.
#[derive(Debug, Clone)]
pub struct RawVolume {
    root: PathBuf,
}

impl RawVolume {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn resolve(&self, locator: &str) -> Result<PathBuf, AssetError> {
        validate_locator(locator)?;
        Ok(self.root.join(locator))
    }

    fn io_error(path: &Path, error: &std::io::Error) -> AssetError {
        AssetError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        }
    }
}

impl ContentVolume for RawVolume {
    fn capabilities(&self) -> VolumeCapabilities {
        VolumeCapabilities {
            random_access: true,
            streaming: true,
            writable: false,
        }
    }

    fn contains(&self, locator: &str) -> Result<bool, AssetError> {
        let path = self.resolve(locator)?;
        Ok(path.is_file())
    }

    fn size(&self, locator: &str) -> Result<u64, AssetError> {
        let path = self.resolve(locator)?;
        let metadata = std::fs::metadata(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                AssetError::NotFound(locator.to_string())
            } else {
                Self::io_error(&path, &error)
            }
        })?;
        if !metadata.is_file() {
            return Err(AssetError::NotFound(locator.to_string()));
        }
        Ok(metadata.len())
    }

    fn read_range(&self, locator: &str, offset: u64, len: usize) -> Result<Vec<u8>, AssetError> {
        let path = self.resolve(locator)?;
        let size = self.size(locator)?;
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
        let mut output = vec![0u8; len];
        if len == 0 {
            return Ok(output);
        }
        let mut file = File::open(&path).map_err(|error| Self::io_error(&path, &error))?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|error| Self::io_error(&path, &error))?;
        file.read_exact(&mut output)
            .map_err(|error| Self::io_error(&path, &error))?;
        Ok(output)
    }
}
