//! Real native-window preview using RenderFrameLoop, Vulkan, and the platform layer.

use std::error::Error;

/// Command-line options for the real-window preview.
#[derive(Debug, Clone)]
pub struct PreviewOptions {
    pub width: u32,
    pub height: u32,
    pub frames: Option<u64>,
    pub title: String,
    pub immediate: bool,
    pub validation: bool,
    pub pipeline_cache: Option<String>,
    pub render_scale: f32,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            frames: None,
            title: "Resonate Preview".to_string(),
            immediate: false,
            validation: false,
            pipeline_cache: None,
            render_scale: 1.0,
        }
    }
}

impl PreviewOptions {
    /// Parse preview arguments. The leading `--window` flag is accepted and ignored.
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut options = Self::default();
        let mut index = 0;
        while index < args.len() {
            match args[index].as_str() {
                "--window" => {}
                "--immediate" => options.immediate = true,
                "--width" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--width requires a value".to_string())?;
                    options.width = parse_dimension("--width", value)?;
                }
                "--height" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--height requires a value".to_string())?;
                    options.height = parse_dimension("--height", value)?;
                }
                "--frames" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--frames requires a value".to_string())?;
                    let frames = value
                        .parse::<u64>()
                        .map_err(|_| format!("invalid --frames value '{value}'"))?;
                    if frames == 0 {
                        return Err("--frames must be greater than zero".to_string());
                    }
                    options.frames = Some(frames);
                }
                "--title" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--title requires a value".to_string())?;
                    options.title = value.clone();
                }
                "--validation" => options.validation = true,
                "--pipeline-cache" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--pipeline-cache requires a value".to_string())?;
                    if value.is_empty() {
                        return Err("--pipeline-cache path must not be empty".to_string());
                    }
                    options.pipeline_cache = Some(value.clone());
                }
                "--render-scale" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--render-scale requires a value".to_string())?;
                    let scale = value
                        .parse::<f32>()
                        .map_err(|_| format!("invalid --render-scale value '{value}'"))?;
                    if !scale.is_finite() || !(0.25..=1.0).contains(&scale) {
                        return Err(format!(
                            "--render-scale must be in [0.25, 1.0], got {value}"
                        ));
                    }
                    options.render_scale = scale;
                }
                other => return Err(format!("unknown preview option '{other}'")),
            }
            index += 1;
        }
        Ok(options)
    }
}

fn parse_dimension(flag: &str, value: &str) -> Result<u32, String> {
    let parsed = value
        .parse::<u32>()
        .map_err(|_| format!("invalid {flag} value '{value}'"))?;
    if parsed == 0 || parsed > 8192 {
        return Err(format!("{flag} must be in [1, 8192], got {parsed}"));
    }
    Ok(parsed)
}

/// Run the real-window preview.
pub fn run(options: PreviewOptions) -> Result<(), Box<dyn Error>> {
    #[cfg(windows)]
    {
        renderer::run_windows(options)
    }
    #[cfg(not(windows))]
    {
        let _ = options;
        Err("window preview requires a platform entry point (Windows or Android host)".into())
    }
}

pub(crate) mod renderer {
    use std::error::Error;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use resonate_ecs::{CommandBuffer, ComponentValue, Entity, Phase, World};
    use resonate_math::{Mat4, Quat, Vec3, look_at_rh_zup, perspective_rh_reverse_z};
    use resonate_platform::{PlatformBackend, PlatformEventKind};
    use resonate_render::execution::{
        FrameDataPrepareContext, FrameDataPrepareRecorder, GpuResource, RenderError, RenderQueues,
    };
    use resonate_render::extract::{
        CameraComponent, DirectionalLightComponent, MESH_INSTANCE_CAST_SHADOW,
        MESH_INSTANCE_VISIBLE, MeshInstanceComponent, PointLightComponent, RenderExtractRequest,
        RenderExtractor,
    };
    use resonate_render::frame_loop::{FrameOutcome, PlatformFrameWait, RenderFrameLoop};
    use resonate_render::graph::{RenderGraph, ResourceId, ViewportExtent};
    use resonate_render::material::{
        CookedMaterial, MaterialInstance, MaterialShaderPair, parse_material_str,
    };
    use resonate_render::mesh::{RawMesh, parse_raw_mesh_json};
    use resonate_render::pipeline::{
        ForwardPipeline, ForwardPipelineConfig, ForwardQuality, ForwardSceneRenderer,
    };
    use resonate_render::pipeline_cache::PipelineCacheBlob;
    use resonate_render::presentation::{FramePacerConfig, PacingMode, Presenter};
    use resonate_render::shader::{CookedShader, ShaderStageKind, SlangCompiler};
    use resonate_render::texture::{GpuTextureCache, RawTexture, parse_raw_texture_source_parts};
    use resonate_rhi::{
        AccessFlags, ColorSpace, Device, DeviceDesc, DeviceType, MemoryKind, PipelineStage,
        PresentMode, PresentResult, QueueHandle, QueueKind, SurfaceDesc, SurfaceHandle,
        SwapchainDesc, TextureDesc, TextureDimension, TextureFormat, TextureHandle, TextureLayout,
        TextureState, TextureUsage,
    };

    use super::PreviewOptions;

    /// Shader/material inputs for the preview pipeline. Desktop previews
    /// compile Slang source at development time; Android previews load cooked
    /// `.rasset` artifacts produced offline on the host.
    #[allow(dead_code)]
    pub(crate) enum PreviewAssets<'a> {
        SlangSource {
            shader_source: &'a str,
            cluster_shader_source: &'a str,
            visibility_cull_shader_source: &'a str,
            shadow_shader_source: &'a str,
            blit_shader_source: &'a str,
            material_xml: &'a str,
            mesh_json: &'a str,
            texture_json: &'a str,
            texture_pixels: &'a [u8],
        },
        Cooked {
            vertex: Box<CookedShader>,
            fragment: Box<CookedShader>,
            cluster_shader: Option<Box<CookedShader>>,
            visibility_cull_shader: Option<Box<CookedShader>>,
            shadow_shader: Option<Box<CookedShader>>,
            blit_vertex_shader: Option<Box<CookedShader>>,
            blit_fragment_shader: Option<Box<CookedShader>>,
            material: Box<CookedMaterial>,
            mesh: RawMesh,
            texture: RawTexture,
        },
    }

    const PREVIEW_MESH_ASSET_ID: u64 = 1;
    const PREVIEW_MATERIAL_ASSET_ID: u64 = 1;
    const PREVIEW_TEXTURE_ASSET_ID: u64 = 2;
    const REFRESH_INTERVAL: Duration = Duration::from_micros(16_667);

    struct NoopDataRecorder;

    impl FrameDataPrepareRecorder for NoopDataRecorder {
        fn prepare(
            &mut self,
            _context: &mut FrameDataPrepareContext<'_>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
    }

    struct PreviewScene {
        world: World,
        extractor: RenderExtractor,
        camera_entity: Entity,
        mesh_entity: Entity,
        mesh_bounds: (Vec3, f32),
        started: Instant,
        frame_number: u64,
    }

    impl PreviewScene {
        fn new(width: u32, height: u32) -> Result<Self, Box<dyn Error>> {
            let mut world = World::new();
            let extractor = RenderExtractor::new(&mut world)?;
            let components = extractor.components();
            let camera = Self::camera_component(width, height)?;
            let mesh = MeshInstanceComponent::new(
                Mat4::IDENTITY,
                PREVIEW_MESH_ASSET_ID,
                PREVIEW_MATERIAL_ASSET_ID,
            )
            .with_bounds(Vec3::ZERO, 2.0);
            let light = DirectionalLightComponent::new(
                Vec3::new(0.4, 0.8, 0.6),
                Vec3::new(1.0, 0.95, 0.9),
                1.25,
            );
            let point_light = PointLightComponent::new(
                Vec3::new(1.4, 1.2, 2.2),
                6.0,
                Vec3::new(0.25, 0.55, 1.0),
                4.0,
            );
            let mut buffer = CommandBuffer::new();
            buffer.spawn_placeholder([ComponentValue::new(components.camera, camera.encode())]);
            buffer
                .spawn_placeholder([ComponentValue::new(components.mesh_instance, mesh.encode())]);
            buffer.spawn_placeholder([ComponentValue::new(
                components.directional_light,
                light.encode(),
            )]);
            buffer.spawn_placeholder([ComponentValue::new(
                components.point_light,
                point_light.encode(),
            )]);
            let result = world.commit_one(&mut buffer);
            if let Some(error) = result.errors.first() {
                return Err(format!("preview scene setup failed: {}", error.message).into());
            }
            let mut spawned = result.spawned.into_iter();
            let camera_entity = spawned
                .next()
                .ok_or("preview scene did not spawn a camera entity")?;
            let mesh_entity = spawned
                .next()
                .ok_or("preview scene did not spawn a mesh entity")?;
            extractor.register_system(&mut world)?;
            Ok(Self {
                world,
                extractor,
                camera_entity,
                mesh_entity,
                mesh_bounds: (Vec3::ZERO, 2.0),
                started: Instant::now(),
                frame_number: 0,
            })
        }

        fn camera_component(width: u32, height: u32) -> Result<CameraComponent, Box<dyn Error>> {
            let aspect = width.max(1) as f32 / height.max(1) as f32;
            let view = look_at_rh_zup(
                Vec3::new(0.0, 0.0, 3.4),
                Vec3::ZERO,
                Vec3::new(0.0, 1.0, 0.0),
            )?;
            let projection =
                perspective_rh_reverse_z(45.0f32.to_radians(), aspect, 0.1, Some(100.0))?;
            Ok(CameraComponent::new(
                projection * view,
                Vec3::new(0.0, 0.0, 3.4),
                [0.01, 0.015, 0.03, 1.0],
            ))
        }

        fn resize(&mut self, width: u32, height: u32) -> Result<(), Box<dyn Error>> {
            let camera = Self::camera_component(width, height)?;
            let components = self.extractor.components();
            let mut buffer = CommandBuffer::new();
            buffer.set_component(
                self.camera_entity,
                ComponentValue::new(components.camera, camera.encode()),
            );
            let result = self.world.commit_one(&mut buffer);
            if let Some(error) = result.errors.first() {
                return Err(format!("preview camera update failed: {}", error.message).into());
            }
            Ok(())
        }

        fn update(&mut self, recorder: &mut ForwardSceneRenderer) -> Result<(), Box<dyn Error>> {
            let time = self.started.elapsed().as_secs_f32();
            self.frame_number = self.frame_number.wrapping_add(1);
            let rotation = Quat::from_euler_xyz(Vec3::new(0.45, time * 0.9, time * 0.35));
            let model =
                Mat4::from_trs(Vec3::new(0.0, 0.0, 0.0), rotation, Vec3::new(1.0, 1.0, 1.0))?;
            let components = self.extractor.components();
            let mesh =
                MeshInstanceComponent::new(model, PREVIEW_MESH_ASSET_ID, PREVIEW_MATERIAL_ASSET_ID)
                    .with_bounds(self.mesh_bounds.0, self.mesh_bounds.1)
                    .with_flags(MESH_INSTANCE_VISIBLE | MESH_INSTANCE_CAST_SHADOW);
            let mut buffer = CommandBuffer::new();
            buffer.set_component(
                self.mesh_entity,
                ComponentValue::new(components.mesh_instance, mesh.encode()),
            );
            let result = self.world.commit_one(&mut buffer);
            if let Some(error) = result.errors.first() {
                return Err(format!("preview mesh update failed: {}", error.message).into());
            }
            self.extractor.set_request(RenderExtractRequest {
                frame_number: self.frame_number,
                time_seconds: time,
                delta_seconds: 0.016,
                reset_history: false,
            });
            let run = self.world.run_phase(Phase::RenderExtract, None)?;
            if let Some(error) = run.errors.first() {
                return Err(format!("preview render extract failed: {}", error.message).into());
            }
            recorder.set_frame_packet(self.extractor.packet());
            recorder.set_tint([
                0.08 * (time * 1.3).sin(),
                0.08 * (time * 1.7 + 1.0).sin(),
                0.08 * (time * 2.1 + 2.0).sin(),
                0.0,
            ]);
            Ok(())
        }
    }

    #[cfg(windows)]
    pub(crate) fn run_windows(options: PreviewOptions) -> Result<(), Box<dyn Error>> {
        use resonate_wrapper_windows::{ResonateWindow, WindowConfig};

        let window = ResonateWindow::create(
            WindowConfig::new(options.title.clone(), options.width, options.height)
                .with_visible(true)
                .with_resizable(true),
        )?;
        let (client_width, client_height) = window.client_size();
        if client_width == 0 || client_height == 0 {
            return Err("window client area has zero size".into());
        }
        run_with_platform(
            window.backend(),
            window.native_handle(),
            client_width,
            client_height,
            options,
            PreviewAssets::SlangSource {
                shader_source: include_str!("../assets/preview_forward.slang"),
                cluster_shader_source: include_str!("../assets/preview_cluster_build.slang"),
                visibility_cull_shader_source: include_str!(
                    "../assets/preview_visibility_cull.slang"
                ),
                shadow_shader_source: include_str!("../assets/preview_shadow.slang"),
                blit_shader_source: include_str!("../assets/preview_blit.slang"),
                material_xml: include_str!("../assets/preview_forward.rmat"),
                mesh_json: include_str!("../assets/preview_mesh.mesh.json"),
                texture_json: include_str!("../assets/preview_checkerboard.texture.json"),
                texture_pixels: include_bytes!("../assets/preview_checkerboard.rgba"),
            },
        )
    }

    /// Load cooked preview assets from a packaged content directory through AssetService.
    #[cfg(target_os = "android")]
    pub(crate) fn load_cooked_preview_assets(
        content_root: &std::path::Path,
    ) -> Result<PreviewAssets<'static>, Box<dyn Error>> {
        use resonate_assets::{
            AssetFormatRegistry, AssetKindRegistry, AssetService, BlobStore, CatalogFile,
            register_raw_file_types,
        };
        use resonate_render::image::COOKED_PNG_FORMAT;
        use resonate_render::material::COOKED_MATERIAL_KIND;
        use resonate_render::mesh::COOKED_MESH_FORMAT;
        use resonate_render::shader::{COOKED_SHADER_FORMAT, ShaderStageKind};
        use resonate_render::texture::{COOKED_TEXTURE_RAW_FORMAT, RawTexture};

        let content_dir = if content_root.join("content").is_dir() {
            content_root.join("content")
        } else {
            content_root.to_path_buf()
        };
        let catalog_path = content_dir.join("preview.rscat");
        let catalog = CatalogFile::read_from_path(&catalog_path)?;
        let store = BlobStore::open(&content_dir)?;
        let mut kinds = AssetKindRegistry::new();
        let mut formats = AssetFormatRegistry::new();
        resonate_render::register_builtin_asset_types(&mut kinds, &mut formats)?;
        register_raw_file_types(&mut kinds, &mut formats)?;
        let mut service = AssetService::new(kinds, formats);
        service.mount_content(&store, &catalog_path, 0)?;

        let mut vertex = None;
        let mut fragment = None;
        let mut cluster = None;
        let mut visibility_cull = None;
        let mut shadow = None;
        let mut blit_vertex = None;
        let mut blit_fragment = None;
        let mut material = None;
        let mut mesh = None;
        let mut texture = None;
        for record in &catalog.records {
            let decoded = service.load_decoded(record.id)?;
            match record.format.as_str() {
                COOKED_SHADER_FORMAT => {
                    let shader = decoded.into_value::<CookedShader>()?;
                    match shader.stage {
                        ShaderStageKind::Vertex => {
                            if shader.entry_point == "vsShadow" {
                                shadow = Some(shader);
                            } else if shader.entry_point == "vsBlit" {
                                blit_vertex = Some(shader);
                            } else {
                                vertex = Some(shader);
                            }
                        }
                        ShaderStageKind::Fragment => {
                            if shader.entry_point == "fsBlit" {
                                blit_fragment = Some(shader);
                            } else {
                                fragment = Some(shader);
                            }
                        }
                        ShaderStageKind::Compute => {
                            if shader.entry_point == "csCullInstances" {
                                visibility_cull = Some(shader);
                            } else {
                                cluster = Some(shader);
                            }
                        }
                    }
                }
                COOKED_MATERIAL_KIND => {
                    material = Some(decoded.into_value::<CookedMaterial>()?);
                }
                COOKED_MESH_FORMAT => {
                    mesh = Some(decoded.into_value::<RawMesh>()?);
                }
                COOKED_TEXTURE_RAW_FORMAT => {
                    texture = Some(decoded.into_value::<RawTexture>()?);
                }
                COOKED_PNG_FORMAT => {}
                _ => {}
            }
        }
        let vertex = vertex.ok_or("cooked preview assets are missing a vertex shader")?;
        let fragment = fragment.ok_or("cooked preview assets are missing a fragment shader")?;
        let material = material.ok_or("cooked preview assets are missing a material")?;
        let mesh = mesh.ok_or("cooked preview assets are missing a mesh")?;
        let texture = texture.ok_or("cooked preview assets are missing a raw texture")?;
        Ok(PreviewAssets::Cooked {
            vertex: Box::new(vertex),
            fragment: Box::new(fragment),
            cluster_shader: cluster.map(Box::new),
            visibility_cull_shader: visibility_cull.map(Box::new),
            shadow_shader: shadow.map(Box::new),
            blit_vertex_shader: blit_vertex.map(Box::new),
            blit_fragment_shader: blit_fragment.map(Box::new),
            material: Box::new(material),
            mesh,
            texture,
        })
    }

    pub(crate) fn run_with_platform(
        platform: &dyn PlatformBackend,
        native_handle: usize,
        client_width: u32,
        client_height: u32,
        options: PreviewOptions,
        assets: PreviewAssets<'_>,
    ) -> Result<(), Box<dyn Error>> {
        println!(
            "Resonate window preview: client {}x{}, close the window to exit, resize to test swapchain rebuild",
            client_width, client_height
        );

        let instance = resonate_rhi_vulkan::create_instance_with_validation(options.validation)
            .map_err(|error| format!("failed to create Vulkan instance: {error}"))?;
        let validation_enabled = resonate_rhi_vulkan::vulkan_instance(&instance)
            .is_some_and(|vulkan| vulkan.validation_enabled());
        if options.validation {
            println!("validation: enabled={validation_enabled}");
        }
        let Some(adapter) = instance.adapters().first() else {
            return Err("Vulkan instance reported no physical devices".into());
        };
        let adapter_description = format!(
            "adapter: {} ({:?}), backend: {:?}",
            adapter.name,
            adapter.device_type,
            instance.backend()
        );
        println!("{adapter_description}");
        #[cfg(target_os = "android")]
        resonate_platform::android_log(
            resonate_platform::ANDROID_LOG_INFO,
            "ResonateSmoke",
            &format!(
                "{adapter_description}, vendor=0x{:04x}, device=0x{:04x}, features={:?}",
                adapter.vendor_id, adapter.device_id, adapter.caps.features
            ),
        );
        let device = instance.create_device(
            0,
            DeviceDesc {
                enable_validation: true,
            },
        )?;
        let graphics_queue = device.create_queue(QueueKind::Graphics)?;

        let probe_surface =
            device.create_surface(SurfaceDesc::new(native_handle, client_width, client_height))?;
        let surfaces = device.surface_caps(probe_surface);
        let _ = device.destroy_surface(probe_surface);
        let surface_caps = surfaces?;
        let format = [
            TextureFormat::Bgra8UnormSrgb,
            TextureFormat::Rgba8UnormSrgb,
            TextureFormat::Bgra8Unorm,
            TextureFormat::Rgba8Unorm,
        ]
        .into_iter()
        .find(|candidate| surface_caps.formats.contains(candidate))
        .or_else(|| surface_caps.formats.first().copied())
        .ok_or("surface reports no supported swapchain formats")?;
        let color_space = if surface_caps
            .color_spaces
            .contains(&ColorSpace::SrgbNonLinear)
        {
            ColorSpace::SrgbNonLinear
        } else {
            surface_caps.color_spaces[0]
        };
        let present_mode =
            if options.immediate && surface_caps.present_modes.contains(&PresentMode::Immediate) {
                PresentMode::Immediate
            } else if surface_caps.present_modes.contains(&PresentMode::Fifo) {
                PresentMode::Fifo
            } else {
                surface_caps.present_modes[0]
            };
        let min_image_count = surface_caps.min_image_count.max(1);
        let desired_images = min_image_count.max(3);
        let image_count = if surface_caps.max_image_count > 0 {
            desired_images.min(surface_caps.max_image_count)
        } else {
            desired_images
        };

        let presenter = Presenter::new(
            &device,
            graphics_queue,
            SurfaceDesc::new(native_handle, client_width, client_height),
            SwapchainDesc::new(SurfaceHandle::INVALID)
                .with_format(format)
                .with_color_space(color_space)
                .with_present_mode(present_mode)
                .with_image_count(image_count),
            FramePacerConfig {
                // FIFO presentation already blocks acquire/present on the
                // display refresh; stacking the pacer's independent refresh
                // timer on top can phase-lock to half refresh.
                mode: if options.immediate || present_mode == PresentMode::Fifo {
                    PacingMode::Immediate
                } else {
                    PacingMode::Vsync
                },
                refresh_interval: REFRESH_INTERVAL,
                target_frame_rate: None,
                max_frames_in_flight: image_count.clamp(1, 3),
            },
            None,
        )?;
        let swapchain_info = presenter.info();
        println!(
            "swapchain: {}x{}, format {:?}, color {:?}, present {:?}, images {}",
            swapchain_info.width,
            swapchain_info.height,
            swapchain_info.format,
            swapchain_info.color_space,
            swapchain_info.present_mode,
            swapchain_info.image_count
        );

        let quality = if adapter.device_type == DeviceType::DiscreteGpu {
            ForwardQuality::Main
        } else {
            ForwardQuality::Low
        };
        let depth_format = ForwardPipelineConfig::preferred_depth_format(&device.caps())
            .ok_or("device reports no supported depth format")?;
        let has_cluster_compute = match &assets {
            PreviewAssets::SlangSource {
                cluster_shader_source,
                ..
            } => !cluster_shader_source.trim().is_empty(),
            PreviewAssets::Cooked { cluster_shader, .. } => cluster_shader.is_some(),
        };
        let has_visibility_cull = match &assets {
            PreviewAssets::SlangSource {
                visibility_cull_shader_source,
                ..
            } => !visibility_cull_shader_source.trim().is_empty(),
            PreviewAssets::Cooked {
                visibility_cull_shader,
                ..
            } => visibility_cull_shader.is_some(),
        };
        let has_shadow = match &assets {
            PreviewAssets::SlangSource {
                shadow_shader_source,
                ..
            } => !shadow_shader_source.trim().is_empty(),
            PreviewAssets::Cooked { shadow_shader, .. } => shadow_shader.is_some(),
        };
        let has_blit = match &assets {
            PreviewAssets::SlangSource {
                blit_shader_source, ..
            } => !blit_shader_source.trim().is_empty(),
            PreviewAssets::Cooked {
                blit_vertex_shader,
                blit_fragment_shader,
                ..
            } => blit_vertex_shader.is_some() && blit_fragment_shader.is_some(),
        };
        let render_scale = options.render_scale;
        let present_blit = render_scale < 1.0;
        if present_blit && !has_blit {
            return Err("render scale below 1.0 requires the present blit shader assets".into());
        }
        let forward = ForwardPipeline::build(
            ForwardPipelineConfig::for_quality(format, depth_format, quality)
                .with_cluster_build_compute(has_cluster_compute)
                .with_visibility_cull(has_visibility_cull)
                .with_directional_shadow(has_shadow)
                .with_present_blit(present_blit),
        )?;
        println!(
            "forward pipeline: {:?} (depth {:?}, {} passes, cluster compute {}, visibility cull {}, directional shadow {}, present blit {}, render scale {:.2})",
            forward.path(),
            depth_format,
            forward.graph().pass_count(),
            if has_cluster_compute { "on" } else { "off" },
            if has_visibility_cull { "on" } else { "off" },
            if has_shadow { "on" } else { "off" },
            if present_blit { "on" } else { "off" },
            render_scale
        );
        let graph = forward.graph();
        let render_extent =
            scaled_viewport(swapchain_info.width, swapchain_info.height, render_scale);
        let (plan, resolution) = forward.compile(render_extent, &device.caps())?;

        let pipeline_cache_path = options.pipeline_cache.as_ref().map(PathBuf::from);
        let mut initial_cache_data = Vec::new();
        if let Some(path) = &pipeline_cache_path {
            match PipelineCacheBlob::load(path) {
                Ok(Some(blob)) if blob.matches_device(&device) => {
                    println!(
                        "loaded pipeline cache: {} bytes from {}",
                        blob.data.len(),
                        path.display()
                    );
                    initial_cache_data = blob.data;
                }
                Ok(Some(blob)) => eprintln!(
                    "ignoring pipeline cache {} for incompatible device/driver (backend {:?}, vendor=0x{:04X}, device=0x{:04X}, driver=0x{:08X})",
                    path.display(),
                    blob.backend,
                    blob.vendor_id,
                    blob.device_id,
                    blob.driver_version
                ),
                Ok(None) => println!(
                    "pipeline cache {} not found; starting with an empty cache",
                    path.display()
                ),
                Err(error) => {
                    eprintln!("failed to load pipeline cache {}: {error}", path.display())
                }
            }
        }
        let (
            shaders,
            material,
            mesh,
            texture,
            cluster_shader,
            visibility_cull_shader,
            shadow_shader,
            blit_shaders,
        ) = match assets {
            PreviewAssets::SlangSource {
                shader_source,
                cluster_shader_source,
                visibility_cull_shader_source,
                shadow_shader_source,
                blit_shader_source,
                material_xml,
                mesh_json,
                texture_json,
                texture_pixels,
            } => {
                let slangc = SlangCompiler::discover()
                    .map_err(|error| format!("Slang preview pipeline requires slangc: {error}"))?;
                let vertex_shader = slangc.compile_vulkan_spirv_source(
                    shader_source,
                    "preview_forward",
                    "vsMain",
                    ShaderStageKind::Vertex,
                )?;
                let fragment_shader = slangc.compile_vulkan_spirv_source(
                    shader_source,
                    "preview_forward",
                    "fsMain",
                    ShaderStageKind::Fragment,
                )?;
                let shaders = MaterialShaderPair::new(vertex_shader, fragment_shader)?;
                let cluster_shader = if cluster_shader_source.trim().is_empty() {
                    None
                } else {
                    Some(slangc.compile_vulkan_spirv_source(
                        cluster_shader_source,
                        "preview_cluster_build",
                        "csBuildClusters",
                        ShaderStageKind::Compute,
                    )?)
                };
                let visibility_cull_shader = if visibility_cull_shader_source.trim().is_empty() {
                    None
                } else {
                    Some(slangc.compile_vulkan_spirv_source(
                        visibility_cull_shader_source,
                        "preview_visibility_cull",
                        "csCullInstances",
                        ShaderStageKind::Compute,
                    )?)
                };
                let shadow_shader = if shadow_shader_source.trim().is_empty() {
                    None
                } else {
                    Some(slangc.compile_vulkan_spirv_source(
                        shadow_shader_source,
                        "preview_shadow",
                        "vsShadow",
                        ShaderStageKind::Vertex,
                    )?)
                };
                let blit_shaders = if blit_shader_source.trim().is_empty() {
                    None
                } else {
                    let vs = slangc.compile_vulkan_spirv_source(
                        blit_shader_source,
                        "preview_blit",
                        "vsBlit",
                        ShaderStageKind::Vertex,
                    )?;
                    let fs = slangc.compile_vulkan_spirv_source(
                        blit_shader_source,
                        "preview_blit",
                        "fsBlit",
                        ShaderStageKind::Fragment,
                    )?;
                    Some((vs, fs))
                };
                let material_definition = parse_material_str("preview.rmat", material_xml)?;
                let mesh = parse_raw_mesh_json(mesh_json)?;
                let texture = parse_raw_texture_source_parts(texture_json, texture_pixels)?;
                (
                    shaders,
                    MaterialInstance::new(material_definition)?,
                    mesh,
                    texture,
                    cluster_shader,
                    visibility_cull_shader,
                    shadow_shader,
                    blit_shaders,
                )
            }
            PreviewAssets::Cooked {
                vertex,
                fragment,
                cluster_shader,
                visibility_cull_shader,
                shadow_shader,
                blit_vertex_shader,
                blit_fragment_shader,
                material,
                mesh,
                texture,
            } => {
                let shaders = MaterialShaderPair::new(*vertex, *fragment)?;
                let material = MaterialInstance::from_cooked(&material)?;
                let blit_shaders = match (blit_vertex_shader, blit_fragment_shader) {
                    (Some(vertex), Some(fragment)) => Some((*vertex, *fragment)),
                    _ => None,
                };
                (
                    shaders,
                    material,
                    mesh,
                    texture,
                    cluster_shader.map(|shader| *shader),
                    visibility_cull_shader.map(|shader| *shader),
                    shadow_shader.map(|shader| *shader),
                    blit_shaders,
                )
            }
        };
        let mut textures = GpuTextureCache::new();
        textures.upload(&device, graphics_queue, PREVIEW_TEXTURE_ASSET_ID, &texture)?;
        let mut recorder = ForwardSceneRenderer::new(
            &device,
            shaders,
            material,
            textures,
            initial_cache_data,
            forward.forward_pass(),
        )?;
        recorder.set_depth_prepass_pass(forward.depth_prepass_pass());
        let has_compute_shader = cluster_shader.is_some() || visibility_cull_shader.is_some();
        if let Some(cluster_shader) = cluster_shader {
            recorder.set_cluster_compute_shader(&device, cluster_shader)?;
            recorder.set_cluster_build_pass(forward.cluster_build_pass());
        }
        if let Some(visibility_cull_shader) = visibility_cull_shader {
            recorder.set_visibility_cull_shader(&device, visibility_cull_shader)?;
            recorder.set_visibility_cull_pass(forward.visibility_cull_pass());
        }
        if let Some(shadow_shader) = shadow_shader {
            recorder.set_shadow_shader(&device, shadow_shader)?;
            recorder.set_shadow_pass(forward.shadow_pass());
        }
        if let Some((blit_vertex, blit_fragment)) = blit_shaders {
            recorder.set_present_blit_shader(&device, blit_vertex, blit_fragment)?;
            recorder.set_present_blit_pass(forward.present_blit_pass());
        }
        if has_compute_shader || has_shadow || present_blit {
            recorder.set_scene_viewport(render_extent);
        }
        recorder.upload_mesh(&device, PREVIEW_MESH_ASSET_ID, &mesh)?;
        let mut scene = PreviewScene::new(render_extent.width, render_extent.height)?;
        let scene_color_resource = forward.scene_color_resource();
        let mut offscreen_target = None;
        let mut base_external = std::collections::BTreeMap::new();
        if let Some(resource) = scene_color_resource {
            let texture =
                create_render_target(&device, render_extent.width, render_extent.height, format)?;
            recorder.set_present_blit_target(&device, Some(texture))?;
            offscreen_target = Some(texture);
            base_external.insert(resource, GpuResource::Texture(texture));
        }
        if let Some(resource) = forward.shadow_map_resource()
            && let Some(texture) = recorder.shadow_map_texture()
        {
            base_external.insert(resource, GpuResource::Texture(texture));
        }
        let mut frame_loop = RenderFrameLoop::new(
            &device,
            presenter,
            graph,
            &plan,
            &resolution,
            base_external,
            forward.present_resource(),
        )?;
        let mut data_recorder = NoopDataRecorder;

        let outcome = run_event_loop(
            platform,
            &device,
            &mut frame_loop,
            graphics_queue,
            graph,
            &mut recorder,
            &mut scene,
            &mut data_recorder,
            forward.shadow_map_resource(),
            scene_color_resource,
            &mut offscreen_target,
            format,
            render_scale,
            options.frames,
        );

        let mut first_cleanup_error: Option<Box<dyn Error>> = None;
        let mut record_cleanup = |result: Result<(), Box<dyn Error>>| {
            if let Err(error) = result
                && first_cleanup_error.is_none()
            {
                first_cleanup_error = Some(error);
            }
        };
        record_cleanup(
            frame_loop
                .destroy(&device, &mut recorder)
                .map_err(|error| Box::new(error) as Box<dyn Error>),
        );
        if let Some(path) = &pipeline_cache_path {
            match recorder.pipeline_cache_data(&device) {
                Ok(data) => {
                    let blob = PipelineCacheBlob::for_device(&device, data);
                    match blob.save(path) {
                        Ok(()) => println!(
                            "saved pipeline cache: {} bytes to {}",
                            blob.data.len(),
                            path.display()
                        ),
                        Err(error) => {
                            eprintln!("failed to save pipeline cache {}: {error}", path.display())
                        }
                    }
                }
                Err(error) => {
                    eprintln!("failed to read pipeline cache data before saving: {error}")
                }
            }
        }
        record_cleanup(
            recorder
                .destroy(&device)
                .map_err(|error| Box::new(error) as Box<dyn Error>),
        );
        if let Some(texture) = offscreen_target {
            record_cleanup(
                device
                    .destroy_texture(texture)
                    .map_err(|error| Box::new(error) as Box<dyn Error>),
            );
        }
        record_cleanup(
            device
                .destroy_queue(graphics_queue)
                .map_err(|error| Box::new(error) as Box<dyn Error>),
        );
        for diagnostic in device.drain_diagnostics() {
            eprintln!(
                "RHI diagnostic ({:?}): {}",
                diagnostic.severity, diagnostic.message
            );
        }
        if let Some(vulkan) = resonate_rhi_vulkan::vulkan_instance(&instance)
            && let Some(report) = vulkan.validation_report()
            && (report.error_count() > 0 || report.warning_count() > 0)
        {
            eprintln!(
                "Vulkan validation report: errors={} warnings={} last={:?}",
                report.error_count(),
                report.warning_count(),
                report.last_message()
            );
        }
        outcome?;
        if let Some(error) = first_cleanup_error {
            return Err(error);
        }
        Ok(())
    }

    fn scaled_viewport(width: u32, height: u32, scale: f32) -> ViewportExtent {
        ViewportExtent {
            width: ((width as f32 * scale).round() as u32).clamp(1, width.max(1)),
            height: ((height as f32 * scale).round() as u32).clamp(1, height.max(1)),
        }
    }

    fn create_render_target(
        device: &Device,
        width: u32,
        height: u32,
        format: TextureFormat,
    ) -> Result<TextureHandle, Box<dyn Error>> {
        Ok(device.create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width,
            height,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format,
            usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })?)
    }

    #[allow(clippy::too_many_arguments)]
    fn refresh_scene_color_target(
        device: &Device,
        frame_loop: &mut RenderFrameLoop,
        graph: &RenderGraph,
        recorder: &mut ForwardSceneRenderer,
        scene_color_resource: Option<ResourceId>,
        target: &mut Option<TextureHandle>,
        width: u32,
        height: u32,
        format: TextureFormat,
        scale: f32,
    ) -> Result<ViewportExtent, Box<dyn Error>> {
        let extent = scaled_viewport(width, height, scale);
        if let Some(resource) = scene_color_resource {
            let new_target = create_render_target(device, extent.width, extent.height, format)?;
            if let Err(error) = recorder.set_present_blit_target(device, Some(new_target)) {
                let _ = device.destroy_texture(new_target);
                return Err(error.into());
            }
            frame_loop
                .base_external_mut()
                .insert(resource, GpuResource::Texture(new_target));
            let resolution = graph.resolve_with_caps(extent, &device.caps())?;
            frame_loop.set_resolution(device, graph, &resolution)?;
            let old = target.replace(new_target);
            if let Some(old) = old {
                device.destroy_texture(old)?;
            }
        }
        Ok(extent)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_event_loop(
        platform: &dyn PlatformBackend,
        device: &Device,
        frame_loop: &mut RenderFrameLoop,
        graphics_queue: QueueHandle,
        graph: &RenderGraph,
        recorder: &mut ForwardSceneRenderer,
        scene: &mut PreviewScene,
        data_recorder: &mut NoopDataRecorder,
        shadow_map_resource: Option<ResourceId>,
        scene_color_resource: Option<ResourceId>,
        offscreen_target: &mut Option<TextureHandle>,
        render_format: TextureFormat,
        render_scale: f32,
        max_frames: Option<u64>,
    ) -> Result<(), Box<dyn Error>> {
        let mut waiter = PlatformFrameWait::new(platform);
        let mut presented = 0u64;
        let mut report_start = Instant::now();
        let mut report_frames = 0u64;
        let mut report_stalls = 0u64;
        let mut sum_drain = Duration::ZERO;
        let mut sum_plan = Duration::ZERO;
        let mut sum_wait = Duration::ZERO;
        let mut sum_prepare = Duration::ZERO;
        let mut sum_acquire = Duration::ZERO;
        let mut sum_execute = Duration::ZERO;
        let mut sum_present = Duration::ZERO;
        let mut sum_total = Duration::ZERO;
        let mut sum_late = Duration::ZERO;
        let mut sum_missed = 0u64;
        loop {
            let mut quit = false;
            let mut resized = None;
            for event in platform.pump_events(0) {
                match event.kind {
                    PlatformEventKind::QuitRequested => quit = true,
                    PlatformEventKind::SurfaceResized { width, height, .. }
                        if width > 0 && height > 0 =>
                    {
                        resized = Some((width, height));
                    }
                    _ => {}
                }
            }
            if quit {
                break;
            }
            if let Some((width, height)) = resized {
                let current = frame_loop.presenter().info();
                if width != current.width || height != current.height {
                    let info = if scene_color_resource.is_some() {
                        frame_loop.resize(device, width, height, recorder)?
                    } else {
                        frame_loop.resize_and_resolve(device, graph, width, height, recorder)?
                    };
                    let extent = refresh_scene_color_target(
                        device,
                        frame_loop,
                        graph,
                        recorder,
                        scene_color_resource,
                        offscreen_target,
                        info.width,
                        info.height,
                        render_format,
                        render_scale,
                    )?;
                    scene.resize(extent.width, extent.height)?;
                    recorder.set_scene_viewport(extent);
                    println!(
                        "resized: {}x{} (format {:?}, render {}x{})",
                        info.width, info.height, info.format, extent.width, extent.height
                    );
                }
            }
            if let Some(limit) = max_frames
                && presented >= limit
            {
                break;
            }
            scene.update(recorder)?;
            if let Some(resource) = shadow_map_resource
                && let Some(texture) = recorder.shadow_map_texture()
            {
                frame_loop
                    .base_external_mut()
                    .insert(resource, GpuResource::Texture(texture));
            }
            let now = waiter.now();
            match frame_loop.render_frame_with_wait(
                device,
                RenderQueues::new(graphics_queue),
                graph,
                now,
                &mut waiter,
                data_recorder,
                recorder,
            )? {
                FrameOutcome::Presented { frame, result, .. } => {
                    presented += 1;
                    report_frames += 1;
                    if let Some(timings) = frame_loop.last_frame_timings() {
                        sum_drain += timings.drain;
                        sum_plan += timings.plan;
                        sum_wait += timings.wait;
                        sum_prepare += timings.prepare_data;
                        sum_acquire += timings.acquire;
                        sum_execute += timings.execute;
                        sum_present += timings.present;
                        sum_total += timings.total;
                        sum_late += timings.late_by;
                        sum_missed += u64::from(timings.missed_periods);
                    }
                    if result != PresentResult::Presented || frame_loop.presenter().needs_recreate()
                    {
                        let info = frame_loop.recreate(device, recorder)?;
                        let extent = refresh_scene_color_target(
                            device,
                            frame_loop,
                            graph,
                            recorder,
                            scene_color_resource,
                            offscreen_target,
                            info.width,
                            info.height,
                            render_format,
                            render_scale,
                        )?;
                        scene.resize(extent.width, extent.height)?;
                        recorder.set_scene_viewport(extent);
                        println!(
                            "recreated after present {:?}: {}x{} (render {}x{})",
                            result, info.width, info.height, extent.width, extent.height
                        );
                    }
                    if report_start.elapsed() >= Duration::from_secs(1) {
                        let info = frame_loop.presenter().info();
                        let elapsed = report_start.elapsed().as_secs_f32();
                        let frames = report_frames.max(1) as f64;
                        let avg_ms = |duration: Duration| duration.as_secs_f64() * 1000.0 / frames;
                        let message = format!(
                            "frame={} fps={:.1} image={} size={}x{} format={:?} drain={:.2}ms plan={:.2}ms wait={:.2}ms prep={:.2}ms acq={:.2}ms exec={:.2}ms present={:.2}ms total={:.2}ms late={:.2}ms missed={} stalls={}",
                            presented,
                            report_frames as f32 / elapsed,
                            frame.image_index,
                            info.width,
                            info.height,
                            info.format,
                            avg_ms(sum_drain),
                            avg_ms(sum_plan),
                            avg_ms(sum_wait),
                            avg_ms(sum_prepare),
                            avg_ms(sum_acquire),
                            avg_ms(sum_execute),
                            avg_ms(sum_present),
                            avg_ms(sum_total),
                            avg_ms(sum_late),
                            sum_missed,
                            report_stalls
                        );
                        println!("{message}");
                        #[cfg(target_os = "android")]
                        resonate_platform::android_log(
                            resonate_platform::ANDROID_LOG_INFO,
                            "ResonateSmoke",
                            &message,
                        );
                        report_start = Instant::now();
                        report_frames = 0;
                        report_stalls = 0;
                        sum_drain = Duration::ZERO;
                        sum_plan = Duration::ZERO;
                        sum_wait = Duration::ZERO;
                        sum_prepare = Duration::ZERO;
                        sum_acquire = Duration::ZERO;
                        sum_execute = Duration::ZERO;
                        sum_present = Duration::ZERO;
                        sum_total = Duration::ZERO;
                        sum_late = Duration::ZERO;
                        sum_missed = 0;
                    }
                }
                FrameOutcome::WaitForPresent { .. } => {
                    report_stalls += 1;
                    platform.wait_events(Duration::from_millis(1));
                }
                FrameOutcome::OutOfDate => {
                    let info = frame_loop.recreate(device, recorder)?;
                    let extent = refresh_scene_color_target(
                        device,
                        frame_loop,
                        graph,
                        recorder,
                        scene_color_resource,
                        offscreen_target,
                        info.width,
                        info.height,
                        render_format,
                        render_scale,
                    )?;
                    scene.resize(extent.width, extent.height)?;
                    recorder.set_scene_viewport(extent);
                    println!(
                        "recreated out-of-date swapchain: {}x{} (render {}x{})",
                        info.width, info.height, extent.width, extent.height
                    );
                }
            }
        }
        Ok(())
    }
}
