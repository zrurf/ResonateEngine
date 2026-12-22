//! Default forward render pipeline.
//!
//! The pipeline is assembled from the same RenderGraph primitives used by
//! custom renderers: an external presentable color target, a transient depth
//! buffer, a forward graphics pass, and a final present transition. Device
//! capability selection chooses the low-end single-pass path or the standard
//! depth-prepass path; both share the same forward pass contract so material
//! and draw submission code does not branch on the selected variant.

mod lighting;
mod scene;
mod scene_bindings;

pub use lighting::{
    FORWARD_CLUSTER_BUILD_PUSH_BYTES, FORWARD_CLUSTER_DEPTH_SLICES, FORWARD_CLUSTER_TILE_SIZE,
    FORWARD_INDIRECT_COMMAND_BYTES, FORWARD_MAX_CLUSTER_LIGHT_INDICES, FORWARD_MAX_CLUSTERS,
    FORWARD_MAX_POINT_LIGHTS, FORWARD_MAX_SCENE_INSTANCES, FORWARD_SHADOW_ATLAS_WIDTH,
    FORWARD_SHADOW_CASCADE_COUNT, FORWARD_SHADOW_DATA_BYTES, FORWARD_SHADOW_MAP_SIZE,
    FORWARD_SHADOW_PUSH_BYTES, FORWARD_VISIBILITY_CULL_PUSH_BYTES,
};
pub use scene::{
    FORWARD_SCENE_FRAME_VIEW_SLOTS, FORWARD_SCENE_PUSH_BYTES, ForwardSceneRenderer, GpuMesh,
    PRESENT_BLIT_SAMPLER_BINDING, PRESENT_BLIT_TEXTURE_BINDING, SceneRendererError,
};
pub use scene_bindings::{
    ClusterBuildBindings, FrameViewFieldOffsets, FrameViewLayout,
    SCENE_CLUSTER_LIGHT_INDICES_BINDING, SCENE_CLUSTERS_BINDING, SCENE_FRAME_VIEW_BLOCK,
    SCENE_INDIRECT_COMMANDS_BINDING, SCENE_POINT_LIGHTS_BINDING, SCENE_SCENE_INSTANCES_BINDING,
    SCENE_SHADOW_DATA_BINDING, SCENE_SHADOW_MAP_BINDING, SCENE_SHADOW_SAMPLER_BINDING,
    SceneBindingError, SceneBindingLayout, SceneBindingNames, SceneSamplerBinding,
    SceneShadowBindings, SceneStorageBinding, SceneTextureBinding, VisibilityCullBindings,
};

use resonate_rhi::{Device, DeviceCaps, TextureFormat};

use crate::graph::{
    AttachmentLoadOp, AttachmentStoreOp, ExecutionPlan, GraphCompileOptions, GraphError, PassDesc,
    PassId, PassKind, RenderGraph, ResolutionPlan, ResourceAccess, ResourceDesc, ResourceId,
    ResourceKind, ResourceLifetime, ResourceState, SizeExpr, ViewportExtent,
};

/// Semantic quality tier used by the default forward pipeline selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ForwardQuality {
    Low,
    Main,
    High,
}

impl ForwardQuality {
    /// Select the forward topology for a quality tier.
    ///
    /// Low-end devices use the single-pass fallback; main/high tiers use the
    /// depth-prepass path. Capability-gated forward+ cluster variants extend
    /// this selector without changing the material or draw contract.
    pub const fn path(self) -> ForwardPath {
        match self {
            Self::Low => ForwardPath::SinglePass,
            Self::Main | Self::High => ForwardPath::DepthPrepass,
        }
    }
}

/// Forward pipeline depth topology.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ForwardPath {
    /// One graphics pass with color + depth attachments (low-end fallback).
    SinglePass,
    /// Separate depth-prepass and color forward passes sharing one depth buffer.
    DepthPrepass,
}

/// Configuration for the default forward pipeline graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForwardPipelineConfig {
    pub color_format: TextureFormat,
    pub depth_format: TextureFormat,
    pub path: ForwardPath,
    pub depth_clear: bool,
    pub cluster_build_compute: bool,
    pub visibility_cull: bool,
    pub directional_shadow: bool,
    pub present_blit: bool,
}

impl ForwardPipelineConfig {
    pub const fn new(color_format: TextureFormat, depth_format: TextureFormat) -> Self {
        Self {
            color_format,
            depth_format,
            path: ForwardPath::DepthPrepass,
            depth_clear: true,
            cluster_build_compute: false,
            visibility_cull: false,
            directional_shadow: false,
            present_blit: false,
        }
    }

    pub const fn for_quality(
        color_format: TextureFormat,
        depth_format: TextureFormat,
        quality: ForwardQuality,
    ) -> Self {
        Self {
            color_format,
            depth_format,
            path: quality.path(),
            depth_clear: true,
            cluster_build_compute: false,
            visibility_cull: false,
            directional_shadow: false,
            present_blit: false,
        }
    }

    pub const fn with_path(mut self, path: ForwardPath) -> Self {
        self.path = path;
        self
    }

    /// Insert the optional GPU cluster-build compute pass before graphics.
    pub const fn with_cluster_build_compute(mut self, enabled: bool) -> Self {
        self.cluster_build_compute = enabled;
        self
    }

    /// Insert the optional GPU visibility-cull compute pass before graphics.
    pub const fn with_visibility_cull(mut self, enabled: bool) -> Self {
        self.visibility_cull = enabled;
        self
    }

    /// Insert the optional directional CSM shadow depth pass before graphics.
    pub const fn with_directional_shadow(mut self, enabled: bool) -> Self {
        self.directional_shadow = enabled;
        self
    }

    /// Render the scene into an internal viewport-sized color target and add
    /// a fullscreen sampled blit pass into the external present target. This
    /// keeps the present target at display resolution while the viewport
    /// resolution can be scaled independently.
    pub const fn with_present_blit(mut self, enabled: bool) -> Self {
        self.present_blit = enabled;
        self
    }

    /// Pick a supported depth format from `caps`, preferring D32Float.
    pub fn preferred_depth_format(caps: &DeviceCaps) -> Option<TextureFormat> {
        [TextureFormat::D32Float, TextureFormat::D24UnormS8Uint]
            .into_iter()
            .find(|format| caps.format_features.get(*format).depth_stencil_attachment)
    }
}

/// Compiled default forward pipeline metadata.
#[derive(Debug)]
pub struct ForwardPipeline {
    graph: RenderGraph,
    present_resource: ResourceId,
    depth_resource: ResourceId,
    forward_pass: PassId,
    depth_prepass_pass: Option<PassId>,
    cluster_build_pass: Option<PassId>,
    visibility_cull_pass: Option<PassId>,
    shadow_pass: Option<PassId>,
    shadow_map_resource: Option<ResourceId>,
    scene_color_resource: Option<ResourceId>,
    present_blit_pass: Option<PassId>,
    path: ForwardPath,
    config: ForwardPipelineConfig,
}

impl ForwardPipeline {
    pub fn build(config: ForwardPipelineConfig) -> Result<Self, GraphError> {
        if config.color_format.is_depth_stencil() {
            return Err(GraphError::InvalidResource(format!(
                "forward pipeline color format {:?} is a depth/stencil format",
                config.color_format
            )));
        }
        if !config.depth_format.is_depth_stencil() {
            return Err(GraphError::InvalidResource(format!(
                "forward pipeline depth format {:?} is not a depth/stencil format",
                config.depth_format
            )));
        }
        let mut graph = RenderGraph::new();
        let present_resource = graph.create_resource(
            ResourceDesc::new(
                "forward.present",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(if config.present_blit {
                SizeExpr::Unspecified
            } else {
                SizeExpr::ViewportScale {
                    numerator: 1,
                    denominator: 1,
                }
            })
            .with_formats([config.color_format])
            .with_initial_state(ResourceState::Present),
        )?;
        let scene_color_resource = if config.present_blit {
            Some(
                graph.create_resource(
                    ResourceDesc::new(
                        "forward.scene-color",
                        ResourceKind::Texture2D,
                        ResourceLifetime::External,
                    )
                    .with_size(SizeExpr::ViewportScale {
                        numerator: 1,
                        denominator: 1,
                    })
                    .with_formats([config.color_format]),
                )?,
            )
        } else {
            None
        };
        let color_target = scene_color_resource.unwrap_or(present_resource);
        let depth_resource = graph.create_resource(
            ResourceDesc::new(
                "forward.depth",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::ViewportScale {
                numerator: 1,
                denominator: 1,
            })
            .with_formats([config.depth_format]),
        )?;
        let color_load = AttachmentLoadOp::Clear;
        let color_store = AttachmentStoreOp::Store;
        let visibility_cull_pass = if config.visibility_cull {
            Some(
                graph.add_pass(
                    PassDesc::new("forward.visibility-cull", PassKind::Compute)
                        .never_merge()
                        .side_effect(),
                )?,
            )
        } else {
            None
        };
        let cluster_build_pass = if config.cluster_build_compute {
            Some(
                graph.add_pass(
                    PassDesc::new("forward.cluster-build", PassKind::Compute)
                        .never_merge()
                        .side_effect(),
                )?,
            )
        } else {
            None
        };
        let shadow_map_resource = if config.directional_shadow {
            Some(
                graph.create_resource(
                    ResourceDesc::new(
                        "forward.shadow-map",
                        ResourceKind::Texture2D,
                        ResourceLifetime::External,
                    )
                    .with_size(SizeExpr::FixedExtent {
                        width: FORWARD_SHADOW_ATLAS_WIDTH,
                        height: FORWARD_SHADOW_MAP_SIZE,
                        depth: 1,
                    })
                    .with_formats([TextureFormat::D32Float]),
                )?,
            )
        } else {
            None
        };
        let shadow_pass = if let Some(shadow_map) = shadow_map_resource {
            Some(
                graph.add_pass(
                    PassDesc::new("forward.shadow", PassKind::Graphics)
                        .write_with(
                            shadow_map,
                            ResourceAccess::DepthStencilAttachmentWrite {
                                load: AttachmentLoadOp::Clear,
                                store: AttachmentStoreOp::Store,
                            },
                        )
                        .never_merge()
                        .side_effect(),
                )?,
            )
        } else {
            None
        };
        let (forward_pass, depth_prepass_pass) = match config.path {
            ForwardPath::SinglePass => {
                let mut pass = PassDesc::new("forward.color", PassKind::Graphics)
                    .write_with(
                        color_target,
                        ResourceAccess::ColorAttachmentWrite {
                            load: color_load,
                            store: color_store,
                        },
                    )
                    .write_with(
                        depth_resource,
                        ResourceAccess::DepthStencilAttachmentWrite {
                            load: if config.depth_clear {
                                AttachmentLoadOp::Clear
                            } else {
                                AttachmentLoadOp::Load
                            },
                            store: AttachmentStoreOp::DontCare,
                        },
                    )
                    .never_merge()
                    .side_effect();
                if let Some(shadow_map) = shadow_map_resource {
                    pass = pass.read_with(shadow_map, ResourceAccess::SampledRead);
                }
                let forward_pass = graph.add_pass(pass)?;
                (forward_pass, None)
            }
            ForwardPath::DepthPrepass => {
                let depth_prepass_pass = graph.add_pass(
                    PassDesc::new("forward.depth-prepass", PassKind::Graphics)
                        .write_with(
                            depth_resource,
                            ResourceAccess::DepthStencilAttachmentWrite {
                                load: if config.depth_clear {
                                    AttachmentLoadOp::Clear
                                } else {
                                    AttachmentLoadOp::Load
                                },
                                store: AttachmentStoreOp::Store,
                            },
                        )
                        .never_merge()
                        .side_effect(),
                )?;
                let mut pass = PassDesc::new("forward.color", PassKind::Graphics)
                    .write_with(
                        color_target,
                        ResourceAccess::ColorAttachmentWrite {
                            load: color_load,
                            store: color_store,
                        },
                    )
                    .write_with(
                        depth_resource,
                        ResourceAccess::DepthStencilAttachmentWrite {
                            load: AttachmentLoadOp::Load,
                            store: AttachmentStoreOp::DontCare,
                        },
                    )
                    .never_merge()
                    .side_effect();
                if let Some(shadow_map) = shadow_map_resource {
                    pass = pass.read_with(shadow_map, ResourceAccess::SampledRead);
                }
                let forward_pass = graph.add_pass(pass)?;
                (forward_pass, Some(depth_prepass_pass))
            }
        };
        let present_blit_pass = if let Some(scene_color) = scene_color_resource {
            Some(
                graph.add_pass(
                    PassDesc::new("forward.present-blit", PassKind::Graphics)
                        .read_with(scene_color, ResourceAccess::SampledRead)
                        .write_with(
                            present_resource,
                            ResourceAccess::ColorAttachmentWrite {
                                load: AttachmentLoadOp::Clear,
                                store: AttachmentStoreOp::Store,
                            },
                        )
                        .never_merge()
                        .side_effect(),
                )?,
            )
        } else {
            None
        };
        Self::finish(
            graph,
            config,
            present_resource,
            depth_resource,
            forward_pass,
            depth_prepass_pass,
            cluster_build_pass,
            visibility_cull_pass,
            shadow_pass,
            shadow_map_resource,
            scene_color_resource,
            present_blit_pass,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finish(
        graph: RenderGraph,
        config: ForwardPipelineConfig,
        present_resource: ResourceId,
        depth_resource: ResourceId,
        forward_pass: PassId,
        depth_prepass_pass: Option<PassId>,
        cluster_build_pass: Option<PassId>,
        visibility_cull_pass: Option<PassId>,
        shadow_pass: Option<PassId>,
        shadow_map_resource: Option<ResourceId>,
        scene_color_resource: Option<ResourceId>,
        present_blit_pass: Option<PassId>,
    ) -> Result<Self, GraphError> {
        let mut graph = graph;
        graph.add_pass(
            PassDesc::new("forward.present-transition", PassKind::Transfer)
                .read_with(present_resource, ResourceAccess::Present)
                .side_effect(),
        )?;
        Ok(Self {
            graph,
            present_resource,
            depth_resource,
            forward_pass,
            depth_prepass_pass,
            cluster_build_pass,
            visibility_cull_pass,
            shadow_pass,
            shadow_map_resource,
            scene_color_resource,
            present_blit_pass,
            path: config.path,
            config,
        })
    }

    pub fn graph(&self) -> &RenderGraph {
        &self.graph
    }

    pub fn config(&self) -> ForwardPipelineConfig {
        self.config
    }

    pub fn path(&self) -> ForwardPath {
        self.path
    }

    pub fn present_resource(&self) -> ResourceId {
        self.present_resource
    }

    pub fn depth_resource(&self) -> ResourceId {
        self.depth_resource
    }

    /// Graphics pass that records forward material draws.
    pub fn forward_pass(&self) -> PassId {
        self.forward_pass
    }

    /// Optional depth-only prepass pass.
    pub fn depth_prepass_pass(&self) -> Option<PassId> {
        self.depth_prepass_pass
    }

    /// Optional compute pass that builds per-cluster light lists.
    pub fn cluster_build_pass(&self) -> Option<PassId> {
        self.cluster_build_pass
    }

    /// Optional compute pass that culls instances and writes indirect draws.
    pub fn visibility_cull_pass(&self) -> Option<PassId> {
        self.visibility_cull_pass
    }

    /// Optional directional CSM shadow depth pass.
    pub fn shadow_pass(&self) -> Option<PassId> {
        self.shadow_pass
    }

    /// Caller-owned external shadow atlas texture bound to `forward.shadow-map`.
    pub fn shadow_map_resource(&self) -> Option<ResourceId> {
        self.shadow_map_resource
    }

    /// Internal viewport-sized scene-color target used when present blit is on.
    pub fn scene_color_resource(&self) -> Option<ResourceId> {
        self.scene_color_resource
    }

    /// Optional fullscreen upscale/present blit pass.
    pub fn present_blit_pass(&self) -> Option<PassId> {
        self.present_blit_pass
    }

    pub fn compile(
        &self,
        viewport: ViewportExtent,
        caps: &DeviceCaps,
    ) -> Result<(ExecutionPlan, ResolutionPlan), GraphError> {
        let plan = self
            .graph
            .compile_with_options(GraphCompileOptions::from_device_caps(caps))?;
        let resolution = self.graph.resolve_with_caps(viewport, caps)?;
        Ok((plan, resolution))
    }

    pub fn compile_for_device(
        &self,
        device: &Device,
        viewport: ViewportExtent,
    ) -> Result<(ExecutionPlan, ResolutionPlan), GraphError> {
        self.compile(viewport, &device.caps())
    }
}
