//! Default forward render pipeline.
//!
//! The pipeline is assembled from the same RenderGraph primitives used by
//! custom renderers: an external presentable color target, a transient depth
//! buffer, a forward graphics pass, and a final present transition. Device
//! capability selection chooses the low-end single-pass path or the standard
//! depth-prepass path; both share the same forward pass contract so material
//! and draw submission code does not branch on the selected variant.

mod environment;
mod lighting;
mod scene;
mod scene_bindings;

pub use environment::{
    SKY_PREFILTER_PUSH_BYTES, SKY_PREFILTER_SAMPLER_BINDING, SKY_PREFILTER_TEXTURE_BINDING,
    SkyEnvironment, SkyEnvironmentCapture, SkyEnvironmentDesc,
};
pub use lighting::{
    FORWARD_CLUSTER_BUILD_PUSH_BYTES, FORWARD_CLUSTER_DEPTH_SLICES, FORWARD_CLUSTER_TILE_SIZE,
    FORWARD_INDIRECT_COMMAND_BYTES, FORWARD_MAX_CLUSTER_LIGHT_INDICES, FORWARD_MAX_CLUSTERS,
    FORWARD_MAX_POINT_LIGHTS, FORWARD_MAX_SCENE_INSTANCES, FORWARD_SHADOW_ATLAS_WIDTH,
    FORWARD_SHADOW_CASCADE_COUNT, FORWARD_SHADOW_DATA_BYTES, FORWARD_SHADOW_MAP_SIZE,
    FORWARD_SHADOW_PUSH_BYTES, FORWARD_VISIBILITY_CULL_PUSH_BYTES,
};
pub use scene::{
    FORWARD_SCENE_FRAME_VIEW_SLOTS, FORWARD_SCENE_PUSH_BYTES, FXAA_PUSH_BYTES,
    FXAA_SAMPLER_BINDING, FXAA_TEXTURE_BINDING, ForwardSceneRenderer, GpuMesh,
    PRESENT_BLIT_SAMPLER_BINDING, PRESENT_BLIT_TEXTURE_BINDING, SKY_PARAMS_BLOCK,
    SceneRendererError, SkyParameters, TONEMAP_PUSH_BYTES, TONEMAP_SAMPLER_BINDING,
    TONEMAP_TEXTURE_BINDING,
};
pub use scene_bindings::{
    ClusterBuildBindings, FrameViewFieldOffsets, FrameViewLayout,
    SCENE_CLUSTER_LIGHT_INDICES_BINDING, SCENE_CLUSTERS_BINDING, SCENE_ENVIRONMENT_MAP_BINDING,
    SCENE_ENVIRONMENT_SAMPLER_BINDING, SCENE_FRAME_VIEW_BLOCK, SCENE_INDIRECT_COMMANDS_BINDING,
    SCENE_POINT_LIGHTS_BINDING, SCENE_SCENE_INSTANCES_BINDING, SCENE_SHADOW_DATA_BINDING,
    SCENE_SHADOW_MAP_BINDING, SCENE_SHADOW_SAMPLER_BINDING, SceneBindingError, SceneBindingLayout,
    SceneBindingNames, SceneEnvironmentBindings, SceneSamplerBinding, SceneShadowBindings,
    SceneStorageBinding, SceneTextureBinding, VisibilityCullBindings,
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

/// Color output path of the default forward pipeline.
///
/// The variant is a static pipeline property: it decides the scene-color
/// format, whether a tonemap pass exists, and which forward fragment shader the
/// scene renderer must bind. Modelling it explicitly keeps tone mapping exactly
/// once on every path, instead of deriving it from capability fallbacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorPipeline {
    /// Half-float HDR scene color resolved by a separate exposure/tonemap pass.
    Hdr,
    /// LDR scene color written by the forward shader, which applies exposure
    /// and the PBR Neutral curve inline. No HDR target and no tonemap pass, so
    /// HDR post-processing (bloom, auto exposure) is unavailable by design.
    LdrTonemapped,
    /// Lowest tier: the forward shader writes LDR scene color without tone
    /// mapping, so highlights clip at the target range. Only selectable
    /// explicitly; it must never be confused with [`Self::LdrTonemapped`].
    LdrDirect,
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
    pub color_pipeline: ColorPipeline,
    pub fxaa: bool,
    pub sky: bool,
}

/// Scene-color format used by the HDR forward variant.
pub const FORWARD_HDR_SCENE_COLOR_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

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
            color_pipeline: ColorPipeline::LdrDirect,
            fxaa: false,
            sky: false,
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
            color_pipeline: ColorPipeline::LdrDirect,
            fxaa: false,
            sky: false,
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

    /// Select the color output path. See [`ColorPipeline`] for the exact
    /// transform each variant applies.
    pub const fn with_color_pipeline(mut self, color_pipeline: ColorPipeline) -> Self {
        self.color_pipeline = color_pipeline;
        self
    }

    /// Compatibility shim for the previous boolean switch: `true` selects the
    /// HDR resolve path and `false` the explicit direct-LDR path.
    pub const fn with_hdr_tonemap(mut self, enabled: bool) -> Self {
        self.color_pipeline = if enabled {
            ColorPipeline::Hdr
        } else {
            ColorPipeline::LdrDirect
        };
        self
    }

    /// Whether the pipeline renders into half-float HDR scene color and needs
    /// the separate exposure/tonemap resolve pass.
    pub const fn is_hdr(&self) -> bool {
        matches!(self.color_pipeline, ColorPipeline::Hdr)
    }

    /// Insert the LDR post-process FXAA pass between the LDR scene color and
    /// the present (or present blit) pass. FXAA runs at render resolution, so
    /// a scaled render target is antialiased before it is upsampled.
    pub const fn with_fxaa(mut self, enabled: bool) -> Self {
        self.fxaa = enabled;
        self
    }

    /// Insert a fullscreen procedural-sky pass before the forward color pass.
    /// The sky clears the scene color target and the forward pass then loads it,
    /// so geometry draws over the sky instead of overwriting it.
    pub const fn with_sky(mut self, enabled: bool) -> Self {
        self.sky = enabled;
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
    sky_pass: Option<PassId>,
    hdr_scene_color_resource: Option<ResourceId>,
    scene_color_resource: Option<ResourceId>,
    tonemap_pass: Option<PassId>,
    fxaa_pass: Option<PassId>,
    fxaa_color_resource: Option<ResourceId>,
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
        let hdr_scene_color_resource = if config.is_hdr() {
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
                    .with_formats([FORWARD_HDR_SCENE_COLOR_FORMAT]),
                )?,
            )
        } else {
            None
        };
        let ldr_intermediate = config.present_blit || config.fxaa;
        let scene_color_resource = if ldr_intermediate {
            Some(
                graph.create_resource(
                    ResourceDesc::new(
                        if config.is_hdr() {
                            "forward.ldr-scene-color"
                        } else {
                            "forward.scene-color"
                        },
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
        // The present blit samples the FXAA result instead of the LDR scene
        // color, so FXAA needs its own antialiased target at render resolution.
        let fxaa_color_resource = if config.fxaa && config.present_blit {
            Some(
                graph.create_resource(
                    ResourceDesc::new(
                        "forward.fxaa-color",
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
        let fxaa_target = fxaa_color_resource.unwrap_or(present_resource);
        let color_target = hdr_scene_color_resource
            .or(scene_color_resource)
            .unwrap_or(present_resource);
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
        let color_load = if config.sky {
            AttachmentLoadOp::Load
        } else {
            AttachmentLoadOp::Clear
        };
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
        // The sky pass clears the scene color that the forward color pass then
        // loads. It runs before geometry so opaque draws cover it, and it never
        // writes depth.
        let sky_pass = if config.sky {
            Some(
                graph.add_pass(
                    PassDesc::new("forward.sky", PassKind::Graphics)
                        .write_with(
                            color_target,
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
        let tonemap_pass = if let Some(hdr_scene_color) = hdr_scene_color_resource {
            Some(
                graph.add_pass(
                    PassDesc::new("forward.tonemap", PassKind::Graphics)
                        .read_with(hdr_scene_color, ResourceAccess::SampledRead)
                        .write_with(
                            scene_color_resource.unwrap_or(present_resource),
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
        let fxaa_pass = if let Some(ldr_scene_color) = scene_color_resource.filter(|_| config.fxaa)
        {
            Some(
                graph.add_pass(
                    PassDesc::new("forward.fxaa", PassKind::Graphics)
                        .read_with(ldr_scene_color, ResourceAccess::SampledRead)
                        .write_with(
                            fxaa_target,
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
        let present_blit_pass =
            if let Some(scene_color) = scene_color_resource.filter(|_| config.present_blit) {
                let blit_source = if config.fxaa {
                    fxaa_target
                } else {
                    scene_color
                };
                Some(
                    graph.add_pass(
                        PassDesc::new("forward.present-blit", PassKind::Graphics)
                            .read_with(blit_source, ResourceAccess::SampledRead)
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
            sky_pass,
            hdr_scene_color_resource,
            scene_color_resource,
            tonemap_pass,
            fxaa_pass,
            fxaa_color_resource,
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
        sky_pass: Option<PassId>,
        hdr_scene_color_resource: Option<ResourceId>,
        scene_color_resource: Option<ResourceId>,
        tonemap_pass: Option<PassId>,
        fxaa_pass: Option<PassId>,
        fxaa_color_resource: Option<ResourceId>,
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
            sky_pass,
            hdr_scene_color_resource,
            scene_color_resource,
            tonemap_pass,
            fxaa_pass,
            fxaa_color_resource,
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

    /// Color output path this pipeline was built for. The scene renderer must
    /// bind the forward fragment shader variant that matches it.
    pub fn color_pipeline(&self) -> ColorPipeline {
        self.config.color_pipeline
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

    /// Optional fullscreen procedural-sky pass that clears the scene color
    /// before the forward color pass.
    pub fn sky_pass(&self) -> Option<PassId> {
        self.sky_pass
    }

    /// Internal viewport-sized LDR scene-color target sampled by FXAA or by
    /// the present blit. In the HDR variant this is the tonemap output.
    pub fn scene_color_resource(&self) -> Option<ResourceId> {
        self.scene_color_resource
    }

    /// Optional external viewport-sized LDR target written by FXAA and sampled
    /// by the present blit; absent when FXAA writes the present target directly.
    pub fn fxaa_color_resource(&self) -> Option<ResourceId> {
        self.fxaa_color_resource
    }

    /// External half-float scene-color target written by the forward pass and
    /// sampled by the tonemap pass; present only in the HDR variant.
    pub fn hdr_scene_color_resource(&self) -> Option<ResourceId> {
        self.hdr_scene_color_resource
    }

    /// Optional fullscreen exposure/tonemap pass from HDR scene color to LDR.
    pub fn tonemap_pass(&self) -> Option<PassId> {
        self.tonemap_pass
    }

    /// Optional fullscreen LDR antialiasing pass.
    pub fn fxaa_pass(&self) -> Option<PassId> {
        self.fxaa_pass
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
