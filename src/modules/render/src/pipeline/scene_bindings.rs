//! Reflection-driven binding resolution and frame-view encoding for scene
//! renderers.
//!
//! The four physical binding groups are an engine contract (Global,
//! FrameView, Pass, Material), but individual descriptor slots inside a group
//! are not hardcoded by the renderer. Scene passes declare semantic parameter
//! names in their shaders; this module resolves those names to reflected
//! physical bindings so pipelines can change slot assignment without changing
//! `ForwardSceneRenderer` or its pass resources.

use resonate_math::Vec3;
use resonate_rhi::{BindingResource, Device};
use thiserror::Error;

use crate::extract::{RenderLight, RenderView};
use crate::graph::ViewportExtent;
use crate::material::{MaterialError, MaterialResourceBinding, MaterialResourceValue};
use crate::shader::{
    BindingArtifact, BindingKindArtifact, ParameterBlockArtifact, ShaderLayoutArtifact,
};
use crate::texture::{
    GpuTextureCache, PLACEHOLDER_BLACK_ASSET_ID, PLACEHOLDER_FLAT_NORMAL_ASSET_ID,
    PLACEHOLDER_WHITE_ASSET_ID,
};

use super::lighting::ClusterGrid;

/// Default shader parameter names for the forward scene binding contract.
pub const SCENE_FRAME_VIEW_BLOCK: &str = "frameView";
/// Default pass storage buffer name for point lights.
pub const SCENE_POINT_LIGHTS_BINDING: &str = "pointLights";
/// Default pass storage buffer name for cluster headers.
pub const SCENE_CLUSTERS_BINDING: &str = "clusters";
/// Default pass storage buffer name for cluster light-index lists.
pub const SCENE_CLUSTER_LIGHT_INDICES_BINDING: &str = "clusterLightIndices";
/// Default pass storage buffer name for scene instance matrices and bounds.
pub const SCENE_SCENE_INSTANCES_BINDING: &str = "sceneInstances";
/// Default compute storage buffer name for indirect draw arguments.
pub const SCENE_INDIRECT_COMMANDS_BINDING: &str = "indirectCommands";
/// Default pass storage buffer name for shadow cascade data.
pub const SCENE_SHADOW_DATA_BINDING: &str = "shadowData";
/// Default pass sampled texture name for the directional shadow atlas.
pub const SCENE_SHADOW_MAP_BINDING: &str = "shadowMap";
/// Default pass sampler name for sampling the directional shadow atlas.
pub const SCENE_SHADOW_SAMPLER_BINDING: &str = "shadowSampler";
/// Default pass sampled texture name for the captured sky environment.
pub const SCENE_ENVIRONMENT_MAP_BINDING: &str = "environmentMap";
/// Default pass sampler name for the captured sky environment.
pub const SCENE_ENVIRONMENT_SAMPLER_BINDING: &str = "environmentSampler";
/// Default pass sampled texture name for the cloud shadow map.
pub const SCENE_CLOUD_SHADOW_MAP_BINDING: &str = "cloudShadowMap";
/// Default pass sampler name for the cloud shadow map.
pub const SCENE_CLOUD_SHADOW_SAMPLER_BINDING: &str = "cloudShadowSampler";
/// Default pass sampled texture name for the blurred SSAO factor.
pub const SCENE_SSAO_MAP_BINDING: &str = "ssaoMap";
/// Default pass sampler name for the blurred SSAO factor.
pub const SCENE_SSAO_SAMPLER_BINDING: &str = "ssaoSampler";
/// Default pass bindings for the point-light shadow atlas and its per-frame
/// selected-light data buffer.
pub const SCENE_POINT_SHADOW_MAP_BINDING: &str = "pointShadowMap";
pub const SCENE_POINT_SHADOW_SAMPLER_BINDING: &str = "pointShadowSampler";
pub const SCENE_POINT_SHADOW_DATA_BINDING: &str = "pointShadowLights";

/// Shader parameter names used to resolve the scene-frame/pass binding
/// contract. Pipelines may override names for custom shader conventions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneBindingNames {
    pub frame_view: &'static str,
    pub point_lights: &'static str,
    pub clusters: &'static str,
    pub cluster_light_indices: &'static str,
    pub scene_instances: &'static str,
    pub indirect_commands: &'static str,
    pub shadow_data: &'static str,
    pub shadow_map: &'static str,
    pub shadow_sampler: &'static str,
    pub environment_map: &'static str,
    pub environment_sampler: &'static str,
    pub cloud_shadow_map: &'static str,
    pub cloud_shadow_sampler: &'static str,
    pub ssao_map: &'static str,
    pub ssao_sampler: &'static str,
    pub point_shadow_map: &'static str,
    pub point_shadow_sampler: &'static str,
    pub point_shadow_data: &'static str,
}

impl Default for SceneBindingNames {
    fn default() -> Self {
        Self {
            frame_view: SCENE_FRAME_VIEW_BLOCK,
            point_lights: SCENE_POINT_LIGHTS_BINDING,
            clusters: SCENE_CLUSTERS_BINDING,
            cluster_light_indices: SCENE_CLUSTER_LIGHT_INDICES_BINDING,
            scene_instances: SCENE_SCENE_INSTANCES_BINDING,
            indirect_commands: SCENE_INDIRECT_COMMANDS_BINDING,
            shadow_data: SCENE_SHADOW_DATA_BINDING,
            shadow_map: SCENE_SHADOW_MAP_BINDING,
            shadow_sampler: SCENE_SHADOW_SAMPLER_BINDING,
            environment_map: SCENE_ENVIRONMENT_MAP_BINDING,
            environment_sampler: SCENE_ENVIRONMENT_SAMPLER_BINDING,
            cloud_shadow_map: SCENE_CLOUD_SHADOW_MAP_BINDING,
            cloud_shadow_sampler: SCENE_CLOUD_SHADOW_SAMPLER_BINDING,
            ssao_map: SCENE_SSAO_MAP_BINDING,
            ssao_sampler: SCENE_SSAO_SAMPLER_BINDING,
            point_shadow_map: SCENE_POINT_SHADOW_MAP_BINDING,
            point_shadow_sampler: SCENE_POINT_SHADOW_SAMPLER_BINDING,
            point_shadow_data: SCENE_POINT_SHADOW_DATA_BINDING,
        }
    }
}

/// Errors from resolving scene shader bindings and frame-view layout.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SceneBindingError {
    #[error("scene shader layout is invalid: {0}")]
    InvalidLayout(String),
    #[error("scene shader is missing Group 1 frame-view ParameterBlock '{name}'")]
    MissingFrameView { name: String },
    #[error("frame-view block '{block}' must live in Group 1, found Group {group}")]
    FrameViewGroup { block: String, group: u32 },
    #[error("frame-view block '{block}' field '{field}' is invalid: {message}")]
    FrameViewField {
        block: String,
        field: String,
        message: String,
    },
    #[error("frame-view block '{block}' must not declare resource field '{field}'")]
    FrameViewResourceField { block: String, field: String },
    #[error("frame-view block '{block}' has no reflected uniform binding")]
    FrameViewUniformBinding { block: String },
    #[error("scene shader is missing Group 2 storage buffer '{name}'")]
    MissingStorageBinding { name: String },
    #[error("scene storage binding '{name}' is invalid: {message}")]
    InvalidStorageBinding { name: String, message: String },
    #[error("scene pass storage bindings must all live in Group 2; '{name}' is in Group {group}")]
    StorageBindingGroup { name: String, group: u32 },
    #[error("cluster build compute shader binding '{name}' is invalid: {message}")]
    InvalidClusterBuildBinding { name: String, message: String },
    #[error("visibility cull compute shader binding '{name}' is invalid: {message}")]
    InvalidVisibilityCullBinding { name: String, message: String },
    #[error("scene shadow binding '{name}' is invalid: {message}")]
    InvalidShadowBinding { name: String, message: String },
    #[error("scene shadow bindings are incomplete; missing '{name}'")]
    MissingShadowBinding { name: String },
    #[error("scene environment binding '{name}' is invalid: {message}")]
    InvalidEnvironmentBinding { name: String, message: String },
    #[error("scene environment bindings are incomplete; missing '{name}'")]
    MissingEnvironmentBinding { name: String },
    #[error("scene cloud shadow binding '{name}' is invalid: {message}")]
    InvalidCloudBinding { name: String, message: String },
    #[error("scene cloud shadow bindings are incomplete; missing '{name}'")]
    MissingCloudBinding { name: String },
    #[error("scene SSAO binding '{name}' is invalid: {message}")]
    InvalidSsaoBinding { name: String, message: String },
    #[error("scene SSAO bindings are incomplete; missing '{name}'")]
    MissingSsaoBinding { name: String },
    #[error("scene point shadow binding '{name}' is invalid: {message}")]
    InvalidPointShadowBinding { name: String, message: String },
    #[error("scene point shadow bindings are incomplete; missing '{name}'")]
    MissingPointShadowBinding { name: String },
}

/// Reflected storage-buffer descriptor slot for one scene pass role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneStorageBinding {
    pub group: u32,
    pub binding: u32,
}

/// Reflected sampled-texture descriptor slot for one scene pass role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneTextureBinding {
    pub group: u32,
    pub binding: u32,
}

/// Reflected sampler descriptor slot for one scene pass role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneSamplerBinding {
    pub group: u32,
    pub binding: u32,
}

/// Resolved directional shadow bindings for the forward scene pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneShadowBindings {
    pub data: SceneStorageBinding,
    pub map: SceneTextureBinding,
    pub sampler: SceneSamplerBinding,
}

/// Resolved captured-environment bindings for the forward scene pass.
///
/// Both slots are optional as a pair: a scene shader without the IBL variant
/// declares neither, and the renderer then keeps the analytic environment
/// fallback without touching any descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneEnvironmentBindings {
    pub map: SceneTextureBinding,
    pub sampler: SceneSamplerBinding,
}

/// Resolved cloud shadow bindings for the forward scene pass.
///
/// Like the environment pair, the texture and sampler are all-or-nothing. A
/// shader without the cloud variant declares neither and the renderer keeps a
/// fully lit default factor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneCloudBindings {
    pub map: SceneTextureBinding,
    pub sampler: SceneSamplerBinding,
}

/// Resolved blurred-SSAO bindings for the forward scene pass.
///
/// The pair is optional for the same reason as the environment and cloud
/// pairs: shaders without the SSAO variant declare neither and keep the
/// ambient term unoccluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneSsaoBindings {
    pub map: SceneTextureBinding,
    pub sampler: SceneSamplerBinding,
}

/// Resolved point-light shadow bindings.
///
/// The atlas pair is optional: shaders without point shadows declare neither
/// `pointShadowMap` nor `pointShadowSampler` and keep the point-light term
/// fully lit. The data buffer is optional as well so older forward variants
/// stay compatible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScenePointShadowBindings {
    pub data: Option<SceneStorageBinding>,
    pub map: SceneTextureBinding,
    pub sampler: SceneSamplerBinding,
}

/// Offsets of the semantic `float4` fields in the reflected frame-view block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameViewFieldOffsets {
    pub view_proj: [u32; 4],
    pub light_dir: u32,
    pub light_color: u32,
    pub ambient: u32,
    pub cluster_grid: u32,
    pub viewport: u32,
    pub tint: u32,
    /// Optional linear exposure slot. The inline LDR forward variant reads it so
    /// the scene pass can tone map without a separate resolve pass; HDR-only
    /// shaders leave the field out and it is never written.
    pub exposure: Option<u32>,
    /// Optional captured-environment slot: `x` selects the IBL path and `y`
    /// carries the widest prefiltered mip index. Shaders that keep only the
    /// analytic fallback leave the field out.
    pub environment: Option<u32>,
    /// Optional cloud shadow slot: `x` selects the cloud factor, `z` carries
    /// the world-space region the cloud shadow map covers. Shaders recorded
    /// without a cloud pass leave the field out and keep the factor at 1.0.
    pub cloud: Option<u32>,
    /// Optional SSAO slot: `x` selects the ambient-occlusion factor and the
    /// remaining lanes carry the radius/intensity for diagnostics. Shaders
    /// recorded without SSAO leave the field out and keep the factor at 1.0.
    pub ssao: Option<u32>,
}

/// Reflection-derived frame-view block layout and encoder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameViewLayout {
    pub block_name: String,
    pub block_size: u32,
    pub fields: FrameViewFieldOffsets,
}

impl FrameViewLayout {
    /// Validate and capture the semantic `float4` fields from `block`.
    pub fn from_block(block: &ParameterBlockArtifact) -> Result<Self, SceneBindingError> {
        if block.group != 1 {
            return Err(SceneBindingError::FrameViewGroup {
                block: block.name.clone(),
                group: block.group,
            });
        }
        if block.size_bytes == 0 {
            return Err(SceneBindingError::FrameViewField {
                block: block.name.clone(),
                field: "<block>".to_string(),
                message: "block size must not be zero".to_string(),
            });
        }
        for field in &block.fields {
            if field.binding.is_some() {
                return Err(SceneBindingError::FrameViewResourceField {
                    block: block.name.clone(),
                    field: field.name.clone(),
                });
            }
        }
        let field = |name: &str| -> Result<u32, SceneBindingError> {
            let artifact = block
                .field(name)
                .ok_or_else(|| SceneBindingError::FrameViewField {
                    block: block.name.clone(),
                    field: name.to_string(),
                    message: "required field is missing".to_string(),
                })?;
            if artifact.slang_type != "float4" {
                return Err(SceneBindingError::FrameViewField {
                    block: block.name.clone(),
                    field: name.to_string(),
                    message: format!("expected float4, found '{}'", artifact.slang_type),
                });
            }
            let offset = artifact
                .offset
                .ok_or_else(|| SceneBindingError::FrameViewField {
                    block: block.name.clone(),
                    field: name.to_string(),
                    message: "field has no reflected uniform offset".to_string(),
                })?;
            let size = artifact.size.unwrap_or(16);
            if size < 16 {
                return Err(SceneBindingError::FrameViewField {
                    block: block.name.clone(),
                    field: name.to_string(),
                    message: format!("field reserves {size} bytes, expected at least 16"),
                });
            }
            let end = offset
                .checked_add(16)
                .ok_or_else(|| SceneBindingError::FrameViewField {
                    block: block.name.clone(),
                    field: name.to_string(),
                    message: "field offset overflows u32".to_string(),
                })?;
            if end > block.size_bytes {
                return Err(SceneBindingError::FrameViewField {
                    block: block.name.clone(),
                    field: name.to_string(),
                    message: format!(
                        "field range [{offset}, {end}) exceeds block size {}",
                        block.size_bytes
                    ),
                });
            }
            Ok(offset)
        };
        let fields = FrameViewFieldOffsets {
            view_proj: [
                field("viewProj0")?,
                field("viewProj1")?,
                field("viewProj2")?,
                field("viewProj3")?,
            ],
            light_dir: field("lightDir")?,
            light_color: field("lightColor")?,
            ambient: field("ambient")?,
            cluster_grid: field("clusterGrid")?,
            viewport: field("viewport")?,
            tint: field("tint")?,
            exposure: if block.field("exposure").is_some() {
                Some(field("exposure")?)
            } else {
                None
            },
            environment: if block.field("environment").is_some() {
                Some(field("environment")?)
            } else {
                None
            },
            cloud: if block.field("cloud").is_some() {
                Some(field("cloud")?)
            } else {
                None
            },
            ssao: if block.field("ssao").is_some() {
                Some(field("ssao")?)
            } else {
                None
            },
        };
        Ok(Self {
            block_name: block.name.clone(),
            block_size: block.size_bytes,
            fields,
        })
    }

    /// Encode one frame's scene-wide data at the reflected field offsets using
    /// the view's unjittered projection.
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &self,
        view: &RenderView,
        grid: ClusterGrid,
        viewport: ViewportExtent,
        tint: [f32; 4],
        exposure: f32,
        environment: [f32; 4],
        cloud: [f32; 4],
        ssao: [f32; 4],
    ) -> Vec<u8> {
        self.encode_with_view_proj(
            view,
            view.view_proj,
            grid,
            viewport,
            tint,
            exposure,
            environment,
            cloud,
            ssao,
        )
    }

    /// Encode one frame's scene-wide data using an explicit projection matrix,
    /// which lets temporal AA supply its jittered projection without mutating
    /// the view packet.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_with_view_proj(
        &self,
        view: &RenderView,
        view_proj: resonate_math::Mat4,
        grid: ClusterGrid,
        viewport: ViewportExtent,
        tint: [f32; 4],
        exposure: f32,
        environment: [f32; 4],
        cloud: [f32; 4],
        ssao: [f32; 4],
    ) -> Vec<u8> {
        let mut bytes = vec![0u8; self.block_size as usize];
        for (column, offset) in view_proj.cols.iter().zip(self.fields.view_proj) {
            write_vec4(&mut bytes, offset, [column.x, column.y, column.z, column.w]);
        }
        let (light_direction, light_color) = directional_light(view);
        // Neutral ambient color plus the procedural environment intensity that
        // drives the preview shader's sky fallback.
        let ambient = [0.16, 0.18, 0.22, 1.0];
        let cluster_grid = [
            grid.grid_x as f32,
            grid.grid_y as f32,
            grid.depth_slices as f32,
            grid.tile_size as f32,
        ];
        let viewport = [
            viewport.width as f32,
            viewport.height as f32,
            1.0 / viewport.width.max(1) as f32,
            1.0 / viewport.height.max(1) as f32,
        ];
        write_vec4(&mut bytes, self.fields.light_dir, light_direction);
        write_vec4(&mut bytes, self.fields.light_color, light_color);
        write_vec4(&mut bytes, self.fields.ambient, ambient);
        write_vec4(&mut bytes, self.fields.cluster_grid, cluster_grid);
        write_vec4(&mut bytes, self.fields.viewport, viewport);
        write_vec4(&mut bytes, self.fields.tint, tint);
        if let Some(offset) = self.fields.exposure {
            write_vec4(&mut bytes, offset, [exposure, 0.0, 0.0, 0.0]);
        }
        if let Some(offset) = self.fields.environment {
            write_vec4(&mut bytes, offset, environment);
        }
        if let Some(offset) = self.fields.cloud {
            write_vec4(&mut bytes, offset, cloud);
        }
        if let Some(offset) = self.fields.ssao {
            write_vec4(&mut bytes, offset, ssao);
        }
        bytes
    }
}

/// Resolved scene frame/pass binding contract for one shader layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneBindingLayout {
    pub frame_view: ParameterBlockArtifact,
    pub frame_view_layout: FrameViewLayout,
    pub pass_group: u32,
    pub point_lights: SceneStorageBinding,
    pub clusters: SceneStorageBinding,
    pub cluster_light_indices: SceneStorageBinding,
    pub scene_instances: SceneStorageBinding,
    pub shadow: Option<SceneShadowBindings>,
    pub environment: Option<SceneEnvironmentBindings>,
    pub cloud: Option<SceneCloudBindings>,
    pub ssao: Option<SceneSsaoBindings>,
    pub point_shadow: Option<ScenePointShadowBindings>,
}

impl SceneBindingLayout {
    /// Resolve scene bindings by semantic shader parameter names.
    pub fn resolve(
        layout: &ShaderLayoutArtifact,
        names: SceneBindingNames,
    ) -> Result<Self, SceneBindingError> {
        layout
            .validate()
            .map_err(|error| SceneBindingError::InvalidLayout(error.to_string()))?;
        let frame_view = layout
            .parameter_blocks
            .iter()
            .find(|block| block.name == names.frame_view)
            .cloned()
            .ok_or_else(|| SceneBindingError::MissingFrameView {
                name: names.frame_view.to_string(),
            })?;
        let frame_view_layout = FrameViewLayout::from_block(&frame_view)?;
        if layout
            .parameter_block_uniform_binding(&frame_view)
            .is_none()
        {
            return Err(SceneBindingError::FrameViewUniformBinding {
                block: frame_view.name,
            });
        }
        let point_lights = resolve_storage_binding(layout, names.point_lights)?;
        let clusters = resolve_storage_binding(layout, names.clusters)?;
        let cluster_light_indices = resolve_storage_binding(layout, names.cluster_light_indices)?;
        let scene_instances = resolve_storage_binding(layout, names.scene_instances)?;
        let pass_group = point_lights.group;
        for (name, binding) in [
            (names.clusters, clusters),
            (names.cluster_light_indices, cluster_light_indices),
            (names.scene_instances, scene_instances),
        ] {
            if binding.group != pass_group {
                return Err(SceneBindingError::InvalidStorageBinding {
                    name: name.to_string(),
                    message: format!(
                        "expected Group {pass_group} to match other scene pass bindings, found Group {}",
                        binding.group
                    ),
                });
            }
        }
        let shadow = resolve_shadow_bindings(layout, names, pass_group)?;
        let environment = resolve_environment_bindings(layout, names, pass_group)?;
        let cloud = resolve_cloud_bindings(layout, names, pass_group)?;
        let ssao = resolve_ssao_bindings(layout, names, pass_group)?;
        let point_shadow = resolve_point_shadow_bindings(layout, names, pass_group)?;
        Ok(Self {
            frame_view,
            frame_view_layout,
            pass_group,
            point_lights,
            clusters,
            cluster_light_indices,
            scene_instances,
            shadow,
            environment,
            cloud,
            ssao,
            point_shadow,
        })
    }

    /// All scene pass storage bindings in fixed semantic role order.
    pub fn pass_bindings(&self) -> [SceneStorageBinding; 4] {
        [
            self.point_lights,
            self.clusters,
            self.cluster_light_indices,
            self.scene_instances,
        ]
    }

    /// Whether this forward shader consumes directional shadow resources.
    pub fn has_shadows(&self) -> bool {
        self.shadow.is_some()
    }
}

/// Storage buffers consumed by the GPU cluster-build compute pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterBuildBindings {
    pub point_lights: SceneStorageBinding,
    pub clusters: SceneStorageBinding,
    pub cluster_light_indices: SceneStorageBinding,
}

impl ClusterBuildBindings {
    /// Resolve the compute shader's bindings and require them to use the same
    /// physical slots as the graphics scene pass, so one compute binding set
    /// can reference the buffers already bound by `ScenePassResources`.
    pub fn resolve(
        layout: &ShaderLayoutArtifact,
        scene: &SceneBindingLayout,
        names: SceneBindingNames,
    ) -> Result<Self, SceneBindingError> {
        layout
            .validate()
            .map_err(|error| SceneBindingError::InvalidLayout(error.to_string()))?;
        let point_lights = resolve_storage_binding(layout, names.point_lights)?;
        let clusters = resolve_storage_binding(layout, names.clusters)?;
        let cluster_light_indices = resolve_storage_binding(layout, names.cluster_light_indices)?;
        let resolved = Self {
            point_lights,
            clusters,
            cluster_light_indices,
        };
        for (name, compute, graphics) in [
            (names.point_lights, point_lights, scene.point_lights),
            (names.clusters, clusters, scene.clusters),
            (
                names.cluster_light_indices,
                cluster_light_indices,
                scene.cluster_light_indices,
            ),
        ] {
            if compute != graphics {
                return Err(SceneBindingError::InvalidClusterBuildBinding {
                    name: name.to_string(),
                    message: format!(
                        "compute binding ({}, {}) does not match the graphics scene binding ({}, {})",
                        compute.group, compute.binding, graphics.group, graphics.binding
                    ),
                });
            }
        }
        let expected = [
            resolved.point_lights,
            resolved.clusters,
            resolved.cluster_light_indices,
        ];
        for binding in &layout.bindings {
            let slot = SceneStorageBinding {
                group: binding.group,
                binding: binding.binding,
            };
            if !expected.contains(&slot) {
                return Err(SceneBindingError::InvalidClusterBuildBinding {
                    name: binding.name.clone(),
                    message: format!(
                        "unexpected binding ({}, {}); cluster build shaders may only bind pointLights, clusters, and clusterLightIndices",
                        binding.group, binding.binding
                    ),
                });
            }
        }
        if layout.bindings.len() != expected.len() {
            return Err(SceneBindingError::InvalidClusterBuildBinding {
                name: "<layout>".to_string(),
                message: format!(
                    "expected {} storage bindings, found {}",
                    expected.len(),
                    layout.bindings.len()
                ),
            });
        }
        Ok(resolved)
    }

    /// All compute pass storage bindings in semantic role order.
    pub fn bindings(&self) -> [SceneStorageBinding; 3] {
        [self.point_lights, self.clusters, self.cluster_light_indices]
    }
}

/// Storage buffers consumed by the GPU visibility-cull compute pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisibilityCullBindings {
    pub scene_instances: SceneStorageBinding,
    pub indirect_commands: SceneStorageBinding,
}

impl VisibilityCullBindings {
    /// Resolve the compute shader's bindings and require the instance buffer
    /// to use the same physical slot as the graphics scene pass. The indirect
    /// command buffer is compute-only and may live in any pass-group slot.
    pub fn resolve(
        layout: &ShaderLayoutArtifact,
        scene: &SceneBindingLayout,
        names: SceneBindingNames,
    ) -> Result<Self, SceneBindingError> {
        layout
            .validate()
            .map_err(|error| SceneBindingError::InvalidLayout(error.to_string()))?;
        let scene_instances = resolve_storage_binding(layout, names.scene_instances)?;
        let indirect_commands = resolve_storage_binding(layout, names.indirect_commands)?;
        if scene_instances != scene.scene_instances {
            return Err(SceneBindingError::InvalidVisibilityCullBinding {
                name: names.scene_instances.to_string(),
                message: format!(
                    "compute binding ({}, {}) does not match the graphics scene binding ({}, {})",
                    scene_instances.group,
                    scene_instances.binding,
                    scene.scene_instances.group,
                    scene.scene_instances.binding
                ),
            });
        }
        if indirect_commands.group != scene.pass_group {
            return Err(SceneBindingError::InvalidVisibilityCullBinding {
                name: names.indirect_commands.to_string(),
                message: format!(
                    "expected Group {} to share the scene pass group, found Group {}",
                    scene.pass_group, indirect_commands.group
                ),
            });
        }
        if indirect_commands == scene_instances {
            return Err(SceneBindingError::InvalidVisibilityCullBinding {
                name: names.indirect_commands.to_string(),
                message: format!(
                    "indirect command binding ({}, {}) collides with sceneInstances",
                    indirect_commands.group, indirect_commands.binding
                ),
            });
        }
        let expected = [scene_instances, indirect_commands];
        for binding in &layout.bindings {
            let slot = SceneStorageBinding {
                group: binding.group,
                binding: binding.binding,
            };
            if !expected.contains(&slot) {
                return Err(SceneBindingError::InvalidVisibilityCullBinding {
                    name: binding.name.clone(),
                    message: format!(
                        "unexpected binding ({}, {}); visibility cull shaders may only bind sceneInstances and indirectCommands",
                        binding.group, binding.binding
                    ),
                });
            }
        }
        if layout.bindings.len() != expected.len() {
            return Err(SceneBindingError::InvalidVisibilityCullBinding {
                name: "<layout>".to_string(),
                message: format!(
                    "expected {} storage bindings, found {}",
                    expected.len(),
                    layout.bindings.len()
                ),
            });
        }
        Ok(Self {
            scene_instances,
            indirect_commands,
        })
    }

    /// Compute pass storage bindings in semantic role order.
    pub fn bindings(&self) -> [SceneStorageBinding; 2] {
        [self.scene_instances, self.indirect_commands]
    }
}

fn resolve_shadow_bindings(
    layout: &ShaderLayoutArtifact,
    names: SceneBindingNames,
    pass_group: u32,
) -> Result<Option<SceneShadowBindings>, SceneBindingError> {
    let find = |name: &str| layout.bindings.iter().find(|binding| binding.name == name);
    let data = find(names.shadow_data);
    let map = find(names.shadow_map);
    let sampler = find(names.shadow_sampler);
    if data.is_none() && map.is_none() && sampler.is_none() {
        return Ok(None);
    }
    let data = data.ok_or_else(|| SceneBindingError::MissingShadowBinding {
        name: names.shadow_data.to_string(),
    })?;
    let map = map.ok_or_else(|| SceneBindingError::MissingShadowBinding {
        name: names.shadow_map.to_string(),
    })?;
    let sampler = sampler.ok_or_else(|| SceneBindingError::MissingShadowBinding {
        name: names.shadow_sampler.to_string(),
    })?;
    for (name, binding, kind) in [
        (names.shadow_data, data, BindingKindArtifact::StorageBuffer),
        (names.shadow_map, map, BindingKindArtifact::SampledTexture),
        (names.shadow_sampler, sampler, BindingKindArtifact::Sampler),
    ] {
        if binding.kind != kind {
            return Err(SceneBindingError::InvalidShadowBinding {
                name: name.to_string(),
                message: format!("expected {kind:?}, found {:?}", binding.kind),
            });
        }
        if binding.group != pass_group {
            return Err(SceneBindingError::InvalidShadowBinding {
                name: name.to_string(),
                message: format!(
                    "expected Group {pass_group} to match the scene pass group, found Group {}",
                    binding.group
                ),
            });
        }
        if binding.count != 1 {
            return Err(SceneBindingError::InvalidShadowBinding {
                name: name.to_string(),
                message: format!(
                    "expected a single descriptor, found count {}",
                    binding.count
                ),
            });
        }
        if binding.dynamic_offset {
            return Err(SceneBindingError::InvalidShadowBinding {
                name: name.to_string(),
                message: "shadow bindings must not use dynamic offsets".to_string(),
            });
        }
    }
    Ok(Some(SceneShadowBindings {
        data: SceneStorageBinding {
            group: data.group,
            binding: data.binding,
        },
        map: SceneTextureBinding {
            group: map.group,
            binding: map.binding,
        },
        sampler: SceneSamplerBinding {
            group: sampler.group,
            binding: sampler.binding,
        },
    }))
}

/// Resolve the optional captured-environment pair.
///
/// The bindings are all-or-nothing: either the shader samples both the map and
/// its sampler, or it declares neither and the renderer leaves the analytic
/// fallback in place. A half-declared pair would silently sample an unbound
/// descriptor, so it is rejected instead.
fn resolve_environment_bindings(
    layout: &ShaderLayoutArtifact,
    names: SceneBindingNames,
    pass_group: u32,
) -> Result<Option<SceneEnvironmentBindings>, SceneBindingError> {
    let pair = resolve_optional_texture_pair(
        layout,
        pass_group,
        names.environment_map,
        names.environment_sampler,
        |name, message| SceneBindingError::InvalidEnvironmentBinding { name, message },
        |name| SceneBindingError::MissingEnvironmentBinding { name },
    )?;
    Ok(pair.map(|(map, sampler)| SceneEnvironmentBindings {
        map: SceneTextureBinding {
            group: map.group,
            binding: map.binding,
        },
        sampler: SceneSamplerBinding {
            group: sampler.group,
            binding: sampler.binding,
        },
    }))
}

/// Resolve the optional cloud shadow map pair with the same all-or-nothing
/// contract as the environment pair.
fn resolve_cloud_bindings(
    layout: &ShaderLayoutArtifact,
    names: SceneBindingNames,
    pass_group: u32,
) -> Result<Option<SceneCloudBindings>, SceneBindingError> {
    let pair = resolve_optional_texture_pair(
        layout,
        pass_group,
        names.cloud_shadow_map,
        names.cloud_shadow_sampler,
        |name, message| SceneBindingError::InvalidCloudBinding { name, message },
        |name| SceneBindingError::MissingCloudBinding { name },
    )?;
    Ok(pair.map(|(map, sampler)| SceneCloudBindings {
        map: SceneTextureBinding {
            group: map.group,
            binding: map.binding,
        },
        sampler: SceneSamplerBinding {
            group: sampler.group,
            binding: sampler.binding,
        },
    }))
}

/// Resolve the optional point-light shadow atlas pair plus the optional
/// selected-light data buffer.
fn resolve_point_shadow_bindings(
    layout: &ShaderLayoutArtifact,
    names: SceneBindingNames,
    pass_group: u32,
) -> Result<Option<ScenePointShadowBindings>, SceneBindingError> {
    let pair = resolve_optional_texture_pair(
        layout,
        pass_group,
        names.point_shadow_map,
        names.point_shadow_sampler,
        |name, message| SceneBindingError::InvalidPointShadowBinding { name, message },
        |name| SceneBindingError::MissingPointShadowBinding { name },
    )?;
    let Some((map, sampler)) = pair else {
        return Ok(None);
    };
    let data = match layout
        .bindings
        .iter()
        .find(|binding| binding.name == names.point_shadow_data)
    {
        Some(binding) => {
            if binding.kind != BindingKindArtifact::StorageBuffer
                || binding.count != 1
                || binding.dynamic_offset
            {
                return Err(SceneBindingError::InvalidPointShadowBinding {
                    name: binding.name.clone(),
                    message: "expected a single non-dynamic storage buffer".to_string(),
                });
            }
            Some(SceneStorageBinding {
                group: binding.group,
                binding: binding.binding,
            })
        }
        None => None,
    };
    Ok(Some(ScenePointShadowBindings {
        data,
        map: SceneTextureBinding {
            group: map.group,
            binding: map.binding,
        },
        sampler: SceneSamplerBinding {
            group: sampler.group,
            binding: sampler.binding,
        },
    }))
}

/// Resolve the optional blurred-SSAO pair with the same all-or-nothing
/// contract as the environment and cloud pairs.
fn resolve_ssao_bindings(
    layout: &ShaderLayoutArtifact,
    names: SceneBindingNames,
    pass_group: u32,
) -> Result<Option<SceneSsaoBindings>, SceneBindingError> {
    let pair = resolve_optional_texture_pair(
        layout,
        pass_group,
        names.ssao_map,
        names.ssao_sampler,
        |name, message| SceneBindingError::InvalidSsaoBinding { name, message },
        |name| SceneBindingError::MissingSsaoBinding { name },
    )?;
    Ok(pair.map(|(map, sampler)| SceneSsaoBindings {
        map: SceneTextureBinding {
            group: map.group,
            binding: map.binding,
        },
        sampler: SceneSamplerBinding {
            group: sampler.group,
            binding: sampler.binding,
        },
    }))
}

/// Resolve one optional sampled texture + sampler pair. Both descriptors must
/// be declared at the scene pass group with a single non-dynamic slot.
fn resolve_optional_texture_pair(
    layout: &ShaderLayoutArtifact,
    pass_group: u32,
    map_name: &str,
    sampler_name: &str,
    invalid: impl Fn(String, String) -> SceneBindingError,
    missing: impl Fn(String) -> SceneBindingError,
) -> Result<Option<(BindingArtifact, BindingArtifact)>, SceneBindingError> {
    let find = |name: &str| {
        layout
            .bindings
            .iter()
            .find(|binding| binding.name == name)
            .cloned()
    };
    let map = find(map_name);
    let sampler = find(sampler_name);
    if map.is_none() && sampler.is_none() {
        return Ok(None);
    }
    let map = map.ok_or_else(|| missing(map_name.to_string()))?;
    let sampler = sampler.ok_or_else(|| missing(sampler_name.to_string()))?;
    for (name, binding, kind) in [
        (map_name, &map, BindingKindArtifact::SampledTexture),
        (sampler_name, &sampler, BindingKindArtifact::Sampler),
    ] {
        if binding.kind != kind {
            return Err(invalid(
                name.to_string(),
                format!("expected {kind:?}, found {:?}", binding.kind),
            ));
        }
        if binding.group != pass_group {
            return Err(invalid(
                name.to_string(),
                format!(
                    "expected Group {pass_group} to match the scene pass group, found Group {}",
                    binding.group
                ),
            ));
        }
        if binding.count != 1 {
            return Err(invalid(
                name.to_string(),
                format!(
                    "expected a single descriptor, found count {}",
                    binding.count
                ),
            ));
        }
        if binding.dynamic_offset {
            return Err(invalid(
                name.to_string(),
                "bindings must not use dynamic offsets".to_string(),
            ));
        }
    }
    Ok(Some((map, sampler)))
}

fn resolve_storage_binding(
    layout: &ShaderLayoutArtifact,
    name: &str,
) -> Result<SceneStorageBinding, SceneBindingError> {
    let binding = layout
        .bindings
        .iter()
        .find(|binding| binding.name == name && binding.kind == BindingKindArtifact::StorageBuffer)
        .ok_or_else(|| SceneBindingError::MissingStorageBinding {
            name: name.to_string(),
        })?;
    validate_storage_binding(binding, name)
}

fn validate_storage_binding(
    binding: &BindingArtifact,
    name: &str,
) -> Result<SceneStorageBinding, SceneBindingError> {
    if binding.kind != BindingKindArtifact::StorageBuffer {
        return Err(SceneBindingError::InvalidStorageBinding {
            name: name.to_string(),
            message: format!("expected StorageBuffer, found {:?}", binding.kind),
        });
    }
    if binding.group != 2 {
        return Err(SceneBindingError::StorageBindingGroup {
            name: name.to_string(),
            group: binding.group,
        });
    }
    if binding.count != 1 {
        return Err(SceneBindingError::InvalidStorageBinding {
            name: name.to_string(),
            message: format!(
                "expected a single descriptor, found count {}",
                binding.count
            ),
        });
    }
    if binding.dynamic_offset {
        return Err(SceneBindingError::InvalidStorageBinding {
            name: name.to_string(),
            message: "scene pass storage bindings must not use dynamic offsets".to_string(),
        });
    }
    Ok(SceneStorageBinding {
        group: binding.group,
        binding: binding.binding,
    })
}

/// Resolve one material resource binding against the renderer's GPU texture
/// cache. Shared by scene renderers and future multi-material batches.
pub(crate) fn resolve_scene_material_binding(
    binding: &MaterialResourceBinding,
    device: &Device,
    textures: &mut GpuTextureCache,
) -> Result<BindingResource, MaterialError> {
    match binding.kind {
        BindingKindArtifact::SampledTexture => {
            let MaterialResourceValue::Resource(resource) = &binding.resource else {
                return Err(MaterialError::Gpu {
                    code: "scene.invalid-texture-reference".to_string(),
                    message: format!(
                        "material parameter '{}' is not a texture resource",
                        binding.name
                    ),
                });
            };
            let asset_id = if let Some(default) = resource.strip_prefix("default:") {
                default_texture_asset_id(default)?
            } else {
                parse_texture_asset_id(resource)?
            };
            // Missing or unuploaded textures bind a neutral 1x1 placeholder so
            // older materials and incomplete content keep rendering safely.
            let asset_id = if textures.contains_texture(asset_id) {
                asset_id
            } else {
                neutral_placeholder_for_binding(&binding.name)
            };
            textures
                .texture(asset_id)
                .map(|texture| BindingResource::TextureView(texture.view))
                .ok_or_else(|| MaterialError::Gpu {
                    code: "scene.texture-missing".to_string(),
                    message: format!(
                        "material parameter '{}' references texture asset {asset_id}, which is not uploaded",
                        binding.name
                    ),
                })
        }
        BindingKindArtifact::Sampler => {
            let MaterialResourceValue::Sampler(sampler) = &binding.resource else {
                return Err(MaterialError::Gpu {
                    code: "scene.invalid-sampler".to_string(),
                    message: format!(
                        "material parameter '{}' does not carry a sampler configuration",
                        binding.name
                    ),
                });
            };
            let desc = sampler.to_sampler_desc();
            let sampler = textures
                .sampler(device, desc)
                .map_err(|error| MaterialError::Gpu {
                    code: "scene.sampler-create".to_string(),
                    message: format!(
                        "failed to create sampler for material parameter '{}': {error}",
                        binding.name
                    ),
                })?;
            Ok(BindingResource::Sampler(sampler))
        }
        other => Err(MaterialError::Gpu {
            code: "scene.unsupported-resource".to_string(),
            message: format!(
                "material parameter '{}' uses unsupported resource kind {:?}",
                binding.name, other
            ),
        }),
    }
}

fn default_texture_asset_id(name: &str) -> Result<u64, MaterialError> {
    match name {
        "white" => Ok(PLACEHOLDER_WHITE_ASSET_ID),
        "black" => Ok(PLACEHOLDER_BLACK_ASSET_ID),
        "normal" => Ok(PLACEHOLDER_FLAT_NORMAL_ASSET_ID),
        _ => Err(MaterialError::Gpu {
            code: "scene.invalid-texture-reference".to_string(),
            message: format!("unsupported default texture reference 'default:{name}'"),
        }),
    }
}

fn neutral_placeholder_for_binding(name: &str) -> u64 {
    match name {
        "normalMap" => PLACEHOLDER_FLAT_NORMAL_ASSET_ID,
        "emissiveMap" => PLACEHOLDER_BLACK_ASSET_ID,
        _ => PLACEHOLDER_WHITE_ASSET_ID,
    }
}

fn parse_texture_asset_id(resource: &str) -> Result<u64, MaterialError> {
    let trimmed = resource.trim();
    let id = trimmed
        .strip_prefix("asset:")
        .or_else(|| trimmed.strip_prefix("texture:"))
        .or_else(|| trimmed.strip_prefix("texture2d:"))
        .unwrap_or(trimmed)
        .trim();
    id.parse::<u64>().map_err(|_| MaterialError::Gpu {
        code: "scene.invalid-texture-reference".to_string(),
        message: format!(
            "unsupported texture resource reference '{resource}'; expected a numeric asset ID (optionally prefixed with 'texture:')"
        ),
    })
}

pub(super) fn directional_light(view: &RenderView) -> ([f32; 4], [f32; 4]) {
    for light in &view.lights {
        if let RenderLight::Directional {
            direction,
            color,
            intensity,
        } = light
        {
            let direction = direction
                .normalize()
                .unwrap_or_else(|_| Vec3::new(0.4, 0.8, 0.6).normalize().unwrap());
            return (
                [direction.x, direction.y, direction.z, 0.0],
                [
                    color.x * intensity,
                    color.y * intensity,
                    color.z * intensity,
                    0.0,
                ],
            );
        }
    }
    ([0.4, 0.8, 0.6, 0.0], [1.0, 1.0, 1.0, 0.0])
}

fn write_vec4(bytes: &mut [u8], offset: u32, values: [f32; 4]) {
    let start = offset as usize;
    for (index, value) in values.into_iter().enumerate() {
        let offset = start + index * 4;
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader::{ParameterFieldArtifact, PushConstantArtifact, ShaderStageKind};
    use resonate_math::Mat4;

    fn vec4_field(name: &str, offset: u32) -> ParameterFieldArtifact {
        ParameterFieldArtifact {
            name: name.to_string(),
            slang_type: "float4".to_string(),
            offset: Some(offset),
            size: Some(16),
            binding: None,
            kind: None,
        }
    }

    fn frame_view_block(offset_base: u32) -> ParameterBlockArtifact {
        let names = [
            "viewProj0",
            "viewProj1",
            "viewProj2",
            "viewProj3",
            "lightDir",
            "lightColor",
            "ambient",
            "clusterGrid",
            "viewport",
            "tint",
        ];
        ParameterBlockArtifact {
            name: "frameView".to_string(),
            group: 1,
            size_bytes: offset_base + 160,
            alignment: 16,
            fields: names
                .iter()
                .enumerate()
                .map(|(index, name)| vec4_field(name, offset_base + index as u32 * 16))
                .collect(),
        }
    }

    fn storage_binding(name: &str, group: u32, binding: u32) -> BindingArtifact {
        BindingArtifact {
            group,
            binding,
            kind: BindingKindArtifact::StorageBuffer,
            stages: vec![ShaderStageKind::Vertex, ShaderStageKind::Fragment],
            count: 1,
            dynamic_offset: false,
            partially_bound: false,
            name: name.to_string(),
        }
    }

    fn scene_layout(
        point_lights: u32,
        clusters: u32,
        cluster_light_indices: u32,
        scene_instances: u32,
    ) -> ShaderLayoutArtifact {
        let frame_view = frame_view_block(0);
        ShaderLayoutArtifact {
            bindings: vec![
                BindingArtifact {
                    group: 1,
                    binding: 0,
                    kind: BindingKindArtifact::UniformBuffer,
                    stages: vec![ShaderStageKind::Vertex, ShaderStageKind::Fragment],
                    count: 1,
                    dynamic_offset: false,
                    partially_bound: false,
                    name: "frameView.uniform".to_string(),
                },
                storage_binding("pointLights", 2, point_lights),
                storage_binding("clusters", 2, clusters),
                storage_binding("clusterLightIndices", 2, cluster_light_indices),
                storage_binding("sceneInstances", 2, scene_instances),
            ],
            push_constants: vec![PushConstantArtifact {
                stages: vec![ShaderStageKind::Vertex],
                offset: 0,
                size: 4,
            }],
            parameter_blocks: vec![frame_view],
        }
    }

    #[test]
    fn resolves_scene_bindings_by_name_instead_of_fixed_slots() {
        let layout = scene_layout(7, 2, 9, 4);
        let bindings = SceneBindingLayout::resolve(&layout, SceneBindingNames::default()).unwrap();
        assert_eq!(bindings.pass_group, 2);
        assert_eq!(
            bindings.pass_bindings(),
            [
                SceneStorageBinding {
                    group: 2,
                    binding: 7
                },
                SceneStorageBinding {
                    group: 2,
                    binding: 2
                },
                SceneStorageBinding {
                    group: 2,
                    binding: 9
                },
                SceneStorageBinding {
                    group: 2,
                    binding: 4
                },
            ]
        );
        assert_eq!(bindings.frame_view.name, "frameView");
        assert_eq!(bindings.frame_view_layout.block_size, 160);
        assert!(
            bindings.environment.is_none(),
            "shaders without IBL slots must keep the analytic environment fallback"
        );
    }

    #[test]
    fn resolves_optional_environment_bindings() {
        let mut layout = scene_layout(7, 2, 9, 4);
        layout.bindings.push(BindingArtifact {
            group: 2,
            binding: 20,
            kind: BindingKindArtifact::SampledTexture,
            stages: vec![ShaderStageKind::Fragment],
            count: 1,
            dynamic_offset: false,
            partially_bound: false,
            name: SCENE_ENVIRONMENT_MAP_BINDING.to_string(),
        });
        layout.bindings.push(BindingArtifact {
            group: 2,
            binding: 21,
            kind: BindingKindArtifact::Sampler,
            stages: vec![ShaderStageKind::Fragment],
            count: 1,
            dynamic_offset: false,
            partially_bound: false,
            name: SCENE_ENVIRONMENT_SAMPLER_BINDING.to_string(),
        });
        let bindings = SceneBindingLayout::resolve(&layout, SceneBindingNames::default()).unwrap();
        let environment = bindings
            .environment
            .expect("environment bindings must resolve when both slots exist");
        assert_eq!(
            environment.map,
            SceneTextureBinding {
                group: 2,
                binding: 20
            }
        );
        assert_eq!(
            environment.sampler,
            SceneSamplerBinding {
                group: 2,
                binding: 21
            }
        );
    }

    #[test]
    fn rejects_partial_environment_bindings() {
        let mut layout = scene_layout(7, 2, 9, 4);
        layout.bindings.push(BindingArtifact {
            group: 2,
            binding: 20,
            kind: BindingKindArtifact::SampledTexture,
            stages: vec![ShaderStageKind::Fragment],
            count: 1,
            dynamic_offset: false,
            partially_bound: false,
            name: SCENE_ENVIRONMENT_MAP_BINDING.to_string(),
        });
        assert!(matches!(
            SceneBindingLayout::resolve(&layout, SceneBindingNames::default()),
            Err(SceneBindingError::MissingEnvironmentBinding { .. })
        ));
    }

    #[test]
    fn resolves_optional_cloud_shadow_bindings() {
        let mut layout = scene_layout(7, 2, 9, 4);
        layout.bindings.push(BindingArtifact {
            group: 2,
            binding: 22,
            kind: BindingKindArtifact::SampledTexture,
            stages: vec![ShaderStageKind::Fragment],
            count: 1,
            dynamic_offset: false,
            partially_bound: false,
            name: SCENE_CLOUD_SHADOW_MAP_BINDING.to_string(),
        });
        layout.bindings.push(BindingArtifact {
            group: 2,
            binding: 23,
            kind: BindingKindArtifact::Sampler,
            stages: vec![ShaderStageKind::Fragment],
            count: 1,
            dynamic_offset: false,
            partially_bound: false,
            name: SCENE_CLOUD_SHADOW_SAMPLER_BINDING.to_string(),
        });
        let bindings = SceneBindingLayout::resolve(&layout, SceneBindingNames::default()).unwrap();
        let cloud = bindings
            .cloud
            .expect("cloud bindings must resolve when both slots exist");
        assert_eq!(
            cloud.map,
            SceneTextureBinding {
                group: 2,
                binding: 22
            }
        );
        assert_eq!(
            cloud.sampler,
            SceneSamplerBinding {
                group: 2,
                binding: 23
            }
        );
    }

    #[test]
    fn rejects_partial_cloud_shadow_bindings() {
        let mut layout = scene_layout(7, 2, 9, 4);
        layout.bindings.push(BindingArtifact {
            group: 2,
            binding: 22,
            kind: BindingKindArtifact::SampledTexture,
            stages: vec![ShaderStageKind::Fragment],
            count: 1,
            dynamic_offset: false,
            partially_bound: false,
            name: SCENE_CLOUD_SHADOW_MAP_BINDING.to_string(),
        });
        assert!(matches!(
            SceneBindingLayout::resolve(&layout, SceneBindingNames::default()),
            Err(SceneBindingError::MissingCloudBinding { .. })
        ));
    }

    #[test]
    fn resolves_optional_ssao_bindings() {
        let mut layout = scene_layout(7, 2, 9, 4);
        layout.bindings.push(BindingArtifact {
            group: 2,
            binding: 24,
            kind: BindingKindArtifact::SampledTexture,
            stages: vec![ShaderStageKind::Fragment],
            count: 1,
            dynamic_offset: false,
            partially_bound: false,
            name: SCENE_SSAO_MAP_BINDING.to_string(),
        });
        layout.bindings.push(BindingArtifact {
            group: 2,
            binding: 25,
            kind: BindingKindArtifact::Sampler,
            stages: vec![ShaderStageKind::Fragment],
            count: 1,
            dynamic_offset: false,
            partially_bound: false,
            name: SCENE_SSAO_SAMPLER_BINDING.to_string(),
        });
        let bindings = SceneBindingLayout::resolve(&layout, SceneBindingNames::default()).unwrap();
        let ssao = bindings
            .ssao
            .expect("ssao bindings must resolve when both slots exist");
        assert_eq!(
            ssao.map,
            SceneTextureBinding {
                group: 2,
                binding: 24
            }
        );
        assert_eq!(
            ssao.sampler,
            SceneSamplerBinding {
                group: 2,
                binding: 25
            }
        );
    }

    #[test]
    fn rejects_partial_ssao_bindings() {
        let mut layout = scene_layout(7, 2, 9, 4);
        layout.bindings.push(BindingArtifact {
            group: 2,
            binding: 24,
            kind: BindingKindArtifact::SampledTexture,
            stages: vec![ShaderStageKind::Fragment],
            count: 1,
            dynamic_offset: false,
            partially_bound: false,
            name: SCENE_SSAO_MAP_BINDING.to_string(),
        });
        assert!(matches!(
            SceneBindingLayout::resolve(&layout, SceneBindingNames::default()),
            Err(SceneBindingError::MissingSsaoBinding { .. })
        ));
    }

    #[test]
    fn frame_view_layout_encodes_optional_ssao_slot() {
        let mut block = frame_view_block(0);
        block.size_bytes += 16;
        block.fields.push(vec4_field("ssao", 160));
        let layout = FrameViewLayout::from_block(&block).unwrap();
        assert_eq!(layout.fields.ssao, Some(160));
        let view = RenderView {
            view_id: 0,
            view_proj: Mat4::IDENTITY,
            world_position: Vec3::ZERO,
            clear_color: [0.0; 4],
            layer_mask: u32::MAX,
            items: Vec::new(),
            shadow_casters: Vec::new(),
            lights: Vec::new(),
            previous_view_proj: Mat4::IDENTITY,
            jitter_pixels: [0.0, 0.0],
            previous_jitter_pixels: [0.0, 0.0],
        };
        let grid = ClusterGrid::for_viewport(ViewportExtent {
            width: 8,
            height: 8,
        });
        let bytes = layout.encode(
            &view,
            grid,
            ViewportExtent {
                width: 8,
                height: 8,
            },
            [0.0; 4],
            1.0,
            [0.0; 4],
            [0.0; 4],
            [1.0, 0.5, 1.0, 0.0],
        );
        let read_f32 =
            |offset: usize| f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        assert_eq!(read_f32(160), 1.0);
        assert_eq!(read_f32(164), 0.5);
    }

    #[test]
    fn frame_view_layout_encodes_reflected_field_offsets() {
        let mut block = frame_view_block(16);
        // Reorder two fields in the reflected block to prove encoding follows
        // field offsets instead of assuming declaration order.
        let tint = block
            .fields
            .iter_mut()
            .find(|field| field.name == "tint")
            .unwrap();
        tint.offset = Some(16);
        let view_proj0 = block
            .fields
            .iter_mut()
            .find(|field| field.name == "viewProj0")
            .unwrap();
        view_proj0.offset = Some(160);
        let layout = FrameViewLayout::from_block(&block).unwrap();
        let view = RenderView {
            view_id: 0,
            view_proj: Mat4::from_cols(
                resonate_math::Vec4::new(1.0, 2.0, 3.0, 4.0),
                resonate_math::Vec4::new(5.0, 6.0, 7.0, 8.0),
                resonate_math::Vec4::new(9.0, 10.0, 11.0, 12.0),
                resonate_math::Vec4::new(13.0, 14.0, 15.0, 16.0),
            ),
            world_position: Vec3::ZERO,
            clear_color: [0.0; 4],
            layer_mask: u32::MAX,
            items: Vec::new(),
            shadow_casters: Vec::new(),
            lights: Vec::new(),
            previous_view_proj: resonate_math::Mat4::IDENTITY,
            jitter_pixels: [0.0, 0.0],
            previous_jitter_pixels: [0.0, 0.0],
        };
        let grid = ClusterGrid::for_viewport(ViewportExtent {
            width: 64,
            height: 64,
        });
        let bytes = layout.encode(
            &view,
            grid,
            ViewportExtent {
                width: 64,
                height: 64,
            },
            [0.25, 0.5, 0.75, 1.0],
            2.0,
            [0.0; 4],
            [0.0; 4],
            [0.0; 4],
        );
        assert!(layout.fields.exposure.is_none());
        assert!(layout.fields.environment.is_none());
        assert!(layout.fields.cloud.is_none());
        assert!(layout.fields.ssao.is_none());
        assert_eq!(bytes.len(), block.size_bytes as usize);
        let read_f32 =
            |offset: usize| f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        // tint was moved to offset 16.
        assert_eq!(read_f32(16), 0.25);
        assert_eq!(read_f32(28), 1.0);
        // viewProj0 was moved to offset 160.
        assert_eq!(read_f32(160), 1.0);
        assert_eq!(read_f32(172), 4.0);
        // lightColor sits at original offset 16 + 5*16 = 96.
        assert_eq!(read_f32(96), 1.0);
    }

    #[test]
    fn frame_view_layout_encodes_optional_exposure_slot() {
        let mut block = frame_view_block(0);
        block.size_bytes += 16;
        block.fields.push(vec4_field("exposure", 160));
        let layout = FrameViewLayout::from_block(&block).unwrap();
        assert_eq!(layout.fields.exposure, Some(160));
        let view = RenderView {
            view_id: 0,
            view_proj: Mat4::IDENTITY,
            world_position: Vec3::ZERO,
            clear_color: [0.0; 4],
            layer_mask: u32::MAX,
            items: Vec::new(),
            shadow_casters: Vec::new(),
            lights: Vec::new(),
            previous_view_proj: Mat4::IDENTITY,
            jitter_pixels: [0.0, 0.0],
            previous_jitter_pixels: [0.0, 0.0],
        };
        let grid = ClusterGrid::for_viewport(ViewportExtent {
            width: 8,
            height: 8,
        });
        let bytes = layout.encode(
            &view,
            grid,
            ViewportExtent {
                width: 8,
                height: 8,
            },
            [0.0; 4],
            2.5,
            [0.0; 4],
            [0.0; 4],
            [0.0; 4],
        );
        let read_f32 =
            |offset: usize| f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        assert_eq!(read_f32(160), 2.5);
    }

    #[test]
    fn frame_view_layout_encodes_optional_environment_slot() {
        let mut block = frame_view_block(0);
        block.size_bytes += 32;
        block.fields.push(vec4_field("exposure", 160));
        block.fields.push(vec4_field("environment", 176));
        let layout = FrameViewLayout::from_block(&block).unwrap();
        assert_eq!(layout.fields.environment, Some(176));
        let view = RenderView {
            view_id: 0,
            view_proj: Mat4::IDENTITY,
            world_position: Vec3::ZERO,
            clear_color: [0.0; 4],
            layer_mask: u32::MAX,
            items: Vec::new(),
            shadow_casters: Vec::new(),
            lights: Vec::new(),
            previous_view_proj: Mat4::IDENTITY,
            jitter_pixels: [0.0, 0.0],
            previous_jitter_pixels: [0.0, 0.0],
        };
        let grid = ClusterGrid::for_viewport(ViewportExtent {
            width: 8,
            height: 8,
        });
        let bytes = layout.encode(
            &view,
            grid,
            ViewportExtent {
                width: 8,
                height: 8,
            },
            [0.0; 4],
            1.0,
            [1.0, 6.0, 0.0, 0.0],
            [0.0; 4],
            [0.0; 4],
        );
        let read_f32 =
            |offset: usize| f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        assert_eq!(read_f32(176), 1.0);
        assert_eq!(read_f32(180), 6.0);
    }

    #[test]
    fn frame_view_layout_encodes_optional_cloud_slot() {
        let mut block = frame_view_block(0);
        block.size_bytes += 16;
        block.fields.push(vec4_field("cloud", 160));
        let layout = FrameViewLayout::from_block(&block).unwrap();
        assert_eq!(layout.fields.cloud, Some(160));
        let view = RenderView {
            view_id: 0,
            view_proj: Mat4::IDENTITY,
            world_position: Vec3::ZERO,
            clear_color: [0.0; 4],
            layer_mask: u32::MAX,
            items: Vec::new(),
            shadow_casters: Vec::new(),
            lights: Vec::new(),
            previous_view_proj: Mat4::IDENTITY,
            jitter_pixels: [0.0, 0.0],
            previous_jitter_pixels: [0.0, 0.0],
        };
        let grid = ClusterGrid::for_viewport(ViewportExtent {
            width: 8,
            height: 8,
        });
        let bytes = layout.encode(
            &view,
            grid,
            ViewportExtent {
                width: 8,
                height: 8,
            },
            [0.0; 4],
            1.0,
            [0.0; 4],
            [1.0, 0.0, 320.0, 0.0],
            [0.0; 4],
        );
        let read_f32 =
            |offset: usize| f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        assert_eq!(read_f32(160), 1.0);
        assert_eq!(read_f32(168), 320.0);
    }

    #[test]
    fn cluster_build_bindings_must_match_scene_slots() {
        let scene =
            SceneBindingLayout::resolve(&scene_layout(7, 2, 9, 4), SceneBindingNames::default())
                .unwrap();
        let compute_binding = |name: &str, binding: u32| BindingArtifact {
            group: 2,
            binding,
            kind: BindingKindArtifact::StorageBuffer,
            stages: vec![ShaderStageKind::Compute],
            count: 1,
            dynamic_offset: false,
            partially_bound: false,
            name: name.to_string(),
        };
        let compute_layout = ShaderLayoutArtifact {
            bindings: vec![
                compute_binding("pointLights", 7),
                compute_binding("clusters", 2),
                compute_binding("clusterLightIndices", 9),
            ],
            push_constants: vec![PushConstantArtifact {
                stages: vec![ShaderStageKind::Compute],
                offset: 0,
                size: 112,
            }],
            parameter_blocks: Vec::new(),
        };
        let resolved =
            ClusterBuildBindings::resolve(&compute_layout, &scene, SceneBindingNames::default())
                .unwrap();
        assert_eq!(
            resolved.bindings(),
            [
                SceneStorageBinding {
                    group: 2,
                    binding: 7
                },
                SceneStorageBinding {
                    group: 2,
                    binding: 2
                },
                SceneStorageBinding {
                    group: 2,
                    binding: 9
                },
            ]
        );

        let mut mismatched = compute_layout.clone();
        mismatched.bindings[0].binding = 1;
        assert!(matches!(
            ClusterBuildBindings::resolve(&mismatched, &scene, SceneBindingNames::default()),
            Err(SceneBindingError::InvalidClusterBuildBinding { name, .. }) if name == "pointLights"
        ));

        let mut extra = compute_layout;
        extra.bindings.push(compute_binding("extra", 12));
        assert!(matches!(
            ClusterBuildBindings::resolve(&extra, &scene, SceneBindingNames::default()),
            Err(SceneBindingError::InvalidClusterBuildBinding { name, .. }) if name == "extra"
        ));
    }

    #[test]
    fn visibility_cull_bindings_share_scene_instances_and_allow_indirect() {
        let scene =
            SceneBindingLayout::resolve(&scene_layout(7, 2, 9, 4), SceneBindingNames::default())
                .unwrap();
        let compute_binding = |name: &str, binding: u32| BindingArtifact {
            group: 2,
            binding,
            kind: BindingKindArtifact::StorageBuffer,
            stages: vec![ShaderStageKind::Compute],
            count: 1,
            dynamic_offset: false,
            partially_bound: false,
            name: name.to_string(),
        };
        let cull_layout = ShaderLayoutArtifact {
            bindings: vec![
                compute_binding("sceneInstances", 4),
                compute_binding("indirectCommands", 5),
            ],
            push_constants: vec![PushConstantArtifact {
                stages: vec![ShaderStageKind::Compute],
                offset: 0,
                size: 80,
            }],
            parameter_blocks: Vec::new(),
        };
        let resolved =
            VisibilityCullBindings::resolve(&cull_layout, &scene, SceneBindingNames::default())
                .unwrap();
        assert_eq!(
            resolved.bindings(),
            [
                SceneStorageBinding {
                    group: 2,
                    binding: 4
                },
                SceneStorageBinding {
                    group: 2,
                    binding: 5
                },
            ]
        );

        let mut mismatched = cull_layout.clone();
        mismatched.bindings[0].binding = 8;
        assert!(matches!(
            VisibilityCullBindings::resolve(&mismatched, &scene, SceneBindingNames::default()),
            Err(SceneBindingError::InvalidVisibilityCullBinding { name, .. })
                if name == "sceneInstances"
        ));

        let mut extra = cull_layout.clone();
        extra.bindings.push(compute_binding("extra", 12));
        assert!(matches!(
            VisibilityCullBindings::resolve(&extra, &scene, SceneBindingNames::default()),
            Err(SceneBindingError::InvalidVisibilityCullBinding { name, .. }) if name == "extra"
        ));

        let mut wrong_group = cull_layout;
        wrong_group.bindings[1].group = 1;
        assert!(matches!(
            VisibilityCullBindings::resolve(&wrong_group, &scene, SceneBindingNames::default()),
            Err(SceneBindingError::StorageBindingGroup { name, group: 1 })
                if name == "indirectCommands"
        ));
    }

    #[test]
    fn rejects_missing_or_mis_scoped_scene_bindings() {
        let mut missing = scene_layout(1, 2, 3, 4);
        missing
            .bindings
            .retain(|binding| binding.name != "clusters");
        assert!(matches!(
            SceneBindingLayout::resolve(&missing, SceneBindingNames::default()),
            Err(SceneBindingError::MissingStorageBinding { name }) if name == "clusters"
        ));

        let mut bad_group = scene_layout(1, 2, 3, 4);
        for binding in &mut bad_group.bindings {
            if binding.name == "pointLights" {
                binding.group = 3;
            }
        }
        assert!(matches!(
            SceneBindingLayout::resolve(&bad_group, SceneBindingNames::default()),
            Err(SceneBindingError::StorageBindingGroup { name, group: 3 }) if name == "pointLights"
        ));

        let mut bad_frame = scene_layout(1, 2, 3, 4);
        bad_frame.parameter_blocks[0].fields[5].offset = None;
        assert!(matches!(
            SceneBindingLayout::resolve(&bad_frame, SceneBindingNames::default()),
            Err(SceneBindingError::FrameViewField { field, .. }) if field == "lightColor"
        ));
    }
}
