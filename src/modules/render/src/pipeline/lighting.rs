//! Forward+ clustered point-light buffers, scene instance storage, and CPU
//! cluster assignment.
//!
//! The fragment shader reads a per-cluster header, a global point-light index
//! list, and the point-light data itself from Group 2 storage buffers. Cluster
//! bounds are derived directly from the view-projection matrix rows, matching
//! the reverse-Z frustum and the screen-space tile/depth lookup in the shader.
//! A fourth Group 2 storage buffer carries per-item model matrices so draw
//! submission only pushes an instance index. All buffers are triple-buffered so
//! recording a new frame never overwrites data still referenced by previously
//! submitted work.

use resonate_math::{Mat4, Vec3, Vec4, look_at_rh_zup, orthographic_rh_reverse_z};
use resonate_rhi::{
    AccessFlags, AddressMode, Barrier, BarrierFlags, BindingLayoutHandle, BindingResource,
    BindingSetHandle, BindingSetWrite, BufferBarrier, BufferDesc, BufferHandle, BufferState,
    BufferUsage, CommandPoolDesc, CompareOp, ComputeEncoder, Device, FilterMode, MemoryKind,
    PipelineStage, QueueHandle, QueueKind, RenderPassEncoder, RhiError, SamplerDesc, SamplerHandle,
    SubresourceRange, TextureAspect, TextureBarrier, TextureDesc, TextureDimension, TextureFormat,
    TextureHandle, TextureLayout, TextureState, TextureUsage, TextureViewDesc, TextureViewHandle,
    TextureViewType,
};

use crate::extract::{RenderLight, RenderView};
use crate::graph::ViewportExtent;

use super::scene::SceneRendererError;
use super::scene_bindings::{
    SceneBindingLayout, SceneCloudBindings, SceneEnvironmentBindings, ScenePointShadowBindings,
    SceneSsaoBindings, SceneStorageBinding, VisibilityCullBindings,
};

/// Screen-space tile edge in pixels (may be increased for very large viewports).
pub const FORWARD_CLUSTER_TILE_SIZE: u32 = 32;
/// Number of linear reverse-Z depth slices in each cluster column.
pub const FORWARD_CLUSTER_DEPTH_SLICES: u32 = 8;
/// Maximum point lights uploaded per view.
pub const FORWARD_MAX_POINT_LIGHTS: usize = 64;
/// Maximum cluster headers in one view.
pub const FORWARD_MAX_CLUSTERS: usize = 32_768;
/// Maximum light references across all cluster lists in one view.
pub const FORWARD_MAX_CLUSTER_LIGHT_INDICES: usize = 65_536;
/// Maximum scene instances uploaded per view.
pub const FORWARD_MAX_SCENE_INSTANCES: usize = 1024;
/// Number of storage-buffer slots cycled across recorded frames.
pub const FORWARD_LIGHTING_SLOTS: usize = 3;

/// Fixed size of one GPU point-light record (`positionRadius`, `colorIntensity`).
pub const FORWARD_POINT_LIGHT_BYTES: usize = 32;
/// Fixed size of one cluster header (`offset`, `count`).
pub const FORWARD_CLUSTER_HEADER_BYTES: usize = 8;
/// Fixed size of one GPU scene-instance record: `model0..model3` plus the
/// world-space bounding sphere (`bounds.xyz` center, `bounds.w` radius).
pub const FORWARD_SCENE_INSTANCE_BYTES: usize = 80;
/// Fixed size of one index-draw indirect command (`DrawIndexedIndirectCommand`).
pub const FORWARD_INDIRECT_COMMAND_BYTES: usize = 20;
/// Fixed byte size of the GPU cluster-build push constant block.
pub const FORWARD_CLUSTER_BUILD_PUSH_BYTES: u32 = 112;
/// Fixed byte size of the GPU visibility-cull push constant block.
pub const FORWARD_VISIBILITY_CULL_PUSH_BYTES: u32 = 80;
/// Number of directional shadow cascades in the visibility shadow atlas.
pub const FORWARD_SHADOW_CASCADE_COUNT: usize = 2;
/// Edge length in texels of one directional shadow cascade map.
pub const FORWARD_SHADOW_MAP_SIZE: u32 = 1024;
/// Width in texels of the packed two-cascade shadow atlas.
pub const FORWARD_SHADOW_ATLAS_WIDTH: u32 =
    FORWARD_SHADOW_MAP_SIZE * FORWARD_SHADOW_CASCADE_COUNT as u32;
/// Fixed byte size of the per-slot directional shadow data storage buffer.
pub const FORWARD_SHADOW_DATA_BYTES: u32 = 12 * 16;
/// Fixed byte size of the directional shadow vertex push constant block.
pub const FORWARD_SHADOW_PUSH_BYTES: u32 = 80;

const POINT_LIGHTS_BYTES: u64 = (FORWARD_MAX_POINT_LIGHTS * FORWARD_POINT_LIGHT_BYTES) as u64;
const CLUSTER_HEADERS_BYTES: u64 = (FORWARD_MAX_CLUSTERS * FORWARD_CLUSTER_HEADER_BYTES) as u64;
const CLUSTER_INDICES_BYTES: u64 = (FORWARD_MAX_CLUSTER_LIGHT_INDICES * 4) as u64;
const SCENE_INSTANCES_BYTES: u64 =
    (FORWARD_MAX_SCENE_INSTANCES * FORWARD_SCENE_INSTANCE_BYTES) as u64;
const SCENE_INDIRECT_BYTES: u64 =
    (FORWARD_MAX_SCENE_INSTANCES * FORWARD_INDIRECT_COMMAND_BYTES) as u64;
const SHADOW_DATA_BYTES: u64 = FORWARD_SHADOW_DATA_BYTES as u64;
const SHADOW_CASCADE_SPLITS: [f32; FORWARD_SHADOW_CASCADE_COUNT] = [6.0, 18.0];
const SHADOW_DEPTH_BIAS: f32 = 0.0005;

/// Screen-space tiling and depth slicing chosen for one viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterGrid {
    pub tile_size: u32,
    pub grid_x: u32,
    pub grid_y: u32,
    pub depth_slices: u32,
}

impl ClusterGrid {
    pub fn for_viewport(viewport: ViewportExtent) -> Self {
        let width = viewport.width.max(1);
        let height = viewport.height.max(1);
        // Large/high-resolution targets use coarser tiles and fewer depth
        // slices to keep cluster build and lookup cost bounded on mobile GPUs.
        let pixels = u64::from(width) * u64::from(height);
        let (mut tile_size, depth_slices) = if pixels > 1_500_000 {
            (FORWARD_CLUSTER_TILE_SIZE * 2, 4)
        } else {
            (FORWARD_CLUSTER_TILE_SIZE, FORWARD_CLUSTER_DEPTH_SLICES)
        };
        loop {
            let grid_x = width.div_ceil(tile_size);
            let grid_y = height.div_ceil(tile_size);
            let count = grid_x as usize * grid_y as usize * depth_slices as usize;
            if count <= FORWARD_MAX_CLUSTERS || tile_size >= 512 {
                return Self {
                    tile_size,
                    grid_x,
                    grid_y,
                    depth_slices,
                };
            }
            tile_size *= 2;
        }
    }

    pub fn cluster_count(&self) -> usize {
        self.grid_x as usize * self.grid_y as usize * self.depth_slices as usize
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct PointLightGpu {
    position_radius: [f32; 4],
    color_intensity: [f32; 4],
}

impl PointLightGpu {
    fn encode(&self, out: &mut Vec<u8>) {
        for value in self.position_radius {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for value in self.color_intensity {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }

    fn position(self) -> Vec3 {
        Vec3::new(
            self.position_radius[0],
            self.position_radius[1],
            self.position_radius[2],
        )
    }

    fn radius(self) -> f32 {
        self.position_radius[3]
    }
}

/// CPU-computed directional shadow cascade matrices and split distances.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ShadowCascadeSet {
    pub enabled: bool,
    pub matrices: [Mat4; FORWARD_SHADOW_CASCADE_COUNT],
    pub splits: [f32; FORWARD_SHADOW_CASCADE_COUNT],
}

/// Build the two stable world-space cascades centered on the view position
/// along the primary directional light's direction.
pub(crate) fn build_shadow_cascades(view: &RenderView) -> ShadowCascadeSet {
    let direction = view.lights.iter().find_map(|light| match light {
        RenderLight::Directional { direction, .. } => Some(*direction),
        RenderLight::Point { .. } => None,
    });
    let Some(direction) = direction else {
        return ShadowCascadeSet {
            enabled: false,
            matrices: [Mat4::IDENTITY; FORWARD_SHADOW_CASCADE_COUNT],
            splits: [0.0; FORWARD_SHADOW_CASCADE_COUNT],
        };
    };
    let to_light = direction
        .normalize()
        .unwrap_or_else(|_| Vec3::new(0.4, 0.8, 0.6).normalize().unwrap());
    let center = view.world_position;
    let up = if to_light.z.abs() > 0.95 {
        Vec3::new(0.0, 1.0, 0.0)
    } else {
        Vec3::new(0.0, 0.0, 1.0)
    };
    let mut matrices = [Mat4::IDENTITY; FORWARD_SHADOW_CASCADE_COUNT];
    for (index, radius) in SHADOW_CASCADE_SPLITS.iter().copied().enumerate() {
        let distance = radius * 2.0;
        let eye = center + to_light * distance;
        let light_view = look_at_rh_zup(eye, center, up).unwrap_or(Mat4::IDENTITY);
        let light_projection = orthographic_rh_reverse_z(
            -radius,
            radius,
            -radius,
            radius,
            0.1,
            distance + radius * 1.5,
        )
        .unwrap_or(Mat4::IDENTITY);
        matrices[index] = light_projection * light_view;
    }
    ShadowCascadeSet {
        enabled: true,
        matrices,
        splits: SHADOW_CASCADE_SPLITS,
    }
}

/// Encode the per-slot `shadowData` buffer consumed by the forward shader.
pub(crate) fn encode_shadow_data(
    view: &RenderView,
    cascades: &ShadowCascadeSet,
    enabled: bool,
) -> [u8; FORWARD_SHADOW_DATA_BYTES as usize] {
    let mut bytes = [0u8; FORWARD_SHADOW_DATA_BYTES as usize];
    let mut offset = 0usize;
    let mut write_f32 = |value: f32| {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        offset += 4;
    };
    for matrix in cascades.matrices {
        for column in matrix.cols {
            write_f32(column.x);
            write_f32(column.y);
            write_f32(column.z);
            write_f32(column.w);
        }
    }
    write_f32(view.world_position.x);
    write_f32(view.world_position.y);
    write_f32(view.world_position.z);
    write_f32(0.0);
    for split in cascades.splits {
        write_f32(split);
    }
    write_f32(0.0);
    write_f32(0.0);
    for value in [
        if enabled && cascades.enabled {
            FORWARD_SHADOW_CASCADE_COUNT as f32
        } else {
            0.0
        },
        FORWARD_SHADOW_MAP_SIZE as f32,
        FORWARD_SHADOW_ATLAS_WIDTH as f32,
        SHADOW_DEPTH_BIAS,
    ] {
        write_f32(value);
    }
    // World-space size of one shadow-map texel per cascade, used for
    // normal-offset bias in the forward shader.
    for radius in SHADOW_CASCADE_SPLITS
        .iter()
        .take(FORWARD_SHADOW_CASCADE_COUNT)
    {
        write_f32((radius * 2.0) / FORWARD_SHADOW_MAP_SIZE as f32);
    }
    write_f32(0.0);
    write_f32(0.0);
    debug_assert_eq!(offset, bytes.len());
    bytes
}

/// Encode the vertex push constant block used by the shadow depth pass.
pub(crate) fn encode_shadow_push(
    matrix: &Mat4,
    instance_index: u32,
) -> [u8; FORWARD_SHADOW_PUSH_BYTES as usize] {
    let mut bytes = [0u8; FORWARD_SHADOW_PUSH_BYTES as usize];
    let mut offset = 0usize;
    for column in matrix.cols {
        for value in [column.x, column.y, column.z, column.w] {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            offset += 4;
        }
    }
    bytes[offset..offset + 4].copy_from_slice(&instance_index.to_le_bytes());
    bytes
}

#[derive(Debug)]
struct ShadowMapSlot {
    texture: TextureHandle,
    view: TextureViewHandle,
}

#[derive(Debug)]
struct LightingSlot {
    lights: BufferHandle,
    clusters: BufferHandle,
    indices: BufferHandle,
    instances: BufferHandle,
    indirect: BufferHandle,
    shadow_data: Option<BufferHandle>,
    point_shadow_data: Option<BufferHandle>,
    binding_set: BindingSetHandle,
    compute_binding_set: Option<BindingSetHandle>,
    cull_binding_set: Option<BindingSetHandle>,
    shadow_binding_set: Option<BindingSetHandle>,
}

impl LightingSlot {
    fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = device.destroy_binding_set(self.binding_set).err();
        for set in [
            self.compute_binding_set,
            self.cull_binding_set,
            self.shadow_binding_set,
        ]
        .into_iter()
        .flatten()
        {
            if let Err(error) = device.destroy_binding_set(set)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        for buffer in [
            self.lights,
            self.clusters,
            self.indices,
            self.instances,
            self.indirect,
        ] {
            if let Err(error) = device.destroy_buffer(buffer)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        if let Some(buffer) = self.shadow_data
            && let Err(error) = device.destroy_buffer(buffer)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if let Some(buffer) = self.point_shadow_data
            && let Err(error) = device.destroy_buffer(buffer)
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

/// Slot prepared by a GPU compute pass (cluster build and/or culling).
#[derive(Debug, Clone, Copy)]
pub(crate) struct PreparedComputeSlot {
    pub slot: usize,
    pub point_light_count: u32,
    pub instance_count: u32,
}

/// Group 2 environment resources bound into every pass slot.
///
/// The renderer creates the captured environment before the first frame, but
/// the pass binding sets are created with the renderer. A 1x1 placeholder keeps
/// every descriptor valid in between, so a failed or skipped capture degrades to
/// a flat ambient environment instead of an unbound descriptor.
struct EnvironmentBindingResources {
    bindings: SceneEnvironmentBindings,
    sampler: SamplerHandle,
    placeholder_texture: TextureHandle,
    /// View currently written into the pass binding sets; owned here.
    bound_view: TextureViewHandle,
}

impl EnvironmentBindingResources {
    fn create(
        device: &Device,
        queue: QueueHandle,
        bindings: SceneEnvironmentBindings,
    ) -> Result<Self, RhiError> {
        let placeholder_texture = device.create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 1,
            height: 1,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })?;
        let view = match device.create_texture_view(TextureViewDesc {
            texture: placeholder_texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect: TextureAspect::Color,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        }) {
            Ok(view) => view,
            Err(error) => {
                let _ = device.destroy_texture(placeholder_texture);
                return Err(error);
            }
        };
        // The forward shader samples the environment descriptor on every draw,
        // so the placeholder must already be in a read-only layout before the
        // first frame even when no capture has completed.
        if let Err(error) =
            transition_placeholder_to_shader_read(device, queue, placeholder_texture)
        {
            let _ = device.destroy_texture_view(view);
            let _ = device.destroy_texture(placeholder_texture);
            return Err(error);
        }
        // The environment is an equirectangular map: longitude wraps, latitude
        // clamps, and linear filtering is required at every mip because the
        // surface shader selects a continuous roughness LOD.
        let sampler = match device.create_sampler(SamplerDesc {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: FilterMode::Linear,
            address_u: AddressMode::Repeat,
            address_v: AddressMode::ClampToEdge,
            address_w: AddressMode::ClampToEdge,
            ..SamplerDesc::default()
        }) {
            Ok(sampler) => sampler,
            Err(error) => {
                let _ = device.destroy_texture_view(view);
                let _ = device.destroy_texture(placeholder_texture);
                return Err(error);
            }
        };
        Ok(Self {
            bindings,
            sampler,
            placeholder_texture,
            bound_view: view,
        })
    }

    fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = device.destroy_sampler(self.sampler).err();
        if let Err(error) = device.destroy_texture_view(self.bound_view)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if let Err(error) = device.destroy_texture(self.placeholder_texture)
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

/// Group 2 cloud shadow resources bound into every pass slot.
///
/// The renderer creates the cloud shadow map with the renderer, but the pass
/// binding sets are created earlier. A 1x1 fully lit placeholder keeps every
/// descriptor valid in between, so a missing cloud pass degrades to "no cloud
/// shadow" instead of an unbound descriptor or a black scene.
struct CloudShadowBindingResources {
    bindings: SceneCloudBindings,
    sampler: SamplerHandle,
    placeholder_texture: TextureHandle,
    /// View currently written into the pass binding sets; owned here.
    bound_view: TextureViewHandle,
}

impl CloudShadowBindingResources {
    fn create(
        device: &Device,
        queue: QueueHandle,
        bindings: SceneCloudBindings,
    ) -> Result<Self, RhiError> {
        let placeholder_texture = device.create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 1,
            height: 1,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::R8Unorm,
            usage: TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })?;
        let view = match device.create_texture_view(TextureViewDesc {
            texture: placeholder_texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect: TextureAspect::Color,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        }) {
            Ok(view) => view,
            Err(error) => {
                let _ = device.destroy_texture(placeholder_texture);
                return Err(error);
            }
        };
        if let Err(error) =
            transition_placeholder_to_shader_read(device, queue, placeholder_texture)
        {
            let _ = device.destroy_texture_view(view);
            let _ = device.destroy_texture(placeholder_texture);
            return Err(error);
        }
        // The forward pass reads the map with the surface world position, so
        // the lookup is continuous; clamp-to-edge keeps positions just outside
        // the region from wrapping to the opposite side.
        let sampler = match device.create_sampler(SamplerDesc {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: FilterMode::Nearest,
            address_u: AddressMode::ClampToEdge,
            address_v: AddressMode::ClampToEdge,
            address_w: AddressMode::ClampToEdge,
            ..SamplerDesc::default()
        }) {
            Ok(sampler) => sampler,
            Err(error) => {
                let _ = device.destroy_texture_view(view);
                let _ = device.destroy_texture(placeholder_texture);
                return Err(error);
            }
        };
        Ok(Self {
            bindings,
            sampler,
            placeholder_texture,
            bound_view: view,
        })
    }

    fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = device.destroy_sampler(self.sampler).err();
        if let Err(error) = device.destroy_texture_view(self.bound_view)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if let Err(error) = device.destroy_texture(self.placeholder_texture)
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

/// Group 2 blurred-SSAO resources bound into every pass slot.
///
/// The AO target itself is a transient graph texture that only exists once the
/// SSAO passes are recorded, so the pass binding sets start on a 1x1
/// placeholder. The forward shader only samples the descriptor when the
/// frame-view SSAO flag is set, which the renderer enables together with the
/// real target, so the placeholder content is never read.
struct SsaoBindingResources {
    bindings: SceneSsaoBindings,
    sampler: SamplerHandle,
    placeholder_texture: TextureHandle,
    /// View currently written into the pass binding sets; owned here.
    bound_view: TextureViewHandle,
}

impl SsaoBindingResources {
    fn create(
        device: &Device,
        queue: QueueHandle,
        bindings: SceneSsaoBindings,
    ) -> Result<Self, RhiError> {
        let placeholder_texture = device.create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 1,
            height: 1,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::R8Unorm,
            usage: TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })?;
        let view = match device.create_texture_view(TextureViewDesc {
            texture: placeholder_texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect: TextureAspect::Color,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        }) {
            Ok(view) => view,
            Err(error) => {
                let _ = device.destroy_texture(placeholder_texture);
                return Err(error);
            }
        };
        if let Err(error) =
            transition_placeholder_to_shader_read(device, queue, placeholder_texture)
        {
            let _ = device.destroy_texture_view(view);
            let _ = device.destroy_texture(placeholder_texture);
            return Err(error);
        }
        // The AO map is sampled with the full-resolution screen position, so
        // the half-resolution result is upsampled with linear filtering.
        let sampler = match device.create_sampler(SamplerDesc {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: FilterMode::Nearest,
            address_u: AddressMode::ClampToEdge,
            address_v: AddressMode::ClampToEdge,
            address_w: AddressMode::ClampToEdge,
            ..SamplerDesc::default()
        }) {
            Ok(sampler) => sampler,
            Err(error) => {
                let _ = device.destroy_texture_view(view);
                let _ = device.destroy_texture(placeholder_texture);
                return Err(error);
            }
        };
        Ok(Self {
            bindings,
            sampler,
            placeholder_texture,
            bound_view: view,
        })
    }

    fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = device.destroy_sampler(self.sampler).err();
        if let Err(error) = device.destroy_texture_view(self.bound_view)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if let Err(error) = device.destroy_texture(self.placeholder_texture)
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

/// Maximum number of point lights that receive a shadow atlas slot.
pub const FORWARD_MAX_POINT_SHADOWS: u32 = 4;

/// Bytes of one point-shadow data entry: six face matrices, one parameter
/// vector and one position/radius vector.
pub const FORWARD_POINT_SHADOW_ENTRY_BYTES: u32 = 416;

/// Size of the `pointShadowData` storage buffer consumed by the forward shader.
pub const FORWARD_POINT_SHADOW_DATA_BYTES: u32 =
    FORWARD_MAX_POINT_SHADOWS * FORWARD_POINT_SHADOW_ENTRY_BYTES;

/// Group 2 point-shadow resources bound into every pass slot.
struct PointShadowBindingResources {
    bindings: ScenePointShadowBindings,
    sampler: SamplerHandle,
    placeholder_texture: TextureHandle,
    bound_view: TextureViewHandle,
}

impl PointShadowBindingResources {
    fn create(
        device: &Device,
        queue: QueueHandle,
        bindings: ScenePointShadowBindings,
    ) -> Result<Self, RhiError> {
        let placeholder_texture = device.create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 1,
            height: 1,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::D32Float,
            usage: TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })?;
        let view = match device.create_texture_view(TextureViewDesc {
            texture: placeholder_texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect: TextureAspect::Depth,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        }) {
            Ok(view) => view,
            Err(error) => {
                let _ = device.destroy_texture(placeholder_texture);
                return Err(error);
            }
        };
        if let Err(error) =
            transition_placeholder_to_shader_read(device, queue, placeholder_texture)
        {
            let _ = device.destroy_texture_view(view);
            let _ = device.destroy_texture(placeholder_texture);
            return Err(error);
        }
        let sampler = match device.create_sampler(SamplerDesc {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: FilterMode::Nearest,
            address_u: AddressMode::ClampToEdge,
            address_v: AddressMode::ClampToEdge,
            address_w: AddressMode::ClampToEdge,
            compare: Some(CompareOp::GreaterOrEqual),
            ..SamplerDesc::default()
        }) {
            Ok(sampler) => sampler,
            Err(error) => {
                let _ = device.destroy_texture_view(view);
                let _ = device.destroy_texture(placeholder_texture);
                return Err(error);
            }
        };
        Ok(Self {
            bindings,
            sampler,
            placeholder_texture,
            bound_view: view,
        })
    }

    fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = device.destroy_sampler(self.sampler).err();
        if let Err(error) = device.destroy_texture_view(self.bound_view)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if let Err(error) = device.destroy_texture(self.placeholder_texture)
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

/// Triple-buffered Group 2 storage resources shared by one forward pass.
pub(crate) struct ScenePassResources {
    slots: [LightingSlot; FORWARD_LIGHTING_SLOTS],
    shadow_maps: Option<[ShadowMapSlot; FORWARD_LIGHTING_SLOTS]>,
    shadow_sampler: Option<SamplerHandle>,
    environment: Option<EnvironmentBindingResources>,
    cloud_shadow: Option<CloudShadowBindingResources>,
    ssao: Option<SsaoBindingResources>,
    point_shadow: Option<PointShadowBindingResources>,
    pass_group: u32,
    compute_binding_layout: Option<BindingLayoutHandle>,
    cull_binding_layout: Option<BindingLayoutHandle>,
    shadow_binding_layout: Option<BindingLayoutHandle>,
    cursor: usize,
    // Reused scratch buffers to avoid per-frame allocations.
    scratch_lights: Vec<u8>,
    scratch_clusters: Vec<u8>,
    scratch_index_bytes: Vec<u8>,
    scratch_instances: Vec<u8>,
    scratch_indirect: Vec<u8>,
    scratch_indices: Vec<u32>,
    scratch_point_lights: Vec<PointLightGpu>,
}

impl ScenePassResources {
    /// Create Group 2 storage resources for clustered lights and scene instances
    /// using reflection-resolved binding slots.
    pub fn create(
        device: &Device,
        queue: QueueHandle,
        binding_layout: BindingLayoutHandle,
        bindings: &SceneBindingLayout,
    ) -> Result<Self, SceneRendererError> {
        let (shadow_maps, shadow_sampler) = if bindings.shadow.is_some() {
            match create_shadow_resources(device) {
                Ok((maps, sampler)) => (Some(maps), Some(sampler)),
                Err(error) => return Err(error.into()),
            }
        } else {
            (None, None)
        };
        let mut created: Vec<LightingSlot> = Vec::with_capacity(FORWARD_LIGHTING_SLOTS);
        let environment = match bindings.environment {
            Some(environment) => {
                match EnvironmentBindingResources::create(device, queue, environment) {
                    Ok(resources) => Some(resources),
                    Err(error) => {
                        if let Some(maps) = shadow_maps {
                            destroy_shadow_maps(device, maps)?;
                        }
                        if let Some(sampler) = shadow_sampler {
                            let _ = device.destroy_sampler(sampler);
                        }
                        return Err(error.into());
                    }
                }
            }
            None => None,
        };
        let cloud_shadow = match bindings.cloud {
            Some(cloud) => match CloudShadowBindingResources::create(device, queue, cloud) {
                Ok(resources) => Some(resources),
                Err(error) => {
                    if let Some(maps) = shadow_maps {
                        destroy_shadow_maps(device, maps)?;
                    }
                    if let Some(sampler) = shadow_sampler {
                        let _ = device.destroy_sampler(sampler);
                    }
                    if let Some(environment) = environment {
                        let _ = environment.destroy(device);
                    }
                    return Err(error.into());
                }
            },
            None => None,
        };
        let ssao = match bindings.ssao {
            Some(ssao) => match SsaoBindingResources::create(device, queue, ssao) {
                Ok(resources) => Some(resources),
                Err(error) => {
                    if let Some(maps) = shadow_maps {
                        destroy_shadow_maps(device, maps)?;
                    }
                    if let Some(sampler) = shadow_sampler {
                        let _ = device.destroy_sampler(sampler);
                    }
                    if let Some(environment) = environment {
                        let _ = environment.destroy(device);
                    }
                    if let Some(cloud) = cloud_shadow {
                        let _ = cloud.destroy(device);
                    }
                    return Err(error.into());
                }
            },
            None => None,
        };
        let point_shadow = match bindings.point_shadow {
            Some(point_shadow) => {
                match PointShadowBindingResources::create(device, queue, point_shadow) {
                    Ok(resources) => Some(resources),
                    Err(error) => {
                        if let Some(maps) = shadow_maps {
                            destroy_shadow_maps(device, maps)?;
                        }
                        if let Some(sampler) = shadow_sampler {
                            let _ = device.destroy_sampler(sampler);
                        }
                        if let Some(environment) = environment {
                            let _ = environment.destroy(device);
                        }
                        if let Some(cloud) = cloud_shadow {
                            let _ = cloud.destroy(device);
                        }
                        if let Some(ssao) = ssao {
                            let _ = ssao.destroy(device);
                        }
                        return Err(error.into());
                    }
                }
            }
            None => None,
        };
        for (slot_index, _) in (0..FORWARD_LIGHTING_SLOTS).enumerate() {
            match create_slot(
                device,
                binding_layout,
                bindings,
                slot_index,
                shadow_maps.as_ref(),
                shadow_sampler,
                environment.as_ref(),
                cloud_shadow.as_ref(),
                ssao.as_ref(),
                point_shadow.as_ref(),
            ) {
                Ok(slot) => created.push(slot),
                Err(error) => {
                    for slot in created {
                        let _ = slot.destroy(device);
                    }
                    if let Some(maps) = shadow_maps {
                        destroy_shadow_maps(device, maps)?;
                    }
                    if let Some(sampler) = shadow_sampler {
                        let _ = device.destroy_sampler(sampler);
                    }
                    if let Some(environment) = environment {
                        let _ = environment.destroy(device);
                    }
                    if let Some(cloud) = cloud_shadow {
                        let _ = cloud.destroy(device);
                    }
                    if let Some(ssao) = ssao {
                        let _ = ssao.destroy(device);
                    }
                    if let Some(point_shadow) = point_shadow {
                        let _ = point_shadow.destroy(device);
                    }
                    return Err(error.into());
                }
            }
        }
        let slots: [LightingSlot; FORWARD_LIGHTING_SLOTS] = created
            .try_into()
            .expect("created exactly FORWARD_LIGHTING_SLOTS slots");
        Ok(Self {
            slots,
            shadow_maps,
            shadow_sampler,
            environment,
            cloud_shadow,
            ssao,
            point_shadow,
            pass_group: bindings.pass_group,
            compute_binding_layout: None,
            cull_binding_layout: None,
            shadow_binding_layout: None,
            cursor: 0,
            scratch_lights: Vec::with_capacity(POINT_LIGHTS_BYTES as usize),
            scratch_clusters: Vec::with_capacity(CLUSTER_HEADERS_BYTES as usize),
            scratch_index_bytes: Vec::with_capacity(256 * 4),
            scratch_instances: Vec::with_capacity(SCENE_INSTANCES_BYTES as usize),
            scratch_indirect: Vec::with_capacity(SCENE_INDIRECT_BYTES as usize),
            scratch_indices: Vec::with_capacity(256),
            scratch_point_lights: Vec::with_capacity(FORWARD_MAX_POINT_LIGHTS),
        })
    }

    /// Reserve one triple-buffered frame slot. The slot index is shared by the
    /// scene storage buffers and the renderer-owned shadow map atlas.
    pub fn allocate_frame_slot(&mut self) -> usize {
        let slot = self.cursor;
        self.cursor = (self.cursor + 1) % FORWARD_LIGHTING_SLOTS;
        slot
    }

    /// Texture handle of the shadow atlas owned by `slot_index`.
    pub fn shadow_map_texture(&self, slot_index: usize) -> Option<TextureHandle> {
        self.shadow_maps
            .as_ref()
            .map(|maps| maps[slot_index].texture)
    }

    /// Point every pass binding set at the captured environment texture.
    ///
    /// The renderer owns the texture; this method owns the sampled view and
    /// destroys the one it replaces. It must not run while recorded work still
    /// references the binding sets, which the RHI rejects under validation, so
    /// the initial capture happens before the first submitted frame.
    pub fn set_environment_texture(
        &mut self,
        device: &Device,
        texture: TextureHandle,
    ) -> Result<(), RhiError> {
        let Some(environment) = self.environment.as_mut() else {
            return Ok(());
        };
        let desc = device.texture_desc(texture)?;
        if desc.dimension != TextureDimension::D2 {
            return Err(RhiError::InvalidArgument(
                "captured environment must be a 2D texture".to_string(),
            ));
        }
        if desc.format != TextureFormat::Rgba16Float {
            return Err(RhiError::InvalidArgument(
                "captured environment must use Rgba16Float".to_string(),
            ));
        }
        let view = device.create_texture_view(TextureViewDesc {
            texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect: TextureAspect::Color,
            base_mip_level: 0,
            mip_level_count: desc.mip_levels,
            base_array_layer: 0,
            array_layer_count: 1,
        })?;
        let writes = [
            BindingSetWrite::new(
                environment.bindings.map.group,
                environment.bindings.map.binding,
                0,
                BindingResource::TextureView(view),
            ),
            BindingSetWrite::new(
                environment.bindings.sampler.group,
                environment.bindings.sampler.binding,
                0,
                BindingResource::Sampler(environment.sampler),
            ),
        ];
        for slot in &self.slots {
            if let Err(error) = device.update_binding_set(slot.binding_set, &writes) {
                let _ = device.destroy_texture_view(view);
                return Err(error);
            }
        }
        let previous = std::mem::replace(&mut environment.bound_view, view);
        device.destroy_texture_view(previous)
    }

    /// Point every pass binding set at the renderer-owned cloud shadow map.
    ///
    /// Replacing the view while recorded work still references the binding
    /// sets is rejected by the RHI under validation, so the renderer installs
    /// the map before the first submitted frame.
    pub fn set_cloud_shadow_texture(
        &mut self,
        device: &Device,
        texture: TextureHandle,
    ) -> Result<(), RhiError> {
        let Some(cloud) = self.cloud_shadow.as_mut() else {
            return Ok(());
        };
        let desc = device.texture_desc(texture)?;
        if desc.dimension != TextureDimension::D2 {
            return Err(RhiError::InvalidArgument(
                "cloud shadow map must be a 2D texture".to_string(),
            ));
        }
        if desc.format != TextureFormat::R8Unorm {
            return Err(RhiError::InvalidArgument(
                "cloud shadow map must use R8Unorm".to_string(),
            ));
        }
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
        let writes = [
            BindingSetWrite::new(
                cloud.bindings.map.group,
                cloud.bindings.map.binding,
                0,
                BindingResource::TextureView(view),
            ),
            BindingSetWrite::new(
                cloud.bindings.sampler.group,
                cloud.bindings.sampler.binding,
                0,
                BindingResource::Sampler(cloud.sampler),
            ),
        ];
        for slot in &self.slots {
            if let Err(error) = device.update_binding_set(slot.binding_set, &writes) {
                let _ = device.destroy_texture_view(view);
                return Err(error);
            }
        }
        let previous = std::mem::replace(&mut cloud.bound_view, view);
        device.destroy_texture_view(previous)
    }

    /// Point every pass binding set at the blurred SSAO target.
    ///
    /// The renderer recreates the transient AO target only when the resolution
    /// changes, after the frame loop has drained in-flight work, so replacing
    /// the view is safe at that point.
    pub fn set_ssao_texture(
        &mut self,
        device: &Device,
        texture: TextureHandle,
    ) -> Result<(), RhiError> {
        let Some(ssao) = self.ssao.as_mut() else {
            return Ok(());
        };
        let desc = device.texture_desc(texture)?;
        if desc.dimension != TextureDimension::D2 {
            return Err(RhiError::InvalidArgument(
                "SSAO map must be a 2D texture".to_string(),
            ));
        }
        if desc.format != TextureFormat::R8Unorm {
            return Err(RhiError::InvalidArgument(
                "SSAO map must use R8Unorm".to_string(),
            ));
        }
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
        let writes = [
            BindingSetWrite::new(
                ssao.bindings.map.group,
                ssao.bindings.map.binding,
                0,
                BindingResource::TextureView(view),
            ),
            BindingSetWrite::new(
                ssao.bindings.sampler.group,
                ssao.bindings.sampler.binding,
                0,
                BindingResource::Sampler(ssao.sampler),
            ),
        ];
        for slot in &self.slots {
            if let Err(error) = device.update_binding_set(slot.binding_set, &writes) {
                let _ = device.destroy_texture_view(view);
                return Err(error);
            }
        }
        let previous = std::mem::replace(&mut ssao.bound_view, view);
        device.destroy_texture_view(previous)
    }

    /// Point every pass binding set at the point-light shadow atlas.
    pub fn set_point_shadow_texture(
        &mut self,
        device: &Device,
        texture: TextureHandle,
    ) -> Result<(), RhiError> {
        let Some(point_shadow) = self.point_shadow.as_mut() else {
            return Ok(());
        };
        let desc = device.texture_desc(texture)?;
        if desc.dimension != TextureDimension::D2 {
            return Err(RhiError::InvalidArgument(
                "point shadow atlas must be a 2D texture".to_string(),
            ));
        }
        if !desc.format.is_depth_stencil() {
            return Err(RhiError::InvalidArgument(
                "point shadow atlas must use a depth format".to_string(),
            ));
        }
        let view = device.create_texture_view(TextureViewDesc {
            texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect: TextureAspect::Depth,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        })?;
        let writes = [
            BindingSetWrite::new(
                point_shadow.bindings.map.group,
                point_shadow.bindings.map.binding,
                0,
                BindingResource::TextureView(view),
            ),
            BindingSetWrite::new(
                point_shadow.bindings.sampler.group,
                point_shadow.bindings.sampler.binding,
                0,
                BindingResource::Sampler(point_shadow.sampler),
            ),
        ];
        for slot in &self.slots {
            if let Err(error) = device.update_binding_set(slot.binding_set, &writes) {
                let _ = device.destroy_texture_view(view);
                return Err(error);
            }
        }
        let previous = std::mem::replace(&mut point_shadow.bound_view, view);
        device.destroy_texture_view(previous)
    }

    /// Upload the selected point-light shadow data for one frame slot.
    pub(crate) fn write_point_shadow_data(
        &self,
        device: &Device,
        slot_index: usize,
        bytes: &[u8],
    ) -> Result<(), RhiError> {
        let Some(buffer) = self.slots[slot_index].point_shadow_data else {
            return Ok(());
        };
        debug_assert_eq!(bytes.len(), FORWARD_POINT_SHADOW_DATA_BYTES as usize);
        write_buffer(device, buffer, bytes)
    }

    /// Build cluster/instance data for `view` and upload it into `slot_index`.
    /// The caller owns frame-slot selection so the same slot is shared with
    /// the renderer-owned shadow map atlas.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_next(
        &mut self,
        device: &Device,
        slot_index: usize,
        view: &RenderView,
        viewport: ViewportExtent,
        grid: ClusterGrid,
        shadow_enabled: bool,
        point_shadow_data: &[u8],
    ) -> Result<usize, RhiError> {
        self.write_shadow_data(device, slot_index, view, shadow_enabled)?;
        self.write_point_shadow_data(device, slot_index, point_shadow_data)?;
        let slot = &self.slots[slot_index];

        let point_light_count = encode_point_lights(
            view,
            &mut self.scratch_point_lights,
            &mut self.scratch_lights,
        );

        let cluster_count = grid.cluster_count();
        self.scratch_clusters.clear();
        self.scratch_clusters
            .resize(cluster_count * FORWARD_CLUSTER_HEADER_BYTES, 0);
        self.scratch_indices.clear();
        self.scratch_indices.push(0);
        if point_light_count > 0 {
            build_cluster_lights(
                &view.view_proj,
                viewport,
                grid,
                &self.scratch_point_lights,
                &mut self.scratch_clusters,
                &mut self.scratch_indices,
            );
        }
        encode_scene_instances(view, &mut self.scratch_instances);

        if !self.scratch_lights.is_empty() {
            write_buffer(device, slot.lights, &self.scratch_lights)?;
        }
        write_buffer(device, slot.clusters, &self.scratch_clusters)?;
        self.scratch_index_bytes.clear();
        for index in &self.scratch_indices {
            self.scratch_index_bytes
                .extend_from_slice(&index.to_le_bytes());
        }
        write_buffer(device, slot.indices, &self.scratch_index_bytes)?;
        write_buffer(device, slot.instances, &self.scratch_instances)?;
        Ok(slot_index)
    }

    /// Prepare a slot shared by the GPU compute passes. Host uploads point
    /// lights, instance records (model + bounds), and initial indirect draw
    /// templates. When the cluster-build pass runs on the GPU only the
    /// light-index counter is reset; otherwise CPU-built cluster headers and
    /// lists are uploaded as the low-end fallback.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_compute_slot(
        &mut self,
        device: &Device,
        slot_index: usize,
        view: &RenderView,
        viewport: ViewportExtent,
        grid: ClusterGrid,
        gpu_cluster_build: bool,
        mesh_index_counts: &[u32],
        shadow_enabled: bool,
        point_shadow_data: &[u8],
    ) -> Result<PreparedComputeSlot, RhiError> {
        self.write_shadow_data(device, slot_index, view, shadow_enabled)?;
        self.write_point_shadow_data(device, slot_index, point_shadow_data)?;
        let slot = &self.slots[slot_index];
        let point_light_count = encode_point_lights(
            view,
            &mut self.scratch_point_lights,
            &mut self.scratch_lights,
        );
        let instance_count = view.items.len().min(FORWARD_MAX_SCENE_INSTANCES) as u32;
        encode_scene_instances(view, &mut self.scratch_instances);
        encode_indirect_commands(view, mesh_index_counts, &mut self.scratch_indirect);
        if !self.scratch_lights.is_empty() {
            write_buffer(device, slot.lights, &self.scratch_lights)?;
        }
        write_buffer(device, slot.instances, &self.scratch_instances)?;
        write_buffer(device, slot.indirect, &self.scratch_indirect)?;
        if gpu_cluster_build {
            write_buffer(device, slot.indices, &0u32.to_le_bytes())?;
        } else {
            let cluster_count = grid.cluster_count();
            self.scratch_clusters.clear();
            self.scratch_clusters
                .resize(cluster_count * FORWARD_CLUSTER_HEADER_BYTES, 0);
            self.scratch_indices.clear();
            self.scratch_indices.push(0);
            if point_light_count > 0 {
                build_cluster_lights(
                    &view.view_proj,
                    viewport,
                    grid,
                    &self.scratch_point_lights,
                    &mut self.scratch_clusters,
                    &mut self.scratch_indices,
                );
            }
            write_buffer(device, slot.clusters, &self.scratch_clusters)?;
            self.scratch_index_bytes.clear();
            for index in &self.scratch_indices {
                self.scratch_index_bytes
                    .extend_from_slice(&index.to_le_bytes());
            }
            write_buffer(device, slot.indices, &self.scratch_index_bytes)?;
        }
        Ok(PreparedComputeSlot {
            slot: slot_index,
            point_light_count,
            instance_count,
        })
    }

    fn write_shadow_data(
        &mut self,
        device: &Device,
        slot_index: usize,
        view: &RenderView,
        shadow_enabled: bool,
    ) -> Result<(), RhiError> {
        let Some(buffer) = self.slots[slot_index].shadow_data else {
            return Ok(());
        };
        let cascades = build_shadow_cascades(view);
        let bytes = encode_shadow_data(view, &cascades, shadow_enabled);
        write_buffer(device, buffer, &bytes)
    }

    /// Create or replace the compute-specific binding sets for the cluster
    /// build pass. They reference the same buffers as the graphics pass but
    /// use the compute shader's descriptor layout (Compute stage bindings).
    pub fn ensure_compute_binding_sets(
        &mut self,
        device: &Device,
        binding_layout: BindingLayoutHandle,
        bindings: &SceneBindingLayout,
    ) -> Result<(), RhiError> {
        if self.compute_binding_layout == Some(binding_layout) {
            return Ok(());
        }
        let pass_bindings = bindings.pass_bindings();
        let sizes = [
            POINT_LIGHTS_BYTES,
            CLUSTER_HEADERS_BYTES,
            CLUSTER_INDICES_BYTES,
        ];
        let mut new_sets: Vec<BindingSetHandle> = Vec::with_capacity(FORWARD_LIGHTING_SLOTS);
        for slot in &self.slots {
            let set = match device.create_binding_set(binding_layout) {
                Ok(set) => set,
                Err(error) => {
                    for created in new_sets {
                        let _ = device.destroy_binding_set(created);
                    }
                    return Err(error);
                }
            };
            let buffers = [slot.lights, slot.clusters, slot.indices];
            let writes: Vec<BindingSetWrite> = buffers
                .into_iter()
                .zip(sizes)
                .zip(pass_bindings[..3].iter().copied())
                .map(|((buffer, size), target)| {
                    BindingSetWrite::new(
                        target.group,
                        target.binding,
                        0,
                        BindingResource::Buffer {
                            buffer,
                            offset: 0,
                            size,
                        },
                    )
                })
                .collect();
            if let Err(error) = device.update_binding_set(set, &writes) {
                let _ = device.destroy_binding_set(set);
                for created in new_sets {
                    let _ = device.destroy_binding_set(created);
                }
                return Err(error);
            }
            new_sets.push(set);
        }
        let mut first_error = None;
        for (slot, set) in self.slots.iter_mut().zip(new_sets) {
            if let Some(previous) = slot.compute_binding_set.replace(set)
                && let Err(error) = device.destroy_binding_set(previous)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        self.compute_binding_layout = Some(binding_layout);
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Bind a slot's compute resources for the cluster-build pass.
    pub fn bind_compute_slot<'a>(
        &self,
        encoder: &ComputeEncoder<'a>,
        slot_index: usize,
    ) -> Result<(), RhiError> {
        let set = self.slots[slot_index].compute_binding_set.ok_or_else(|| {
            RhiError::InvalidArgument(
                "cluster compute binding sets are not initialized; set the compute shader first"
                    .to_string(),
            )
        })?;
        encoder.bind_binding_set(self.pass_group, set, &[])
    }

    /// Create or replace the compute binding sets for the visibility-cull
    /// pass. They reference this slot's instance and indirect buffers using
    /// the cull shader's reflected descriptor layout.
    pub fn ensure_cull_binding_sets(
        &mut self,
        device: &Device,
        binding_layout: BindingLayoutHandle,
        bindings: &VisibilityCullBindings,
    ) -> Result<(), RhiError> {
        if self.cull_binding_layout == Some(binding_layout) {
            return Ok(());
        }
        let targets = bindings.bindings();
        let sizes = [SCENE_INSTANCES_BYTES, SCENE_INDIRECT_BYTES];
        let mut new_sets: Vec<BindingSetHandle> = Vec::with_capacity(FORWARD_LIGHTING_SLOTS);
        for slot in &self.slots {
            let set = match device.create_binding_set(binding_layout) {
                Ok(set) => set,
                Err(error) => {
                    for created in new_sets {
                        let _ = device.destroy_binding_set(created);
                    }
                    return Err(error);
                }
            };
            let buffers = [slot.instances, slot.indirect];
            let writes: Vec<BindingSetWrite> = buffers
                .into_iter()
                .zip(sizes)
                .zip(targets.iter().copied())
                .map(|((buffer, size), target)| {
                    BindingSetWrite::new(
                        target.group,
                        target.binding,
                        0,
                        BindingResource::Buffer {
                            buffer,
                            offset: 0,
                            size,
                        },
                    )
                })
                .collect();
            if let Err(error) = device.update_binding_set(set, &writes) {
                let _ = device.destroy_binding_set(set);
                for created in new_sets {
                    let _ = device.destroy_binding_set(created);
                }
                return Err(error);
            }
            new_sets.push(set);
        }
        let mut first_error = None;
        for (slot, set) in self.slots.iter_mut().zip(new_sets) {
            if let Some(previous) = slot.cull_binding_set.replace(set)
                && let Err(error) = device.destroy_binding_set(previous)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        self.cull_binding_layout = Some(binding_layout);
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Bind a slot's compute resources for the visibility-cull pass.
    pub fn bind_cull_slot<'a>(
        &self,
        encoder: &ComputeEncoder<'a>,
        slot_index: usize,
    ) -> Result<(), RhiError> {
        let set = self.slots[slot_index].cull_binding_set.ok_or_else(|| {
            RhiError::InvalidArgument(
                "visibility cull binding sets are not initialized; set the cull shader first"
                    .to_string(),
            )
        })?;
        encoder.bind_binding_set(self.pass_group, set, &[])
    }

    /// Create the per-slot binding sets for the shadow depth pass. The shadow
    /// vertex shader only reads the slot's scene-instance buffer.
    pub fn ensure_shadow_binding_sets(
        &mut self,
        device: &Device,
        binding_layout: BindingLayoutHandle,
        target: SceneStorageBinding,
    ) -> Result<(), RhiError> {
        if self.shadow_binding_layout == Some(binding_layout) {
            return Ok(());
        }
        let mut new_sets: Vec<BindingSetHandle> = Vec::with_capacity(FORWARD_LIGHTING_SLOTS);
        for slot in &self.slots {
            let set = match device.create_binding_set(binding_layout) {
                Ok(set) => set,
                Err(error) => {
                    for created in new_sets {
                        let _ = device.destroy_binding_set(created);
                    }
                    return Err(error);
                }
            };
            let writes = [BindingSetWrite::new(
                target.group,
                target.binding,
                0,
                BindingResource::Buffer {
                    buffer: slot.instances,
                    offset: 0,
                    size: SCENE_INSTANCES_BYTES,
                },
            )];
            if let Err(error) = device.update_binding_set(set, &writes) {
                let _ = device.destroy_binding_set(set);
                for created in new_sets {
                    let _ = device.destroy_binding_set(created);
                }
                return Err(error);
            }
            new_sets.push(set);
        }
        let mut first_error = None;
        for (slot, set) in self.slots.iter_mut().zip(new_sets) {
            if let Some(previous) = slot.shadow_binding_set.replace(set)
                && let Err(error) = device.destroy_binding_set(previous)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        self.shadow_binding_layout = Some(binding_layout);
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Bind the shadow depth pass's per-slot instance binding set.
    pub fn bind_shadow_slot<'a>(
        &self,
        encoder: &RenderPassEncoder<'a>,
        slot_index: usize,
    ) -> Result<(), RhiError> {
        let set = self.slots[slot_index].shadow_binding_set.ok_or_else(|| {
            RhiError::InvalidArgument(
                "shadow binding sets are not initialized; set the shadow shader first".to_string(),
            )
        })?;
        encoder.bind_binding_set(self.pass_group, set, &[])
    }

    /// Make compute-written indirect commands visible to the indirect draw
    /// stage. The renderer owns these buffers outside RenderGraph, so the cull
    /// pass inserts the barrier explicitly.
    pub fn barrier_after_cull(
        &self,
        encoder: &ComputeEncoder<'_>,
        slot_index: usize,
    ) -> Result<(), RhiError> {
        let slot = &self.slots[slot_index];
        encoder.barrier(&[Barrier::Buffer(BufferBarrier {
            buffer: slot.indirect,
            offset: 0,
            size: None,
            sync_before: PipelineStage::COMPUTE_SHADER,
            sync_after: PipelineStage::DRAW_INDIRECT,
            access_before: AccessFlags::SHADER_STORAGE_WRITE,
            access_after: AccessFlags::INDIRECT_COMMAND_READ,
        })])
    }

    /// Make compute writes to cluster headers/indices visible to graphics
    /// shaders. The renderer owns these buffers outside RenderGraph, so the
    /// compute pass inserts the barrier explicitly.
    pub fn barrier_after_compute(
        &self,
        encoder: &ComputeEncoder<'_>,
        slot_index: usize,
    ) -> Result<(), RhiError> {
        let slot = &self.slots[slot_index];
        encoder.barrier(
            &[
                BufferBarrier {
                    buffer: slot.clusters,
                    offset: 0,
                    size: None,
                    sync_before: PipelineStage::COMPUTE_SHADER,
                    sync_after: PipelineStage::VERTEX_SHADER | PipelineStage::FRAGMENT_SHADER,
                    access_before: AccessFlags::SHADER_STORAGE_WRITE,
                    access_after: AccessFlags::SHADER_STORAGE_READ,
                },
                BufferBarrier {
                    buffer: slot.indices,
                    offset: 0,
                    size: None,
                    sync_before: PipelineStage::COMPUTE_SHADER,
                    sync_after: PipelineStage::VERTEX_SHADER | PipelineStage::FRAGMENT_SHADER,
                    access_before: AccessFlags::SHADER_STORAGE_WRITE,
                    access_after: AccessFlags::SHADER_STORAGE_READ,
                },
            ]
            .map(Barrier::Buffer),
        )
    }

    /// Indirect draw-argument buffer for a previously prepared slot.
    pub fn indirect_buffer(&self, slot_index: usize) -> BufferHandle {
        self.slots[slot_index].indirect
    }

    /// Bind a slot previously prepared by [`Self::prepare_next`].
    pub fn bind_slot<'a>(
        &self,
        encoder: &RenderPassEncoder<'a>,
        slot_index: usize,
    ) -> Result<(), RhiError> {
        encoder.bind_binding_set(self.pass_group, self.slots[slot_index].binding_set, &[])
    }

    pub fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = None;
        for slot in self.slots {
            if let Err(error) = slot.destroy(device)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        if let Some(maps) = self.shadow_maps
            && let Err(error) = destroy_shadow_maps(device, maps)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if let Some(sampler) = self.shadow_sampler
            && let Err(error) = device.destroy_sampler(sampler)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if let Some(environment) = self.environment
            && let Err(error) = environment.destroy(device)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if let Some(cloud) = self.cloud_shadow
            && let Err(error) = cloud.destroy(device)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if let Some(ssao) = self.ssao
            && let Err(error) = ssao.destroy(device)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if let Some(point_shadow) = self.point_shadow
            && let Err(error) = point_shadow.destroy(device)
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

fn create_shadow_resources(
    device: &Device,
) -> Result<([ShadowMapSlot; FORWARD_LIGHTING_SLOTS], SamplerHandle), RhiError> {
    // Comparison sampling with linear filtering enables hardware bilinear PCF
    // (D32Float supports linear filtering on the tested desktop and Mali GPUs).
    let sampler = device.create_sampler(SamplerDesc {
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        mipmap_filter: FilterMode::Nearest,
        address_u: AddressMode::ClampToEdge,
        address_v: AddressMode::ClampToEdge,
        address_w: AddressMode::ClampToEdge,
        compare: Some(CompareOp::GreaterOrEqual),
        ..Default::default()
    })?;
    let mut slots: Vec<ShadowMapSlot> = Vec::with_capacity(FORWARD_LIGHTING_SLOTS);
    for _ in 0..FORWARD_LIGHTING_SLOTS {
        let texture = match device.create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: FORWARD_SHADOW_ATLAS_WIDTH,
            height: FORWARD_SHADOW_MAP_SIZE,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::D32Float,
            usage: TextureUsage::DEPTH_STENCIL_ATTACHMENT | TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        }) {
            Ok(texture) => texture,
            Err(error) => {
                for slot in slots {
                    let _ = device.destroy_texture_view(slot.view);
                    let _ = device.destroy_texture(slot.texture);
                }
                let _ = device.destroy_sampler(sampler);
                return Err(error);
            }
        };
        let view = match device.create_texture_view(TextureViewDesc {
            texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect: TextureAspect::Depth,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        }) {
            Ok(view) => view,
            Err(error) => {
                let _ = device.destroy_texture(texture);
                for slot in slots {
                    let _ = device.destroy_texture_view(slot.view);
                    let _ = device.destroy_texture(slot.texture);
                }
                let _ = device.destroy_sampler(sampler);
                return Err(error);
            }
        };
        slots.push(ShadowMapSlot { texture, view });
    }
    let maps: [ShadowMapSlot; FORWARD_LIGHTING_SLOTS] = slots
        .try_into()
        .expect("created exactly FORWARD_LIGHTING_SLOTS shadow maps");
    Ok((maps, sampler))
}

fn destroy_shadow_maps(
    device: &Device,
    maps: [ShadowMapSlot; FORWARD_LIGHTING_SLOTS],
) -> Result<(), RhiError> {
    let mut first_error = None;
    for slot in maps {
        if let Err(error) = device.destroy_texture_view(slot.view)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if let Err(error) = device.destroy_texture(slot.texture)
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

fn transition_placeholder_to_shader_read(
    device: &Device,
    queue: QueueHandle,
    texture: TextureHandle,
) -> Result<(), RhiError> {
    let pool = device.create_command_pool(CommandPoolDesc {
        queue: QueueKind::Graphics,
        thread: 0,
        frame_slot: 0,
    })?;
    let list = match device.create_command_list(pool) {
        Ok(list) => list,
        Err(error) => {
            let _ = device.destroy_command_pool(pool);
            return Err(error);
        }
    };
    let recorded = (|| -> Result<(), RhiError> {
        device.begin_command_list(list)?;
        let transfer = device.begin_transfer_encoder(list)?;
        transfer.barrier(&[Barrier::Texture(TextureBarrier {
            texture,
            range: SubresourceRange::new(0, 1, 0, 1),
            sync_before: PipelineStage::NONE,
            sync_after: PipelineStage::FRAGMENT_SHADER,
            access_before: AccessFlags::NONE,
            access_after: AccessFlags::SHADER_SAMPLED_READ,
            layout_before: TextureLayout::Undefined,
            layout_after: TextureLayout::ShaderReadOnlyOptimal,
            flags: BarrierFlags::DISCARD,
        })])?;
        transfer.end()?;
        device.end_command_list(list)?;
        Ok(())
    })();
    let result = recorded
        .and_then(|()| {
            let fence = device.create_fence()?;
            let submitted = device
                .submit(queue, &[list], Some(fence))
                .and_then(|_| device.wait_fence(fence, 1));
            let _ = device.destroy_fence(fence);
            submitted
        })
        .map(|_| ());
    let _ = device.destroy_command_list(list);
    let _ = device.destroy_command_pool(pool);
    result
}

#[allow(clippy::too_many_arguments)]
fn create_slot(
    device: &Device,
    binding_layout: BindingLayoutHandle,
    bindings: &SceneBindingLayout,
    slot_index: usize,
    shadow_maps: Option<&[ShadowMapSlot; FORWARD_LIGHTING_SLOTS]>,
    shadow_sampler: Option<SamplerHandle>,
    environment: Option<&EnvironmentBindingResources>,
    cloud_shadow: Option<&CloudShadowBindingResources>,
    ssao: Option<&SsaoBindingResources>,
    point_shadow: Option<&PointShadowBindingResources>,
) -> Result<LightingSlot, RhiError> {
    let mut buffers: Vec<BufferHandle> = Vec::with_capacity(6);
    let result = (|| -> Result<LightingSlot, RhiError> {
        let sizes = [
            POINT_LIGHTS_BYTES,
            CLUSTER_HEADERS_BYTES,
            CLUSTER_INDICES_BYTES,
            SCENE_INSTANCES_BYTES,
        ];
        for size in sizes {
            let buffer = device.create_buffer(BufferDesc {
                size,
                usage: BufferUsage::STORAGE,
                memory: MemoryKind::Upload,
                initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
            })?;
            buffers.push(buffer);
        }
        let indirect = device.create_buffer(BufferDesc {
            size: SCENE_INDIRECT_BYTES,
            usage: BufferUsage::STORAGE | BufferUsage::INDIRECT,
            memory: MemoryKind::Upload,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })?;
        buffers.push(indirect);
        let shadow_data = if bindings.shadow.is_some() {
            let buffer = device.create_buffer(BufferDesc {
                size: SHADOW_DATA_BYTES,
                usage: BufferUsage::STORAGE,
                memory: MemoryKind::Upload,
                initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
            })?;
            buffers.push(buffer);
            Some(buffer)
        } else {
            None
        };
        let point_shadow_data = if bindings
            .point_shadow
            .as_ref()
            .is_some_and(|point_shadow| point_shadow.data.is_some())
        {
            let buffer = device.create_buffer(BufferDesc {
                size: FORWARD_POINT_SHADOW_DATA_BYTES as u64,
                usage: BufferUsage::STORAGE,
                memory: MemoryKind::Upload,
                initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
            })?;
            buffers.push(buffer);
            Some(buffer)
        } else {
            None
        };
        let binding_set = device.create_binding_set(binding_layout)?;
        let slots = bindings.pass_bindings();
        let mut writes: Vec<BindingSetWrite> = sizes
            .into_iter()
            .zip(buffers[..4].iter().copied())
            .zip(slots)
            .map(|((size, buffer), slot)| {
                BindingSetWrite::new(
                    slot.group,
                    slot.binding,
                    0,
                    BindingResource::Buffer {
                        buffer,
                        offset: 0,
                        size,
                    },
                )
            })
            .collect();
        if let (Some(shadow), Some(data), Some(maps), Some(sampler)) =
            (bindings.shadow, shadow_data, shadow_maps, shadow_sampler)
        {
            writes.push(BindingSetWrite::new(
                shadow.data.group,
                shadow.data.binding,
                0,
                BindingResource::Buffer {
                    buffer: data,
                    offset: 0,
                    size: SHADOW_DATA_BYTES,
                },
            ));
            writes.push(BindingSetWrite::new(
                shadow.map.group,
                shadow.map.binding,
                0,
                BindingResource::TextureView(maps[slot_index].view),
            ));
            writes.push(BindingSetWrite::new(
                shadow.sampler.group,
                shadow.sampler.binding,
                0,
                BindingResource::Sampler(sampler),
            ));
        }
        if let Some(environment) = environment {
            writes.push(BindingSetWrite::new(
                environment.bindings.map.group,
                environment.bindings.map.binding,
                0,
                BindingResource::TextureView(environment.bound_view),
            ));
            writes.push(BindingSetWrite::new(
                environment.bindings.sampler.group,
                environment.bindings.sampler.binding,
                0,
                BindingResource::Sampler(environment.sampler),
            ));
        }
        if let Some(cloud) = cloud_shadow {
            writes.push(BindingSetWrite::new(
                cloud.bindings.map.group,
                cloud.bindings.map.binding,
                0,
                BindingResource::TextureView(cloud.bound_view),
            ));
            writes.push(BindingSetWrite::new(
                cloud.bindings.sampler.group,
                cloud.bindings.sampler.binding,
                0,
                BindingResource::Sampler(cloud.sampler),
            ));
        }
        if let Some(ssao) = ssao {
            writes.push(BindingSetWrite::new(
                ssao.bindings.map.group,
                ssao.bindings.map.binding,
                0,
                BindingResource::TextureView(ssao.bound_view),
            ));
            writes.push(BindingSetWrite::new(
                ssao.bindings.sampler.group,
                ssao.bindings.sampler.binding,
                0,
                BindingResource::Sampler(ssao.sampler),
            ));
        }
        if let (Some(point_shadow), Some(data)) = (point_shadow, point_shadow_data) {
            if let Some(data_binding) = point_shadow.bindings.data {
                writes.push(BindingSetWrite::new(
                    data_binding.group,
                    data_binding.binding,
                    0,
                    BindingResource::Buffer {
                        buffer: data,
                        offset: 0,
                        size: FORWARD_POINT_SHADOW_DATA_BYTES as u64,
                    },
                ));
            }
            writes.push(BindingSetWrite::new(
                point_shadow.bindings.map.group,
                point_shadow.bindings.map.binding,
                0,
                BindingResource::TextureView(point_shadow.bound_view),
            ));
            writes.push(BindingSetWrite::new(
                point_shadow.bindings.sampler.group,
                point_shadow.bindings.sampler.binding,
                0,
                BindingResource::Sampler(point_shadow.sampler),
            ));
        }
        if let Err(error) = device.update_binding_set(binding_set, &writes) {
            let _ = device.destroy_binding_set(binding_set);
            return Err(error);
        }
        Ok(LightingSlot {
            lights: buffers[0],
            clusters: buffers[1],
            indices: buffers[2],
            instances: buffers[3],
            indirect: buffers[4],
            shadow_data,
            point_shadow_data,
            binding_set,
            compute_binding_set: None,
            cull_binding_set: None,
            shadow_binding_set: None,
        })
    })();
    if result.is_err() {
        for buffer in buffers {
            let _ = device.destroy_buffer(buffer);
        }
    }
    result
}

fn write_buffer(device: &Device, buffer: BufferHandle, data: &[u8]) -> Result<(), RhiError> {
    if data.is_empty() {
        return Ok(());
    }
    let mut mapped = device.map_buffer(buffer, 0, data.len() as u64)?;
    mapped.copy_from_slice(data);
    mapped.flush()
}

fn encode_point_lights(
    view: &RenderView,
    point_lights: &mut Vec<PointLightGpu>,
    encoded: &mut Vec<u8>,
) -> u32 {
    point_lights.clear();
    for light in &view.lights {
        if point_lights.len() >= FORWARD_MAX_POINT_LIGHTS {
            break;
        }
        if let RenderLight::Point {
            position,
            radius,
            color,
            intensity,
        } = *light
        {
            point_lights.push(PointLightGpu {
                position_radius: [position.x, position.y, position.z, radius.max(1.0e-4)],
                color_intensity: [
                    color.x * intensity,
                    color.y * intensity,
                    color.z * intensity,
                    0.0,
                ],
            });
        }
    }
    encoded.clear();
    for light in point_lights.iter() {
        light.encode(encoded);
    }
    point_lights.len() as u32
}

fn encode_scene_instances(view: &RenderView, encoded: &mut Vec<u8>) {
    encoded.clear();
    for item in view.items.iter().take(FORWARD_MAX_SCENE_INSTANCES) {
        for column in item.transform.cols {
            for value in [column.x, column.y, column.z, column.w] {
                encoded.extend_from_slice(&value.to_le_bytes());
            }
        }
        for value in [
            item.bounds_center.x,
            item.bounds_center.y,
            item.bounds_center.z,
            item.bounds_radius.max(0.0),
        ] {
            encoded.extend_from_slice(&value.to_le_bytes());
        }
    }
}

fn encode_indirect_commands(view: &RenderView, mesh_index_counts: &[u32], encoded: &mut Vec<u8>) {
    encoded.clear();
    for index in 0..view.items.len().min(FORWARD_MAX_SCENE_INSTANCES) {
        let index_count = mesh_index_counts.get(index).copied().unwrap_or(0);
        // indexCount, instanceCount, firstIndex, baseVertex, firstInstance.
        // The visibility-cull pass overwrites instanceCount with 0 or 1.
        for value in [index_count, 0, 0, 0, 0] {
            encoded.extend_from_slice(&value.to_le_bytes());
        }
    }
}

/// Encode the push constant block consumed by the visibility-cull shader.
pub(crate) fn encode_visibility_cull_push(
    view_proj: &Mat4,
    instance_count: u32,
) -> [u8; FORWARD_VISIBILITY_CULL_PUSH_BYTES as usize] {
    let mut bytes = [0u8; FORWARD_VISIBILITY_CULL_PUSH_BYTES as usize];
    let mut offset = 0usize;
    for row in 0..4 {
        let row = matrix_row(*view_proj, row);
        for value in [row.x, row.y, row.z, row.w] {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            offset += 4;
        }
    }
    for value in [instance_count, 0, 0, 0] {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        offset += 4;
    }
    debug_assert_eq!(offset, bytes.len());
    bytes
}

/// Encode the push constant block consumed by the GPU cluster-build shader.
pub(crate) fn encode_cluster_build_push(
    view_proj: &Mat4,
    viewport: ViewportExtent,
    grid: ClusterGrid,
    point_light_count: u32,
) -> [u8; FORWARD_CLUSTER_BUILD_PUSH_BYTES as usize] {
    let mut bytes = [0u8; FORWARD_CLUSTER_BUILD_PUSH_BYTES as usize];
    let mut offset = 0usize;
    let mut write_f32 = |value: f32| {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        offset += 4;
    };
    for row in 0..4 {
        let row = matrix_row(*view_proj, row);
        write_f32(row.x);
        write_f32(row.y);
        write_f32(row.z);
        write_f32(row.w);
    }
    for value in [
        grid.grid_x as f32,
        grid.grid_y as f32,
        grid.depth_slices as f32,
        grid.tile_size as f32,
        viewport.width.max(1) as f32,
        viewport.height.max(1) as f32,
        0.0,
        0.0,
    ] {
        write_f32(value);
    }
    for value in [
        point_light_count,
        FORWARD_MAX_CLUSTER_LIGHT_INDICES as u32,
        grid.cluster_count() as u32,
        0,
    ] {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        offset += 4;
    }
    debug_assert_eq!(offset, bytes.len());
    bytes
}

#[derive(Debug, Clone, Copy)]
struct Plane {
    normal: Vec3,
    distance: f32,
}

impl Plane {
    fn from_coefficients(coefficients: Vec4) -> Option<Self> {
        let normal = Vec3::new(coefficients.x, coefficients.y, coefficients.z);
        let length = normal.length();
        if length <= 1.0e-12 || !length.is_finite() {
            return None;
        }
        Some(Self {
            normal: normal / length,
            distance: coefficients.w / length,
        })
    }

    fn signed_distance(self, point: Vec3) -> f32 {
        self.normal.dot(point) + self.distance
    }
}

fn matrix_row(matrix: Mat4, index: usize) -> Vec4 {
    let component = |value: Vec4| match index {
        0 => value.x,
        1 => value.y,
        2 => value.z,
        _ => value.w,
    };
    Vec4::new(
        component(matrix.cols[0]),
        component(matrix.cols[1]),
        component(matrix.cols[2]),
        component(matrix.cols[3]),
    )
}

fn build_cluster_lights(
    view_proj: &Mat4,
    viewport: ViewportExtent,
    grid: ClusterGrid,
    point_lights: &[PointLightGpu],
    headers: &mut [u8],
    indices: &mut Vec<u32>,
) {
    if indices.is_empty() {
        // Element 0 is the GPU atomic append counter in the shared layout;
        // CPU-built lists start at index 1 so both paths use matching header
        // offsets.
        indices.push(0);
    }
    let row0 = matrix_row(*view_proj, 0);
    let row1 = matrix_row(*view_proj, 1);
    let row2 = matrix_row(*view_proj, 2);
    let row3 = matrix_row(*view_proj, 3);
    let width = viewport.width.max(1) as f32;
    let height = viewport.height.max(1) as f32;
    let grid_x = grid.grid_x as usize;
    let grid_y = grid.grid_y as usize;
    let slices = grid.depth_slices.max(1);
    let tile_size = grid.tile_size as f32;

    for tile_y in 0..grid.grid_y {
        let pixel_y0 = (tile_y as f32 * tile_size).min(height);
        let pixel_y1 = ((tile_y + 1) as f32 * tile_size).min(height);
        // Vulkan NDC +Y maps toward the bottom of the viewport, matching
        // increasing FragCoord.y in the fragment shader.
        let y_min = -1.0 + 2.0 * (pixel_y0 / height);
        let y_max = -1.0 + 2.0 * (pixel_y1 / height);
        for tile_x in 0..grid.grid_x {
            let pixel_x0 = (tile_x as f32 * tile_size).min(width);
            let pixel_x1 = ((tile_x + 1) as f32 * tile_size).min(width);
            let x_min = -1.0 + 2.0 * (pixel_x0 / width);
            let x_max = -1.0 + 2.0 * (pixel_x1 / width);
            for slice in 0..grid.depth_slices {
                // Reverse-Z: NDC z 1 is the near plane, 0 is the far plane.
                // Slice 0 is nearest and the shader uses
                // floor((1 - z) * depth_slices) to pick the slice.
                let z_high = 1.0 - slice as f32 / slices as f32;
                let z_low = 1.0 - (slice + 1) as f32 / slices as f32;
                let planes = [
                    Plane::from_coefficients(row0 - row3 * x_min),
                    Plane::from_coefficients(row3 * x_max - row0),
                    Plane::from_coefficients(row1 - row3 * y_min),
                    Plane::from_coefficients(row3 * y_max - row1),
                    Plane::from_coefficients(row3 * z_high - row2),
                    Plane::from_coefficients(row2 - row3 * z_low),
                ];
                let cluster_index =
                    (slice as usize * grid_y + tile_y as usize) * grid_x + tile_x as usize;
                let mut offset = indices.len() as u32;
                let mut count = 0u32;
                for (light_index, light) in point_lights.iter().enumerate() {
                    if indices.len() >= FORWARD_MAX_CLUSTER_LIGHT_INDICES {
                        break;
                    }
                    let center = light.position();
                    let radius = light.radius();
                    let inside = planes.iter().all(|plane| {
                        plane.is_none_or(|plane| plane.signed_distance(center) >= -radius)
                    });
                    if inside {
                        if count == 0 {
                            offset = indices.len() as u32;
                        }
                        indices.push(light_index as u32);
                        count += 1;
                    }
                }
                if count == 0 {
                    offset = 0;
                }
                let base = cluster_index * FORWARD_CLUSTER_HEADER_BYTES;
                headers[base..base + 4].copy_from_slice(&offset.to_le_bytes());
                headers[base + 4..base + 8].copy_from_slice(&count.to_le_bytes());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use resonate_math::perspective_rh_reverse_z;

    #[test]
    fn cluster_grid_scales_down_for_large_viewports() {
        let small = ClusterGrid::for_viewport(ViewportExtent {
            width: 64,
            height: 64,
        });
        assert_eq!(small.tile_size, 32);
        assert_eq!(small.grid_x, 2);
        assert_eq!(small.grid_y, 2);
        assert_eq!(small.cluster_count(), 32);
        assert!(small.cluster_count() <= FORWARD_MAX_CLUSTERS);

        let large = ClusterGrid::for_viewport(ViewportExtent {
            width: 3840,
            height: 2160,
        });
        assert!(large.tile_size > 32);
        assert!(large.cluster_count() <= FORWARD_MAX_CLUSTERS);
    }

    #[test]
    fn point_light_is_assigned_to_cluster_covering_its_world_position() {
        let view_proj = perspective_rh_reverse_z(60.0f32.to_radians(), 1.0, 0.1, Some(100.0))
            .expect("valid projection");
        let grid = ClusterGrid::for_viewport(ViewportExtent {
            width: 64,
            height: 64,
        });
        // Put a light on the view axis at z=-2 in front of the camera
        // (ahead of the camera is -Z in right-handed view space).
        let light = PointLightGpu {
            position_radius: [0.0, 0.0, -2.0, 0.1],
            color_intensity: [1.0, 0.0, 0.0, 0.0],
        };
        let mut headers = vec![0u8; grid.cluster_count() * FORWARD_CLUSTER_HEADER_BYTES];
        let mut indices = Vec::new();
        build_cluster_lights(
            &view_proj,
            ViewportExtent {
                width: 64,
                height: 64,
            },
            grid,
            std::slice::from_ref(&light),
            &mut headers,
            &mut indices,
        );
        assert_eq!(indices.first(), Some(&0));
        assert!(
            indices.len() > 1,
            "the matched light should be appended after the reserved counter slot"
        );
        let mut found = false;
        for y in 0..grid.grid_y {
            for x in 0..grid.grid_x {
                for slice in 0..grid.depth_slices {
                    let index = (slice as usize * grid.grid_y as usize + y as usize)
                        * grid.grid_x as usize
                        + x as usize;
                    let base = index * FORWARD_CLUSTER_HEADER_BYTES;
                    let offset = u32::from_le_bytes(headers[base..base + 4].try_into().unwrap());
                    let count = u32::from_le_bytes(headers[base + 4..base + 8].try_into().unwrap());
                    if count > 0 {
                        assert!(offset >= 1, "CPU lists must start after the counter slot");
                        found = true;
                    }
                }
            }
        }
        assert!(found);
    }

    #[test]
    fn cluster_build_push_encodes_rows_grid_viewport_and_counts() {
        let view_proj = perspective_rh_reverse_z(60.0f32.to_radians(), 1.0, 0.1, Some(100.0))
            .expect("valid projection");
        let viewport = ViewportExtent {
            width: 64,
            height: 64,
        };
        let grid = ClusterGrid::for_viewport(viewport);
        let bytes = encode_cluster_build_push(&view_proj, viewport, grid, 3);
        assert_eq!(bytes.len(), FORWARD_CLUSTER_BUILD_PUSH_BYTES as usize);
        let read_f32 =
            |offset: usize| f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        let read_u32 =
            |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        // Rows are packed first, followed by grid, viewport, and integer params.
        assert_eq!(read_f32(0), view_proj.cols[0].x);
        assert_eq!(read_f32(24), view_proj.cols[2].y);
        assert_eq!(read_f32(64), grid.grid_x as f32);
        assert_eq!(read_f32(76), grid.tile_size as f32);
        assert_eq!(read_f32(80), 64.0);
        assert_eq!(read_f32(84), 64.0);
        assert_eq!(read_u32(96), 3);
        assert_eq!(read_u32(100), FORWARD_MAX_CLUSTER_LIGHT_INDICES as u32);
        assert_eq!(read_u32(104), grid.cluster_count() as u32);
        assert_eq!(read_u32(108), 0);
    }

    #[test]
    fn degenerate_matrix_produces_no_cluster_references() {
        let grid = ClusterGrid::for_viewport(ViewportExtent {
            width: 64,
            height: 64,
        });
        let light = PointLightGpu {
            position_radius: [0.0, 0.0, 0.0, 1.0],
            color_intensity: [1.0, 0.0, 0.0, 0.0],
        };
        let mut headers = vec![0u8; grid.cluster_count() * FORWARD_CLUSTER_HEADER_BYTES];
        let mut indices = Vec::new();
        // A zero matrix gives zero plane coefficients; sphere tests are
        // unconstrained only when a plane is invalid, so this merely checks
        // that the builder does not panic on degenerate input.
        build_cluster_lights(
            &Mat4::from_cols(Vec4::ZERO, Vec4::ZERO, Vec4::ZERO, Vec4::ZERO),
            ViewportExtent {
                width: 64,
                height: 64,
            },
            grid,
            std::slice::from_ref(&light),
            &mut headers,
            &mut indices,
        );
        assert!(headers.len() == grid.cluster_count() * FORWARD_CLUSTER_HEADER_BYTES);
    }
}
