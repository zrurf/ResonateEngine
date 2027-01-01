//! Reflection validation and CPU encoding for sky and cloud parameter blocks.

use super::*;

const SKY_PARAMETER_FIELDS: [&str; 9] = [
    "sunDisk",
    "sunGlow",
    "zenith",
    "horizon",
    "ground",
    "viewProjInv0",
    "viewProjInv1",
    "viewProjInv2",
    "viewProjInv3",
];

pub(crate) fn validate_sky_parameter_block(
    block: &ParameterBlockArtifact,
) -> Result<(), SceneRendererError> {
    for name in SKY_PARAMETER_FIELDS {
        let field = block.field(name).ok_or_else(|| {
            SceneRendererError::Sky(format!(
                "sky parameter block '{SKY_PARAMS_BLOCK}' is missing field '{name}'"
            ))
        })?;
        if field.slang_type != "float4" {
            return Err(SceneRendererError::Sky(format!(
                "sky parameter field '{name}' must be float4, found '{}'",
                field.slang_type
            )));
        }
        if field.offset.is_none() {
            return Err(SceneRendererError::Sky(format!(
                "sky parameter field '{name}' has no reflected uniform offset"
            )));
        }
    }
    Ok(())
}

pub(super) fn sky_field_offset(
    block: &ParameterBlockArtifact,
    name: &str,
) -> Result<u32, SceneRendererError> {
    block
        .field(name)
        .and_then(|field| field.offset)
        .ok_or_else(|| {
            SceneRendererError::Sky(format!(
                "sky parameter block '{SKY_PARAMS_BLOCK}' is missing field '{name}'"
            ))
        })
}

pub(super) fn write_sky_vec4(bytes: &mut [u8], offset: u32, values: [f32; 4]) {
    let start = offset as usize;
    for (index, value) in values.into_iter().enumerate() {
        let offset = start + index * 4;
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
}

/// Write an optional sky parameter field.
///
/// Cloud fields were added after the first sky shaders shipped, so a cooked
/// shader that predates them simply lacks the field; skipping the write keeps
/// those materials loading with the cloud layer absent instead of failing.
pub(super) fn write_optional_sky_vec4(
    bytes: &mut [u8],
    block: &ParameterBlockArtifact,
    name: &str,
    values: [f32; 4],
) {
    if let Some(field) = block.field(name)
        && let Some(offset) = field.offset
        && offset as usize + 16 <= bytes.len()
    {
        write_sky_vec4(bytes, offset, values);
    }
}

pub(super) fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

/// Encode the sky parameter block for one frame.
///
/// The inverse view-projection is recomputed every frame because the camera can
/// move, while the material tunables stay constant until the caller overrides
/// them.
pub(crate) fn encode_sky_parameters(
    block: &ParameterBlockArtifact,
    params: &SkyParameters,
    view_proj: &resonate_math::Mat4,
) -> Result<Vec<u8>, SceneRendererError> {
    let mut bytes = vec![0u8; block.size_bytes as usize];
    let radius = if params.sun_angular_radius.is_finite() {
        params.sun_angular_radius.max(1.0e-4)
    } else {
        0.0087266
    };
    let softness = (radius * 0.5).max(1.0e-4);
    let inner = radius.cos();
    let outer = (radius + softness).cos();
    write_sky_vec4(
        &mut bytes,
        sky_field_offset(block, "sunDisk")?,
        [
            inner,
            outer,
            params.sun_disk_intensity,
            params.glow_intensity,
        ],
    );
    write_sky_vec4(
        &mut bytes,
        sky_field_offset(block, "sunGlow")?,
        [
            params.glow_exponent,
            params.wide_glow_exponent,
            params.wide_glow_intensity,
            params.star_intensity,
        ],
    );
    let [zr, zg, zb] = params.zenith_multiplier;
    write_sky_vec4(
        &mut bytes,
        sky_field_offset(block, "zenith")?,
        [zr, zg, zb, params.intensity],
    );
    let [hr, hg, hb] = params.horizon_multiplier;
    write_sky_vec4(
        &mut bytes,
        sky_field_offset(block, "horizon")?,
        [hr, hg, hb, 0.0],
    );
    let [gr, gg, gb] = params.ground_multiplier;
    write_sky_vec4(
        &mut bytes,
        sky_field_offset(block, "ground")?,
        [gr, gg, gb, 0.0],
    );
    // Cloud layer fields. The defaults, the material mapping and the shader
    // evaluation all clamp to the same ranges, so a malformed override cannot
    // push the noise or transmittance functions out of their valid domain.
    let cloud_coverage = if params.cloud_enabled {
        params.cloud_coverage.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let cloud_enabled = cloud_coverage > 0.0;
    write_optional_sky_vec4(
        &mut bytes,
        block,
        "cloudShape",
        [
            cloud_coverage,
            finite_or(params.cloud_density, 1.0).max(0.0),
            finite_or(params.cloud_layer_height, 900.0).max(1.0),
            finite_or(params.cloud_layer_thickness, 320.0).max(0.0),
        ],
    );
    write_optional_sky_vec4(
        &mut bytes,
        block,
        "cloudWind",
        [
            finite_or(params.cloud_wind[0], 0.0),
            finite_or(params.cloud_wind[1], 0.0),
            finite_or(params.cloud_time, 0.0),
            finite_or(params.cloud_noise_scale, 0.0012).max(1.0e-6),
        ],
    );
    write_optional_sky_vec4(
        &mut bytes,
        block,
        "cloudDetail",
        [
            params.cloud_detail.clamp(0.0, 1.0),
            finite_or(params.cloud_sun_scatter, 0.65).max(0.0),
            finite_or(params.cloud_horizon_fade, 0.12).max(0.0),
            params.cloud_shadow_strength.clamp(0.0, 1.0),
        ],
    );
    let [cr, cg, cb] = params.cloud_color;
    write_optional_sky_vec4(
        &mut bytes,
        block,
        "cloudColor",
        [
            finite_or(cr, 0.86).max(0.0),
            finite_or(cg, 0.89).max(0.0),
            finite_or(cb, 0.94).max(0.0),
            0.0,
        ],
    );
    write_optional_sky_vec4(
        &mut bytes,
        block,
        "cloudShadow",
        [
            if cloud_enabled { 1.0 } else { 0.0 },
            finite_or(params.cloud_shadow_region, 320.0).max(1.0),
            0.0,
            0.0,
        ],
    );
    write_optional_sky_vec4(
        &mut bytes,
        block,
        "atmosphere",
        [
            if params.atmosphere_enabled { 1.0 } else { 0.0 },
            finite_or(params.atmosphere_intensity, 10.0).max(0.0),
            finite_or(params.atmosphere_height, 100_000.0).max(1.0),
            0.0,
        ],
    );
    let inverse = view_proj.inverse().unwrap_or(resonate_math::Mat4::IDENTITY);
    for (index, column) in inverse.cols.iter().enumerate() {
        let name = SKY_PARAMETER_FIELDS[5 + index];
        write_sky_vec4(
            &mut bytes,
            sky_field_offset(block, name)?,
            [column.x, column.y, column.z, column.w],
        );
    }
    Ok(bytes)
}

const CLOUD_PARAMETER_FIELDS: [&str; 21] = [
    "viewProjInv0",
    "viewProjInv1",
    "viewProjInv2",
    "viewProjInv3",
    "prevViewProj0",
    "prevViewProj1",
    "prevViewProj2",
    "prevViewProj3",
    "cameraPos",
    "sunDir",
    "sunColor",
    "ambient",
    "layer",
    "shape",
    "wind",
    "lighting",
    "phase",
    "steps",
    "viewport",
    "shadow",
    "misc",
];

/// Validate the reflected uniform fields of the volumetric cloud block.
pub(super) fn validate_cloud_parameter_block(
    block: &ParameterBlockArtifact,
) -> Result<(), SceneRendererError> {
    for name in CLOUD_PARAMETER_FIELDS {
        let field = block.field(name).ok_or_else(|| {
            SceneRendererError::Cloud(format!(
                "cloud parameter block '{CLOUD_PARAMS_BLOCK}' is missing field '{name}'"
            ))
        })?;
        if field.slang_type != "float4" {
            return Err(SceneRendererError::Cloud(format!(
                "cloud parameter field '{name}' must be float4, found '{}'",
                field.slang_type
            )));
        }
        if field.offset.is_none() {
            return Err(SceneRendererError::Cloud(format!(
                "cloud parameter field '{name}' has no reflected uniform offset"
            )));
        }
    }
    Ok(())
}

pub(super) fn cloud_field_offset(
    block: &ParameterBlockArtifact,
    name: &str,
) -> Result<u32, SceneRendererError> {
    block
        .field(name)
        .and_then(|field| field.offset)
        .ok_or_else(|| {
            SceneRendererError::Cloud(format!(
                "cloud parameter block '{CLOUD_PARAMS_BLOCK}' is missing field '{name}'"
            ))
        })
}

/// Encode the volumetric cloud parameter block for one frame.
#[allow(clippy::too_many_arguments)]
pub(super) fn encode_cloud_parameters(
    block: &ParameterBlockArtifact,
    params: &CloudParameters,
    view: &crate::extract::RenderView,
    viewport: ViewportExtent,
    time: f32,
    frame_index: u64,
    reset_history: bool,
) -> Result<Vec<u8>, SceneRendererError> {
    let params = params.normalized();
    let mut bytes = vec![0u8; block.size_bytes as usize];
    let inverse = view
        .view_proj
        .inverse()
        .unwrap_or(resonate_math::Mat4::IDENTITY);
    for (index, column) in inverse.cols.iter().enumerate() {
        let name = CLOUD_PARAMETER_FIELDS[index];
        write_sky_vec4(
            &mut bytes,
            cloud_field_offset(block, name)?,
            [column.x, column.y, column.z, column.w],
        );
    }
    for (index, column) in view.previous_view_proj.cols.iter().enumerate() {
        let name = CLOUD_PARAMETER_FIELDS[4 + index];
        write_sky_vec4(
            &mut bytes,
            cloud_field_offset(block, name)?,
            [column.x, column.y, column.z, column.w],
        );
    }
    let (sun_direction, sun_color) = directional_light(view);
    let sun_color = [
        sun_color[0] * params.sun_transmittance[0],
        sun_color[1] * params.sun_transmittance[1],
        sun_color[2] * params.sun_transmittance[2],
        sun_color[3],
    ];
    let fields: [(&str, [f32; 4]); 11] = [
        (
            "cameraPos",
            [
                view.world_position.x,
                view.world_position.y,
                view.world_position.z,
                time,
            ],
        ),
        ("sunDir", sun_direction),
        ("sunColor", sun_color),
        (
            "ambient",
            [
                params.ambient_color[0],
                params.ambient_color[1],
                params.ambient_color[2],
                params.ambient_gain,
            ],
        ),
        (
            "layer",
            [
                params.base_height,
                params.thickness,
                params.coverage,
                params.extinction,
            ],
        ),
        (
            "shape",
            [
                params.shape_scale,
                params.detail_scale,
                params.weather_scale,
                params.detail_erosion,
            ],
        ),
        ("wind", [params.wind[0], params.wind[1], 0.0, 0.0]),
        (
            "lighting",
            [
                params.albedo[0],
                params.albedo[1],
                params.albedo[2],
                params.powder,
            ],
        ),
        (
            "phase",
            [
                params.forward_scattering,
                params.back_scattering,
                params.phase_mix,
                params.multi_scatter,
            ],
        ),
        (
            "steps",
            [
                params.march_steps as f32,
                params.light_steps as f32,
                params.max_distance,
                params.history_weight,
            ],
        ),
        (
            "viewport",
            [
                viewport.width as f32,
                viewport.height as f32,
                1.0 / viewport.width.max(1) as f32,
                1.0 / viewport.height.max(1) as f32,
            ],
        ),
    ];
    for (name, values) in fields {
        write_sky_vec4(&mut bytes, cloud_field_offset(block, name)?, values);
    }
    write_sky_vec4(
        &mut bytes,
        cloud_field_offset(block, "shadow")?,
        [
            params.shadow_region,
            if reset_history { 1.0 } else { 0.0 },
            params.shadow_strength,
            frame_index as f32,
        ],
    );
    write_sky_vec4(
        &mut bytes,
        cloud_field_offset(block, "misc")?,
        [
            if params.shadow_enabled { 1.0 } else { 0.0 },
            CLOUD_SCATTER_MAX_OPTICAL_DEPTH,
            0.0,
            0.0,
        ],
    );
    Ok(bytes)
}
