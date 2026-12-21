//! Semantic storage roles, safe relative path resolution, atomic writes, and space queries

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::PlatformError;

/// Semantic storage roles exposed to upper layers instead of platform directory names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StorageRole {
    Install,
    UserData,
    AppData,
    Cache,
    Temp,
    External,
}

/// Availability and platform metadata for one storage role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageLocation {
    pub role: StorageRole,
    pub root: Option<PathBuf>,
    pub read_only: bool,
    pub external: bool,
    pub removable: bool,
    pub backed_up: bool,
}

impl StorageLocation {
    pub fn is_available(&self) -> bool {
        self.root.is_some()
    }
}

/// Filesystem capability flags that must not be assumed without declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageCapabilities {
    pub atomic_replace: bool,
    pub replace_open_files: bool,
    pub directory_fsync: bool,
    pub case_sensitive_paths: bool,
    pub memory_map: bool,
    pub directory_watch: bool,
}

/// Normalized classification for storage I/O failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StorageIoKind {
    NotFound,
    PermissionDenied,
    AlreadyExists,
    StorageFull,
    DirectoryNotEmpty,
    InvalidInput,
    Closed,
    Other,
}

/// Disk space facts for one storage root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageSpace {
    pub available_bytes: u64,
    pub free_bytes: u64,
    pub total_bytes: u64,
}

/// File or directory metadata reported without exposing an absolute path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageMetadata {
    pub len: u64,
    pub is_file: bool,
    pub is_dir: bool,
    pub read_only: bool,
    pub modified: Option<SystemTime>,
}

/// One directory entry with UTF-8 name and metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageDirEntry {
    pub name: String,
    pub metadata: StorageMetadata,
}

/// Open flags for a handle-based storage file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StorageOpenOptions {
    pub read: bool,
    pub write: bool,
    pub append: bool,
    pub create: bool,
    pub create_new: bool,
    pub truncate: bool,
}

impl StorageOpenOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn read(mut self, enabled: bool) -> Self {
        self.read = enabled;
        self
    }

    pub fn write(mut self, enabled: bool) -> Self {
        self.write = enabled;
        self
    }

    pub fn append(mut self, enabled: bool) -> Self {
        self.append = enabled;
        self
    }

    pub fn create(mut self, enabled: bool) -> Self {
        self.create = enabled;
        self
    }

    pub fn create_new(mut self, enabled: bool) -> Self {
        self.create_new = enabled;
        self
    }

    pub fn truncate(mut self, enabled: bool) -> Self {
        self.truncate = enabled;
        self
    }
}

/// Origin for a storage handle seek operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageSeekOrigin {
    Start,
    Current,
    End,
}

/// Open file handle bound to one storage role.
#[derive(Debug)]
pub struct StorageFile {
    role: StorageRole,
    path: PathBuf,
    file: Option<File>,
}

/// Read-only memory-mapped view of one storage file.
pub struct StorageMappedFile {
    role: StorageRole,
    path: PathBuf,
    len: usize,
    ptr: *mut u8,
    _file: File,
}

impl std::fmt::Debug for StorageMappedFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageMappedFile")
            .field("role", &self.role)
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

// SAFETY: the mapping is read-only and immutable through this handle; the
// backing view stays alive for the lifetime of the struct.
unsafe impl Send for StorageMappedFile {}
unsafe impl Sync for StorageMappedFile {}

/// Maps semantic storage roles to platform roots and provides safe file operations.
#[derive(Debug, Clone)]
pub struct StorageManager {
    app_id: String,
    locations: BTreeMap<StorageRole, StorageLocation>,
}

impl StorageManager {
    /// Build the host storage mapping for `app_id` using platform conventions.
    pub fn new(app_id: impl Into<String>) -> Result<Self, PlatformError> {
        let app_id = validate_app_id(app_id.into())?;
        let mut locations = BTreeMap::new();
        let install_root = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .or_else(|| std::env::current_dir().ok());
        insert_location(&mut locations, StorageRole::Install, install_root);

        #[cfg(windows)]
        {
            let local = std::env::var_os("LOCALAPPDATA");
            let roaming = std::env::var_os("APPDATA");
            insert_location(
                &mut locations,
                StorageRole::UserData,
                roaming.map(|root| PathBuf::from(root).join(&app_id)),
            );
            insert_location(
                &mut locations,
                StorageRole::AppData,
                local.as_ref().map(|root| PathBuf::from(root).join(&app_id)),
            );
            insert_location(
                &mut locations,
                StorageRole::Cache,
                local.map(|root| PathBuf::from(root).join(&app_id).join("Cache")),
            );
            insert_location(
                &mut locations,
                StorageRole::Temp,
                Some(std::env::temp_dir().join(&app_id)),
            );
        }

        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let home = std::env::var_os("HOME").map(PathBuf::from);
            let data_home = std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|home| home.join(".local").join("share")));
            let cache_home = std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|home| home.join(".cache")));
            insert_location(
                &mut locations,
                StorageRole::UserData,
                home.as_ref()
                    .map(|home| home.join("Documents").join(&app_id)),
            );
            insert_location(
                &mut locations,
                StorageRole::AppData,
                data_home.map(|root| root.join(&app_id)),
            );
            insert_location(
                &mut locations,
                StorageRole::Cache,
                cache_home.map(|root| root.join(&app_id)),
            );
            insert_location(
                &mut locations,
                StorageRole::Temp,
                Some(std::env::temp_dir().join(&app_id)),
            );
        }

        #[cfg(target_os = "macos")]
        {
            let home = std::env::var_os("HOME").map(PathBuf::from);
            insert_location(
                &mut locations,
                StorageRole::UserData,
                home.as_ref()
                    .map(|home| home.join("Documents").join(&app_id)),
            );
            insert_location(
                &mut locations,
                StorageRole::AppData,
                home.as_ref().map(|home| {
                    home.join("Library")
                        .join("Application Support")
                        .join(&app_id)
                }),
            );
            insert_location(
                &mut locations,
                StorageRole::Cache,
                home.map(|home| home.join("Library").join("Caches").join(&app_id)),
            );
            insert_location(
                &mut locations,
                StorageRole::Temp,
                Some(std::env::temp_dir().join(&app_id)),
            );
        }

        insert_location(&mut locations, StorageRole::External, None);
        Ok(Self { app_id, locations })
    }

    /// Build a storage mapping with explicit roots for tests or custom hosts.
    pub fn with_roots(
        app_id: impl Into<String>,
        roots: impl IntoIterator<Item = (StorageRole, PathBuf)>,
    ) -> Result<Self, PlatformError> {
        let app_id = validate_app_id(app_id.into())?;
        let mut manager = Self::new_empty(app_id);
        for (role, root) in roots {
            insert_location(&mut manager.locations, role, Some(root));
        }
        Ok(manager)
    }

    fn new_empty(app_id: String) -> Self {
        let mut locations = BTreeMap::new();
        for role in [
            StorageRole::Install,
            StorageRole::UserData,
            StorageRole::AppData,
            StorageRole::Cache,
            StorageRole::Temp,
            StorageRole::External,
        ] {
            insert_location(&mut locations, role, None);
        }
        Self { app_id, locations }
    }

    pub fn app_id(&self) -> &str {
        &self.app_id
    }

    pub fn location(&self, role: StorageRole) -> Result<&StorageLocation, PlatformError> {
        let location = self
            .locations
            .get(&role)
            .ok_or(PlatformError::StorageRoleUnavailable(role))?;
        if location.root.is_none() {
            return Err(PlatformError::StorageRoleUnavailable(role));
        }
        Ok(location)
    }

    pub fn locations(&self) -> impl Iterator<Item = &StorageLocation> {
        self.locations.values()
    }

    pub fn capabilities(&self) -> StorageCapabilities {
        StorageCapabilities {
            atomic_replace: true,
            replace_open_files: !cfg!(windows),
            directory_fsync: cfg!(unix),
            case_sensitive_paths: !cfg!(windows) && !cfg!(target_os = "macos"),
            memory_map: cfg!(any(unix, windows)),
            directory_watch: false,
        }
    }

    /// Resolve a role-relative path and reject absolute paths, parent traversal, and prefixes.
    pub fn resolve(&self, role: StorageRole, relative: &str) -> Result<PathBuf, PlatformError> {
        let location = self.location(role)?;
        let root = location
            .root
            .as_ref()
            .ok_or(PlatformError::StorageRoleUnavailable(role))?;
        let segments = validate_relative_path(relative)?;
        let mut path = root.clone();
        for segment in segments {
            path.push(segment);
        }
        Ok(path)
    }

    /// Create a directory under a writable role and return its absolute path.
    pub fn create_dir(&self, role: StorageRole, relative: &str) -> Result<PathBuf, PlatformError> {
        let location = self.location(role)?;
        if location.read_only {
            return Err(PlatformError::StorageReadOnly(role));
        }
        let path = self.resolve(role, relative)?;
        std::fs::create_dir_all(&path)
            .map_err(|error| storage_io("create_dir", path.clone(), error))?;
        Ok(path)
    }

    pub fn read(&self, role: StorageRole, relative: &str) -> Result<Vec<u8>, PlatformError> {
        let path = self.resolve(role, relative)?;
        std::fs::read(&path).map_err(|error| storage_io("read", path, error))
    }

    /// Read a file, returning `Ok(None)` when it does not exist.
    pub fn read_optional(
        &self,
        role: StorageRole,
        relative: &str,
    ) -> Result<Option<Vec<u8>>, PlatformError> {
        let path = self.resolve(role, relative)?;
        match std::fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(storage_io("read", path, error)),
        }
    }

    /// Return metadata for a file or directory.
    pub fn metadata(
        &self,
        role: StorageRole,
        relative: &str,
    ) -> Result<StorageMetadata, PlatformError> {
        let path = self.resolve(role, relative)?;
        let metadata =
            std::fs::metadata(&path).map_err(|error| storage_io("metadata", path, error))?;
        Ok(storage_metadata(&metadata))
    }

    /// Return whether a file or directory exists without hiding other I/O failures.
    pub fn exists(&self, role: StorageRole, relative: &str) -> Result<bool, PlatformError> {
        let path = self.resolve(role, relative)?;
        match std::fs::metadata(&path) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(storage_io("metadata", path, error)),
        }
    }

    /// Enumerate a directory, sorted by UTF-8 entry name.
    pub fn list_dir(
        &self,
        role: StorageRole,
        relative: &str,
    ) -> Result<Vec<StorageDirEntry>, PlatformError> {
        let path = self.resolve(role, relative)?;
        let read_dir = std::fs::read_dir(&path)
            .map_err(|error| storage_io("list_dir", path.clone(), error))?;
        let mut entries = Vec::new();
        for entry in read_dir {
            let entry = entry.map_err(|error| storage_io("list_dir", path.clone(), error))?;
            let entry_path = entry.path();
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                return Err(PlatformError::StorageIo {
                    operation: "list_dir",
                    path: entry_path,
                    kind: StorageIoKind::InvalidInput,
                    message: "directory entry name is not valid UTF-8".into(),
                });
            };
            let metadata = std::fs::metadata(&entry_path)
                .map_err(|error| storage_io("metadata", entry_path, error))?;
            entries.push(StorageDirEntry {
                name: name.to_string(),
                metadata: storage_metadata(&metadata),
            });
        }
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(entries)
    }

    /// Open a handle-based file under a storage role.
    pub fn open(
        &self,
        role: StorageRole,
        relative: &str,
        options: StorageOpenOptions,
    ) -> Result<StorageFile, PlatformError> {
        let location = self.location(role)?;
        let segments = validate_relative_path(relative)?;
        if segments.is_empty() {
            return Err(PlatformError::InvalidStoragePath(relative.to_string()));
        }
        let writes = options.write
            || options.append
            || options.create
            || options.create_new
            || options.truncate;
        if location.read_only && writes {
            return Err(PlatformError::StorageReadOnly(role));
        }
        let path = self.resolve(role, relative)?;
        if !options.read && !options.write && !options.append {
            return Err(invalid_open_options(
                path,
                "at least one of read, write, or append must be enabled",
            ));
        }
        if options.truncate && !options.write {
            return Err(invalid_open_options(path, "truncate requires write access"));
        }
        if options.create_new && !options.write && !options.append {
            return Err(invalid_open_options(
                path,
                "create_new requires write or append access",
            ));
        }
        if (options.create || options.create_new)
            && let Some(parent) = path.parent()
        {
            std::fs::create_dir_all(parent)
                .map_err(|error| storage_io("create_dir", parent.to_path_buf(), error))?;
        }
        let mut open = OpenOptions::new();
        open.read(options.read)
            .write(options.write)
            .append(options.append)
            .create(options.create)
            .create_new(options.create_new)
            .truncate(options.truncate);
        let file = open
            .open(&path)
            .map_err(|error| storage_io("open", path.clone(), error))?;
        Ok(StorageFile {
            role,
            path,
            file: Some(file),
        })
    }

    /// Rename a file or directory within one storage role.
    pub fn rename(
        &self,
        role: StorageRole,
        from: &str,
        to: &str,
    ) -> Result<PathBuf, PlatformError> {
        self.ensure_writable_non_empty(role, from)?;
        self.ensure_writable_non_empty(role, to)?;
        let source = self.resolve(role, from)?;
        let destination = self.resolve(role, to)?;
        std::fs::rename(&source, &destination)
            .map_err(|error| storage_io("rename", source, error))?;
        Ok(destination)
    }

    /// Delete one file.
    pub fn remove_file(&self, role: StorageRole, relative: &str) -> Result<(), PlatformError> {
        self.ensure_writable_non_empty(role, relative)?;
        let path = self.resolve(role, relative)?;
        std::fs::remove_file(&path).map_err(|error| storage_io("remove_file", path, error))
    }

    /// Delete one empty directory.
    pub fn remove_dir(&self, role: StorageRole, relative: &str) -> Result<(), PlatformError> {
        self.ensure_writable_non_empty(role, relative)?;
        let path = self.resolve(role, relative)?;
        std::fs::remove_dir(&path).map_err(|error| storage_io("remove_dir", path, error))
    }

    /// Recursively delete a directory tree under a writable role.
    pub fn remove_dir_all(&self, role: StorageRole, relative: &str) -> Result<(), PlatformError> {
        self.ensure_writable_non_empty(role, relative)?;
        let path = self.resolve(role, relative)?;
        std::fs::remove_dir_all(&path).map_err(|error| storage_io("remove_dir_all", path, error))
    }

    fn ensure_writable_non_empty(
        &self,
        role: StorageRole,
        relative: &str,
    ) -> Result<(), PlatformError> {
        let location = self.location(role)?;
        if location.read_only {
            return Err(PlatformError::StorageReadOnly(role));
        }
        let segments = validate_relative_path(relative)?;
        if segments.is_empty() {
            return Err(PlatformError::InvalidStoragePath(relative.to_string()));
        }
        Ok(())
    }

    /// Atomically replace a file by writing, flushing, and renaming a same-directory temporary file.
    pub fn atomic_write(
        &self,
        role: StorageRole,
        relative: &str,
        bytes: &[u8],
    ) -> Result<PathBuf, PlatformError> {
        let location = self.location(role)?;
        if location.read_only {
            return Err(PlatformError::StorageReadOnly(role));
        }
        let segments = validate_relative_path(relative)?;
        if segments.is_empty() {
            return Err(PlatformError::InvalidStoragePath(relative.to_string()));
        }
        let destination = self.resolve(role, relative)?;
        let parent = destination
            .parent()
            .ok_or_else(|| PlatformError::InvalidStoragePath(relative.to_string()))?;
        std::fs::create_dir_all(parent)
            .map_err(|error| storage_io("create_dir", parent.to_path_buf(), error))?;
        let file_name = destination
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| PlatformError::InvalidStoragePath(relative.to_string()))?;
        static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos() as u64)
            .unwrap_or(0);
        let temporary = parent.join(format!(
            ".{file_name}.{}.{:x}.tmp",
            std::process::id(),
            counter ^ nanos
        ));
        let result = (|| -> Result<(), PlatformError> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)
                .map_err(|error| storage_io("create_temp", temporary.clone(), error))?;
            file.write_all(bytes)
                .and_then(|()| file.sync_all())
                .map_err(|error| storage_io("write_temp", temporary.clone(), error))?;
            drop(file);
            std::fs::rename(&temporary, &destination)
                .map_err(|error| storage_io("rename", destination.clone(), error))?;
            if cfg!(unix)
                && let Ok(directory) = File::open(parent)
            {
                let _ = directory.sync_all();
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        result.map(|()| destination)
    }

    /// Map a file read-only into memory for zero-copy reads.
    pub fn map_file_read_only(
        &self,
        role: StorageRole,
        relative: &str,
    ) -> Result<StorageMappedFile, PlatformError> {
        let path = self.resolve(role, relative)?;
        let metadata =
            std::fs::metadata(&path).map_err(|error| storage_io("map", path.clone(), error))?;
        if !metadata.is_file() {
            return Err(PlatformError::StorageIo {
                operation: "map",
                path,
                kind: StorageIoKind::InvalidInput,
                message: "memory mapping requires a regular file".into(),
            });
        }
        let file = File::open(&path).map_err(|error| storage_io("map", path.clone(), error))?;
        let len = usize::try_from(metadata.len()).map_err(|_| PlatformError::StorageIo {
            operation: "map",
            path: path.clone(),
            kind: StorageIoKind::InvalidInput,
            message: format!("file length {} exceeds addressable memory", metadata.len()),
        })?;
        let ptr = if len == 0 {
            std::ptr::null_mut()
        } else {
            map_read_only_view(&file, &path, len)?
        };
        Ok(StorageMappedFile {
            role,
            path,
            len,
            ptr,
            _file: file,
        })
    }

    /// Query disk space for the closest existing ancestor of the role root.
    pub fn available_space(&self, role: StorageRole) -> Result<StorageSpace, PlatformError> {
        let location = self.location(role)?;
        let root = location
            .root
            .as_ref()
            .ok_or(PlatformError::StorageRoleUnavailable(role))?;
        let target = existing_ancestor(root);
        query_disk_space(&target)
    }
}

impl StorageFile {
    pub fn role(&self) -> StorageRole {
        self.role
    }

    pub fn is_closed(&self) -> bool {
        self.file.is_none()
    }

    pub fn metadata(&self) -> Result<StorageMetadata, PlatformError> {
        let Some(file) = self.file.as_ref() else {
            return Err(self.closed_error("metadata"));
        };
        let metadata = file
            .metadata()
            .map_err(|error| storage_io("metadata", self.path.clone(), error))?;
        Ok(storage_metadata(&metadata))
    }

    pub fn read(&mut self, buffer: &mut [u8]) -> Result<usize, PlatformError> {
        let Some(file) = self.file.as_mut() else {
            return Err(self.closed_error("file_read"));
        };
        file.read(buffer)
            .map_err(|error| storage_io("file_read", self.path.clone(), error))
    }

    pub fn write_all(&mut self, buffer: &[u8]) -> Result<(), PlatformError> {
        let Some(file) = self.file.as_mut() else {
            return Err(self.closed_error("file_write"));
        };
        file.write_all(buffer)
            .map_err(|error| storage_io("file_write", self.path.clone(), error))
    }

    pub fn flush(&mut self) -> Result<(), PlatformError> {
        let Some(file) = self.file.as_mut() else {
            return Err(self.closed_error("flush"));
        };
        file.flush()
            .map_err(|error| storage_io("flush", self.path.clone(), error))
    }

    pub fn sync_all(&mut self) -> Result<(), PlatformError> {
        let Some(file) = self.file.as_mut() else {
            return Err(self.closed_error("sync"));
        };
        file.sync_all()
            .map_err(|error| storage_io("sync", self.path.clone(), error))
    }

    pub fn seek(&mut self, origin: StorageSeekOrigin, offset: i64) -> Result<u64, PlatformError> {
        let Some(file) = self.file.as_mut() else {
            return Err(self.closed_error("seek"));
        };
        let position = match origin {
            StorageSeekOrigin::Start => {
                if offset < 0 {
                    return Err(invalid_seek(self.path.clone(), offset));
                }
                SeekFrom::Start(offset as u64)
            }
            StorageSeekOrigin::Current => SeekFrom::Current(offset),
            StorageSeekOrigin::End => SeekFrom::End(offset),
        };
        file.seek(position)
            .map_err(|error| storage_io("seek", self.path.clone(), error))
    }

    /// Read at an absolute offset without moving the stream position.
    pub fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<usize, PlatformError> {
        let Some(file) = self.file.as_ref() else {
            return Err(self.closed_error("file_read_at"));
        };
        range_read(file, offset, buffer)
            .map_err(|error| storage_io("file_read_at", self.path.clone(), error))
    }

    /// Write at an absolute offset without moving the stream position.
    pub fn write_at(&self, offset: u64, buffer: &[u8]) -> Result<usize, PlatformError> {
        let Some(file) = self.file.as_ref() else {
            return Err(self.closed_error("file_write_at"));
        };
        range_write(file, offset, buffer)
            .map_err(|error| storage_io("file_write_at", self.path.clone(), error))
    }

    pub fn close(&mut self) {
        self.file = None;
    }

    fn closed_error(&self, operation: &'static str) -> PlatformError {
        PlatformError::StorageIo {
            operation,
            path: self.path.clone(),
            kind: StorageIoKind::Closed,
            message: "storage file handle is closed".into(),
        }
    }
}

impl StorageMappedFile {
    pub fn role(&self) -> StorageRole {
        self.role
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn bytes(&self) -> &[u8] {
        let ptr = if self.len == 0 {
            std::ptr::NonNull::<u8>::dangling().as_ptr()
        } else {
            self.ptr.cast_const()
        };
        // SAFETY: ptr references a live read-only mapping of `len` bytes, or a
        // dangling aligned pointer for an empty mapping.
        unsafe { std::slice::from_raw_parts(ptr, self.len) }
    }

    pub fn slice(&self, offset: usize, len: usize) -> Result<&[u8], PlatformError> {
        let end = offset
            .checked_add(len)
            .ok_or_else(|| PlatformError::StorageIo {
                operation: "map",
                path: self.path.clone(),
                kind: StorageIoKind::InvalidInput,
                message: "mapped slice range overflows usize".into(),
            })?;
        if end > self.len {
            return Err(PlatformError::StorageIo {
                operation: "map",
                path: self.path.clone(),
                kind: StorageIoKind::InvalidInput,
                message: format!(
                    "mapped slice [{offset}, {end}) exceeds file length {}",
                    self.len
                ),
            });
        }
        Ok(&self.bytes()[offset..end])
    }
}

impl AsRef<[u8]> for StorageMappedFile {
    fn as_ref(&self) -> &[u8] {
        self.bytes()
    }
}

impl Drop for StorageMappedFile {
    fn drop(&mut self) {
        if self.ptr.is_null() {
            return;
        }
        unmap_view(self.ptr, self.len);
        self.ptr = std::ptr::null_mut();
    }
}

#[cfg(windows)]
fn map_read_only_view(file: &File, path: &Path, _len: usize) -> Result<*mut u8, PlatformError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY,
    };
    // SAFETY: file handle is valid for the duration of the call.
    let mapping = unsafe {
        CreateFileMappingW(
            file.as_raw_handle(),
            std::ptr::null(),
            PAGE_READONLY,
            0,
            0,
            std::ptr::null(),
        )
    };
    if mapping.is_null() {
        return Err(storage_io(
            "map",
            path.to_path_buf(),
            std::io::Error::last_os_error(),
        ));
    }
    // SAFETY: mapping handle is valid and requests a read-only view.
    let view = unsafe { MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0) };
    let error = if view.Value.is_null() {
        Some(std::io::Error::last_os_error())
    } else {
        None
    };
    // SAFETY: mapping handle is no longer needed once the view exists.
    unsafe {
        CloseHandle(mapping);
    }
    if let Some(error) = error {
        return Err(storage_io("map", path.to_path_buf(), error));
    }
    Ok(view.Value.cast())
}

#[cfg(windows)]
fn unmap_view(view: *mut u8, _len: usize) {
    use windows_sys::Win32::System::Memory::{MEMORY_MAPPED_VIEW_ADDRESS, UnmapViewOfFile};
    // SAFETY: view was created by MapViewOfFile and is unmapped once.
    unsafe {
        UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: view.cast() });
    }
}

#[cfg(unix)]
fn map_read_only_view(file: &File, path: &Path, len: usize) -> Result<*mut u8, PlatformError> {
    use std::os::unix::io::AsRawFd;
    // SAFETY: file descriptor is valid and the mapping is private/read-only.
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ,
            libc::MAP_PRIVATE,
            file.as_raw_fd(),
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return Err(storage_io(
            "map",
            path.to_path_buf(),
            std::io::Error::last_os_error(),
        ));
    }
    Ok(ptr.cast())
}

#[cfg(unix)]
fn unmap_view(view: *mut u8, len: usize) {
    // SAFETY: view was created by mmap with `len` bytes and is unmapped once.
    unsafe {
        libc::munmap(view.cast(), len);
    }
}

#[cfg(not(any(unix, windows)))]
fn map_read_only_view(_file: &File, path: &Path, _len: usize) -> Result<*mut u8, PlatformError> {
    Err(PlatformError::StorageIo {
        operation: "map",
        path: path.to_path_buf(),
        kind: StorageIoKind::Other,
        message: "memory mapping is not supported on this platform".into(),
    })
}

#[cfg(not(any(unix, windows)))]
fn unmap_view(_view: *mut u8, _len: usize) {}

fn invalid_open_options(path: PathBuf, message: &'static str) -> PlatformError {
    PlatformError::StorageIo {
        operation: "open",
        path,
        kind: StorageIoKind::InvalidInput,
        message: message.into(),
    }
}

fn invalid_seek(path: PathBuf, offset: i64) -> PlatformError {
    PlatformError::StorageIo {
        operation: "seek",
        path,
        kind: StorageIoKind::InvalidInput,
        message: format!("negative start offset {offset}"),
    }
}

#[cfg(windows)]
fn range_read(file: &File, offset: u64, buffer: &mut [u8]) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_read(buffer, offset)
}

#[cfg(windows)]
fn range_write(file: &File, offset: u64, buffer: &[u8]) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_write(buffer, offset)
}

#[cfg(unix)]
fn range_read(file: &File, offset: u64, buffer: &mut [u8]) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.read_at(buffer, offset)
}

#[cfg(unix)]
fn range_write(file: &File, offset: u64, buffer: &[u8]) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.write_at(buffer, offset)
}

#[cfg(not(any(windows, unix)))]
fn range_read(_file: &File, _offset: u64, _buffer: &mut [u8]) -> std::io::Result<usize> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "positional reads are not supported on this platform",
    ))
}

#[cfg(not(any(windows, unix)))]
fn range_write(_file: &File, _offset: u64, _buffer: &[u8]) -> std::io::Result<usize> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "positional writes are not supported on this platform",
    ))
}

fn storage_metadata(metadata: &std::fs::Metadata) -> StorageMetadata {
    StorageMetadata {
        len: metadata.len(),
        is_file: metadata.is_file(),
        is_dir: metadata.is_dir(),
        read_only: metadata.permissions().readonly(),
        modified: metadata.modified().ok(),
    }
}

fn storage_io(operation: &'static str, path: PathBuf, error: std::io::Error) -> PlatformError {
    let kind = classify_io_error(&error);
    PlatformError::StorageIo {
        operation,
        path,
        kind,
        message: error.to_string(),
    }
}

fn classify_io_error(error: &std::io::Error) -> StorageIoKind {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::NotFound => StorageIoKind::NotFound,
        ErrorKind::PermissionDenied => StorageIoKind::PermissionDenied,
        ErrorKind::AlreadyExists => StorageIoKind::AlreadyExists,
        ErrorKind::InvalidInput => StorageIoKind::InvalidInput,
        ErrorKind::DirectoryNotEmpty => StorageIoKind::DirectoryNotEmpty,
        _ => {
            #[cfg(unix)]
            if error.raw_os_error() == Some(libc::ENOSPC) {
                return StorageIoKind::StorageFull;
            }
            #[cfg(windows)]
            if matches!(error.raw_os_error(), Some(39 | 112)) {
                return StorageIoKind::StorageFull;
            }
            StorageIoKind::Other
        }
    }
}

fn validate_app_id(app_id: String) -> Result<String, PlatformError> {
    if app_id.trim().is_empty()
        || app_id == "."
        || app_id == ".."
        || app_id
            .chars()
            .any(|ch| ch == '/' || ch == '\\' || ch == ':' || ch.is_control())
    {
        return Err(PlatformError::InvalidStorageAppId(app_id));
    }
    Ok(app_id)
}

fn validate_relative_path(relative: &str) -> Result<Vec<String>, PlatformError> {
    if relative.contains('\0')
        || relative.starts_with('/')
        || relative.starts_with('\\')
        || relative.as_bytes().get(1) == Some(&b':')
    {
        return Err(PlatformError::InvalidStoragePath(relative.to_string()));
    }
    let mut segments = Vec::new();
    for segment in relative.split(['/', '\\']) {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." || segment.contains(':') {
            return Err(PlatformError::InvalidStoragePath(relative.to_string()));
        }
        segments.push(segment.to_string());
    }
    Ok(segments)
}

fn insert_location(
    locations: &mut BTreeMap<StorageRole, StorageLocation>,
    role: StorageRole,
    root: Option<PathBuf>,
) {
    let (read_only, external, removable, backed_up) = match role {
        StorageRole::Install => (true, false, false, false),
        StorageRole::UserData | StorageRole::AppData => (false, false, false, true),
        StorageRole::Cache | StorageRole::Temp => (false, false, false, false),
        StorageRole::External => (false, true, true, false),
    };
    locations.insert(
        role,
        StorageLocation {
            role,
            root,
            read_only,
            external,
            removable,
            backed_up,
        },
    );
}

fn existing_ancestor(path: &Path) -> PathBuf {
    let mut current = Some(path);
    while let Some(candidate) = current {
        if candidate.exists() {
            return candidate.to_path_buf();
        }
        current = candidate.parent();
    }
    path.to_path_buf()
}

#[cfg(windows)]
fn query_disk_space(path: &Path) -> Result<StorageSpace, PlatformError> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut available = 0u64;
    let mut total = 0u64;
    let mut free = 0u64;
    // SAFETY: `wide` is NUL-terminated and all output pointers are valid.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free) };
    if ok == 0 {
        return Err(PlatformError::StorageSpaceQuery {
            path: path.to_path_buf(),
            message: std::io::Error::last_os_error().to_string(),
        });
    }
    Ok(StorageSpace {
        available_bytes: available,
        free_bytes: free,
        total_bytes: total,
    })
}

#[cfg(unix)]
fn query_disk_space(path: &Path) -> Result<StorageSpace, PlatformError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let path_bytes = path.as_os_str().as_bytes();
    let c_path = CString::new(path_bytes).map_err(|_| PlatformError::StorageSpaceQuery {
        path: path.to_path_buf(),
        message: "path contains NUL".into(),
    })?;
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: c_path is a valid NUL-terminated C string and stats is writable.
    let result = unsafe { libc::statvfs(c_path.as_ptr(), &mut stats) };
    if result != 0 {
        return Err(PlatformError::StorageSpaceQuery {
            path: path.to_path_buf(),
            message: std::io::Error::last_os_error().to_string(),
        });
    }
    let block_size = u64::try_from(stats.f_frsize).unwrap_or(0);
    let total_bytes = u64::try_from(stats.f_blocks)
        .unwrap_or(0)
        .saturating_mul(block_size);
    let free_bytes = u64::try_from(stats.f_bfree)
        .unwrap_or(0)
        .saturating_mul(block_size);
    let available_bytes = u64::try_from(stats.f_bavail)
        .unwrap_or(0)
        .saturating_mul(block_size);
    Ok(StorageSpace {
        available_bytes,
        free_bytes,
        total_bytes,
    })
}

#[cfg(not(any(windows, unix)))]
fn query_disk_space(path: &Path) -> Result<StorageSpace, PlatformError> {
    Err(PlatformError::StorageSpaceQuery {
        path: path.to_path_buf(),
        message: "disk space query is not supported on this platform".into(),
    })
}
