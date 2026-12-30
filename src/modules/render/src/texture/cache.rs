//! GPU texture and sampler cache shared by scene renderers.
//!
//! Raw textures are uploaded once through a staging buffer and one-shot
//! transfer command list, then kept alive by stable asset ID for binding set
//! creation. Samplers are deduplicated by descriptor.

use std::collections::BTreeMap;

use resonate_rhi::{
    AccessFlags, Barrier, BarrierFlags, BufferDesc, BufferState, BufferTextureCopy, BufferUsage,
    CommandPoolDesc, Device, FenceHandle, MemoryKind, PipelineStage, QueueHandle, QueueKind,
    RhiError, SamplerDesc, SamplerHandle, SubresourceRange, TextureAspect, TextureBarrier,
    TextureDesc, TextureDimension, TextureExtent, TextureHandle, TextureLayout, TextureOrigin,
    TextureState, TextureSubresourceRegion, TextureUsage, TextureViewDesc, TextureViewHandle,
    TextureViewType,
};
use thiserror::Error;

use super::{RawTexture, RawTextureError, RawTextureFormat};

/// Reserved asset IDs for renderer-owned 1x1 neutral material textures.
pub const PLACEHOLDER_WHITE_ASSET_ID: u64 = u64::MAX - 2;
pub const PLACEHOLDER_BLACK_ASSET_ID: u64 = u64::MAX - 3;
pub const PLACEHOLDER_FLAT_NORMAL_ASSET_ID: u64 = u64::MAX - 4;

/// Errors from uploading or caching GPU textures.
#[derive(Debug, Error)]
pub enum TextureCacheError {
    #[error(transparent)]
    Raw(#[from] RawTextureError),
    #[error(transparent)]
    Rhi(#[from] RhiError),
    #[error("texture cache error: {0}")]
    Cache(String),
}

/// GPU texture and default view for one uploaded asset.
#[derive(Debug, Clone, Copy)]
pub struct GpuTexture {
    pub texture: TextureHandle,
    pub view: TextureViewHandle,
    pub width: u32,
    pub height: u32,
    pub format: resonate_rhi::TextureFormat,
}

impl GpuTexture {
    fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = None;
        if let Err(error) = device.destroy_texture_view(self.view)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if let Err(error) = device.destroy_texture(self.texture)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

/// GPU texture and sampler cache used by the forward scene renderer.
#[derive(Debug, Default)]
pub struct GpuTextureCache {
    textures: BTreeMap<u64, GpuTexture>,
    samplers: Vec<(SamplerDesc, SamplerHandle)>,
}

impl GpuTextureCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.textures.len()
    }

    pub fn is_empty(&self) -> bool {
        self.textures.is_empty()
    }

    pub fn texture_count(&self) -> usize {
        self.textures.len()
    }

    pub fn sampler_count(&self) -> usize {
        self.samplers.len()
    }

    pub fn contains_texture(&self, asset_id: u64) -> bool {
        self.textures.contains_key(&asset_id)
    }

    pub fn texture(&self, asset_id: u64) -> Option<&GpuTexture> {
        self.textures.get(&asset_id)
    }

    /// Upload the 1x1 neutral textures bound when a material texture is absent.
    pub fn ensure_material_placeholders(
        &mut self,
        device: &Device,
        queue: QueueHandle,
    ) -> Result<(), TextureCacheError> {
        let placeholders = [
            (PLACEHOLDER_WHITE_ASSET_ID, [255u8, 255, 255, 255]),
            (PLACEHOLDER_BLACK_ASSET_ID, [0, 0, 0, 255]),
            (PLACEHOLDER_FLAT_NORMAL_ASSET_ID, [128, 128, 255, 255]),
        ];
        for (asset_id, pixel) in placeholders {
            if self.textures.contains_key(&asset_id) {
                continue;
            }
            let raw = RawTexture {
                width: 1,
                height: 1,
                format: RawTextureFormat::Rgba8Unorm,
                pixels: pixel.to_vec(),
            };
            self.upload(device, queue, asset_id, &raw)?;
        }
        Ok(())
    }

    /// Upload or replace a raw texture under a stable asset ID.
    pub fn upload(
        &mut self,
        device: &Device,
        queue: QueueHandle,
        asset_id: u64,
        raw: &RawTexture,
    ) -> Result<(), TextureCacheError> {
        if let Some(previous) = self.upload_deferred(device, queue, asset_id, raw)? {
            previous.destroy(device)?;
        }
        Ok(())
    }

    /// Upload or replace a raw texture, returning the previous GPU texture
    /// without releasing it.
    ///
    /// The RHI rejects destroying a texture view while a binding set still
    /// references it, so runtime replacement must first rebind every descriptor
    /// to the new view and then release the returned texture with
    /// [`Self::destroy_texture`].
    pub fn upload_deferred(
        &mut self,
        device: &Device,
        queue: QueueHandle,
        asset_id: u64,
        raw: &RawTexture,
    ) -> Result<Option<GpuTexture>, TextureCacheError> {
        raw.validate()?;
        let texture_format = raw.format.rhi_format();
        let texture = device.create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: raw.width,
            height: raw.height,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: texture_format,
            usage: TextureUsage::SAMPLED | TextureUsage::COPY_DST,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })?;
        let view = match upload_texture_contents(device, queue, texture, raw) {
            Ok(view) => view,
            Err(error) => {
                let _ = device.destroy_texture(texture);
                return Err(error);
            }
        };
        let gpu = GpuTexture {
            texture,
            view,
            width: raw.width,
            height: raw.height,
            format: texture_format,
        };
        Ok(self.textures.insert(asset_id, gpu))
    }

    /// Release a GPU texture previously detached by [`Self::upload_deferred`].
    pub fn destroy_texture(device: &Device, texture: GpuTexture) -> Result<(), RhiError> {
        texture.destroy(device)
    }

    pub fn remove(&mut self, device: &Device, asset_id: u64) -> Result<(), RhiError> {
        if let Some(texture) = self.textures.remove(&asset_id) {
            texture.destroy(device)?;
        }
        Ok(())
    }

    /// Return a cached sampler for `desc`, creating it on first use.
    pub fn sampler(
        &mut self,
        device: &Device,
        desc: SamplerDesc,
    ) -> Result<SamplerHandle, RhiError> {
        if let Some((_, handle)) = self.samplers.iter().find(|(existing, _)| *existing == desc) {
            return Ok(*handle);
        }
        let handle = device.create_sampler(desc.clone())?;
        self.samplers.push((desc, handle));
        Ok(handle)
    }

    /// Release all cached textures and samplers.
    pub fn destroy(mut self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = None;
        for texture in self.textures.values() {
            if let Err(error) = texture.destroy(device)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        self.textures.clear();
        for (_, sampler) in self.samplers.drain(..) {
            if let Err(error) = device.destroy_sampler(sampler)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

fn upload_texture_contents(
    device: &Device,
    queue: QueueHandle,
    texture: TextureHandle,
    raw: &RawTexture,
) -> Result<TextureViewHandle, TextureCacheError> {
    let staging = device.create_buffer(BufferDesc {
        size: raw.pixels.len() as u64,
        usage: BufferUsage::COPY_SRC,
        memory: MemoryKind::Upload,
        initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
    })?;
    let result = (|| -> Result<TextureViewHandle, TextureCacheError> {
        {
            let mut mapping = device.map_buffer(staging, 0, raw.pixels.len() as u64)?;
            mapping.copy_from_slice(&raw.pixels);
            mapping.flush()?;
        }
        let pool = device.create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })?;
        let list = match device.create_command_list(pool) {
            Ok(list) => list,
            Err(error) => {
                let _ = device.destroy_command_pool(pool);
                return Err(error.into());
            }
        };
        let recorded = (|| -> Result<(), RhiError> {
            device.begin_command_list(list)?;
            {
                let transfer = device.begin_transfer_encoder(list)?;
                transfer.barrier(&[Barrier::Texture(TextureBarrier {
                    texture,
                    range: SubresourceRange::new(0, 1, 0, 1),
                    sync_before: PipelineStage::NONE,
                    sync_after: PipelineStage::TRANSFER,
                    access_before: AccessFlags::NONE,
                    access_after: AccessFlags::TRANSFER_WRITE,
                    layout_before: TextureLayout::Undefined,
                    layout_after: TextureLayout::TransferDstOptimal,
                    flags: BarrierFlags::NONE,
                })])?;
                let bytes_per_row = raw
                    .width
                    .checked_mul(raw.format.bytes_per_pixel() as u32)
                    .ok_or_else(|| {
                        RhiError::InvalidArgument("texture row byte size overflows u32".to_string())
                    })?;
                transfer.copy_buffer_to_texture(BufferTextureCopy {
                    buffer: staging,
                    buffer_offset: 0,
                    bytes_per_row,
                    rows_per_image: raw.height,
                    texture: TextureSubresourceRegion {
                        texture,
                        mip_level: 0,
                        array_layer: 0,
                        origin: TextureOrigin::ZERO,
                        extent: TextureExtent::new(raw.width, raw.height, 1),
                    },
                })?;
                transfer.barrier(&[Barrier::Texture(TextureBarrier {
                    texture,
                    range: SubresourceRange::new(0, 1, 0, 1),
                    sync_before: PipelineStage::TRANSFER,
                    sync_after: PipelineStage::VERTEX_SHADER | PipelineStage::FRAGMENT_SHADER,
                    access_before: AccessFlags::TRANSFER_WRITE,
                    access_after: AccessFlags::SHADER_SAMPLED_READ,
                    layout_before: TextureLayout::TransferDstOptimal,
                    layout_after: TextureLayout::ShaderReadOnlyOptimal,
                    flags: BarrierFlags::NONE,
                })])?;
                transfer.end()?;
            }
            device.end_command_list(list)
        })();
        if let Err(error) = recorded {
            let _ = device.destroy_command_list(list);
            let _ = device.destroy_command_pool(pool);
            return Err(error.into());
        }
        let fence = match device.create_fence() {
            Ok(fence) => fence,
            Err(error) => {
                let _ = device.destroy_command_list(list);
                let _ = device.destroy_command_pool(pool);
                return Err(error.into());
            }
        };
        let waited = (|| -> Result<(), RhiError> {
            device.submit(queue, &[list], Some(fence))?;
            device.wait_fence(fence, 1)
        })();
        cleanup_transfer(device, Some(fence), list, pool);
        waited?;
        let view = device.create_texture_view(TextureViewDesc {
            texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect: TextureAspect::Color,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        })?;
        Ok(view)
    })();
    let _ = device.destroy_buffer(staging);
    result
}

fn cleanup_transfer(
    device: &Device,
    fence: Option<FenceHandle>,
    list: resonate_rhi::CommandListHandle,
    pool: resonate_rhi::CommandPoolHandle,
) {
    if let Some(fence) = fence {
        let _ = device.destroy_fence(fence);
    }
    let _ = device.destroy_command_list(list);
    let _ = device.destroy_command_pool(pool);
}
