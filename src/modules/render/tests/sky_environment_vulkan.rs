//! Vulkan coverage for the captured sky environment map.
//!
//! The capture and prefilter run as a single startup command list, so these
//! tests exercise the real recording path: equirect capture radiance, the mip
//! chain, and the way prefiltering widens the sun lobe without brightening it.

use resonate_math::{Mat4, Vec3};
use resonate_render::extract::{RenderLight, RenderView};
use resonate_render::pipeline::{
    AtmosphereParameters, SkyEnvironmentCapture, SkyEnvironmentDesc, SkyParameters,
    sky_view_texture, transmittance_texture,
};
use resonate_render::shader::{CookedShader, ShaderCompileError, ShaderStageKind, SlangCompiler};
use resonate_rhi::{
    AccessFlags, Barrier, BarrierFlags, BufferDesc, BufferState, BufferTextureCopy, BufferUsage,
    CommandPoolDesc, Device, DeviceDesc, Instance, MemoryKind, PipelineStage, QueueHandle,
    QueueKind, RhiError, SubresourceRange, TextureBarrier, TextureExtent, TextureHandle,
    TextureLayout, TextureOrigin, TextureSubresourceRegion,
};

const SKY_SHADER_SOURCE: &str = include_str!("../../../../assets/engine/shaders/sky.slang");
const SKY_PREFILTER_SHADER_SOURCE: &str =
    include_str!("../../../../assets/engine/shaders/sky_prefilter.slang");

const ENVIRONMENT_WIDTH: u32 = 32;
const ENVIRONMENT_HEIGHT: u32 = 16;
const ENVIRONMENT_MIPS: u32 = 4;

/// The capture must produce real sky radiance: a bright upper hemisphere, a
/// dark ground band, and a sun lobe that is brighter than the surrounding sky.
#[test]
fn sky_environment_capture_contains_sun_and_gradient() {
    let Some((instance, device, compiler)) = create_device() else {
        return;
    };
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut capture = build_capture(&device, &compiler);
    let environment = capture
        .capture(&device, queue, &capture_view())
        .expect("environment capture must succeed");
    assert_eq!(environment.width, ENVIRONMENT_WIDTH);
    assert_eq!(environment.height, ENVIRONMENT_HEIGHT);
    assert_eq!(environment.mip_levels, ENVIRONMENT_MIPS);
    // Re-capturing must reuse the texture and re-enter the read-only layouts
    // instead of assuming the resource is still undefined.
    let recaptured = capture
        .capture(&device, queue, &capture_view())
        .expect("re-capture must succeed");
    assert_eq!(recaptured.texture, environment.texture);

    let base = read_mip(
        &device,
        queue,
        environment.texture,
        ENVIRONMENT_WIDTH,
        ENVIRONMENT_HEIGHT,
        0,
    );
    let zenith = average_luminance(&base, ENVIRONMENT_WIDTH, 0, 2);
    let ground = average_luminance(
        &base,
        ENVIRONMENT_WIDTH,
        ENVIRONMENT_HEIGHT - 2,
        ENVIRONMENT_HEIGHT,
    );
    assert!(
        zenith > ground * 1.5,
        "zenith ({zenith}) must be clearly brighter than the ground band ({ground})"
    );

    let peak = base
        .iter()
        .map(|texel| luminance(*texel))
        .fold(0.0f32, f32::max);
    let mean = base.iter().map(|texel| luminance(*texel)).sum::<f32>() / base.len() as f32;
    assert!(
        peak > mean * 1.5,
        "the sun lobe must stand out from the average sky: peak {peak}, mean {mean}"
    );

    capture.destroy(&device).unwrap();
    assert_validation_clean(&instance);
}

/// Prefiltering must widen the sun with roughness: every coarser mip lowers the
/// peak radiance, no level explodes in brightness, and the average energy stays
/// in the same range instead of collapsing to black.
#[test]
fn sky_environment_prefilter_widens_sun_without_energy_explosion() {
    let Some((instance, device, compiler)) = create_device() else {
        return;
    };
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut capture = build_capture(&device, &compiler);
    let environment = capture
        .capture(&device, queue, &capture_view())
        .expect("environment capture must succeed");

    let mut peaks = Vec::new();
    let mut means = Vec::new();
    for level in 0..ENVIRONMENT_MIPS {
        let width = (ENVIRONMENT_WIDTH >> level).max(1);
        let height = (ENVIRONMENT_HEIGHT >> level).max(1);
        let texels = read_mip(&device, queue, environment.texture, width, height, level);
        for texel in &texels {
            for channel in texel {
                assert!(
                    channel.is_finite() && *channel >= 0.0,
                    "environment mip {level} must stay finite and non-negative: {texel:?}"
                );
            }
        }
        let peak = texels
            .iter()
            .map(|texel| luminance(*texel))
            .fold(0.0f32, f32::max);
        let mean = texels.iter().map(|texel| luminance(*texel)).sum::<f32>() / texels.len() as f32;
        peaks.push(peak);
        means.push(mean);
    }

    for level in 1..ENVIRONMENT_MIPS as usize {
        assert!(
            peaks[level] < peaks[level - 1] + 1.0e-3,
            "peak radiance must not increase with roughness: {peaks:?}"
        );
        assert!(
            means[level] <= means[0] * 2.0 + 1.0e-3,
            "prefiltering must not brighten the environment: {means:?}"
        );
        assert!(
            means[level] > 0.0,
            "prefiltering must not collapse the environment to black: {means:?}"
        );
    }
    assert!(
        peaks[ENVIRONMENT_MIPS as usize - 1] < peaks[0] * 0.75,
        "the roughest mip must visibly spread the sun: {peaks:?}"
    );

    capture.destroy(&device).unwrap();
    assert_validation_clean(&instance);
}

/// The capture must share the cloud layer with the visible sky: enabling
/// coverage changes the upper hemisphere, every texel stays finite, and the
/// ground band below the horizon stays cloud-free.
#[test]
fn sky_environment_capture_includes_cloud_layer() {
    let Some((instance, device, compiler)) = create_device() else {
        return;
    };
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut capture = build_capture(&device, &compiler);
    let clear = capture
        .capture(&device, queue, &capture_view())
        .expect("cloud-free capture must succeed");
    let clear_base = read_mip(
        &device,
        queue,
        clear.texture,
        ENVIRONMENT_WIDTH,
        ENVIRONMENT_HEIGHT,
        0,
    );

    let parameters = SkyParameters {
        cloud_enabled: true,
        cloud_coverage: 0.9,
        cloud_density: 1.0,
        ..Default::default()
    };
    capture.set_parameters(parameters);
    let cloudy = capture
        .capture(&device, queue, &capture_view())
        .expect("cloudy capture must succeed");
    let cloudy_base = read_mip(
        &device,
        queue,
        cloudy.texture,
        ENVIRONMENT_WIDTH,
        ENVIRONMENT_HEIGHT,
        0,
    );

    let mut changed = 0usize;
    let mut clear_sum = 0.0f32;
    let mut cloudy_sum = 0.0f32;
    for (clear_texel, cloudy_texel) in clear_base.iter().zip(cloudy_base.iter()) {
        for channel in cloudy_texel {
            assert!(
                channel.is_finite() && *channel >= 0.0,
                "cloudy sky must stay finite and non-negative: {cloudy_texel:?}"
            );
        }
        clear_sum += luminance(*clear_texel);
        cloudy_sum += luminance(*cloudy_texel);
        if (luminance(*clear_texel) - luminance(*cloudy_texel)).abs() > 1.0e-3 {
            changed += 1;
        }
    }
    assert!(
        changed > clear_base.len() / 4,
        "cloud coverage must change a visible part of the captured sky: {changed}/{} texels",
        clear_base.len()
    );
    assert!(
        cloudy_sum > clear_sum,
        "clouds must brighten the captured hemisphere: clear {clear_sum}, cloudy {cloudy_sum}"
    );

    // The bottom row points below the horizon, where the horizon fade keeps
    // the cloud layer out of the ground band.
    let ground_row = ENVIRONMENT_HEIGHT - 1;
    for column in 0..ENVIRONMENT_WIDTH as usize {
        let index = ground_row as usize * ENVIRONMENT_WIDTH as usize + column;
        let clear_luminance = luminance(clear_base[index]);
        let cloudy_luminance = luminance(cloudy_base[index]);
        assert!(
            (clear_luminance - cloudy_luminance).abs() < 1.0e-3,
            "clouds must fade out below the horizon at texel {index}: {clear_luminance} vs {cloudy_luminance}"
        );
    }

    capture.destroy(&device).unwrap();
    assert_validation_clean(&instance);
}

/// The atmosphere LUT path must drive the same capture: blue zenith, darker
/// ground, and a sun lobe without NaN or blown-out values.
#[test]
fn sky_environment_capture_uses_atmosphere_luts() {
    let Some((instance, device, compiler)) = create_device() else {
        return;
    };
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut capture = build_capture(&device, &compiler);
    let atmosphere = AtmosphereParameters::default();
    let sun = [0.4, 0.8, 0.6];
    let sky_view = sky_view_texture(&atmosphere, sun);
    capture
        .set_atmosphere_luts(&device, queue, transmittance_texture(), &sky_view)
        .expect("atmosphere LUT upload must succeed");
    capture.set_parameters(SkyParameters {
        atmosphere_enabled: true,
        atmosphere_height: atmosphere.atmosphere_height,
        ..SkyParameters::default()
    });

    let environment = capture
        .capture(&device, queue, &capture_view())
        .expect("atmosphere environment capture must succeed");
    let base = read_mip(
        &device,
        queue,
        environment.texture,
        ENVIRONMENT_WIDTH,
        ENVIRONMENT_HEIGHT,
        0,
    );
    for texel in &base {
        for channel in texel {
            assert!(
                channel.is_finite() && *channel >= 0.0,
                "atmosphere sky must stay finite and non-negative: {texel:?}"
            );
        }
    }
    let zenith_row: Vec<[f32; 3]> = base[..ENVIRONMENT_WIDTH as usize * 4].to_vec();
    let zenith_luminance = average_luminance(&base, ENVIRONMENT_WIDTH, 0, 4);
    let ground_luminance = average_luminance(
        &base,
        ENVIRONMENT_WIDTH,
        ENVIRONMENT_HEIGHT - 2,
        ENVIRONMENT_HEIGHT,
    );
    assert!(
        zenith_luminance > ground_luminance * 1.5,
        "atmosphere zenith ({zenith_luminance}) must be brighter than the ground band ({ground_luminance})"
    );
    let red: f32 = zenith_row.iter().map(|texel| texel[0]).sum();
    let blue: f32 = zenith_row.iter().map(|texel| texel[2]).sum();
    assert!(
        blue > red * 1.1,
        "atmosphere zenith must be blue-dominated: red {red}, blue {blue}"
    );
    let peak = base
        .iter()
        .map(|texel| luminance(*texel))
        .fold(0.0f32, f32::max);
    let mean = base.iter().map(|texel| luminance(*texel)).sum::<f32>() / base.len() as f32;
    assert!(
        peak > mean * 1.5,
        "the sun lobe must stand out from the atmosphere sky: peak {peak}, mean {mean}"
    );

    capture.destroy(&device).unwrap();
    assert_validation_clean(&instance);
}

/// Swapping only the sky-view LUT and re-capturing must reuse the environment
/// texture and darken it once the sun drops below the horizon.
#[test]
fn sky_environment_capture_updates_sky_view_at_runtime() {
    let Some((instance, device, compiler)) = create_device() else {
        return;
    };
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut capture = build_capture(&device, &compiler);
    let atmosphere = AtmosphereParameters::default();
    let day_sun = [0.4, 0.8, 0.6];
    let night_sun = [-0.4, -0.8, -0.3];
    let day_sky_view = sky_view_texture(&atmosphere, day_sun);
    capture
        .set_atmosphere_luts(&device, queue, transmittance_texture(), &day_sky_view)
        .expect("atmosphere LUT upload must succeed");
    capture.set_parameters(SkyParameters {
        atmosphere_enabled: true,
        atmosphere_height: atmosphere.atmosphere_height,
        ..SkyParameters::default()
    });
    let environment = capture
        .capture(&device, queue, &capture_view())
        .expect("day capture must succeed");
    let day = read_mip(
        &device,
        queue,
        environment.texture,
        ENVIRONMENT_WIDTH,
        ENVIRONMENT_HEIGHT,
        0,
    );
    let day_luminance = average_luminance(&day, ENVIRONMENT_WIDTH, 0, ENVIRONMENT_HEIGHT);

    let night_sky_view = sky_view_texture(&atmosphere, night_sun);
    capture
        .update_atmosphere_sky_view(&device, queue, &night_sky_view)
        .expect("sky-view update must succeed");
    let recaptured = capture
        .capture(
            &device,
            queue,
            &capture_view_with_sun(Vec3::new(night_sun[0], night_sun[1], night_sun[2])),
        )
        .expect("night re-capture must succeed");
    assert_eq!(recaptured.texture, environment.texture);
    let night = read_mip(
        &device,
        queue,
        recaptured.texture,
        ENVIRONMENT_WIDTH,
        ENVIRONMENT_HEIGHT,
        0,
    );
    for texel in &night {
        for channel in texel {
            assert!(
                channel.is_finite() && *channel >= 0.0,
                "night sky must stay finite and non-negative: {texel:?}"
            );
        }
    }
    let night_luminance = average_luminance(&night, ENVIRONMENT_WIDTH, 0, ENVIRONMENT_HEIGHT);
    assert!(
        night_luminance < day_luminance * 0.5,
        "below-horizon sun must darken the captured sky: day {day_luminance}, night {night_luminance}"
    );

    capture.destroy(&device).unwrap();
    assert_validation_clean(&instance);
}

fn build_capture(device: &Device, compiler: &SlangCompiler) -> SkyEnvironmentCapture {
    let temp = tempfile::tempdir().unwrap();
    let sky_path = temp.path().join("sky.slang");
    std::fs::write(&sky_path, SKY_SHADER_SOURCE).unwrap();
    let prefilter_path = temp.path().join("sky_prefilter.slang");
    std::fs::write(&prefilter_path, SKY_PREFILTER_SHADER_SOURCE).unwrap();
    let vertex = compile(compiler, &sky_path, "sky", "vsSky", ShaderStageKind::Vertex);
    let capture_fragment = compile(
        compiler,
        &sky_path,
        "sky_capture",
        "fsSkyCapture",
        ShaderStageKind::Fragment,
    );
    let prefilter_vertex = compile(
        compiler,
        &prefilter_path,
        "sky_prefilter",
        "vsSkyPrefilter",
        ShaderStageKind::Vertex,
    );
    let prefilter_fragment = compile(
        compiler,
        &prefilter_path,
        "sky_prefilter",
        "fsSkyPrefilter",
        ShaderStageKind::Fragment,
    );
    SkyEnvironmentCapture::new(
        device,
        &vertex,
        &capture_fragment,
        &prefilter_vertex,
        &prefilter_fragment,
        SkyEnvironmentDesc::new(ENVIRONMENT_WIDTH, ENVIRONMENT_HEIGHT, ENVIRONMENT_MIPS),
    )
    .unwrap()
}

fn compile(
    compiler: &SlangCompiler,
    path: &std::path::Path,
    module: &str,
    entry: &str,
    stage: ShaderStageKind,
) -> CookedShader {
    compiler
        .compile_vulkan_spirv(&resonate_render::shader::SlangCompileRequest::new(
            path, module, entry, stage,
        ))
        .unwrap()
}

/// Capture view with the same sun as the preview, so the sun lobe sits at a
/// known equirect column.
fn capture_view() -> RenderView {
    capture_view_with_sun(Vec3::new(0.4, 0.8, 0.6))
}

fn capture_view_with_sun(sun: Vec3) -> RenderView {
    RenderView {
        view_id: 0,
        view_proj: Mat4::IDENTITY,
        previous_view_proj: Mat4::IDENTITY,
        world_position: Vec3::new(0.0, 0.0, 3.4),
        clear_color: [0.0; 4],
        layer_mask: u32::MAX,
        jitter_pixels: [0.0, 0.0],
        previous_jitter_pixels: [0.0, 0.0],
        items: Vec::new(),
        shadow_casters: Vec::new(),
        lights: vec![RenderLight::Directional {
            direction: sun,
            color: Vec3::new(1.0, 0.95, 0.9),
            intensity: 1.25,
        }],
    }
}

fn read_mip(
    device: &Device,
    queue: QueueHandle,
    texture: TextureHandle,
    width: u32,
    height: u32,
    level: u32,
) -> Vec<[f32; 3]> {
    let bytes_per_row = width * 8;
    let size = bytes_per_row as u64 * height as u64;
    let buffer = device
        .create_buffer(BufferDesc {
            size,
            usage: BufferUsage::COPY_DST,
            memory: MemoryKind::Readback,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })
        .unwrap();
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(pool).unwrap();
    device.begin_command_list(list).unwrap();
    {
        // The capture leaves every level in ShaderReadOnlyOptimal, so the
        // transfer read only needs the read-only source transition.
        let transfer = device.begin_transfer_encoder(list).unwrap();
        transfer
            .barrier(&[Barrier::Texture(TextureBarrier {
                texture,
                range: SubresourceRange::new(level, 1, 0, 1),
                sync_before: PipelineStage::FRAGMENT_SHADER,
                sync_after: PipelineStage::TRANSFER,
                access_before: AccessFlags::SHADER_SAMPLED_READ,
                access_after: AccessFlags::TRANSFER_READ,
                layout_before: TextureLayout::ShaderReadOnlyOptimal,
                layout_after: TextureLayout::TransferSrcOptimal,
                flags: BarrierFlags::NONE,
            })])
            .unwrap();
        transfer
            .copy_texture_to_buffer(BufferTextureCopy {
                buffer,
                buffer_offset: 0,
                bytes_per_row,
                rows_per_image: height,
                texture: TextureSubresourceRegion {
                    texture,
                    mip_level: level,
                    array_layer: 0,
                    origin: TextureOrigin::ZERO,
                    extent: TextureExtent::new(width, height, 1),
                },
            })
            .unwrap();
        // Restore the read-only layout so callers can capture or read again
        // without tracking the transfer state of each level.
        transfer
            .barrier(&[Barrier::Texture(TextureBarrier {
                texture,
                range: SubresourceRange::new(level, 1, 0, 1),
                sync_before: PipelineStage::TRANSFER,
                sync_after: PipelineStage::FRAGMENT_SHADER,
                access_before: AccessFlags::TRANSFER_READ,
                access_after: AccessFlags::SHADER_SAMPLED_READ,
                layout_before: TextureLayout::TransferSrcOptimal,
                layout_after: TextureLayout::ShaderReadOnlyOptimal,
                flags: BarrierFlags::NONE,
            })])
            .unwrap();
        transfer.end().unwrap();
    }
    device.end_command_list(list).unwrap();
    let fence = device.create_fence().unwrap();
    device.submit(queue, &[list], Some(fence)).unwrap();
    device.wait_fence(fence, 1).unwrap();
    let mut bytes = vec![0u8; size as usize];
    {
        let mapping = device.map_buffer(buffer, 0, size).unwrap();
        mapping.invalidate().unwrap();
        bytes.copy_from_slice(&mapping[..size as usize]);
    }
    device.destroy_fence(fence).unwrap();
    device.destroy_command_list(list).unwrap();
    device.destroy_command_pool(pool).unwrap();
    device.destroy_buffer(buffer).unwrap();
    bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|texel| {
            [
                f16_bits_to_f32(u16::from_le_bytes([texel[0], texel[1]])),
                f16_bits_to_f32(u16::from_le_bytes([texel[2], texel[3]])),
                f16_bits_to_f32(u16::from_le_bytes([texel[4], texel[5]])),
            ]
        })
        .collect()
}

fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) & 1) as u32;
    let exponent = ((bits >> 10) & 0x1f) as u32;
    let mantissa = (bits & 0x3ff) as u32;
    if exponent == 0 {
        let value = (mantissa as f32) / 1024.0 * 2.0f32.powi(-14);
        return if sign == 1 { -value } else { value };
    }
    if exponent == 0x1f {
        return if mantissa == 0 {
            if sign == 1 {
                f32::NEG_INFINITY
            } else {
                f32::INFINITY
            }
        } else {
            f32::NAN
        };
    }
    let value = (1.0 + mantissa as f32 / 1024.0) * 2.0f32.powi(exponent as i32 - 15);
    if sign == 1 { -value } else { value }
}

fn luminance(texel: [f32; 3]) -> f32 {
    texel[0] * 0.2126 + texel[1] * 0.7152 + texel[2] * 0.0722
}

fn average_luminance(texels: &[[f32; 3]], width: u32, first_row: u32, end_row: u32) -> f32 {
    let mut sum = 0.0;
    let mut count = 0;
    for row in first_row..end_row {
        for column in 0..width {
            sum += luminance(texels[(row * width + column) as usize]);
            count += 1;
        }
    }
    sum / count.max(1) as f32
}

fn create_device() -> Option<(Instance, Device, SlangCompiler)> {
    let instance = match resonate_rhi_vulkan::create_instance_with_validation(true) {
        Ok(instance) => instance,
        Err(RhiError::BackendUnavailable(_)) => {
            eprintln!("skipping sky environment test: no Vulkan loader");
            return None;
        }
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping sky environment test: no Vulkan physical devices");
        return None;
    }
    let compiler = match SlangCompiler::discover() {
        Ok(compiler) => compiler,
        Err(ShaderCompileError::SlangcNotFound(_)) => {
            eprintln!("skipping sky environment test: slangc not found");
            return None;
        }
        Err(error) => panic!("unexpected slangc discovery error: {error}"),
    };
    let device = instance
        .create_device(
            0,
            DeviceDesc {
                enable_validation: true,
            },
        )
        .unwrap();
    Some((instance, device, compiler))
}

fn assert_validation_clean(instance: &Instance) {
    if let Some(vulkan) = resonate_rhi_vulkan::vulkan_instance(instance)
        && let Some(report) = vulkan.validation_report()
    {
        assert_eq!(
            report.error_count(),
            0,
            "unexpected validation errors in the sky environment capture: {:?}",
            report.last_message()
        );
    }
}
