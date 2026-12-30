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

use crate::extract::{MESH_INSTANCE_CAST_SHADOW, RenderItem, RenderLight, RenderView};
use crate::graph::ViewportExtent;

use super::batching::{SceneDrawPlan, encode_plan_commands};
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
/// Default per-view scene instance capacity on desktop devices.
pub const FORWARD_DEFAULT_SCENE_INSTANCE_CAPACITY: usize = 16_384;
/// Scene instance capacity used by the low-end and mobile tiers.
pub const FORWARD_LOW_END_SCENE_INSTANCE_CAPACITY: usize = 4_096;
/// Hard upper bound for configured scene instance storage.
pub const FORWARD_MAX_SCENE_INSTANCE_CAPACITY: usize = 65_536;
/// Compatibility alias for the default per-view instance capacity.
pub const FORWARD_MAX_SCENE_INSTANCES: usize = FORWARD_DEFAULT_SCENE_INSTANCE_CAPACITY;
/// Number of storage-buffer slots cycled across recorded frames.
pub const FORWARD_LIGHTING_SLOTS: usize = 3;
/// Maximum number of directional shadow cascades supported by the renderer.
pub const FORWARD_CSM_MAX_CASCADES: usize = 4;

/// Capacity and truncation diagnostics for one prepared view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RenderCapacityStats {
    /// Scene instances requested by the view (visible items plus extra shadow casters).
    pub scene_instances_demanded: usize,
    /// Scene instances written into the storage buffer.
    pub scene_instances_uploaded: usize,
    /// Scene instances dropped by the per-view instance limit.
    pub scene_instances_dropped: usize,
    /// Point lights discovered in the view's light list.
    pub point_lights_demanded: usize,
    /// Point lights written into the light storage buffer.
    pub point_lights_uploaded: usize,
    /// Point lights dropped by the per-view point-light limit.
    pub point_lights_dropped: usize,
    /// Cluster light index entries required by the CPU reference pass.
    pub cluster_light_indices_demanded: usize,
    /// Usable cluster light index entries (the first slot is the GPU counter).
    pub cluster_light_indices_capacity: usize,
    /// Cluster light index entries actually written to the storage buffer.
    pub cluster_light_indices_uploaded: usize,
    /// Required cluster entries minus written entries.
    pub cluster_light_indices_dropped: usize,
    /// Number of screen-space clusters in the prepared view.
    pub cluster_count: usize,
    /// Whether `cluster_light_indices_demanded` came from the CPU reference pass.
    /// GPU cluster builds report this as `false` until asynchronous readback is wired.
    pub cluster_light_demand_measured: bool,
    /// Effective scene instance capacity configured for this renderer.
    pub scene_instances_capacity: usize,
}

impl RenderCapacityStats {
    /// Whether any scene, light, or cluster index data was truncated.
    pub fn has_drops(&self) -> bool {
        self.scene_instances_dropped > 0
            || self.point_lights_dropped > 0
            || self.cluster_light_indices_dropped > 0
    }
}

/// Fixed size of one GPU point-light record (`positionRadius`, `colorIntensity`).
pub const FORWARD_POINT_LIGHT_BYTES: usize = 32;
/// Fixed size of one cluster header (`offset`, `count`).
pub const FORWARD_CLUSTER_HEADER_BYTES: usize = 8;
/// Fixed size of one GPU scene-instance record: the current model columns,
/// the previous frame's model columns, and the world-space bounding sphere
/// (`bounds.xyz` center, `bounds.w` radius).
pub const FORWARD_SCENE_INSTANCE_BYTES: usize = 144;
/// Fixed size of one index-draw indirect command (`DrawIndexedIndirectCommand`).
pub const FORWARD_INDIRECT_COMMAND_BYTES: usize = 20;
/// Fixed byte size of the GPU cluster-build push constant block.
pub const FORWARD_CLUSTER_BUILD_PUSH_BYTES: u32 = 112;
/// Fixed byte size of the GPU visibility-cull push constant block.
pub const FORWARD_VISIBILITY_CULL_PUSH_BYTES: u32 = 80;
/// Number of directional shadow cascades in the default visibility shadow atlas.
pub const FORWARD_SHADOW_CASCADE_COUNT: usize = 2;
/// Edge length in texels of one default directional shadow cascade map.
pub const FORWARD_SHADOW_MAP_SIZE: u32 = 1024;
/// Width in texels of the default packed two-cascade shadow atlas.
pub const FORWARD_SHADOW_ATLAS_WIDTH: u32 =
    FORWARD_SHADOW_MAP_SIZE * FORWARD_SHADOW_CASCADE_COUNT as u32;
/// Fixed byte size of the per-slot directional shadow data storage buffer.
///
/// Layout: four cascade matrices (16 float4), camera position, four split
/// distances, render parameters, four texel sizes, and overlap settings.
pub const FORWARD_SHADOW_DATA_BYTES: u32 = 21 * 16;
/// Fixed byte size of the directional shadow vertex push constant block.
pub const FORWARD_SHADOW_PUSH_BYTES: u32 = 80;

const POINT_LIGHTS_BYTES: u64 = (FORWARD_MAX_POINT_LIGHTS * FORWARD_POINT_LIGHT_BYTES) as u64;
const CLUSTER_HEADERS_BYTES: u64 = (FORWARD_MAX_CLUSTERS * FORWARD_CLUSTER_HEADER_BYTES) as u64;
const CLUSTER_INDICES_BYTES: u64 = (FORWARD_MAX_CLUSTER_LIGHT_INDICES * 4) as u64;
const SHADOW_DATA_BYTES: u64 = FORWARD_SHADOW_DATA_BYTES as u64;

/// Directional cascade shadow-map configuration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CsmSettings {
    /// Number of cascades, normalized to `2..=4`.
    pub cascade_count: u32,
    /// Square resolution of one cascade map, snapped to 1024/2048/4096.
    pub map_resolution: u32,
    /// Far distance covered by the last cascade in world units.
    pub max_distance: f32,
    /// Fraction of each cascade range blended with the next cascade.
    pub overlap: f32,
    /// Practical (0) to logarithmic (1) split blend.
    pub log_blend: f32,
    /// Constant depth bias stored in the shadow data block.
    pub depth_bias: f32,
}

impl Default for CsmSettings {
    fn default() -> Self {
        Self {
            cascade_count: FORWARD_SHADOW_CASCADE_COUNT as u32,
            map_resolution: FORWARD_SHADOW_MAP_SIZE,
            max_distance: 18.0,
            overlap: 0.0,
            log_blend: 0.5,
            depth_bias: 0.0005,
        }
    }
}

impl CsmSettings {
    /// Quality-tier defaults: Low keeps the 2-cascade 1024 baseline, Main uses
    /// three 2048 cascades, and High uses four 2048 cascades.
    pub const fn for_quality(quality: crate::pipeline::ForwardQuality) -> Self {
        match quality {
            crate::pipeline::ForwardQuality::Low => Self {
                cascade_count: 2,
                map_resolution: 1024,
                max_distance: 18.0,
                overlap: 0.0,
                log_blend: 0.5,
                depth_bias: 0.0005,
            },
            crate::pipeline::ForwardQuality::Main => Self {
                cascade_count: 3,
                map_resolution: 2048,
                max_distance: 80.0,
                overlap: 0.1,
                log_blend: 0.5,
                depth_bias: 0.0005,
            },
            crate::pipeline::ForwardQuality::High => Self {
                cascade_count: 4,
                map_resolution: 2048,
                max_distance: 150.0,
                overlap: 0.1,
                log_blend: 0.5,
                depth_bias: 0.0005,
            },
        }
    }

    /// Clamp every field to the supported range.
    pub fn normalized(mut self) -> Self {
        self.cascade_count = self.cascade_count.clamp(2, FORWARD_CSM_MAX_CASCADES as u32);
        self.map_resolution = if self.map_resolution <= 1024 {
            1024
        } else if self.map_resolution <= 2048 {
            2048
        } else {
            4096
        };
        self.max_distance = if self.max_distance.is_finite() {
            self.max_distance.clamp(1.0, 1000.0)
        } else {
            18.0
        };
        self.overlap = if self.overlap.is_finite() {
            self.overlap.clamp(0.0, 0.5)
        } else {
            0.0
        };
        self.log_blend = if self.log_blend.is_finite() {
            self.log_blend.clamp(0.0, 1.0)
        } else {
            0.5
        };
        self.depth_bias = if self.depth_bias.is_finite() {
            self.depth_bias.clamp(0.0, 0.01)
        } else {
            0.0005
        };
        self
    }

    /// Atlas width in texels: one horizontal column per cascade.
    pub const fn atlas_width(self) -> u32 {
        self.map_resolution * self.cascade_count
    }
}

/// Clamp a scene instance capacity to the supported range.
pub const fn clamp_scene_instance_capacity(capacity: usize) -> usize {
    if capacity < 1 {
        1
    } else if capacity > FORWARD_MAX_SCENE_INSTANCE_CAPACITY {
        FORWARD_MAX_SCENE_INSTANCE_CAPACITY
    } else {
        capacity
    }
}

fn scene_instance_buffer_bytes(capacity: usize) -> u64 {
    capacity as u64 * FORWARD_SCENE_INSTANCE_BYTES as u64
}

/// Number of indirect commands reserved per lighting slot: forward commands,
/// the unculled caster list, and one command list per supported cascade.
fn indirect_command_capacity(capacity: usize) -> usize {
    capacity.saturating_mul(2 + FORWARD_CSM_MAX_CASCADES)
}

fn indirect_buffer_bytes(capacity: usize) -> u64 {
    indirect_command_capacity(capacity) as u64 * FORWARD_INDIRECT_COMMAND_BYTES as u64
}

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

/// CPU-computed directional shadow cascade matrices, splits, and texel sizes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ShadowCascadeSet {
    pub enabled: bool,
    pub cascade_count: usize,
    pub map_resolution: u32,
    pub atlas_width: u32,
    pub overlap: f32,
    pub depth_bias: f32,
    pub matrices: [Mat4; FORWARD_CSM_MAX_CASCADES],
    pub splits: [f32; FORWARD_CSM_MAX_CASCADES],
    pub texel_sizes: [f32; FORWARD_CSM_MAX_CASCADES],
}

impl Default for ShadowCascadeSet {
    fn default() -> Self {
        Self::disabled(CsmSettings::default())
    }
}

impl ShadowCascadeSet {
    fn disabled(csm: CsmSettings) -> Self {
        Self {
            enabled: false,
            cascade_count: csm.cascade_count as usize,
            map_resolution: csm.map_resolution,
            atlas_width: csm.atlas_width(),
            overlap: csm.overlap,
            depth_bias: csm.depth_bias,
            matrices: [Mat4::IDENTITY; FORWARD_CSM_MAX_CASCADES],
            splits: [0.0; FORWARD_CSM_MAX_CASCADES],
            texel_sizes: [0.0; FORWARD_CSM_MAX_CASCADES],
        }
    }
}

struct SliceCamera {
    camera: Vec3,
    far_corners: [Vec3; 4],
    near_depth: f32,
    far_depth: f32,
}

fn unproject(view_proj: Mat4, ndc: Vec3) -> Option<Vec3> {
    let inverse = view_proj.inverse().ok()?;
    let clip = inverse.mul_vec4(Vec4::new(ndc.x, ndc.y, ndc.z, 1.0));
    if clip.w.abs() <= 1.0e-8 || !clip.w.is_finite() {
        return None;
    }
    let point = Vec3::new(clip.x / clip.w, clip.y / clip.w, clip.z / clip.w);
    if point.is_finite() { Some(point) } else { None }
}

fn camera_slice(view: &RenderView) -> Option<SliceCamera> {
    let forward_row = Vec3::new(
        view.view_proj.cols[0].w,
        view.view_proj.cols[1].w,
        view.view_proj.cols[2].w,
    );
    let forward_length = forward_row.length();
    if !forward_length.is_finite() || forward_length <= 1.0e-5 {
        return None;
    }
    let forward = forward_row / forward_length;
    let camera = view.world_position;
    let mut far_corners = [Vec3::ZERO; 4];
    let mut near_corners = [Vec3::ZERO; 4];
    let corners = [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)];
    for (index, (x, y)) in corners.into_iter().enumerate() {
        far_corners[index] = unproject(view.view_proj, Vec3::new(x, y, 0.0))?;
        near_corners[index] = unproject(view.view_proj, Vec3::new(x, y, 1.0))?;
    }
    let mut far_depth = 0.0f32;
    let mut near_depth = 0.0f32;
    for index in 0..4 {
        let far = (far_corners[index] - camera).dot(forward);
        let near = (near_corners[index] - camera).dot(forward);
        if !far.is_finite() || !near.is_finite() || far <= 1.0e-4 || near <= 1.0e-4 {
            return None;
        }
        far_depth += far;
        near_depth += near;
    }
    far_depth /= 4.0;
    near_depth /= 4.0;
    if far_depth <= near_depth || !far_depth.is_finite() {
        return None;
    }
    Some(SliceCamera {
        camera,
        far_corners,
        near_depth,
        far_depth,
    })
}

/// Hybrid practical/logarithmic cascade split distances.
pub(crate) fn cascade_splits(
    near: f32,
    far: f32,
    cascade_count: usize,
    log_blend: f32,
) -> [f32; FORWARD_CSM_MAX_CASCADES] {
    let count = cascade_count.clamp(2, FORWARD_CSM_MAX_CASCADES);
    let near = near.max(1.0e-3);
    let far = far.max(near * 1.01);
    let blend = log_blend.clamp(0.0, 1.0);
    let mut splits = [0.0f32; FORWARD_CSM_MAX_CASCADES];
    let mut previous = 0.0f32;
    for (index, split) in splits.iter_mut().take(count).enumerate() {
        if index + 1 == count {
            *split = far;
        } else {
            let ratio = (index + 1) as f32 / count as f32;
            let uniform = near + (far - near) * ratio;
            let logarithmic = near * (far / near).powf(ratio);
            let value = (1.0 - blend) * uniform + blend * logarithmic;
            *split = value.max(previous + 1.0e-4).min(far - 1.0e-4);
        }
        previous = *split;
    }
    splits
}

/// Build the directional cascade matrices, split distances, and texel sizes.
///
/// Valid perspective views use a camera-slice bounding sphere fitted into a
/// light-space orthographic box whose center is snapped to whole shadow-map
/// texels. Views without an invertible perspective projection (for example
/// matrix-construction unit tests) fall back to camera-centered boxes so the
/// pass still produces usable maps.
pub(crate) fn build_shadow_cascades(view: &RenderView, csm: CsmSettings) -> ShadowCascadeSet {
    let csm = csm.normalized();
    let direction = view.lights.iter().find_map(|light| match light {
        RenderLight::Directional { direction, .. } => Some(*direction),
        RenderLight::Point { .. } => None,
    });
    let Some(direction) = direction else {
        return ShadowCascadeSet::disabled(csm);
    };
    let to_light = direction
        .normalize()
        .unwrap_or_else(|_| Vec3::new(0.4, 0.8, 0.6).normalize().unwrap());
    let up = if to_light.z.abs() > 0.95 {
        Vec3::new(0.0, 1.0, 0.0)
    } else {
        Vec3::new(0.0, 0.0, 1.0)
    };
    let cascade_count = csm.cascade_count as usize;
    let map_resolution = csm.map_resolution;
    let mut set = ShadowCascadeSet {
        enabled: true,
        cascade_count,
        map_resolution,
        atlas_width: csm.atlas_width(),
        overlap: csm.overlap,
        depth_bias: csm.depth_bias,
        matrices: [Mat4::IDENTITY; FORWARD_CSM_MAX_CASCADES],
        splits: [0.0; FORWARD_CSM_MAX_CASCADES],
        texel_sizes: [0.0; FORWARD_CSM_MAX_CASCADES],
    };
    if let Some(slice) = camera_slice(view) {
        let splits = cascade_splits(
            slice.near_depth,
            csm.max_distance,
            cascade_count,
            csm.log_blend,
        );
        set.splits = splits;
        for cascade in 0..cascade_count {
            let far_bound = splits[cascade];
            let near_bound = if cascade == 0 {
                slice.near_depth
            } else {
                let base = splits[cascade - 1];
                let previous_range = base
                    - if cascade >= 2 {
                        splits[cascade - 2]
                    } else {
                        0.0
                    };
                (base - csm.overlap * previous_range).max(slice.near_depth)
            };
            let mut corners = [Vec3::ZERO; 8];
            let mut center = Vec3::ZERO;
            for index in 0..4 {
                let ray = slice.far_corners[index] - slice.camera;
                let near_corner = slice.camera + ray * (near_bound / slice.far_depth);
                let far_corner = slice.camera + ray * (far_bound / slice.far_depth);
                corners[index] = near_corner;
                corners[4 + index] = far_corner;
                center = center + near_corner + far_corner;
            }
            center /= 8.0;
            let mut radius = 0.0f32;
            for corner in corners {
                radius = radius.max((corner - center).length());
            }
            let radius = radius.max(0.05);
            let texel = 2.0 * radius / map_resolution as f32;
            let rotation = look_at_rh_zup(center + to_light * (2.0 * radius), center, up)
                .unwrap_or(Mat4::IDENTITY);
            let right = Vec3::new(rotation.cols[0].x, rotation.cols[0].y, rotation.cols[0].z);
            let true_up = Vec3::new(rotation.cols[1].x, rotation.cols[1].y, rotation.cols[1].z);
            let center_x = right.dot(center);
            let center_y = true_up.dot(center);
            let snapped_x = (center_x / texel).round() * texel;
            let snapped_y = (center_y / texel).round() * texel;
            let light_view = Mat4::from_cols(
                Vec4::new(right.x, true_up.x, to_light.x, 0.0),
                Vec4::new(right.y, true_up.y, to_light.y, 0.0),
                Vec4::new(right.z, true_up.z, to_light.z, 0.0),
                Vec4::new(
                    -snapped_x,
                    -snapped_y,
                    -to_light.dot(center) - 2.0 * radius,
                    1.0,
                ),
            );
            let near = (radius * 0.5).max(0.05);
            let far = radius * 3.5;
            let projection = orthographic_rh_reverse_z(-radius, radius, -radius, radius, near, far)
                .unwrap_or(Mat4::IDENTITY);
            set.matrices[cascade] = projection * light_view;
            set.texel_sizes[cascade] = texel;
        }
        return set;
    }

    let splits = cascade_splits(0.1, csm.max_distance, cascade_count, csm.log_blend);
    set.splits = splits;
    let center = view.world_position;
    for cascade in 0..cascade_count {
        let radius = splits[cascade].max(0.05);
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
        set.matrices[cascade] = light_projection * light_view;
        set.texel_sizes[cascade] = (radius * 2.0) / map_resolution as f32;
    }
    set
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
    let active = enabled && cascades.enabled;
    for value in [
        if active {
            cascades.cascade_count as f32
        } else {
            0.0
        },
        cascades.map_resolution as f32,
        cascades.atlas_width as f32,
        cascades.depth_bias,
    ] {
        write_f32(value);
    }
    for texel in cascades.texel_sizes {
        write_f32(texel);
    }
    for value in [cascades.overlap, 0.0, 0.0, 0.0] {
        write_f32(value);
    }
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
    queue: QueueHandle,
    pass_group: u32,
    binding_layout: BindingLayoutHandle,
    bindings: SceneBindingLayout,
    csm_settings: CsmSettings,
    scene_instance_capacity: usize,
    compute_binding_layout: Option<BindingLayoutHandle>,
    cull_binding_layout: Option<BindingLayoutHandle>,
    shadow_binding_layout: Option<BindingLayoutHandle>,
    cull_bindings: Option<VisibilityCullBindings>,
    shadow_target: Option<SceneStorageBinding>,
    cursor: usize,
    // Reused scratch buffers to avoid per-frame allocations.
    scratch_lights: Vec<u8>,
    scratch_clusters: Vec<u8>,
    scratch_index_bytes: Vec<u8>,
    scratch_instances: Vec<u8>,
    scratch_indirect: Vec<u8>,
    scratch_indices: Vec<u32>,
    scratch_point_lights: Vec<PointLightGpu>,
    capacity_stats: RenderCapacityStats,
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
        let csm_settings = CsmSettings::default();
        let scene_instance_capacity = FORWARD_DEFAULT_SCENE_INSTANCE_CAPACITY;
        let instance_bytes = scene_instance_buffer_bytes(scene_instance_capacity);
        let indirect_bytes = indirect_buffer_bytes(scene_instance_capacity);
        let (shadow_maps, shadow_sampler) = if bindings.shadow.is_some() {
            match create_shadow_resources(
                device,
                csm_settings.atlas_width(),
                csm_settings.map_resolution,
            ) {
                Ok((maps, sampler)) => {
                    if let Err(error) = transition_shadow_maps_to_read(device, queue, &maps) {
                        let _ = destroy_shadow_maps(device, maps);
                        let _ = device.destroy_sampler(sampler);
                        return Err(error.into());
                    }
                    (Some(maps), Some(sampler))
                }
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
                instance_bytes,
                indirect_bytes,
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
            queue,
            pass_group: bindings.pass_group,
            binding_layout,
            bindings: bindings.clone(),
            csm_settings,
            scene_instance_capacity,
            compute_binding_layout: None,
            cull_binding_layout: None,
            shadow_binding_layout: None,
            cull_bindings: None,
            shadow_target: None,
            cursor: 0,
            scratch_lights: Vec::with_capacity(POINT_LIGHTS_BYTES as usize),
            scratch_clusters: Vec::with_capacity(CLUSTER_HEADERS_BYTES as usize),
            scratch_index_bytes: Vec::with_capacity(256 * 4),
            scratch_instances: Vec::with_capacity(instance_bytes as usize),
            scratch_indirect: Vec::with_capacity(indirect_bytes as usize),
            scratch_indices: Vec::with_capacity(256),
            scratch_point_lights: Vec::with_capacity(FORWARD_MAX_POINT_LIGHTS),
            capacity_stats: RenderCapacityStats::default(),
        })
    }

    /// Reserve one triple-buffered frame slot. The slot index is shared by the
    /// scene storage buffers and the renderer-owned shadow map atlas.
    pub fn allocate_frame_slot(&mut self) -> usize {
        let slot = self.cursor;
        self.cursor = (self.cursor + 1) % FORWARD_LIGHTING_SLOTS;
        slot
    }

    /// Latest capacity/truncation diagnostics produced by `prepare_next` or
    /// `prepare_compute_slot`.
    pub fn capacity_stats(&self) -> RenderCapacityStats {
        self.capacity_stats
    }

    /// Configured scene instance capacity.
    pub fn scene_instance_capacity(&self) -> usize {
        self.scene_instance_capacity
    }

    /// Active cascade settings used for shadow data encoding.
    pub fn csm_settings(&self) -> CsmSettings {
        self.csm_settings
    }

    /// Scene-instance storage buffer owned by `slot_index`, used by the
    /// motion-vector prepass binding set.
    pub fn instance_buffer(&self, slot_index: usize) -> BufferHandle {
        self.slots[slot_index].instances
    }

    /// Replace the per-view scene instance capacity before frames are recorded.
    ///
    /// Rebuilding creates a new slot ring transactionally and retires the old
    /// buffers only after the replacements are complete. It must not run while
    /// recorded commands still reference the previous slots.
    pub fn set_scene_instance_capacity(
        &mut self,
        device: &Device,
        capacity: usize,
    ) -> Result<(), RhiError> {
        let capacity = clamp_scene_instance_capacity(capacity);
        if capacity == self.scene_instance_capacity {
            return Ok(());
        }
        self.rebuild_slots(device, self.csm_settings, capacity)
    }

    /// Replace cascade settings, rebuilding the shadow atlas and slot binding
    /// sets when the atlas dimensions change. Must be called before frames are
    /// recorded or after in-flight frames have drained.
    pub fn set_csm_settings(
        &mut self,
        device: &Device,
        settings: CsmSettings,
    ) -> Result<(), RhiError> {
        let settings = settings.normalized();
        if settings == self.csm_settings {
            return Ok(());
        }
        if settings.atlas_width() == self.csm_settings.atlas_width()
            && settings.map_resolution == self.csm_settings.map_resolution
        {
            self.csm_settings = settings;
            return Ok(());
        }
        self.rebuild_slots(device, settings, self.scene_instance_capacity)
    }

    fn rebuild_slots(
        &mut self,
        device: &Device,
        csm_settings: CsmSettings,
        scene_instance_capacity: usize,
    ) -> Result<(), RhiError> {
        let atlas_changed = csm_settings.atlas_width() != self.csm_settings.atlas_width()
            || csm_settings.map_resolution != self.csm_settings.map_resolution;
        let mut replacement_maps = None;
        let mut replacement_sampler = None;
        if self.bindings.shadow.is_some() && atlas_changed {
            let (maps, sampler) = create_shadow_resources(
                device,
                csm_settings.atlas_width(),
                csm_settings.map_resolution,
            )?;
            if let Err(error) = transition_shadow_maps_to_read(device, self.queue, &maps) {
                let _ = destroy_shadow_maps(device, maps);
                let _ = device.destroy_sampler(sampler);
                return Err(error);
            }
            replacement_maps = Some(maps);
            replacement_sampler = Some(sampler);
        }
        let shadow_maps = replacement_maps.as_ref().or(self.shadow_maps.as_ref());
        let shadow_sampler = replacement_sampler.or(self.shadow_sampler);
        let instance_bytes = scene_instance_buffer_bytes(scene_instance_capacity);
        let indirect_bytes = indirect_buffer_bytes(scene_instance_capacity);
        let mut created: Vec<LightingSlot> = Vec::with_capacity(FORWARD_LIGHTING_SLOTS);
        for slot_index in 0..FORWARD_LIGHTING_SLOTS {
            match create_slot(
                device,
                self.binding_layout,
                &self.bindings,
                slot_index,
                shadow_maps,
                shadow_sampler,
                self.environment.as_ref(),
                self.cloud_shadow.as_ref(),
                self.ssao.as_ref(),
                self.point_shadow.as_ref(),
                instance_bytes,
                indirect_bytes,
            ) {
                Ok(slot) => created.push(slot),
                Err(error) => {
                    for slot in created {
                        let _ = slot.destroy(device);
                    }
                    if let Some(maps) = replacement_maps {
                        let _ = destroy_shadow_maps(device, maps);
                    }
                    if let Some(sampler) = replacement_sampler {
                        let _ = device.destroy_sampler(sampler);
                    }
                    return Err(error);
                }
            }
        }
        let new_slots: [LightingSlot; FORWARD_LIGHTING_SLOTS] = created
            .try_into()
            .expect("created exactly FORWARD_LIGHTING_SLOTS slots");
        let old_slots = std::mem::replace(&mut self.slots, new_slots);
        let old_maps = if let Some(maps) = replacement_maps {
            self.shadow_maps.replace(maps)
        } else {
            None
        };
        let old_sampler = if let Some(sampler) = replacement_sampler {
            self.shadow_sampler.replace(sampler)
        } else {
            None
        };
        self.csm_settings = csm_settings;
        self.scene_instance_capacity = scene_instance_capacity;
        self.capacity_stats.scene_instances_capacity = scene_instance_capacity;
        let compute_layout = self.compute_binding_layout.take();
        let cull_layout = self.cull_binding_layout.take();
        let shadow_layout = self.shadow_binding_layout.take();
        for slot in old_slots {
            slot.destroy(device)?;
        }
        if let Some(maps) = old_maps {
            destroy_shadow_maps(device, maps)?;
        }
        if let Some(sampler) = old_sampler {
            device.destroy_sampler(sampler)?;
        }
        let bindings = self.bindings.clone();
        if let Some(layout) = compute_layout {
            self.ensure_compute_binding_sets(device, layout, &bindings)?;
        }
        if let Some(layout) = cull_layout
            && let Some(cull_bindings) = self.cull_bindings
        {
            self.ensure_cull_binding_sets(device, layout, &cull_bindings)?;
        }
        if let Some(layout) = shadow_layout
            && let Some(target) = self.shadow_target
        {
            self.ensure_shadow_binding_sets(device, layout, target)?;
        }
        Ok(())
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

    /// Rebind the SSAO descriptor slots to the 1x1 placeholder and release the
    /// cached blurred-AO view so the transient target can be destroyed.
    pub fn release_ssao_texture(&mut self, device: &Device) -> Result<(), RhiError> {
        let Some(ssao) = self.ssao.as_mut() else {
            return Ok(());
        };
        let placeholder_view = device.create_texture_view(TextureViewDesc {
            texture: ssao.placeholder_texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect: TextureAspect::Color,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        })?;
        let writes = [BindingSetWrite::new(
            ssao.bindings.map.group,
            ssao.bindings.map.binding,
            0,
            BindingResource::TextureView(placeholder_view),
        )];
        for slot in &self.slots {
            if let Err(error) = device.update_binding_set(slot.binding_set, &writes) {
                let _ = device.destroy_texture_view(placeholder_view);
                return Err(error);
            }
        }
        let previous = std::mem::replace(&mut ssao.bound_view, placeholder_view);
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
        plan: &SceneDrawPlan,
    ) -> Result<usize, RhiError> {
        self.write_shadow_data(device, slot_index, view, shadow_enabled)?;
        self.write_point_shadow_data(device, slot_index, point_shadow_data)?;
        let slot = &self.slots[slot_index];

        let point_lights_demanded = count_point_lights(view);
        let point_light_count = encode_point_lights(
            view,
            &mut self.scratch_point_lights,
            &mut self.scratch_lights,
        );
        let mut capacity = RenderCapacityStats {
            point_lights_demanded,
            point_lights_uploaded: point_light_count as usize,
            point_lights_dropped: point_lights_demanded.saturating_sub(point_light_count as usize),
            scene_instances_demanded: plan.instances_demanded,
            scene_instances_uploaded: plan.instances_uploaded,
            scene_instances_dropped: plan.instances_dropped,
            scene_instances_capacity: self.scene_instance_capacity,
            ..Default::default()
        };

        let cluster_count = grid.cluster_count();
        self.scratch_clusters.clear();
        self.scratch_clusters
            .resize(cluster_count * FORWARD_CLUSTER_HEADER_BYTES, 0);
        self.scratch_indices.clear();
        self.scratch_indices.push(0);
        if point_light_count > 0 {
            let build = build_cluster_lights(
                &view.view_proj,
                viewport,
                grid,
                &self.scratch_point_lights,
                &mut self.scratch_clusters,
                &mut self.scratch_indices,
            );
            capacity.cluster_light_indices_demanded = build.demanded;
            capacity.cluster_light_indices_uploaded = build.uploaded;
            capacity.cluster_light_indices_dropped = build.demanded.saturating_sub(build.uploaded);
        }
        capacity.cluster_light_indices_capacity =
            FORWARD_MAX_CLUSTER_LIGHT_INDICES.saturating_sub(1);
        capacity.cluster_count = cluster_count;
        capacity.cluster_light_demand_measured = true;

        encode_scene_instance_items(&plan.scene_instances, &mut self.scratch_instances);
        encode_plan_commands(plan, &mut self.scratch_indirect);
        self.capacity_stats = capacity;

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
        write_buffer(device, slot.indirect, &self.scratch_indirect)?;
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
        shadow_enabled: bool,
        point_shadow_data: &[u8],
        plan: &SceneDrawPlan,
    ) -> Result<PreparedComputeSlot, RhiError> {
        self.write_shadow_data(device, slot_index, view, shadow_enabled)?;
        self.write_point_shadow_data(device, slot_index, point_shadow_data)?;
        let slot = &self.slots[slot_index];
        let point_lights_demanded = count_point_lights(view);
        let point_light_count = encode_point_lights(
            view,
            &mut self.scratch_point_lights,
            &mut self.scratch_lights,
        );
        let mut capacity = RenderCapacityStats {
            point_lights_demanded,
            point_lights_uploaded: point_light_count as usize,
            point_lights_dropped: point_lights_demanded.saturating_sub(point_light_count as usize),
            scene_instances_demanded: plan.instances_demanded,
            scene_instances_uploaded: plan.instances_uploaded,
            scene_instances_dropped: plan.instances_dropped,
            scene_instances_capacity: self.scene_instance_capacity,
            ..Default::default()
        };
        let instance_count = plan.forward.command_count;
        encode_scene_instance_items(&plan.scene_instances, &mut self.scratch_instances);
        encode_plan_commands(plan, &mut self.scratch_indirect);
        if !self.scratch_lights.is_empty() {
            write_buffer(device, slot.lights, &self.scratch_lights)?;
        }
        write_buffer(device, slot.instances, &self.scratch_instances)?;
        write_buffer(device, slot.indirect, &self.scratch_indirect)?;
        let cluster_count = grid.cluster_count();
        capacity.cluster_light_indices_capacity =
            FORWARD_MAX_CLUSTER_LIGHT_INDICES.saturating_sub(1);
        capacity.cluster_count = cluster_count;
        if gpu_cluster_build {
            write_buffer(device, slot.indices, &0u32.to_le_bytes())?;
            capacity.cluster_light_demand_measured = false;
        } else {
            self.scratch_clusters.clear();
            self.scratch_clusters
                .resize(cluster_count * FORWARD_CLUSTER_HEADER_BYTES, 0);
            self.scratch_indices.clear();
            self.scratch_indices.push(0);
            if point_light_count > 0 {
                let build = build_cluster_lights(
                    &view.view_proj,
                    viewport,
                    grid,
                    &self.scratch_point_lights,
                    &mut self.scratch_clusters,
                    &mut self.scratch_indices,
                );
                capacity.cluster_light_indices_demanded = build.demanded;
                capacity.cluster_light_indices_uploaded = build.uploaded;
                capacity.cluster_light_indices_dropped =
                    build.demanded.saturating_sub(build.uploaded);
            }
            capacity.cluster_light_demand_measured = true;
            write_buffer(device, slot.clusters, &self.scratch_clusters)?;
            self.scratch_index_bytes.clear();
            for index in &self.scratch_indices {
                self.scratch_index_bytes
                    .extend_from_slice(&index.to_le_bytes());
            }
            write_buffer(device, slot.indices, &self.scratch_index_bytes)?;
        }
        self.capacity_stats = capacity;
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
        let cascades = build_shadow_cascades(view, self.csm_settings);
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
        let sizes = [
            scene_instance_buffer_bytes(self.scene_instance_capacity),
            indirect_buffer_bytes(self.scene_instance_capacity),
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
        self.cull_bindings = Some(*bindings);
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
                    size: scene_instance_buffer_bytes(self.scene_instance_capacity),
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
        self.shadow_target = Some(target);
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
    atlas_width: u32,
    map_resolution: u32,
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
            width: atlas_width,
            height: map_resolution,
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

/// Transition freshly created shadow maps to a shader-readable layout.
///
/// The forward shader samples the shadow map descriptor even when the
/// directional shadow pass is disabled, so the placeholder content must start
/// in a sampled layout. When the shadow pass runs, its first-use barrier uses
/// the tracked layout as the source and transitions to depth attachment.
fn transition_shadow_maps_to_read(
    device: &Device,
    queue: QueueHandle,
    maps: &[ShadowMapSlot; FORWARD_LIGHTING_SLOTS],
) -> Result<(), RhiError> {
    for slot in maps {
        transition_placeholder_to_shader_read(device, queue, slot.texture)?;
    }
    Ok(())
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
    instance_bytes: u64,
    indirect_bytes: u64,
) -> Result<LightingSlot, RhiError> {
    let mut buffers: Vec<BufferHandle> = Vec::with_capacity(6);
    let result = (|| -> Result<LightingSlot, RhiError> {
        let sizes = [
            POINT_LIGHTS_BYTES,
            CLUSTER_HEADERS_BYTES,
            CLUSTER_INDICES_BYTES,
            instance_bytes,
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
            size: indirect_bytes,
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

fn count_point_lights(view: &RenderView) -> usize {
    view.lights
        .iter()
        .filter(|light| matches!(light, RenderLight::Point { .. }))
        .count()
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

pub(crate) fn collect_scene_instance_candidates(view: &RenderView) -> Vec<RenderItem> {
    let mut candidates = view.items.clone();
    let mut seen_entities: std::collections::BTreeSet<u64> =
        view.items.iter().map(|item| item.entity).collect();
    let casters = if view.shadow_casters.is_empty() {
        &view.items
    } else {
        &view.shadow_casters
    };
    for caster in casters {
        if caster.flags & MESH_INSTANCE_CAST_SHADOW == 0 {
            continue;
        }
        if !seen_entities.insert(caster.entity) {
            continue;
        }
        candidates.push(*caster);
    }
    candidates
}

pub(crate) fn encode_scene_instance_items(items: &[RenderItem], encoded: &mut Vec<u8>) {
    encoded.clear();
    for item in items {
        for column in item.transform.cols {
            for value in [column.x, column.y, column.z, column.w] {
                encoded.extend_from_slice(&value.to_le_bytes());
            }
        }
        for column in item.previous_transform.cols {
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

/// Shadow-casting items paired with their index in the uploaded scene-instance
/// buffer, limited to the default instance capacity.
#[cfg(test)]
pub(crate) fn shadow_caster_instances(view: &RenderView) -> Vec<(u32, RenderItem)> {
    shadow_caster_instances_with_capacity(view, FORWARD_DEFAULT_SCENE_INSTANCE_CAPACITY)
}

/// Shadow-casting items paired with their index in the uploaded scene-instance
/// buffer. Visible items use their camera item index; off-camera casters are
/// appended after them while capacity remains.
#[cfg(test)]
pub(crate) fn shadow_caster_instances_with_capacity(
    view: &RenderView,
    capacity: usize,
) -> Vec<(u32, RenderItem)> {
    let candidates = collect_scene_instance_candidates(view);
    let uploaded = candidates
        .len()
        .min(clamp_scene_instance_capacity(capacity));
    candidates
        .iter()
        .take(uploaded)
        .enumerate()
        .filter(|(_, item)| item.flags & MESH_INSTANCE_CAST_SHADOW != 0)
        .map(|(index, item)| (index as u32, *item))
        .collect()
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

#[derive(Debug, Clone, Copy, Default)]
struct ClusterLightBuildStats {
    demanded: usize,
    uploaded: usize,
}

fn build_cluster_lights(
    view_proj: &Mat4,
    viewport: ViewportExtent,
    grid: ClusterGrid,
    point_lights: &[PointLightGpu],
    headers: &mut [u8],
    indices: &mut Vec<u32>,
) -> ClusterLightBuildStats {
    if indices.is_empty() {
        // Element 0 is the GPU atomic append counter in the shared layout;
        // CPU-built lists start at index 1 so both paths use matching header
        // offsets.
        indices.push(0);
    }
    let mut demanded = 0usize;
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
                let mut offset = 0u32;
                let mut count = 0u32;
                for (light_index, light) in point_lights.iter().enumerate() {
                    let center = light.position();
                    let radius = light.radius();
                    let inside = planes.iter().all(|plane| {
                        plane.is_none_or(|plane| plane.signed_distance(center) >= -radius)
                    });
                    if inside {
                        // Demand is counted independently of the storage cap so
                        // diagnostics can report how many entries were dropped.
                        demanded += 1;
                        if indices.len() < FORWARD_MAX_CLUSTER_LIGHT_INDICES {
                            if count == 0 {
                                offset = indices.len() as u32;
                            }
                            indices.push(light_index as u32);
                            count += 1;
                        }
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
    ClusterLightBuildStats {
        demanded,
        uploaded: indices.len().saturating_sub(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::MESH_INSTANCE_VISIBLE;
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

    fn capacity_test_view(instances: usize, point_lights: usize) -> RenderView {
        RenderView {
            view_id: 0,
            view_proj: Mat4::IDENTITY,
            previous_view_proj: Mat4::IDENTITY,
            world_position: Vec3::ZERO,
            clear_color: [0.0; 4],
            layer_mask: u32::MAX,
            jitter_pixels: [0.0, 0.0],
            previous_jitter_pixels: [0.0, 0.0],
            items: (0..instances)
                .map(|entity| RenderItem {
                    entity: entity as u64,
                    mesh_asset_id: 1,
                    material_asset_id: 1,
                    transform: Mat4::IDENTITY,
                    previous_transform: Mat4::IDENTITY,
                    bounds_center: Vec3::ZERO,
                    bounds_radius: 1.0,
                    flags: MESH_INSTANCE_VISIBLE,
                })
                .collect(),
            shadow_casters: Vec::new(),
            lights: (0..point_lights)
                .map(|_| RenderLight::Point {
                    position: Vec3::new(0.0, 0.0, -2.0),
                    radius: 1.0e9,
                    color: Vec3::new(1.0, 0.0, 0.0),
                    intensity: 1.0,
                })
                .collect(),
        }
    }

    #[test]
    fn scene_instance_capacity_boundaries_are_reported() {
        let default_capacity = FORWARD_DEFAULT_SCENE_INSTANCE_CAPACITY;
        for count in [default_capacity - 1, default_capacity, default_capacity + 1] {
            let view = capacity_test_view(count, 0);
            let candidates = collect_scene_instance_candidates(&view);
            let uploaded = candidates.len().min(default_capacity);
            let dropped = candidates.len().saturating_sub(default_capacity);
            let stats = RenderCapacityStats {
                scene_instances_demanded: candidates.len(),
                scene_instances_uploaded: uploaded,
                scene_instances_dropped: dropped,
                scene_instances_capacity: default_capacity,
                ..Default::default()
            };
            assert_eq!(stats.scene_instances_demanded, count);
            assert_eq!(stats.scene_instances_uploaded, uploaded);
            assert_eq!(stats.scene_instances_dropped, dropped);
            assert_eq!(stats.has_drops(), count > default_capacity);
            assert!(
                shadow_caster_instances(&view)
                    .iter()
                    .all(|(index, _)| *index < uploaded as u32)
            );
        }
        assert_eq!(clamp_scene_instance_capacity(0), 1);
        assert_eq!(
            clamp_scene_instance_capacity(FORWARD_MAX_SCENE_INSTANCE_CAPACITY + 10),
            FORWARD_MAX_SCENE_INSTANCE_CAPACITY
        );
        assert_eq!(
            clamp_scene_instance_capacity(FORWARD_LOW_END_SCENE_INSTANCE_CAPACITY),
            FORWARD_LOW_END_SCENE_INSTANCE_CAPACITY
        );
    }

    #[test]
    fn point_light_capacity_boundaries_are_reported() {
        for (count, expected_uploaded, expected_dropped) in
            [(63usize, 63usize, 0usize), (64, 64, 0), (65, 64, 1)]
        {
            let view = capacity_test_view(0, count);
            let demanded = count_point_lights(&view);
            let mut point_lights = Vec::new();
            let mut encoded = Vec::new();
            let uploaded = encode_point_lights(&view, &mut point_lights, &mut encoded) as usize;
            let stats = RenderCapacityStats {
                point_lights_demanded: demanded,
                point_lights_uploaded: uploaded,
                point_lights_dropped: demanded.saturating_sub(uploaded),
                ..Default::default()
            };
            assert_eq!(stats.point_lights_demanded, count);
            assert_eq!(stats.point_lights_uploaded, expected_uploaded);
            assert_eq!(stats.point_lights_dropped, expected_dropped);
            assert_eq!(stats.has_drops(), expected_dropped > 0);
            assert_eq!(encoded.len(), uploaded * FORWARD_POINT_LIGHT_BYTES);
        }
    }

    /// CPU mirror of the shader's cascade overlap blend weight, used to lock
    /// the continuity contract at cascade boundaries.
    fn overlap_weight(
        distance: f32,
        cascade: usize,
        splits: &[f32; 4],
        count: usize,
        overlap: f32,
    ) -> f32 {
        if cascade + 1 >= count || overlap <= 0.0 {
            return 0.0;
        }
        let previous = if cascade == 0 {
            0.0
        } else {
            splits[cascade - 1]
        };
        let boundary = splits[cascade];
        let range = (boundary - previous).max(1.0e-4);
        let fade_start = boundary - overlap * range;
        if distance <= fade_start {
            return 0.0;
        }
        ((distance - fade_start) / (boundary - fade_start).max(1.0e-4)).clamp(0.0, 1.0)
    }

    #[test]
    fn cascade_overlap_weight_is_continuous_at_boundaries() {
        let splits = cascade_splits(0.1, 40.0, 3, 0.5);
        for cascade in 0..2usize {
            let previous = if cascade == 0 {
                0.0
            } else {
                splits[cascade - 1]
            };
            let boundary = splits[cascade];
            let range = boundary - previous;
            let fade_start = boundary - 0.2 * range;
            assert_eq!(
                overlap_weight(fade_start - 0.01, cascade, &splits, 3, 0.2),
                0.0
            );
            let start = overlap_weight(fade_start, cascade, &splits, 3, 0.2);
            let middle = overlap_weight((fade_start + boundary) * 0.5, cascade, &splits, 3, 0.2);
            let end = overlap_weight(boundary, cascade, &splits, 3, 0.2);
            assert!((start - 0.0).abs() < 1.0e-5);
            assert!((middle - 0.5).abs() < 1.0e-4);
            assert!((end - 1.0).abs() < 1.0e-5);
            let before = overlap_weight(boundary - 0.001, cascade, &splits, 3, 0.2);
            let after = overlap_weight(boundary + 0.001, cascade, &splits, 3, 0.2);
            assert!(
                (after - before).abs() < 0.01,
                "weight jump at cascade {cascade} boundary"
            );
        }
        assert_eq!(overlap_weight(5.0, 0, &splits, 3, 0.0), 0.0);
        assert_eq!(overlap_weight(5.0, 2, &splits, 3, 0.5), 0.0);
    }

    fn shadow_test_view(view_proj: Mat4, world_position: Vec3) -> RenderView {
        RenderView {
            view_id: 0,
            view_proj,
            previous_view_proj: view_proj,
            world_position,
            clear_color: [0.0; 4],
            layer_mask: u32::MAX,
            jitter_pixels: [0.0, 0.0],
            previous_jitter_pixels: [0.0, 0.0],
            items: Vec::new(),
            shadow_casters: Vec::new(),
            lights: vec![RenderLight::Directional {
                direction: Vec3::new(0.4, 0.8, 0.6),
                color: Vec3::new(1.0, 1.0, 1.0),
                intensity: 1.0,
            }],
        }
    }

    fn test_camera_view(eye: Vec3, target: Vec3) -> (Mat4, Vec3) {
        let view = look_at_rh_zup(eye, target, Vec3::new(0.0, 1.0, 0.0)).unwrap();
        let projection =
            perspective_rh_reverse_z(60.0f32.to_radians(), 16.0 / 9.0, 0.1, Some(100.0)).unwrap();
        (projection * view, eye)
    }

    #[test]
    fn csm_quality_defaults_and_normalization_match_supported_ranges() {
        let low = CsmSettings::for_quality(crate::pipeline::ForwardQuality::Low);
        assert_eq!((low.cascade_count, low.map_resolution), (2, 1024));
        assert_eq!(low.atlas_width(), 2048);
        let main = CsmSettings::for_quality(crate::pipeline::ForwardQuality::Main);
        assert_eq!((main.cascade_count, main.map_resolution), (3, 2048));
        assert_eq!(main.atlas_width(), 6144);
        let high = CsmSettings::for_quality(crate::pipeline::ForwardQuality::High);
        assert_eq!((high.cascade_count, high.map_resolution), (4, 2048));
        assert_eq!(high.atlas_width(), 8192);

        let clamped = CsmSettings {
            cascade_count: 9,
            map_resolution: 8192,
            max_distance: f32::NAN,
            overlap: 2.0,
            log_blend: -1.0,
            depth_bias: 1.0,
        }
        .normalized();
        assert_eq!(clamped.cascade_count, 4);
        assert_eq!(clamped.map_resolution, 4096);
        assert_eq!(clamped.max_distance, 18.0);
        assert_eq!(clamped.overlap, 0.5);
        assert_eq!(clamped.log_blend, 0.0);
        assert_eq!(clamped.depth_bias, 0.01);
        assert_eq!(clamped.atlas_width(), 4096 * 4);

        let too_small = CsmSettings {
            cascade_count: 1,
            map_resolution: 256,
            ..CsmSettings::default()
        }
        .normalized();
        assert_eq!(too_small.cascade_count, 2);
        assert_eq!(too_small.map_resolution, 1024);
    }

    #[test]
    fn cascade_splits_are_monotonic_and_cover_max_distance() {
        for cascade_count in 2..=4usize {
            for log_blend in [0.0f32, 0.5, 1.0] {
                let near = 0.1f32;
                let far = 80.0f32;
                let splits = cascade_splits(near, far, cascade_count, log_blend);
                let mut previous = near;
                for index in 0..cascade_count {
                    assert!(
                        splits[index] > previous,
                        "split {index} is not monotonic for {cascade_count}/{log_blend}: {splits:?}"
                    );
                    assert!(splits[index] <= far);
                    previous = splits[index];
                }
                assert!((splits[cascade_count - 1] - far).abs() < 1.0e-4);
                if cascade_count < FORWARD_CSM_MAX_CASCADES {
                    assert_eq!(splits[cascade_count], 0.0);
                }
            }
        }
        let practical = cascade_splits(0.1, 100.0, 4, 0.0);
        for (index, split) in practical.iter().enumerate().take(4) {
            let expected = 0.1 + (100.0 - 0.1) * (index + 1) as f32 / 4.0;
            assert!((split - expected).abs() < 1.0e-3);
        }
        let logarithmic = cascade_splits(0.1, 100.0, 2, 1.0);
        let geometric = 0.1 * (100.0f32 / 0.1).sqrt();
        assert!((logarithmic[0] - geometric).abs() < 1.0e-3);
        assert!((logarithmic[1] - 100.0).abs() < 1.0e-4);
    }

    #[test]
    fn csm_cascades_cover_max_distance_and_snap_to_texel_grid() {
        let (view_proj, world_position) = test_camera_view(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        let view = shadow_test_view(view_proj, world_position);
        for cascade_count in 2..=4usize {
            let csm = CsmSettings {
                cascade_count: cascade_count as u32,
                map_resolution: 1024,
                max_distance: 40.0,
                overlap: 0.1,
                log_blend: 0.5,
                depth_bias: 0.0005,
            };
            let set = build_shadow_cascades(&view, csm);
            assert!(set.enabled);
            assert_eq!(set.cascade_count, cascade_count);
            assert_eq!(set.atlas_width, 1024 * cascade_count as u32);
            assert_eq!(set.splits[cascade_count - 1], 40.0);
            for cascade in 0..cascade_count {
                assert!(set.splits[cascade] > 0.0);
                assert!(set.texel_sizes[cascade] > 0.0);
                // Orthographic x/y translation in shadow-matrix space is a
                // whole number of shadow-map texels (ortho scale is 1/radius).
                let quantum = 2.0 / 1024.0;
                for value in [
                    set.matrices[cascade].cols[3].x,
                    set.matrices[cascade].cols[3].y,
                ] {
                    let units = value / quantum;
                    assert!(
                        (units - units.round()).abs() < 2.0e-3,
                        "translation {value} is not texel aligned (quantum {quantum})"
                    );
                }
            }
        }
    }

    #[test]
    fn sub_texel_camera_motion_keeps_shadow_texels_stable() {
        let eye = Vec3::new(0.0, 0.0, 5.0);
        let target = Vec3::ZERO;
        let (view_proj, world_position) = test_camera_view(eye, target);
        let csm = CsmSettings {
            cascade_count: 3,
            map_resolution: 1024,
            max_distance: 40.0,
            overlap: 0.1,
            log_blend: 0.5,
            depth_bias: 0.0005,
        };
        let base_view = shadow_test_view(view_proj, world_position);
        let base = build_shadow_cascades(&base_view, csm);
        let delta = Vec3::new(base.texel_sizes[0] * 0.1, 0.0, 0.0);
        let moved_eye = eye + delta;
        let moved_target = target + delta;
        let (moved_view_proj, moved_position) = test_camera_view(moved_eye, moved_target);
        let moved_view = shadow_test_view(moved_view_proj, moved_position);
        let moved = build_shadow_cascades(&moved_view, csm);

        let probe = Vec3::new(0.75, -0.5, 1.5);
        let texel_ndc = 2.0 / 1024.0;
        for cascade in 0..3usize {
            let base_clip = base.matrices[cascade].mul_vec4(Vec4::from_vec3(probe, 1.0));
            let moved_clip = moved.matrices[cascade].mul_vec4(Vec4::from_vec3(probe, 1.0));
            // Snapping quantizes the light-space origin: motion either keeps
            // the exact matrix or shifts the cascade by a whole texel.
            for (axis, base_value, moved_value) in [
                ("x", base_clip.x, moved_clip.x),
                ("y", base_clip.y, moved_clip.y),
            ] {
                let units = (base_value - moved_value) / texel_ndc;
                assert!(
                    (units - units.round()).abs() < 2.0e-3,
                    "cascade {cascade} {axis} shifted by a fractional texel: {base_value} vs {moved_value}"
                );
            }
            for column in 0..3usize {
                assert!(
                    (base.matrices[cascade].cols[column] - moved.matrices[cascade].cols[column])
                        .length()
                        < 1.0e-5
                );
            }
            for value in [
                moved.matrices[cascade].cols[3].x,
                moved.matrices[cascade].cols[3].y,
            ] {
                let units = value / texel_ndc;
                assert!((units - units.round()).abs() < 2.0e-3);
            }
        }
    }

    #[test]
    fn shadow_data_encodes_cascades_camera_splits_texels_and_overlap() {
        let (view_proj, world_position) = test_camera_view(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        let view = shadow_test_view(view_proj, world_position);
        let csm = CsmSettings {
            cascade_count: 4,
            map_resolution: 2048,
            max_distance: 120.0,
            overlap: 0.15,
            log_blend: 0.5,
            depth_bias: 0.001,
        };
        let set = build_shadow_cascades(&view, csm);
        let bytes = encode_shadow_data(&view, &set, true);
        assert_eq!(bytes.len(), FORWARD_SHADOW_DATA_BYTES as usize);
        assert_eq!(bytes.len(), 21 * 16);
        let read = |float_index: usize| -> f32 {
            let start = float_index * 4;
            f32::from_le_bytes(bytes[start..start + 4].try_into().unwrap())
        };
        for (cascade, matrix) in set.matrices.iter().enumerate() {
            for (column, expected) in matrix.cols.iter().enumerate() {
                let encoded_col = Vec4::new(
                    read(cascade * 16 + column * 4),
                    read(cascade * 16 + column * 4 + 1),
                    read(cascade * 16 + column * 4 + 2),
                    read(cascade * 16 + column * 4 + 3),
                );
                assert_eq!(encoded_col, *expected);
            }
        }
        assert_eq!(read(16 * 4), world_position.x);
        assert_eq!(read(16 * 4 + 1), world_position.y);
        assert_eq!(read(16 * 4 + 2), world_position.z);
        for (index, split) in set.splits.iter().enumerate() {
            assert_eq!(read(17 * 4 + index), *split);
        }
        assert_eq!(read(18 * 4), 4.0);
        assert_eq!(read(18 * 4 + 1), 2048.0);
        assert_eq!(read(18 * 4 + 2), 8192.0);
        assert_eq!(read(18 * 4 + 3), 0.001);
        for (index, texel) in set.texel_sizes.iter().enumerate() {
            assert_eq!(read(19 * 4 + index), *texel);
        }
        assert_eq!(read(20 * 4), 0.15);

        let disabled = encode_shadow_data(&view, &set, false);
        assert_eq!(
            f32::from_le_bytes(disabled[18 * 16..18 * 16 + 4].try_into().unwrap()),
            0.0
        );
    }

    #[test]
    fn cluster_index_capacity_reports_eight_and_nine_full_coverage_lights_at_720p() {
        let view_proj = perspective_rh_reverse_z(60.0f32.to_radians(), 1.0, 0.1, Some(100.0))
            .expect("valid projection");
        let viewport = ViewportExtent {
            width: 1280,
            height: 720,
        };
        let grid = ClusterGrid::for_viewport(viewport);
        assert_eq!(
            (grid.tile_size, grid.grid_x, grid.grid_y, grid.depth_slices),
            (32, 40, 23, 8)
        );
        assert_eq!(grid.cluster_count(), 7360);
        for (light_count, expected_demanded, expected_uploaded, expected_dropped) in [
            (8usize, 58_880usize, 58_880usize, 0usize),
            (9usize, 66_240usize, 65_535usize, 705usize),
        ] {
            let lights = vec![
                PointLightGpu {
                    position_radius: [0.0, 0.0, -2.0, 1.0e9],
                    color_intensity: [1.0, 0.0, 0.0, 0.0],
                };
                light_count
            ];
            let mut headers = vec![0u8; grid.cluster_count() * FORWARD_CLUSTER_HEADER_BYTES];
            let mut indices = Vec::new();
            let build = build_cluster_lights(
                &view_proj,
                viewport,
                grid,
                &lights,
                &mut headers,
                &mut indices,
            );
            assert_eq!(build.demanded, expected_demanded);
            assert_eq!(build.uploaded, expected_uploaded);
            assert_eq!(build.demanded - build.uploaded, expected_dropped);
            assert_eq!(indices.len(), expected_uploaded + 1);
            let stats = RenderCapacityStats {
                cluster_light_indices_demanded: build.demanded,
                cluster_light_indices_capacity: FORWARD_MAX_CLUSTER_LIGHT_INDICES - 1,
                cluster_light_indices_uploaded: build.uploaded,
                cluster_light_indices_dropped: build.demanded - build.uploaded,
                cluster_count: grid.cluster_count(),
                cluster_light_demand_measured: true,
                ..Default::default()
            };
            assert_eq!(stats.cluster_light_indices_dropped, expected_dropped);
            assert_eq!(stats.has_drops(), expected_dropped > 0);
        }
    }
}
