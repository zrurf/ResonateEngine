//! Presentation surfaces and swapchains for the validation/null backend.

use crate::device::{Device, validate_texture_desc};
use crate::error::RhiError;
use crate::handles::{SurfaceHandle, SwapchainHandle, TextureHandle};
use crate::state::{DeviceState, SurfaceResource, SwapchainResource, TextureResource};
use crate::sync::{AccessFlags, PipelineStage, TextureLayout, TextureState};
use crate::types::{
    DeviceCaps, QueueKind, TextureDesc, TextureDimension, TextureFormat, TextureUsage,
};

/// Semantic color space of a presentation surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorSpace {
    SrgbNonLinear,
    ExtendedSrgbLinear,
    Hdr10St2084,
    DisplayP3,
}

impl ColorSpace {
    pub const fn is_hdr(self) -> bool {
        matches!(self, Self::Hdr10St2084 | Self::DisplayP3)
    }
}

/// Semantic presentation mode mapped by backends to native present modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PresentMode {
    /// Vertical-sync presentation; the only mode required to be supported.
    Fifo,
    /// Non-tearing mailbox/latest-frame replacement.
    Mailbox,
    /// Immediate presentation that may tear.
    Immediate,
}

/// Alpha/compositing mode for swapchain images.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AlphaMode {
    Opaque,
    Premultiplied,
    Straight,
}

/// Description of a native presentation surface supplied by the platform layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SurfaceDesc {
    /// Opaque native window/layer handle.
    pub native_handle: usize,
    pub width: u32,
    pub height: u32,
}

impl SurfaceDesc {
    pub const fn new(native_handle: usize, width: u32, height: u32) -> Self {
        Self {
            native_handle,
            width,
            height,
        }
    }
}

/// Capabilities of a surface at swapchain creation/recreation time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceCaps {
    pub width: u32,
    pub height: u32,
    pub formats: Vec<TextureFormat>,
    pub color_spaces: Vec<ColorSpace>,
    pub present_modes: Vec<PresentMode>,
    pub min_image_count: u32,
    pub max_image_count: u32,
    pub supports_hdr: bool,
    pub supports_tearing: bool,
}

/// Swapchain creation request.
///
/// Backends may adjust the requested present mode, color space, or image
/// count; the effective configuration is reported by [`SwapchainInfo`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwapchainDesc {
    pub surface: SurfaceHandle,
    pub format: TextureFormat,
    pub color_space: ColorSpace,
    pub image_count: u32,
    pub present_mode: PresentMode,
    pub usage: TextureUsage,
    pub alpha_mode: AlphaMode,
}

impl SwapchainDesc {
    pub fn new(surface: SurfaceHandle) -> Self {
        Self {
            surface,
            format: TextureFormat::Bgra8UnormSrgb,
            color_space: ColorSpace::SrgbNonLinear,
            image_count: 2,
            present_mode: PresentMode::Fifo,
            usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::PRESENT,
            alpha_mode: AlphaMode::Opaque,
        }
    }

    pub fn with_format(mut self, format: TextureFormat) -> Self {
        self.format = format;
        self
    }

    pub fn with_color_space(mut self, color_space: ColorSpace) -> Self {
        self.color_space = color_space;
        self
    }

    pub fn with_image_count(mut self, image_count: u32) -> Self {
        self.image_count = image_count;
        self
    }

    pub fn with_present_mode(mut self, present_mode: PresentMode) -> Self {
        self.present_mode = present_mode;
        self
    }

    pub fn with_usage(mut self, usage: TextureUsage) -> Self {
        self.usage = usage;
        self
    }

    pub fn with_alpha_mode(mut self, alpha_mode: AlphaMode) -> Self {
        self.alpha_mode = alpha_mode;
        self
    }
}

/// Effective swapchain configuration after capability fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwapchainInfo {
    pub width: u32,
    pub height: u32,
    pub format: TextureFormat,
    pub color_space: ColorSpace,
    pub image_count: u32,
    pub present_mode: PresentMode,
    pub usage: TextureUsage,
    pub alpha_mode: AlphaMode,
    pub tearing_supported: bool,
    pub hdr_supported: bool,
    pub fallback_applied: bool,
}

/// Result of acquiring the next swapchain image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcquireResult {
    Acquired {
        image_index: u32,
        texture: TextureHandle,
        suboptimal: bool,
    },
    OutOfDate,
}

/// Result of presenting an acquired swapchain image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentResult {
    Presented,
    Suboptimal,
    OutOfDate,
}

fn surface_caps_for(caps: &DeviceCaps, desc: &SurfaceDesc) -> SurfaceCaps {
    let presentation = caps.presentation;
    let mut formats = vec![
        TextureFormat::Bgra8UnormSrgb,
        TextureFormat::Bgra8Unorm,
        TextureFormat::Rgba8UnormSrgb,
        TextureFormat::Rgba8Unorm,
    ];
    let mut color_spaces = vec![ColorSpace::SrgbNonLinear, ColorSpace::ExtendedSrgbLinear];
    let mut present_modes = vec![PresentMode::Fifo];
    if presentation.mailbox {
        present_modes.push(PresentMode::Mailbox);
    }
    if presentation.immediate {
        present_modes.push(PresentMode::Immediate);
    }
    if presentation.hdr {
        formats.push(TextureFormat::Rgba16Float);
        color_spaces.push(ColorSpace::Hdr10St2084);
        color_spaces.push(ColorSpace::DisplayP3);
    }
    let min_image_count = presentation.min_image_count.max(1);
    let max_image_count = presentation.max_image_count.max(min_image_count);
    SurfaceCaps {
        width: desc.width,
        height: desc.height,
        formats,
        color_spaces,
        present_modes,
        min_image_count,
        max_image_count,
        supports_hdr: presentation.hdr,
        supports_tearing: presentation.tearing,
    }
}

fn resolve_swapchain_config(
    caps: &DeviceCaps,
    surface_caps: &SurfaceCaps,
    desc: &SwapchainDesc,
) -> Result<(SwapchainInfo, TextureDesc), RhiError> {
    if !surface_caps.formats.contains(&desc.format) {
        return Err(RhiError::UnsupportedSwapchainFormat(desc.format));
    }
    if desc.format.is_depth_stencil() {
        return Err(RhiError::InvalidArgument(
            "swapchain format cannot be a depth/stencil format".to_string(),
        ));
    }
    if !desc.usage.contains(TextureUsage::COLOR_ATTACHMENT)
        || !desc.usage.contains(TextureUsage::PRESENT)
    {
        return Err(RhiError::InvalidArgument(
            "swapchain usage must include COLOR_ATTACHMENT and PRESENT".to_string(),
        ));
    }
    let color_space = if surface_caps.color_spaces.contains(&desc.color_space) {
        desc.color_space
    } else {
        ColorSpace::SrgbNonLinear
    };
    let present_mode = match desc.present_mode {
        PresentMode::Fifo => PresentMode::Fifo,
        PresentMode::Mailbox if surface_caps.present_modes.contains(&PresentMode::Mailbox) => {
            PresentMode::Mailbox
        }
        PresentMode::Mailbox => PresentMode::Fifo,
        PresentMode::Immediate if surface_caps.present_modes.contains(&PresentMode::Immediate) => {
            PresentMode::Immediate
        }
        PresentMode::Immediate => PresentMode::Fifo,
    };
    let image_count = desc
        .image_count
        .clamp(surface_caps.min_image_count, surface_caps.max_image_count);
    let fallback_applied = color_space != desc.color_space
        || present_mode != desc.present_mode
        || image_count != desc.image_count;
    let tearing_supported = surface_caps.supports_tearing && present_mode == PresentMode::Immediate;
    let info = SwapchainInfo {
        width: surface_caps.width,
        height: surface_caps.height,
        format: desc.format,
        color_space,
        image_count,
        present_mode,
        usage: desc.usage,
        alpha_mode: desc.alpha_mode,
        tearing_supported,
        hdr_supported: surface_caps.supports_hdr,
        fallback_applied,
    };
    let texture = TextureDesc {
        dimension: TextureDimension::D2,
        width: surface_caps.width,
        height: surface_caps.height,
        depth_or_layers: 1,
        mip_levels: 1,
        sample_count: 1,
        format: desc.format,
        usage: desc.usage,
        memory: crate::MemoryKind::DeviceLocal,
        initial_state: TextureState::new(
            PipelineStage::ALL_COMMANDS,
            AccessFlags::NONE,
            TextureLayout::PresentSrc,
        ),
    };
    validate_texture_desc(caps, &texture)?;
    Ok((info, texture))
}

fn insert_swapchain_images(
    state: &mut DeviceState,
    texture: &TextureDesc,
    image_count: u32,
) -> Vec<TextureHandle> {
    let layouts = vec![texture.initial_state.layout];
    let mut images = Vec::with_capacity(image_count as usize);
    for _ in 0..image_count as usize {
        images.push(state.textures.insert(TextureResource {
            desc: texture.clone(),
            layouts: layouts.clone(),
            swapchain_owned: true,
        }));
    }
    images
}

fn ensure_images_unreferenced(
    state: &DeviceState,
    images: &[TextureHandle],
) -> Result<(), RhiError> {
    for &image in images {
        if state
            .texture_views
            .values()
            .any(|view| view.desc.texture == image)
        {
            return Err(RhiError::ResourceInUse(
                "swapchain image still has texture views",
            ));
        }
    }
    Ok(())
}

impl Device {
    pub fn create_surface(&self, desc: SurfaceDesc) -> Result<SurfaceHandle, RhiError> {
        if desc.width == 0 || desc.height == 0 {
            return Err(RhiError::InvalidArgument(
                "surface dimensions must be greater than zero".to_string(),
            ));
        }
        let max = self.caps().limits.max_texture_2d_size;
        if desc.width > max || desc.height > max {
            return Err(RhiError::InvalidArgument(format!(
                "surface extent {}x{} exceeds device limit {max}",
                desc.width, desc.height
            )));
        }
        let mut state = self.lock_state();
        let handle = state.surfaces.insert(SurfaceResource { desc });
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_surface(handle, &desc)
        {
            state.surfaces.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn surface_desc(&self, surface: SurfaceHandle) -> Result<SurfaceDesc, RhiError> {
        let state = self.lock_state();
        state
            .surfaces
            .get(surface)
            .map(|resource| resource.desc)
            .ok_or(RhiError::InvalidHandle("surface"))
    }

    /// Update a surface's extent after a window resize and mark its swapchains out-of-date.
    pub fn resize_surface(
        &self,
        surface: SurfaceHandle,
        width: u32,
        height: u32,
    ) -> Result<(), RhiError> {
        if width == 0 || height == 0 {
            return Err(RhiError::InvalidArgument(
                "surface dimensions must be greater than zero".to_string(),
            ));
        }
        let max = self.caps().limits.max_texture_2d_size;
        if width > max || height > max {
            return Err(RhiError::InvalidArgument(format!(
                "surface extent {width}x{height} exceeds device limit {max}"
            )));
        }
        let mut state = self.lock_state();
        let resource = state
            .surfaces
            .get_mut(surface)
            .ok_or(RhiError::InvalidHandle("surface"))?;
        resource.desc.width = width;
        resource.desc.height = height;
        for swapchain in state.swapchains.values_mut() {
            if swapchain.desc.surface == surface {
                swapchain.out_of_date = true;
                swapchain.acquired = None;
            }
        }
        Ok(())
    }

    pub fn surface_caps(&self, surface: SurfaceHandle) -> Result<SurfaceCaps, RhiError> {
        let desc = self.surface_desc(surface)?;
        if let Some(backend) = &self.backend_device
            && let Some(caps) = backend.surface_caps(surface, &desc)?
        {
            return Ok(caps);
        }
        Ok(surface_caps_for(&self.caps(), &desc))
    }

    pub fn destroy_surface(&self, surface: SurfaceHandle) -> Result<(), RhiError> {
        let mut state = self.lock_state();
        if state
            .swapchains
            .values()
            .any(|swapchain| swapchain.desc.surface == surface)
        {
            return Err(RhiError::ResourceInUse(
                "surface still has active swapchains",
            ));
        }
        if state.surfaces.get(surface).is_none() {
            return Err(RhiError::InvalidHandle("surface"));
        }
        if let Some(backend) = &self.backend_device {
            backend.destroy_surface(surface)?;
        }
        state
            .surfaces
            .remove(surface)
            .map(|_| ())
            .ok_or(RhiError::InvalidHandle("surface"))
    }

    pub fn create_swapchain(&self, desc: SwapchainDesc) -> Result<SwapchainHandle, RhiError> {
        let mut state = self.lock_state();
        let surface = state
            .surfaces
            .get(desc.surface)
            .ok_or(RhiError::InvalidHandle("surface"))?
            .desc;
        let surface_caps = if let Some(backend) = &self.backend_device {
            backend
                .surface_caps(desc.surface, &surface)?
                .unwrap_or_else(|| surface_caps_for(&self.caps(), &surface))
        } else {
            surface_caps_for(&self.caps(), &surface)
        };
        let (info, texture) = resolve_swapchain_config(&self.caps(), &surface_caps, &desc)?;
        let images = insert_swapchain_images(&mut state, &texture, info.image_count);
        let handle = state.swapchains.insert(SwapchainResource {
            desc: desc.clone(),
            info,
            images: images.clone(),
            acquired: None,
            next_image: 0,
            out_of_date: false,
        });
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_swapchain(handle, &desc, &info, &images)
        {
            state.swapchains.remove(handle);
            for image in images {
                state.textures.remove(image);
            }
            return Err(error);
        }
        Ok(handle)
    }

    pub fn swapchain_desc(&self, swapchain: SwapchainHandle) -> Result<SwapchainDesc, RhiError> {
        let state = self.lock_state();
        state
            .swapchains
            .get(swapchain)
            .map(|resource| resource.desc.clone())
            .ok_or(RhiError::InvalidHandle("swapchain"))
    }

    pub fn swapchain_info(&self, swapchain: SwapchainHandle) -> Result<SwapchainInfo, RhiError> {
        let state = self.lock_state();
        state
            .swapchains
            .get(swapchain)
            .map(|resource| resource.info)
            .ok_or(RhiError::InvalidHandle("swapchain"))
    }

    pub fn swapchain_images(
        &self,
        swapchain: SwapchainHandle,
    ) -> Result<Vec<TextureHandle>, RhiError> {
        let state = self.lock_state();
        state
            .swapchains
            .get(swapchain)
            .map(|resource| resource.images.clone())
            .ok_or(RhiError::InvalidHandle("swapchain"))
    }

    pub fn swapchain_current_image(
        &self,
        swapchain: SwapchainHandle,
    ) -> Result<Option<u32>, RhiError> {
        let state = self.lock_state();
        state
            .swapchains
            .get(swapchain)
            .map(|resource| resource.acquired)
            .ok_or(RhiError::InvalidHandle("swapchain"))
    }

    pub fn acquire_next_image(
        &self,
        swapchain: SwapchainHandle,
    ) -> Result<AcquireResult, RhiError> {
        let mut state = self.lock_state();
        let resource = state
            .swapchains
            .get_mut(swapchain)
            .ok_or(RhiError::InvalidHandle("swapchain"))?;
        if resource.out_of_date {
            return Ok(AcquireResult::OutOfDate);
        }
        if let Some(image_index) = resource.acquired {
            return Err(RhiError::InvalidArgument(format!(
                "swapchain image {image_index} is already acquired and must be presented first"
            )));
        }
        let count = resource.images.len() as u32;
        if count == 0 {
            return Ok(AcquireResult::OutOfDate);
        }
        if let Some(backend) = &self.backend_device
            && let Some(result) = backend.acquire_next_image(swapchain)?
        {
            match result {
                AcquireResult::OutOfDate => {
                    resource.out_of_date = true;
                    resource.acquired = None;
                    return Ok(AcquireResult::OutOfDate);
                }
                AcquireResult::Acquired {
                    image_index,
                    texture,
                    suboptimal,
                } => {
                    if image_index >= count {
                        return Err(RhiError::BackendInitFailed(format!(
                            "backend returned swapchain image index {image_index} out of range {count}"
                        )));
                    }
                    let expected = resource.images[image_index as usize];
                    if texture != expected {
                        return Err(RhiError::BackendInitFailed(format!(
                            "backend returned texture {texture:?} for swapchain image {image_index}, expected {expected:?}"
                        )));
                    }
                    resource.acquired = Some(image_index);
                    resource.next_image = (image_index + 1) % count;
                    return Ok(AcquireResult::Acquired {
                        image_index,
                        texture,
                        suboptimal,
                    });
                }
            }
        }
        let image_index = resource.next_image % count;
        let texture = resource.images[image_index as usize];
        resource.acquired = Some(image_index);
        resource.next_image = (image_index + 1) % count;
        Ok(AcquireResult::Acquired {
            image_index,
            texture,
            suboptimal: false,
        })
    }

    /// Release an acquired swapchain image without presenting it.
    ///
    /// Used to recover from a failed render or present attempt so the
    /// swapchain can acquire a fresh image on the next frame.
    pub fn abandon_swapchain_image(&self, swapchain: SwapchainHandle) -> Result<(), RhiError> {
        let mut state = self.lock_state();
        if state.swapchains.get(swapchain).is_none() {
            return Err(RhiError::InvalidHandle("swapchain"));
        }
        if let Some(backend) = &self.backend_device {
            backend.abandon_swapchain_image(swapchain)?;
        }
        let resource = state
            .swapchains
            .get_mut(swapchain)
            .expect("validated swapchain remains present");
        resource.acquired = None;
        Ok(())
    }

    pub fn present(
        &self,
        queue: crate::QueueHandle,
        swapchain: SwapchainHandle,
        image_index: u32,
    ) -> Result<PresentResult, RhiError> {
        let mut state = self.lock_state();
        let queue_kind = state
            .queue_kind(queue)
            .ok_or(RhiError::InvalidHandle("queue"))?;
        if queue_kind != QueueKind::Graphics {
            return Err(RhiError::InvalidArgument(
                "present requires a graphics queue".to_string(),
            ));
        }
        let image = {
            let resource = state
                .swapchains
                .get(swapchain)
                .ok_or(RhiError::InvalidHandle("swapchain"))?;
            if resource.out_of_date {
                return Ok(PresentResult::OutOfDate);
            }
            match resource.acquired {
                Some(acquired) if acquired == image_index => resource
                    .images
                    .get(image_index as usize)
                    .copied()
                    .ok_or_else(|| {
                        RhiError::InvalidArgument(format!(
                            "swapchain image index {image_index} is out of range"
                        ))
                    })?,
                Some(acquired) => {
                    return Err(RhiError::InvalidArgument(format!(
                        "swapchain image {image_index} is not the acquired image {acquired}"
                    )));
                }
                None => {
                    return Err(RhiError::InvalidArgument(
                        "no swapchain image is currently acquired".to_string(),
                    ));
                }
            }
        };
        let layouts = &state
            .textures
            .get(image)
            .ok_or(RhiError::InvalidHandle("texture"))?
            .layouts;
        if let Some(layout) = layouts
            .iter()
            .copied()
            .find(|&layout| layout != TextureLayout::PresentSrc)
        {
            return Err(RhiError::InvalidResourceState(format!(
                "swapchain image {image_index} must be in PresentSrc layout before present (found {layout:?})"
            )));
        }
        let backend_result = if let Some(backend) = &self.backend_device {
            backend.present(queue, swapchain, image_index)?
        } else {
            None
        };
        let resource = state
            .swapchains
            .get_mut(swapchain)
            .expect("validated swapchain remains present");
        resource.acquired = None;
        match backend_result {
            Some(PresentResult::OutOfDate) => {
                resource.out_of_date = true;
                Ok(PresentResult::OutOfDate)
            }
            Some(result) => Ok(result),
            None => Ok(PresentResult::Presented),
        }
    }

    /// Mark a swapchain out-of-date, simulating resize or surface loss.
    pub fn invalidate_swapchain(&self, swapchain: SwapchainHandle) -> Result<(), RhiError> {
        let mut state = self.lock_state();
        let resource = state
            .swapchains
            .get_mut(swapchain)
            .ok_or(RhiError::InvalidHandle("swapchain"))?;
        resource.out_of_date = true;
        resource.acquired = None;
        Ok(())
    }

    /// Rebuild a swapchain's images with a new effective configuration.
    pub fn recreate_swapchain(
        &self,
        swapchain: SwapchainHandle,
        desc: SwapchainDesc,
    ) -> Result<SwapchainInfo, RhiError> {
        let mut state = self.lock_state();
        let old_surface = state
            .swapchains
            .get(swapchain)
            .ok_or(RhiError::InvalidHandle("swapchain"))?
            .desc
            .surface;
        if old_surface != desc.surface {
            return Err(RhiError::InvalidArgument(
                "recreate_swapchain must keep the same surface".to_string(),
            ));
        }
        let surface = state
            .surfaces
            .get(desc.surface)
            .ok_or(RhiError::InvalidHandle("surface"))?
            .desc;
        let surface_caps = if let Some(backend) = &self.backend_device {
            backend
                .surface_caps(desc.surface, &surface)?
                .unwrap_or_else(|| surface_caps_for(&self.caps(), &surface))
        } else {
            surface_caps_for(&self.caps(), &surface)
        };
        let (info, texture) = resolve_swapchain_config(&self.caps(), &surface_caps, &desc)?;
        let old_images = state
            .swapchains
            .get(swapchain)
            .expect("validated swapchain remains present")
            .images
            .clone();
        ensure_images_unreferenced(&state, &old_images)?;
        let images = insert_swapchain_images(&mut state, &texture, info.image_count);
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.recreate_swapchain(swapchain, &desc, &info, &images)
        {
            for image in images {
                state.textures.remove(image);
            }
            return Err(error);
        }
        for image in old_images {
            state.textures.remove(image);
        }
        let resource = state
            .swapchains
            .get_mut(swapchain)
            .expect("validated swapchain remains present");
        resource.desc = desc;
        resource.info = info;
        resource.images = images;
        resource.acquired = None;
        resource.next_image = 0;
        resource.out_of_date = false;
        Ok(info)
    }

    pub fn destroy_swapchain(&self, swapchain: SwapchainHandle) -> Result<(), RhiError> {
        let mut state = self.lock_state();
        let images = state
            .swapchains
            .get(swapchain)
            .ok_or(RhiError::InvalidHandle("swapchain"))?
            .images
            .clone();
        ensure_images_unreferenced(&state, &images)?;
        if let Some(backend) = &self.backend_device {
            backend.destroy_swapchain(swapchain)?;
        }
        for image in images {
            state.textures.remove(image);
        }
        state
            .swapchains
            .remove(swapchain)
            .map(|_| ())
            .ok_or(RhiError::InvalidHandle("swapchain"))
    }
}
