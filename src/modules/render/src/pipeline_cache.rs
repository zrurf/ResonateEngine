//! Deduplicating cache for RHI shader modules, layouts, samplers, and pipelines.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use resonate_rhi::{
    BackendKind, BindingLayoutDesc, BindingLayoutHandle, ComputePipelineDesc,
    ComputePipelineHandle, Device, GraphicsPipelineDesc, GraphicsPipelineHandle, PipelineCacheDesc,
    PipelineCacheHandle, PipelineLayoutDesc, PipelineLayoutHandle, RhiError, SamplerDesc,
    SamplerHandle, ShaderModuleDesc, ShaderModuleHandle,
};
use thiserror::Error;

const BLOB_MAGIC: &[u8; 8] = b"RSPLCCH1";
const BLOB_VERSION: u32 = 1;
const BLOB_HEADER_LEN: usize = 24;
const BLOB_HASH_LEN: usize = 32;

/// Errors from serializing or loading a persisted pipeline cache blob.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PipelineCacheBlobError {
    #[error("pipeline cache I/O error at '{path}': {message}")]
    Io { path: String, message: String },
    #[error("invalid pipeline cache blob: {0}")]
    InvalidFormat(String),
    #[error("pipeline cache blob checksum mismatch")]
    ChecksumMismatch,
}

/// Versioned, checksummed container for native pipeline cache data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineCacheBlob {
    pub backend: BackendKind,
    pub data: Vec<u8>,
}

impl PipelineCacheBlob {
    pub fn new(backend: BackendKind, data: Vec<u8>) -> Self {
        Self { backend, data }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut output = Vec::with_capacity(BLOB_HEADER_LEN + self.data.len() + BLOB_HASH_LEN);
        output.extend_from_slice(BLOB_MAGIC);
        output.extend_from_slice(&BLOB_VERSION.to_le_bytes());
        output.extend_from_slice(&backend_to_u32(self.backend).to_le_bytes());
        output.extend_from_slice(&(self.data.len() as u64).to_le_bytes());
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
        let data_len = u64::from_le_bytes(bytes[16..24].try_into().expect("8-byte payload length"));
        let data_len = usize::try_from(data_len).map_err(|_| {
            PipelineCacheBlobError::InvalidFormat(
                "payload length exceeds host address space".into(),
            )
        })?;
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

    pub fn save(&self, path: &Path) -> Result<(), PipelineCacheBlobError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|error| PipelineCacheBlobError::Io {
                path: parent.display().to_string(),
                message: error.to_string(),
            })?;
        }
        fs::write(path, self.to_bytes()).map_err(|error| PipelineCacheBlobError::Io {
            path: path.display().to_string(),
            message: error.to_string(),
        })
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
