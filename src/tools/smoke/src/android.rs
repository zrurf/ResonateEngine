//! Android preview engine runner registered with the shared embedding host.

use std::ffi::c_void;
use std::sync::Arc;

use resonate_embedding::EmbeddingConfig;
use resonate_embedding::android::{AndroidEngineRunner, install_android_runner_factory};
use resonate_platform::AndroidPlatform;

use crate::window_preview::AntialiasMode;
use crate::window_preview::BloomMode;
use crate::window_preview::CloudMode;
use crate::window_preview::ColorPipelineRequest;
use crate::window_preview::IblMode;
use crate::window_preview::PointShadowMode;
use crate::window_preview::PreviewOptions;
use crate::window_preview::ShadowCascadesOption;
use crate::window_preview::SkyMode;
use crate::window_preview::SsaoMode;
use crate::window_preview::renderer;

struct SmokeRunner;

impl AndroidEngineRunner for SmokeRunner {
    fn run(
        self: Box<Self>,
        platform: Arc<AndroidPlatform>,
        width: u32,
        height: u32,
        config: EmbeddingConfig,
    ) -> Result<(), String> {
        let assets = renderer::load_cooked_preview_assets(&config.content_root)
            .map_err(|error| error.to_string())?;
        let pipeline_cache = config.content_root.join("preview.pipeline_cache");
        let options = PreviewOptions {
            width,
            height,
            frames: None,
            title: "Resonate Android Preview".to_string(),
            immediate: false,
            validation: false,
            pipeline_cache: Some(pipeline_cache.to_string_lossy().into_owned()),
            content_dir: None,
            render_scale: 1.0,
            exposure: 1.0,
            // Mobile defaults: no extra fullscreen AA pass, inline LDR tone
            // mapping, and dynamic resolution so a 60 fps target is met by
            // scaling instead of stalling at 30 fps.
            antialias: AntialiasMode::Auto,
            shadow_cascades: ShadowCascadesOption::Default,
            shadow_map_size: None,
            color_pipeline: ColorPipelineRequest::Auto,
            sky: SkyMode::Auto,
            ibl: IblMode::Auto,
            clouds: CloudMode::Auto,
            ssao: SsaoMode::Auto,
            bloom: BloomMode::Auto,
            point_shadows: PointShadowMode::Auto,
            dynamic_resolution: true,
            target_fps: 60.0,
            min_render_scale: 0.5,
        };
        renderer::run_with_platform(
            platform.as_ref(),
            platform.raw_handle() as usize,
            width,
            height,
            options,
            assets,
        )
        .map_err(|error| error.to_string())
    }
}

fn create_runner(_config: EmbeddingConfig) -> Result<Box<dyn AndroidEngineRunner>, String> {
    Ok(Box::new(SmokeRunner))
}

/// JNI library entry point: register the preview runner with the shared host.
///
/// # Safety
/// Called by the JVM when `System.loadLibrary` loads the native library.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn JNI_OnLoad(_java_vm: *mut c_void, _reserved: *mut c_void) -> i32 {
    install_android_runner_factory(create_runner);
    0x0001_0006
}
