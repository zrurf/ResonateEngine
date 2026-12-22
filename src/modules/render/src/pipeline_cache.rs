//! Deduplicating cache for RHI shader modules, layouts, samplers, and pipelines.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use resonate_rhi::{
    BackendKind, BindingLayoutDesc, BindingLayoutHandle, ComputePipelineDesc,
    ComputePipelineHandle, Device, GraphicsPipelineDesc, GraphicsPipelineHandle, PipelineCacheDesc,
    PipelineCacheHandle, PipelineLayoutDesc, PipelineLayoutHandle, RhiError, SamplerDesc,
    SamplerHandle, ShaderModuleDesc, ShaderModuleHandle,
};
use thiserror::Error;

const BLOB_MAGIC: &[u8; 8] = b"RSPLCCH1";
const BLOB_VERSION: u32 = 1;
const BLOB_HEADER_LEN: usize = 52;
const BLOB_HASH_LEN: usize = 32;
/// Maximum accepted native pipeline cache payload size.
pub const MAX_PIPELINE_CACHE_BLOB_BYTES: usize = 64 * 1024 * 1024;

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Errors from serializing or loading a persisted pipeline cache blob.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PipelineCacheBlobError {
    #[error("pipeline cache I/O error at '{path}': {message}")]
    Io { path: String, message: String },
    #[error("invalid pipeline cache blob: {0}")]
    InvalidFormat(String),
    #[error("pipeline cache blob size {size} exceeds limit {limit}")]
    TooLarge { size: usize, limit: usize },
    #[error("pipeline cache blob checksum mismatch")]
    ChecksumMismatch,
}

/// Versioned, checksummed container for native pipeline cache data and the
/// adapter/driver identity that produced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineCacheBlob {
    pub backend: BackendKind,
    pub vendor_id: u32,
    pub device_id: u32,
    pub driver_version: u32,
    pub pipeline_cache_uuid: [u8; 16],
    pub data: Vec<u8>,
}

impl PipelineCacheBlob {
    /// Create a backend-only blob with wildcard adapter identity.
    pub fn new(backend: BackendKind, data: Vec<u8>) -> Self {
        Self {
            backend,
            vendor_id: 0,
            device_id: 0,
            driver_version: 0,
            pipeline_cache_uuid: [0; 16],
            data,
        }
    }

    /// Create a blob keyed to the adapter and driver that produced `data`.
    pub fn for_device(device: &Device, data: Vec<u8>) -> Self {
        let adapter = device.adapter_info();
        Self {
            backend: device.backend(),
            vendor_id: adapter.vendor_id,
            device_id: adapter.device_id,
            driver_version: adapter.driver_version,
            pipeline_cache_uuid: adapter.pipeline_cache_uuid,
            data,
        }
    }

    /// Whether this blob was produced by the same backend and adapter/driver
    /// identity as `device`. A blob created with [`Self::new`] carries a
    /// wildcard adapter identity and matches any device of the same backend.
    pub fn matches_device(&self, device: &Device) -> bool {
        if self.backend != device.backend() {
            return false;
        }
        let adapter = device.adapter_info();
        let wildcard = self.vendor_id == 0
            && self.device_id == 0
            && self.driver_version == 0
            && self.pipeline_cache_uuid == [0; 16];
        wildcard
            || (self.vendor_id == adapter.vendor_id
                && self.device_id == adapter.device_id
                && self.driver_version == adapter.driver_version
                && self.pipeline_cache_uuid == adapter.pipeline_cache_uuid)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut output = Vec::with_capacity(BLOB_HEADER_LEN + self.data.len() + BLOB_HASH_LEN);
        output.extend_from_slice(BLOB_MAGIC);
        output.extend_from_slice(&BLOB_VERSION.to_le_bytes());
        output.extend_from_slice(&backend_to_u32(self.backend).to_le_bytes());
        output.extend_from_slice(&self.vendor_id.to_le_bytes());
        output.extend_from_slice(&self.device_id.to_le_bytes());
        output.extend_from_slice(&self.driver_version.to_le_bytes());
        output.extend_from_slice(&(self.data.len() as u64).to_le_bytes());
        output.extend_from_slice(&self.pipeline_cache_uuid);
        output.extend_from_slice(&self.data);
        let mut hasher = blake3::Hasher::new();
        hasher.update(&output);
        output.extend_from_slice(hasher.finalize().as_bytes());
        output
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PipelineCacheBlobError> {
        if bytes.len() < BLOB_HEADER_LEN + BLOB_HASH_LEN {
            return Err(PipelineCacheBlobError::InvalidFormat(
                "blob is shorter than the header and checksum".to_string(),
            ));
        }
        if &bytes[..BLOB_MAGIC.len()] != BLOB_MAGIC {
            return Err(PipelineCacheBlobError::InvalidFormat(
                "magic mismatch".to_string(),
            ));
        }
        let version = u32::from_le_bytes(bytes[8..12].try_into().expect("4-byte version"));
        if version != BLOB_VERSION {
            return Err(PipelineCacheBlobError::InvalidFormat(format!(
                "unsupported blob version {version}"
            )));
        }
        let backend = backend_from_u32(u32::from_le_bytes(
            bytes[12..16].try_into().expect("4-byte backend tag"),
        ))?;
        let vendor_id = u32::from_le_bytes(bytes[16..20].try_into().expect("4-byte vendor id"));
        let device_id = u32::from_le_bytes(bytes[20..24].try_into().expect("4-byte device id"));
        let driver_version =
            u32::from_le_bytes(bytes[24..28].try_into().expect("4-byte driver version"));
        let data_len = u64::from_le_bytes(bytes[28..36].try_into().expect("8-byte payload length"));
        let mut pipeline_cache_uuid = [0u8; 16];
        pipeline_cache_uuid.copy_from_slice(&bytes[36..52]);
        let data_len = usize::try_from(data_len).map_err(|_| {
            PipelineCacheBlobError::InvalidFormat(
                "payload length exceeds host address space".into(),
            )
        })?;
        if data_len > MAX_PIPELINE_CACHE_BLOB_BYTES {
            return Err(PipelineCacheBlobError::TooLarge {
                size: data_len,
                limit: MAX_PIPELINE_CACHE_BLOB_BYTES,
            });
        }
        let expected_len = BLOB_HEADER_LEN
            .checked_add(data_len)
            .and_then(|len| len.checked_add(BLOB_HASH_LEN))
            .ok_or_else(|| {
                PipelineCacheBlobError::InvalidFormat("payload length overflows".to_string())
            })?;
        if bytes.len() != expected_len {
            return Err(PipelineCacheBlobError::InvalidFormat(format!(
                "blob length {} does not match expected {expected_len}",
                bytes.len()
            )));
        }
        let payload_end = BLOB_HEADER_LEN + data_len;
        let payload = &bytes[BLOB_HEADER_LEN..payload_end];
        let stored_hash = &bytes[payload_end..];
        let mut hasher = blake3::Hasher::new();
        hasher.update(&bytes[..payload_end]);
        if stored_hash != hasher.finalize().as_bytes() {
            return Err(PipelineCacheBlobError::ChecksumMismatch);
        }
        Ok(Self {
            backend,
            vendor_id,
            device_id,
            driver_version,
            pipeline_cache_uuid,
            data: payload.to_vec(),
        })
    }

    /// Load a blob from `path`; returns `Ok(None)` when the file does not exist.
    pub fn load(path: &Path) -> Result<Option<Self>, PipelineCacheBlobError> {
        match fs::read(path) {
            Ok(bytes) => Ok(Some(Self::from_bytes(&bytes)?)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(PipelineCacheBlobError::Io {
                path: path.display().to_string(),
                message: error.to_string(),
            }),
        }
    }

    /// Load a blob only when its adapter identity matches `device`.
    pub fn load_for_device(
        path: &Path,
        device: &Device,
    ) -> Result<Option<Self>, PipelineCacheBlobError> {
        Ok(Self::load(path)?.filter(|blob| blob.matches_device(device)))
    }

    /// Atomically replace `path` with this blob: write a sibling temporary
    /// file, sync it, then rename it over the destination.
    pub fn save(&self, path: &Path) -> Result<(), PipelineCacheBlobError> {
        if self.data.len() > MAX_PIPELINE_CACHE_BLOB_BYTES {
            return Err(PipelineCacheBlobError::TooLarge {
                size: self.data.len(),
                limit: MAX_PIPELINE_CACHE_BLOB_BYTES,
            });
        }
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|error| PipelineCacheBlobError::Io {
                path: parent.display().to_string(),
                message: error.to_string(),
            })?;
        }
        let temp_path = temporary_cache_path(path);
        let result = (|| -> std::io::Result<()> {
            let mut file = fs::File::create(&temp_path)?;
            file.write_all(&self.to_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp_path, path)
        })();
        if let Err(error) = result {
            let _ = fs::remove_file(&temp_path);
            return Err(PipelineCacheBlobError::Io {
                path: path.display().to_string(),
                message: error.to_string(),
            });
        }
        Ok(())
    }
}

fn temporary_cache_path(path: &Path) -> PathBuf {
    let sequence = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("pipeline-cache");
    let temp_name = format!(".{name}.{}.{sequence}.tmp", std::process::id());
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(temp_name),
        _ => PathBuf::from(temp_name),
    }
}

/// Per-device pipeline object cache. Repeated descriptor requests return the
/// existing RHI handle; objects are destroyed in dependency order by
/// [`RenderPipelineCache::destroy`].
#[derive(Debug, Default)]
pub struct RenderPipelineCache {
    pipeline_cache: Option<PipelineCacheHandle>,
    shader_modules: Vec<(ShaderModuleDesc, ShaderModuleHandle)>,
    binding_layouts: Vec<(BindingLayoutDesc, BindingLayoutHandle)>,
    pipeline_layouts: Vec<(PipelineLayoutDesc, PipelineLayoutHandle)>,
    samplers: Vec<(SamplerDesc, SamplerHandle)>,
    graphics_pipelines: Vec<(GraphicsPipelineDesc, GraphicsPipelineHandle)>,
    compute_pipelines: Vec<(ComputePipelineDesc, ComputePipelineHandle)>,
    destroyed: bool,
}

impl RenderPipelineCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a cache backed by a native RHI pipeline cache seeded with
    /// `initial_data`.
    pub fn with_pipeline_cache(device: &Device, initial_data: Vec<u8>) -> Result<Self, RhiError> {
        let mut cache = Self::new();
        cache.enable_pipeline_cache(device, initial_data)?;
        Ok(cache)
    }

    /// Merge every device-compatible persisted blob into one device-keyed
    /// native pipeline cache blob. Returns `None` when no blob matches.
    pub fn merge_pipeline_cache_blobs(
        device: &Device,
        blobs: &[PipelineCacheBlob],
    ) -> Result<Option<PipelineCacheBlob>, RhiError> {
        let compatible: Vec<&PipelineCacheBlob> = blobs
            .iter()
            .filter(|blob| blob.matches_device(device))
            .collect();
        if compatible.is_empty() {
            return Ok(None);
        }
        let target = device.create_pipeline_cache(PipelineCacheDesc::new())?;
        let mut sources = Vec::new();
        let outcome = (|| -> Result<Vec<u8>, RhiError> {
            for blob in compatible {
                if blob.data.is_empty() {
                    continue;
                }
                let source = device.create_pipeline_cache(
                    PipelineCacheDesc::new().with_initial_data(blob.data.clone()),
                )?;
                sources.push(source);
            }
            if !sources.is_empty() {
                device.merge_pipeline_caches(target, &sources)?;
            }
            device.pipeline_cache_data(target)
        })();
        for source in sources.into_iter().rev() {
            let _ = device.destroy_pipeline_cache(source);
        }
        let destroy_target = device.destroy_pipeline_cache(target);
        match outcome {
            Ok(data) => {
                destroy_target?;
                Ok(Some(PipelineCacheBlob::for_device(device, data)))
            }
            Err(error) => {
                let _ = destroy_target;
                Err(error)
            }
        }
    }

    /// Create a pipeline cache warm-started from all device-compatible blobs.
    pub fn with_pipeline_cache_blobs(
        device: &Device,
        blobs: &[PipelineCacheBlob],
    ) -> Result<Self, RhiError> {
        let merged = Self::merge_pipeline_cache_blobs(device, blobs)?;
        Self::with_pipeline_cache(device, merged.map(|blob| blob.data).unwrap_or_default())
    }

    /// Attach a native RHI pipeline cache. Future graphics/compute pipes that
    /// do not specify their own cache handle inherit this cache.
    pub fn enable_pipeline_cache(
        &mut self,
        device: &Device,
        initial_data: Vec<u8>,
    ) -> Result<PipelineCacheHandle, RhiError> {
        self.ensure_alive()?;
        if self.pipeline_cache.is_some() {
            return Err(RhiError::InvalidArgument(
                "native pipeline cache is already enabled".to_string(),
            ));
        }
        let handle = device
            .create_pipeline_cache(PipelineCacheDesc::new().with_initial_data(initial_data))?;
        self.pipeline_cache = Some(handle);
        Ok(handle)
    }

    pub fn pipeline_cache_handle(&self) -> Option<PipelineCacheHandle> {
        self.pipeline_cache
    }

    /// Read the native pipeline cache blob from the backend, or an empty blob
    /// when no native cache is enabled.
    pub fn pipeline_cache_data(&self, device: &Device) -> Result<Vec<u8>, RhiError> {
        self.ensure_alive()?;
        match self.pipeline_cache {
            Some(handle) => device.pipeline_cache_data(handle),
            None => Ok(Vec::new()),
        }
    }

    fn ensure_alive(&self) -> Result<(), RhiError> {
        if self.destroyed {
            Err(RhiError::InvalidArgument(
                "pipeline cache has been destroyed".to_string(),
            ))
        } else {
            Ok(())
        }
    }

    pub fn is_destroyed(&self) -> bool {
        self.destroyed
    }

    pub fn shader_module_count(&self) -> usize {
        self.shader_modules.len()
    }

    pub fn binding_layout_count(&self) -> usize {
        self.binding_layouts.len()
    }

    pub fn pipeline_layout_count(&self) -> usize {
        self.pipeline_layouts.len()
    }

    pub fn sampler_count(&self) -> usize {
        self.samplers.len()
    }

    pub fn graphics_pipeline_count(&self) -> usize {
        self.graphics_pipelines.len()
    }

    pub fn compute_pipeline_count(&self) -> usize {
        self.compute_pipelines.len()
    }

    pub fn shader_module(
        &mut self,
        device: &Device,
        desc: ShaderModuleDesc,
    ) -> Result<ShaderModuleHandle, RhiError> {
        self.ensure_alive()?;
        if let Some((_, handle)) = self
            .shader_modules
            .iter()
            .find(|(existing, _)| *existing == desc)
        {
            return Ok(*handle);
        }
        let handle = device.create_shader_module(desc.clone())?;
        self.shader_modules.push((desc, handle));
        Ok(handle)
    }

    pub fn binding_layout(
        &mut self,
        device: &Device,
        desc: BindingLayoutDesc,
    ) -> Result<BindingLayoutHandle, RhiError> {
        self.ensure_alive()?;
        if let Some((_, handle)) = self
            .binding_layouts
            .iter()
            .find(|(existing, _)| *existing == desc)
        {
            return Ok(*handle);
        }
        let handle = device.create_binding_layout(desc.clone())?;
        self.binding_layouts.push((desc, handle));
        Ok(handle)
    }

    pub fn pipeline_layout(
        &mut self,
        device: &Device,
        desc: PipelineLayoutDesc,
    ) -> Result<PipelineLayoutHandle, RhiError> {
        self.ensure_alive()?;
        if let Some((_, handle)) = self
            .pipeline_layouts
            .iter()
            .find(|(existing, _)| *existing == desc)
        {
            return Ok(*handle);
        }
        let handle = device.create_pipeline_layout(desc.clone())?;
        self.pipeline_layouts.push((desc, handle));
        Ok(handle)
    }

    pub fn sampler(
        &mut self,
        device: &Device,
        desc: SamplerDesc,
    ) -> Result<SamplerHandle, RhiError> {
        self.ensure_alive()?;
        if let Some((_, handle)) = self.samplers.iter().find(|(existing, _)| *existing == desc) {
            return Ok(*handle);
        }
        let handle = device.create_sampler(desc.clone())?;
        self.samplers.push((desc, handle));
        Ok(handle)
    }

    pub fn graphics_pipeline(
        &mut self,
        device: &Device,
        mut desc: GraphicsPipelineDesc,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        self.ensure_alive()?;
        if desc.pipeline_cache.is_none() {
            desc.pipeline_cache = self.pipeline_cache;
        }
        if let Some((_, handle)) = self
            .graphics_pipelines
            .iter()
            .find(|(existing, _)| *existing == desc)
        {
            return Ok(*handle);
        }
        let handle = device.create_graphics_pipeline(desc.clone())?;
        self.graphics_pipelines.push((desc, handle));
        Ok(handle)
    }

    pub fn compute_pipeline(
        &mut self,
        device: &Device,
        mut desc: ComputePipelineDesc,
    ) -> Result<ComputePipelineHandle, RhiError> {
        self.ensure_alive()?;
        if desc.pipeline_cache.is_none() {
            desc.pipeline_cache = self.pipeline_cache;
        }
        if let Some((_, handle)) = self
            .compute_pipelines
            .iter()
            .find(|(existing, _)| *existing == desc)
        {
            return Ok(*handle);
        }
        let handle = device.create_compute_pipeline(desc.clone())?;
        self.compute_pipelines.push((desc, handle));
        Ok(handle)
    }

    /// Destroy all cached graphics pipelines while keeping shaders, layouts,
    /// the native pipeline cache, and compute pipelines alive. Used before
    /// render passes are rebuilt after swapchain recreation or resize.
    pub fn clear_graphics_pipelines(&mut self, device: &Device) -> Result<(), RhiError> {
        self.ensure_alive()?;
        let mut first_error = None;
        for (_, handle) in self.graphics_pipelines.drain(..) {
            record_error(&mut first_error, device.destroy_graphics_pipeline(handle));
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Destroy all cached compute pipelines while keeping shaders, layouts,
    /// and the native pipeline cache alive.
    pub fn clear_compute_pipelines(&mut self, device: &Device) -> Result<(), RhiError> {
        self.ensure_alive()?;
        let mut first_error = None;
        for (_, handle) in self.compute_pipelines.drain(..) {
            record_error(&mut first_error, device.destroy_compute_pipeline(handle));
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Destroy all cached objects in dependency order. Idempotent.
    pub fn destroy(&mut self, device: &Device) -> Result<(), RhiError> {
        if self.destroyed {
            return Ok(());
        }
        let mut first_error = None;
        for (_, handle) in self.graphics_pipelines.drain(..) {
            record_error(&mut first_error, device.destroy_graphics_pipeline(handle));
        }
        for (_, handle) in self.compute_pipelines.drain(..) {
            record_error(&mut first_error, device.destroy_compute_pipeline(handle));
        }
        if let Some(handle) = self.pipeline_cache.take() {
            record_error(&mut first_error, device.destroy_pipeline_cache(handle));
        }
        for (_, handle) in self.pipeline_layouts.drain(..) {
            record_error(&mut first_error, device.destroy_pipeline_layout(handle));
        }
        for (_, handle) in self.binding_layouts.drain(..) {
            record_error(&mut first_error, device.destroy_binding_layout(handle));
        }
        for (_, handle) in self.shader_modules.drain(..) {
            record_error(&mut first_error, device.destroy_shader_module(handle));
        }
        for (_, handle) in self.samplers.drain(..) {
            record_error(&mut first_error, device.destroy_sampler(handle));
        }
        self.destroyed = true;
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

fn record_error(slot: &mut Option<RhiError>, result: Result<(), RhiError>) {
    if slot.is_none() {
        *slot = result.err();
    }
}

fn backend_to_u32(backend: BackendKind) -> u32 {
    match backend {
        BackendKind::Null => 0,
        BackendKind::D3D12 => 1,
        BackendKind::Vulkan => 2,
        BackendKind::Metal => 3,
    }
}

fn backend_from_u32(tag: u32) -> Result<BackendKind, PipelineCacheBlobError> {
    match tag {
        0 => Ok(BackendKind::Null),
        1 => Ok(BackendKind::D3D12),
        2 => Ok(BackendKind::Vulkan),
        3 => Ok(BackendKind::Metal),
        other => Err(PipelineCacheBlobError::InvalidFormat(format!(
            "unknown backend tag {other}"
        ))),
    }
}
