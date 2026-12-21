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
        platform::run(options)
    }
    #[cfg(not(windows))]
    {
        let _ = options;
        Err("window preview is currently only implemented on Windows".into())
    }
}

#[cfg(windows)]
mod platform {
    use std::error::Error;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use resonate_platform::{PlatformBackend, PlatformEventKind, WindowDesc, WindowsPlatform};
    use resonate_render::execution::{
        FrameDataPrepareContext, FrameDataPrepareRecorder, PassRecorder, RenderError,
        RenderPassRecordContext, RenderQueues,
    };
    use resonate_render::frame_loop::{FrameOutcome, PlatformFrameWait, RenderFrameLoop};
    use resonate_render::graph::{
        AttachmentLoadOp, AttachmentStoreOp, PassDesc, PassKind, RenderGraph, ResourceAccess,
        ResourceDesc, ResourceKind, ResourceLifetime, ResourceState, SizeExpr,
    };
    use resonate_render::pipeline_cache::{PipelineCacheBlob, RenderPipelineCache};
    use resonate_render::presentation::{FramePacerConfig, PacingMode, Presenter};
    use resonate_rhi::{
        AccessFlags, BindingLayoutDesc, BufferDesc, BufferHandle, BufferState, BufferUsage,
        ColorSpace, ColorTargetState, CullMode, Device, DeviceDesc, DynamicState,
        GraphicsPipelineDesc, GraphicsPipelineHandle, MemoryKind, PipelineLayoutDesc,
        PipelineLayoutHandle, PipelineStage, PresentMode, PresentResult, QueueHandle, QueueKind,
        RenderPassHandle, RhiError, ShaderModuleDesc, ShaderModuleHandle, ShaderStage, SurfaceDesc,
        SurfaceHandle, SwapchainDesc, TextureFormat, VertexAttribute, VertexBufferLayout,
        VertexFormat, VertexStepMode, Viewport,
    };

    use super::PreviewOptions;

    const VERTEX_BYTES: u64 = 36;
    const VERTEX_BUFFERS_IN_FLIGHT: usize = 3;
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

    struct TriangleRecorder {
        pipeline_cache: RenderPipelineCache,
        pipeline_layout: PipelineLayoutHandle,
        vertex_shader: ShaderModuleHandle,
        fragment_shader: ShaderModuleHandle,
        format: TextureFormat,
        vertex_buffers: Vec<BufferHandle>,
        next_buffer: usize,
        pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
        started: Instant,
    }

    impl TriangleRecorder {
        fn new(
            device: &Device,
            pipeline_cache: RenderPipelineCache,
            pipeline_layout: PipelineLayoutHandle,
            vertex_shader: ShaderModuleHandle,
            fragment_shader: ShaderModuleHandle,
            format: TextureFormat,
        ) -> Result<Self, RhiError> {
            let mut vertex_buffers = Vec::with_capacity(VERTEX_BUFFERS_IN_FLIGHT);
            for _ in 0..VERTEX_BUFFERS_IN_FLIGHT {
                match device.create_buffer(BufferDesc {
                    size: VERTEX_BYTES,
                    usage: BufferUsage::VERTEX,
                    memory: MemoryKind::Upload,
                    initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
                }) {
                    Ok(buffer) => vertex_buffers.push(buffer),
                    Err(error) => {
                        for buffer in vertex_buffers {
                            let _ = device.destroy_buffer(buffer);
                        }
                        return Err(error);
                    }
                }
            }
            Ok(Self {
                pipeline_layout,
                vertex_shader,
                fragment_shader,
                pipeline_cache,
                format,
                vertex_buffers,
                next_buffer: 0,
                pipeline: None,
                started: Instant::now(),
            })
        }

        fn ensure_pipeline(
            &mut self,
            device: &Device,
            render_pass: RenderPassHandle,
        ) -> Result<GraphicsPipelineHandle, RhiError> {
            if let Some((bound_render_pass, pipeline)) = self.pipeline
                && bound_render_pass == render_pass
            {
                return Ok(pipeline);
            }
            if self.pipeline.take().is_some() {
                self.pipeline_cache.clear_graphics_pipelines(device)?;
            }
            let mut desc =
                GraphicsPipelineDesc::new(self.pipeline_layout, self.vertex_shader, render_pass);
            desc.fragment_shader = Some(self.fragment_shader);
            desc.color_targets = vec![ColorTargetState::new(self.format)];
            desc.vertex_buffers = vec![VertexBufferLayout {
                stride: 12,
                step_mode: VertexStepMode::Vertex,
                attributes: vec![VertexAttribute {
                    location: 0,
                    format: VertexFormat::Float32x3,
                    offset: 0,
                }],
            }];
            desc.rasterization.cull_mode = CullMode::None;
            desc.dynamic_states = vec![DynamicState::Viewport, DynamicState::Scissor];
            let pipeline = self.pipeline_cache.graphics_pipeline(device, desc)?;
            self.pipeline = Some((render_pass, pipeline));
            Ok(pipeline)
        }

        fn pipeline_cache_data(&self, device: &Device) -> Result<Vec<u8>, RhiError> {
            self.pipeline_cache.pipeline_cache_data(device)
        }

        fn destroy(mut self, device: &Device) -> Result<(), RhiError> {
            self.pipeline = None;
            self.pipeline_cache.destroy(device)?;
            for buffer in self.vertex_buffers.drain(..) {
                device.destroy_buffer(buffer)?;
            }
            Ok(())
        }
    }

    impl PassRecorder for TriangleRecorder {
        fn release_graphics_pipelines(&mut self, device: &Device) -> Result<(), RhiError> {
            self.pipeline = None;
            self.pipeline_cache.clear_graphics_pipelines(device)
        }

        fn record_render_pass(
            &mut self,
            context: &RenderPassRecordContext<'_>,
        ) -> Result<(), RhiError> {
            let pipeline = self.ensure_pipeline(context.device, context.render_pass)?;
            let area = context.render_area;
            if area.width == 0 || area.height == 0 {
                return Ok(());
            }
            let angle = self.started.elapsed().as_secs_f32() * 1.25;
            let pulse = 0.62 + (angle * 0.7).sin() * 0.06;
            let vertices = triangle_vertices(angle, pulse, area.width, area.height);
            let buffer = self.vertex_buffers[self.next_buffer];
            {
                let mut mapping = context.device.map_buffer(buffer, 0, VERTEX_BYTES)?;
                for (index, value) in vertices.iter().enumerate() {
                    let offset = index * 4;
                    mapping[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
                }
                mapping.flush()?;
            }
            self.next_buffer = (self.next_buffer + 1) % self.vertex_buffers.len();
            context.encoder.set_graphics_pipeline(pipeline)?;
            context.encoder.set_viewport(Viewport {
                x: area.x as f32,
                y: area.y as f32,
                width: area.width as f32,
                height: area.height as f32,
                min_depth: 0.0,
                max_depth: 1.0,
            })?;
            context.encoder.set_scissor(area)?;
            context.encoder.set_vertex_buffer(0, buffer, 0)?;
            context.encoder.draw(3, 1, 0, 0)
        }
    }

    fn triangle_vertices(angle: f32, radius: f32, width: u32, height: u32) -> [f32; 9] {
        let aspect = width.max(1) as f32 / height.max(1) as f32;
        let scale_x = if aspect > 1.0 { 1.0 / aspect } else { 1.0 };
        let scale_y = if aspect < 1.0 { aspect } else { 1.0 };
        let mut vertices = [0.0f32; 9];
        for index in 0..3 {
            let corner = angle + std::f32::consts::TAU * index as f32 / 3.0;
            let (sin, cos) = corner.sin_cos();
            vertices[index * 3] = radius * cos * scale_x;
            vertices[index * 3 + 1] = radius * sin * scale_y;
            vertices[index * 3 + 2] = 0.0;
        }
        vertices
    }

    pub fn run(options: PreviewOptions) -> Result<(), Box<dyn Error>> {
        let platform = WindowsPlatform::create_window(
            WindowDesc::new(options.title.clone(), options.width, options.height)
                .with_visible(true)
                .with_resizable(true),
        )?;
        let (client_width, client_height) = platform.client_size();
        if client_width == 0 || client_height == 0 {
            return Err("window client area has zero size".into());
        }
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
        println!(
            "adapter: {} ({:?}), backend: {:?}",
            adapter.name,
            adapter.device_type,
            instance.backend()
        );
        let device = instance.create_device(
            0,
            DeviceDesc {
                enable_validation: true,
            },
        )?;
        let graphics_queue = device.create_queue(QueueKind::Graphics)?;

        let probe_surface = device.create_surface(SurfaceDesc::new(
            platform.raw_handle() as usize,
            client_width,
            client_height,
        ))?;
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
        let desired_images = min_image_count.max(2);
        let image_count = if surface_caps.max_image_count > 0 {
            desired_images.min(surface_caps.max_image_count)
        } else {
            desired_images
        };

        let presenter = Presenter::new(
            &device,
            graphics_queue,
            SurfaceDesc::new(platform.raw_handle() as usize, client_width, client_height),
            SwapchainDesc::new(SurfaceHandle::INVALID)
                .with_format(format)
                .with_color_space(color_space)
                .with_present_mode(present_mode)
                .with_image_count(image_count),
            FramePacerConfig {
                mode: if options.immediate {
                    PacingMode::Immediate
                } else {
                    PacingMode::Vsync
                },
                refresh_interval: REFRESH_INTERVAL,
                target_frame_rate: None,
                max_frames_in_flight: image_count.clamp(1, 2),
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

        let mut graph = RenderGraph::new();
        let present_resource = graph.create_resource(
            ResourceDesc::new(
                "present.image",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(SizeExpr::ViewportScale {
                numerator: 1,
                denominator: 1,
            })
            .with_formats([format])
            .with_initial_state(ResourceState::Present),
        )?;
        graph.add_pass(
            PassDesc::new("present-color", PassKind::Graphics)
                .write_with(
                    present_resource,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )?;
        graph.add_pass(
            PassDesc::new("present-transition", PassKind::Transfer)
                .read_with(present_resource, ResourceAccess::Present)
                .side_effect(),
        )?;
        let plan = graph.compile_with_options(
            resonate_render::graph::GraphCompileOptions::from_device_caps(&device.caps()),
        )?;
        let resolution = graph.resolve_with_caps(
            resonate_render::graph::ViewportExtent {
                width: swapchain_info.width,
                height: swapchain_info.height,
            },
            &device.caps(),
        )?;
        let mut frame_loop = RenderFrameLoop::new(
            &device,
            presenter,
            &graph,
            &plan,
            &resolution,
            std::collections::BTreeMap::new(),
            present_resource,
        )?;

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
        let mut pipeline_cache =
            RenderPipelineCache::with_pipeline_cache(&device, initial_cache_data)?;
        let vertex_shader = pipeline_cache.shader_module(
            &device,
            ShaderModuleDesc::new("main", ShaderStage::Vertex, VERTEX_SPIRV.to_vec()),
        )?;
        let fragment_shader = pipeline_cache.shader_module(
            &device,
            ShaderModuleDesc::new("main", ShaderStage::Fragment, FRAGMENT_SPIRV.to_vec()),
        )?;
        let binding_layout = pipeline_cache.binding_layout(&device, BindingLayoutDesc::new())?;
        let pipeline_layout =
            pipeline_cache.pipeline_layout(&device, PipelineLayoutDesc::new(binding_layout))?;
        let mut recorder = TriangleRecorder::new(
            &device,
            pipeline_cache,
            pipeline_layout,
            vertex_shader,
            fragment_shader,
            swapchain_info.format,
        )?;
        let mut data_recorder = NoopDataRecorder;

        let backend: &dyn PlatformBackend = &platform;
        let outcome = run_event_loop(
            backend,
            &device,
            &mut frame_loop,
            graphics_queue,
            &graph,
            &mut recorder,
            &mut data_recorder,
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

    #[allow(clippy::too_many_arguments)]
    fn run_event_loop(
        platform: &dyn PlatformBackend,
        device: &Device,
        frame_loop: &mut RenderFrameLoop,
        graphics_queue: QueueHandle,
        graph: &RenderGraph,
        recorder: &mut TriangleRecorder,
        data_recorder: &mut NoopDataRecorder,
        max_frames: Option<u64>,
    ) -> Result<(), Box<dyn Error>> {
        let mut waiter = PlatformFrameWait::new(platform);
        let mut presented = 0u64;
        let mut report_start = Instant::now();
        let mut report_frames = 0u64;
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
                    let info =
                        frame_loop.resize_and_resolve(device, graph, width, height, recorder)?;
                    println!(
                        "resized: {}x{} (format {:?})",
                        info.width, info.height, info.format
                    );
                }
            }
            if let Some(limit) = max_frames
                && presented >= limit
            {
                break;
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
                    if result != PresentResult::Presented || frame_loop.presenter().needs_recreate()
                    {
                        let info = frame_loop.recreate(device, recorder)?;
                        println!(
                            "recreated after present {:?}: {}x{}",
                            result, info.width, info.height
                        );
                    }
                    if report_start.elapsed() >= Duration::from_secs(1) {
                        let info = frame_loop.presenter().info();
                        let elapsed = report_start.elapsed().as_secs_f32();
                        println!(
                            "frame={} fps={:.1} image={} size={}x{} format={:?}",
                            presented,
                            report_frames as f32 / elapsed,
                            frame.image_index,
                            info.width,
                            info.height,
                            info.format
                        );
                        report_start = Instant::now();
                        report_frames = 0;
                    }
                }
                FrameOutcome::WaitForPresent { .. } => {
                    platform.wait_events(Duration::from_millis(1));
                }
                FrameOutcome::OutOfDate => {
                    let info = frame_loop.recreate(device, recorder)?;
                    println!(
                        "recreated out-of-date swapchain: {}x{}",
                        info.width, info.height
                    );
                }
            }
        }
        Ok(())
    }

    const VERTEX_SPIRV: &[u8] = &[
        3, 2, 35, 7, 0, 5, 1, 0, 11, 0, 8, 0, 27, 0, 0, 0, 0, 0, 0, 0, 17, 0, 2, 0, 1, 0, 0, 0, 11,
        0, 6, 0, 1, 0, 0, 0, 71, 76, 83, 76, 46, 115, 116, 100, 46, 52, 53, 48, 0, 0, 0, 0, 14, 0,
        3, 0, 0, 0, 0, 0, 1, 0, 0, 0, 15, 0, 7, 0, 0, 0, 0, 0, 4, 0, 0, 0, 109, 97, 105, 110, 0, 0,
        0, 0, 13, 0, 0, 0, 18, 0, 0, 0, 3, 0, 3, 0, 2, 0, 0, 0, 194, 1, 0, 0, 5, 0, 4, 0, 4, 0, 0,
        0, 109, 97, 105, 110, 0, 0, 0, 0, 5, 0, 6, 0, 11, 0, 0, 0, 103, 108, 95, 80, 101, 114, 86,
        101, 114, 116, 101, 120, 0, 0, 0, 0, 6, 0, 6, 0, 11, 0, 0, 0, 0, 0, 0, 0, 103, 108, 95, 80,
        111, 115, 105, 116, 105, 111, 110, 0, 6, 0, 7, 0, 11, 0, 0, 0, 1, 0, 0, 0, 103, 108, 95,
        80, 111, 105, 110, 116, 83, 105, 122, 101, 0, 0, 0, 0, 6, 0, 7, 0, 11, 0, 0, 0, 2, 0, 0, 0,
        103, 108, 95, 67, 108, 105, 112, 68, 105, 115, 116, 97, 110, 99, 101, 0, 6, 0, 7, 0, 11, 0,
        0, 0, 3, 0, 0, 0, 103, 108, 95, 67, 117, 108, 108, 68, 105, 115, 116, 97, 110, 99, 101, 0,
        5, 0, 3, 0, 13, 0, 0, 0, 0, 0, 0, 0, 5, 0, 5, 0, 18, 0, 0, 0, 112, 111, 115, 105, 116, 105,
        111, 110, 0, 0, 0, 0, 71, 0, 3, 0, 11, 0, 0, 0, 2, 0, 0, 0, 72, 0, 5, 0, 11, 0, 0, 0, 0, 0,
        0, 0, 11, 0, 0, 0, 0, 0, 0, 0, 72, 0, 5, 0, 11, 0, 0, 0, 1, 0, 0, 0, 11, 0, 0, 0, 1, 0, 0,
        0, 72, 0, 5, 0, 11, 0, 0, 0, 2, 0, 0, 0, 11, 0, 0, 0, 3, 0, 0, 0, 72, 0, 5, 0, 11, 0, 0, 0,
        3, 0, 0, 0, 11, 0, 0, 0, 4, 0, 0, 0, 71, 0, 4, 0, 18, 0, 0, 0, 30, 0, 0, 0, 0, 0, 0, 0, 19,
        0, 2, 0, 2, 0, 0, 0, 33, 0, 3, 0, 3, 0, 0, 0, 2, 0, 0, 0, 22, 0, 3, 0, 6, 0, 0, 0, 32, 0,
        0, 0, 23, 0, 4, 0, 7, 0, 0, 0, 6, 0, 0, 0, 4, 0, 0, 0, 21, 0, 4, 0, 8, 0, 0, 0, 32, 0, 0,
        0, 0, 0, 0, 0, 43, 0, 4, 0, 8, 0, 0, 0, 9, 0, 0, 0, 1, 0, 0, 0, 28, 0, 4, 0, 10, 0, 0, 0,
        6, 0, 0, 0, 9, 0, 0, 0, 30, 0, 6, 0, 11, 0, 0, 0, 7, 0, 0, 0, 6, 0, 0, 0, 10, 0, 0, 0, 10,
        0, 0, 0, 32, 0, 4, 0, 12, 0, 0, 0, 3, 0, 0, 0, 11, 0, 0, 0, 59, 0, 4, 0, 12, 0, 0, 0, 13,
        0, 0, 0, 3, 0, 0, 0, 21, 0, 4, 0, 14, 0, 0, 0, 32, 0, 0, 0, 1, 0, 0, 0, 43, 0, 4, 0, 14, 0,
        0, 0, 15, 0, 0, 0, 0, 0, 0, 0, 23, 0, 4, 0, 16, 0, 0, 0, 6, 0, 0, 0, 3, 0, 0, 0, 32, 0, 4,
        0, 17, 0, 0, 0, 1, 0, 0, 0, 16, 0, 0, 0, 59, 0, 4, 0, 17, 0, 0, 0, 18, 0, 0, 0, 1, 0, 0, 0,
        43, 0, 4, 0, 6, 0, 0, 0, 20, 0, 0, 0, 0, 0, 128, 63, 32, 0, 4, 0, 25, 0, 0, 0, 3, 0, 0, 0,
        7, 0, 0, 0, 54, 0, 5, 0, 2, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 248, 0, 2, 0, 5,
        0, 0, 0, 61, 0, 4, 0, 16, 0, 0, 0, 19, 0, 0, 0, 18, 0, 0, 0, 81, 0, 5, 0, 6, 0, 0, 0, 21,
        0, 0, 0, 19, 0, 0, 0, 0, 0, 0, 0, 81, 0, 5, 0, 6, 0, 0, 0, 22, 0, 0, 0, 19, 0, 0, 0, 1, 0,
        0, 0, 81, 0, 5, 0, 6, 0, 0, 0, 23, 0, 0, 0, 19, 0, 0, 0, 2, 0, 0, 0, 80, 0, 7, 0, 7, 0, 0,
        0, 24, 0, 0, 0, 21, 0, 0, 0, 22, 0, 0, 0, 23, 0, 0, 0, 20, 0, 0, 0, 65, 0, 5, 0, 25, 0, 0,
        0, 26, 0, 0, 0, 13, 0, 0, 0, 15, 0, 0, 0, 62, 0, 3, 0, 26, 0, 0, 0, 24, 0, 0, 0, 253, 0, 1,
        0, 56, 0, 1, 0,
    ];

    const FRAGMENT_SPIRV: &[u8] = &[
        3, 2, 35, 7, 0, 5, 1, 0, 11, 0, 8, 0, 15, 0, 0, 0, 0, 0, 0, 0, 17, 0, 2, 0, 1, 0, 0, 0, 11,
        0, 6, 0, 1, 0, 0, 0, 71, 76, 83, 76, 46, 115, 116, 100, 46, 52, 53, 48, 0, 0, 0, 0, 14, 0,
        3, 0, 0, 0, 0, 0, 1, 0, 0, 0, 15, 0, 6, 0, 4, 0, 0, 0, 4, 0, 0, 0, 109, 97, 105, 110, 0, 0,
        0, 0, 9, 0, 0, 0, 16, 0, 3, 0, 4, 0, 0, 0, 7, 0, 0, 0, 3, 0, 3, 0, 2, 0, 0, 0, 194, 1, 0,
        0, 5, 0, 4, 0, 4, 0, 0, 0, 109, 97, 105, 110, 0, 0, 0, 0, 5, 0, 5, 0, 9, 0, 0, 0, 111, 117,
        116, 67, 111, 108, 111, 114, 0, 0, 0, 0, 71, 0, 4, 0, 9, 0, 0, 0, 30, 0, 0, 0, 0, 0, 0, 0,
        19, 0, 2, 0, 2, 0, 0, 0, 33, 0, 3, 0, 3, 0, 0, 0, 2, 0, 0, 0, 22, 0, 3, 0, 6, 0, 0, 0, 32,
        0, 0, 0, 23, 0, 4, 0, 7, 0, 0, 0, 6, 0, 0, 0, 4, 0, 0, 0, 32, 0, 4, 0, 8, 0, 0, 0, 3, 0, 0,
        0, 7, 0, 0, 0, 59, 0, 4, 0, 8, 0, 0, 0, 9, 0, 0, 0, 3, 0, 0, 0, 43, 0, 4, 0, 6, 0, 0, 0,
        10, 0, 0, 0, 0, 0, 128, 62, 43, 0, 4, 0, 6, 0, 0, 0, 11, 0, 0, 0, 0, 0, 0, 63, 43, 0, 4, 0,
        6, 0, 0, 0, 12, 0, 0, 0, 0, 0, 64, 63, 43, 0, 4, 0, 6, 0, 0, 0, 13, 0, 0, 0, 0, 0, 128, 63,
        44, 0, 7, 0, 7, 0, 0, 0, 14, 0, 0, 0, 10, 0, 0, 0, 11, 0, 0, 0, 12, 0, 0, 0, 13, 0, 0, 0,
        54, 0, 5, 0, 2, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 248, 0, 2, 0, 5, 0, 0, 0, 62,
        0, 3, 0, 9, 0, 0, 0, 14, 0, 0, 0, 253, 0, 1, 0, 56, 0, 1, 0,
    ];
}
