//! Deterministic cloud noise volumes and the multi-scattering lookup table.
//!
//! The volumetric cloud pass samples a 64^3 Perlin-Worley shape volume and a
//! 32^3 Worley detail volume through 2D slice atlases, a 256^2 weather map and
//! a 32^2 half-float multi-scattering LUT. Everything is generated in-process
//! from integer hashes so the renderer needs no offline noise assets and tests
//! can lock the exact bytes. The generator is deterministic across runs and
//! platforms because it only uses integer bit mixing and `f32` arithmetic with
//! no platform-dependent transcendentals in the hashing path.
//!
//! Each atlas tile carries a one-texel border holding the wrapped neighbour
//! texels. The shader samples the atlas with a clamp-to-edge linear sampler,
//! which turns the hardware bilinear filter into a seamless 2D lookup and only
//! needs one bilinear tap per slice (two taps total for a manual 3D lerp).

use std::sync::OnceLock;

use super::super::texture::{RawTexture, RawTextureFormat};

/// Edge length of the cubic shape noise volume.
pub const CLOUD_SHAPE_NOISE_SIZE: u32 = 64;
/// Number of atlas tiles per row and column for the shape volume.
pub const CLOUD_SHAPE_ATLAS_TILES: u32 = 8;
/// Width and height of the shape slice atlas including the one-texel borders.
pub const CLOUD_SHAPE_ATLAS_SIZE: u32 = CLOUD_SHAPE_ATLAS_TILES * (CLOUD_SHAPE_NOISE_SIZE + 2);

/// Edge length of the cubic detail noise volume.
pub const CLOUD_DETAIL_NOISE_SIZE: u32 = 32;
/// Number of atlas tiles per row for the detail volume.
pub const CLOUD_DETAIL_ATLAS_TILES_X: u32 = 8;
/// Number of atlas tile rows for the detail volume.
pub const CLOUD_DETAIL_ATLAS_TILES_Y: u32 = 4;
/// Width of the detail slice atlas including the one-texel borders.
pub const CLOUD_DETAIL_ATLAS_WIDTH: u32 =
    CLOUD_DETAIL_ATLAS_TILES_X * (CLOUD_DETAIL_NOISE_SIZE + 2);
/// Height of the detail slice atlas including the one-texel borders.
pub const CLOUD_DETAIL_ATLAS_HEIGHT: u32 =
    CLOUD_DETAIL_ATLAS_TILES_Y * (CLOUD_DETAIL_NOISE_SIZE + 2);

/// Edge length of the tileable 2D weather map.
pub const CLOUD_WEATHER_SIZE: u32 = 256;
/// Edge length of the multi-scattering lookup table.
pub const CLOUD_SCATTER_LUT_SIZE: u32 = 32;
/// Optical depth covered by the vertical axis of the scattering LUT.
pub const CLOUD_SCATTER_MAX_OPTICAL_DEPTH: f32 = 16.0;

/// Reserved GPU texture cache IDs for the renderer-generated cloud textures.
pub const CLOUD_SHAPE_NOISE_ASSET_ID: u64 = u64::MAX - 10;
pub const CLOUD_DETAIL_NOISE_ASSET_ID: u64 = u64::MAX - 11;
pub const CLOUD_WEATHER_ASSET_ID: u64 = u64::MAX - 12;
pub const CLOUD_SCATTER_LUT_ASSET_ID: u64 = u64::MAX - 13;

static SHAPE_TEXTURE: OnceLock<RawTexture> = OnceLock::new();
static DETAIL_TEXTURE: OnceLock<RawTexture> = OnceLock::new();
static WEATHER_TEXTURE: OnceLock<RawTexture> = OnceLock::new();
static SCATTER_TEXTURE: OnceLock<RawTexture> = OnceLock::new();

/// Cached 64^3 Perlin-Worley shape noise atlas (`Rgba8Unorm`).
pub fn shape_noise_texture() -> &'static RawTexture {
    SHAPE_TEXTURE.get_or_init(build_shape_noise_texture)
}

/// Cached 32^3 Worley detail noise atlas (`Rgba8Unorm`).
pub fn detail_noise_texture() -> &'static RawTexture {
    DETAIL_TEXTURE.get_or_init(build_detail_noise_texture)
}

/// Cached 256^2 weather map (`Rgba8Unorm`).
pub fn weather_texture() -> &'static RawTexture {
    WEATHER_TEXTURE.get_or_init(build_weather_texture)
}

/// Cached 32^2 multi-scattering LUT (`Rgba16Float`).
pub fn scatter_lut_texture() -> &'static RawTexture {
    SCATTER_TEXTURE.get_or_init(build_scatter_lut_texture)
}

/// Evaluate the multi-scattering LUT function on the CPU.
///
/// The lookup combines the dual-lobe Henyey-Greenstein phase function with a
/// three-octave energy-conserving multiple-scattering approximation. Each
/// octave scales the extinction, the scattered energy and the phase lobe, and
/// the accumulated attenuation makes later octaves dimmer, so the result stays
/// finite and decreases monotonically with optical depth.
pub fn scatter_lut_value(cos_theta: f32, optical_depth: f32) -> f32 {
    let cos_theta = cos_theta.clamp(-1.0, 1.0);
    let depth = optical_depth.max(0.0);
    const EXTINCTION_SCALE: [f32; 3] = [1.0, 0.5, 0.25];
    const SCATTER_WEIGHT: [f32; 3] = [0.5, 0.5, 0.5];
    const PHASE_SCALE: [f32; 3] = [1.0, 0.5, 0.25];
    let mut total = 0.0;
    let mut attenuation = 1.0;
    for octave in 0..3 {
        let phase = dual_lobe_phase(
            cos_theta,
            0.8 * PHASE_SCALE[octave],
            -0.3 * PHASE_SCALE[octave],
            0.5,
        );
        let transmittance = (-depth * EXTINCTION_SCALE[octave]).exp();
        total += attenuation * SCATTER_WEIGHT[octave] * phase * transmittance;
        attenuation *= transmittance;
    }
    if total.is_finite() {
        total.max(0.0)
    } else {
        0.0
    }
}

/// Unnormalised Henyey-Greenstein lobe whose integral over the sphere is one.
fn henyey_greenstein(cos_theta: f32, g: f32) -> f32 {
    let g2 = g * g;
    let denominator = (1.0 + g2 - 2.0 * g * cos_theta).max(1.0e-4);
    (1.0 - g2) / denominator.powf(1.5)
}

fn dual_lobe_phase(cos_theta: f32, forward_g: f32, back_g: f32, mix: f32) -> f32 {
    let forward = henyey_greenstein(cos_theta, forward_g);
    let back = henyey_greenstein(cos_theta, back_g);
    forward * mix + back * (1.0 - mix)
}

fn build_shape_noise_texture() -> RawTexture {
    let size = CLOUD_SHAPE_NOISE_SIZE as usize;
    let tile = size + 2;
    let atlas = CLOUD_SHAPE_ATLAS_SIZE as usize;
    let mut pixels = vec![0u8; atlas * atlas * 4];
    for z in 0..size {
        let tile_x = z as u32 % CLOUD_SHAPE_ATLAS_TILES;
        let tile_y = z as u32 / CLOUD_SHAPE_ATLAS_TILES;
        let origin_x = tile_x as usize * tile;
        let origin_y = tile_y as usize * tile;
        for ly in 0..tile {
            let sy = (ly + size - 1) % size;
            for lx in 0..tile {
                let sx = (lx + size - 1) % size;
                let position = [
                    (sx as f32 + 0.5) / size as f32,
                    (sy as f32 + 0.5) / size as f32,
                    (z as f32 + 0.5) / size as f32,
                ];
                let texel = shape_noise_texel(position);
                let offset = ((origin_y + ly) * atlas + origin_x + lx) * 4;
                pixels[offset..offset + 4].copy_from_slice(&texel);
            }
        }
    }
    RawTexture {
        width: CLOUD_SHAPE_ATLAS_SIZE,
        height: CLOUD_SHAPE_ATLAS_SIZE,
        format: RawTextureFormat::Rgba8Unorm,
        pixels,
    }
}

/// Sample the shape volume in [0, 1]^3: R = Perlin-Worley, G/B/A = Worley FBM
/// channels at increasing frequencies used to erode the base shape.
fn shape_noise_texel(position: [f32; 3]) -> [u8; 4] {
    let perlin = perlin_fbm(position, 4, 3).mul_add(0.5, 0.5).clamp(0.0, 1.0);
    let w4 = 1.0 - worley3(position, 4);
    let w8 = 1.0 - worley3(position, 8);
    let w16 = 1.0 - worley3(position, 16);
    let w32 = 1.0 - worley3(position, 32);
    let base = w4 * 0.6 + w8 * 0.4;
    // Perlin-Worley: Perlin detail modulates the billowy Worley base.
    let perlin_worley = (base + perlin * (1.0 - base)).clamp(0.0, 1.0);
    let channel_g = (w8 * 0.6 + w16 * 0.4).clamp(0.0, 1.0);
    let channel_b = (w16 * 0.6 + w32 * 0.4).clamp(0.0, 1.0);
    let channel_a = w32.clamp(0.0, 1.0);
    [
        quantize_unit(perlin_worley),
        quantize_unit(channel_g),
        quantize_unit(channel_b),
        quantize_unit(channel_a),
    ]
}

fn build_detail_noise_texture() -> RawTexture {
    let size = CLOUD_DETAIL_NOISE_SIZE as usize;
    let tile = size + 2;
    let width = CLOUD_DETAIL_ATLAS_WIDTH as usize;
    let height = CLOUD_DETAIL_ATLAS_HEIGHT as usize;
    let mut pixels = vec![0u8; width * height * 4];
    for z in 0..size {
        let tile_x = z as u32 % CLOUD_DETAIL_ATLAS_TILES_X;
        let tile_y = z as u32 / CLOUD_DETAIL_ATLAS_TILES_X;
        let origin_x = tile_x as usize * tile;
        let origin_y = tile_y as usize * tile;
        for ly in 0..tile {
            let sy = (ly + size - 1) % size;
            for lx in 0..tile {
                let sx = (lx + size - 1) % size;
                let position = [
                    (sx as f32 + 0.5) / size as f32,
                    (sy as f32 + 0.5) / size as f32,
                    (z as f32 + 0.5) / size as f32,
                ];
                let r = 1.0 - worley3(position, 2);
                let g = 1.0 - worley3(position, 4);
                let b = 1.0 - worley3(position, 8);
                let offset = ((origin_y + ly) * width + origin_x + lx) * 4;
                pixels[offset] = quantize_unit(r);
                pixels[offset + 1] = quantize_unit(g);
                pixels[offset + 2] = quantize_unit(b);
                pixels[offset + 3] = 255;
            }
        }
    }
    RawTexture {
        width: CLOUD_DETAIL_ATLAS_WIDTH,
        height: CLOUD_DETAIL_ATLAS_HEIGHT,
        format: RawTextureFormat::Rgba8Unorm,
        pixels,
    }
}

fn build_weather_texture() -> RawTexture {
    let size = CLOUD_WEATHER_SIZE as usize;
    let mut pixels = vec![0u8; size * size * 4];
    for y in 0..size {
        for x in 0..size {
            let u = (x as f32 + 0.5) / size as f32;
            let v = (y as f32 + 0.5) / size as f32;
            // Three decorrelated tileable fields: coverage, density/height
            // perturbation and cloud type / height variation.
            let coverage = perlin_fbm2(u, v, 4, 4).mul_add(0.5, 0.5);
            let density = perlin_fbm2(u + 0.37, v + 0.61, 8, 3).mul_add(0.5, 0.5);
            let cloud_type = perlin_fbm2(u + 0.73, v + 0.19, 4, 3).mul_add(0.5, 0.5);
            let offset = (y * size + x) * 4;
            pixels[offset] = quantize_unit(coverage);
            pixels[offset + 1] = quantize_unit(density);
            pixels[offset + 2] = quantize_unit(cloud_type);
            pixels[offset + 3] = 255;
        }
    }
    RawTexture {
        width: CLOUD_WEATHER_SIZE,
        height: CLOUD_WEATHER_SIZE,
        format: RawTextureFormat::Rgba8Unorm,
        pixels,
    }
}

fn build_scatter_lut_texture() -> RawTexture {
    let size = CLOUD_SCATTER_LUT_SIZE as usize;
    let mut pixels = vec![0u8; size * size * 8];
    for y in 0..size {
        let optical_depth = (y as f32 + 0.5) / size as f32 * CLOUD_SCATTER_MAX_OPTICAL_DEPTH;
        for x in 0..size {
            let cos_theta = (x as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let value = scatter_lut_value(cos_theta, optical_depth);
            let bits = f32_to_f16_bits(value).to_le_bytes();
            let offset = (y * size + x) * 8;
            pixels[offset..offset + 2].copy_from_slice(&bits);
            pixels[offset + 2..offset + 4].copy_from_slice(&bits);
            pixels[offset + 4..offset + 6].copy_from_slice(&bits);
            pixels[offset + 6..offset + 8].copy_from_slice(&f32_to_f16_bits(1.0).to_le_bytes());
        }
    }
    RawTexture {
        width: CLOUD_SCATTER_LUT_SIZE,
        height: CLOUD_SCATTER_LUT_SIZE,
        format: RawTextureFormat::Rgba16Float,
        pixels,
    }
}

fn quantize_unit(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Pack an `f32` into IEEE-754 binary16 with round-to-nearest ties-away.
pub(crate) fn f32_to_f16_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32;
    let mantissa = bits & 0x007f_ffff;
    if exponent == 0xff {
        return sign | 0x7c00 | if mantissa != 0 { 0x0200 } else { 0 };
    }
    let biased = exponent - 127 + 15;
    if biased >= 0x1f {
        return sign | 0x7c00;
    }
    if biased <= 0 {
        if biased < -10 {
            return sign;
        }
        let shifted = (mantissa | 0x0080_0000) >> (14 - biased);
        return sign | shifted as u16;
    }
    let mut half = sign | ((biased as u16) << 10) | ((mantissa >> 13) as u16);
    if mantissa & 0x1000 != 0 {
        half = half.wrapping_add(1);
    }
    half
}

fn hash_u32(mut value: u32) -> u32 {
    value ^= value >> 16;
    value = value.wrapping_mul(0x7feb_352d);
    value ^= value >> 15;
    value = value.wrapping_mul(0x846c_a68b);
    value ^= value >> 16;
    value
}

fn hash3(x: i32, y: i32, z: i32) -> u32 {
    let mixed = (x as u32).wrapping_mul(0x8da6_b343)
        ^ (y as u32).wrapping_mul(0xd816_3841)
        ^ (z as u32).wrapping_mul(0xcb1a_b31f);
    hash_u32(mixed)
}

fn hash3_unit(x: i32, y: i32, z: i32, salt: u32) -> f32 {
    ((hash_u32(hash3(x, y, z).wrapping_add(salt)) >> 8) as f32) / 16_777_216.0
}

fn hash2(x: i32, y: i32) -> u32 {
    let mixed = (x as u32).wrapping_mul(0x8da6_b343) ^ (y as u32).wrapping_mul(0xd816_3841);
    hash_u32(mixed)
}

fn fade(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn wrap_index(index: i32, period: u32) -> i32 {
    index.rem_euclid(period as i32)
}

fn perlin_gradient(hash: u32, x: f32, y: f32, z: f32) -> f32 {
    let h = hash & 15;
    let u = if h < 8 { x } else { y };
    let v = if h < 4 {
        y
    } else if h == 12 || h == 14 {
        x
    } else {
        z
    };
    (if h & 1 == 0 { u } else { -u }) + (if h & 2 == 0 { v } else { -v })
}

/// Tileable 3D Perlin noise over one lattice cell period.
fn perlin3(position: [f32; 3], period: u32) -> f32 {
    let frequency = period as f32;
    let px = position[0] * frequency;
    let py = position[1] * frequency;
    let pz = position[2] * frequency;
    let x0 = px.floor() as i32;
    let y0 = py.floor() as i32;
    let z0 = pz.floor() as i32;
    let tx = fade(px - x0 as f32);
    let ty = fade(py - y0 as f32);
    let tz = fade(pz - z0 as f32);
    let corner = |dx: i32, dy: i32, dz: i32| -> f32 {
        let ix = wrap_index(x0 + dx, period);
        let iy = wrap_index(y0 + dy, period);
        let iz = wrap_index(z0 + dz, period);
        perlin_gradient(
            hash3(ix, iy, iz),
            px - (x0 + dx) as f32,
            py - (y0 + dy) as f32,
            pz - (z0 + dz) as f32,
        )
    };
    let x00 = lerp(corner(0, 0, 0), corner(1, 0, 0), tx);
    let x10 = lerp(corner(0, 1, 0), corner(1, 1, 0), tx);
    let x01 = lerp(corner(0, 0, 1), corner(1, 0, 1), tx);
    let x11 = lerp(corner(0, 1, 1), corner(1, 1, 1), tx);
    lerp(lerp(x00, x10, ty), lerp(x01, x11, ty), tz)
}

/// Fractal Perlin sum over `octaves` frequencies starting at `base_frequency`.
fn perlin_fbm(position: [f32; 3], base_frequency: u32, octaves: u32) -> f32 {
    let mut sum = 0.0;
    let mut amplitude = 1.0;
    let mut norm = 0.0;
    let mut frequency = base_frequency;
    for _ in 0..octaves {
        sum += perlin3(position, frequency) * amplitude;
        norm += amplitude;
        amplitude *= 0.5;
        frequency *= 2;
    }
    if norm > 0.0 { sum / norm } else { 0.0 }
}

/// Tileable 3D Worley noise returning the nearest-feature distance in [0, 1].
fn worley3(position: [f32; 3], period: u32) -> f32 {
    let frequency = period as f32;
    let px = position[0] * frequency;
    let py = position[1] * frequency;
    let pz = position[2] * frequency;
    let cx = px.floor() as i32;
    let cy = py.floor() as i32;
    let cz = pz.floor() as i32;
    let mut min_distance_sq = f32::MAX;
    for dz in -1..=1 {
        for dy in -1..=1 {
            for dx in -1..=1 {
                let cell_x = cx + dx;
                let cell_y = cy + dy;
                let cell_z = cz + dz;
                let wrapped_x = wrap_index(cell_x, period);
                let wrapped_y = wrap_index(cell_y, period);
                let wrapped_z = wrap_index(cell_z, period);
                let jitter_x = hash3_unit(wrapped_x, wrapped_y, wrapped_z, 0x9e37_79b9);
                let jitter_y = hash3_unit(wrapped_x, wrapped_y, wrapped_z, 0x85eb_ca6b);
                let jitter_z = hash3_unit(wrapped_x, wrapped_y, wrapped_z, 0xc2b2_ae35);
                let feature_x = cell_x as f32 + jitter_x;
                let feature_y = cell_y as f32 + jitter_y;
                let feature_z = cell_z as f32 + jitter_z;
                let ddx = px - feature_x;
                let ddy = py - feature_y;
                let ddz = pz - feature_z;
                let distance_sq = ddx * ddx + ddy * ddy + ddz * ddz;
                if distance_sq < min_distance_sq {
                    min_distance_sq = distance_sq;
                }
            }
        }
    }
    min_distance_sq.max(0.0).sqrt().clamp(0.0, 1.0)
}

fn perlin2(u: f32, v: f32, period: u32) -> f32 {
    let frequency = period as f32;
    let px = u * frequency;
    let py = v * frequency;
    let x0 = px.floor() as i32;
    let y0 = py.floor() as i32;
    let tx = fade(px - x0 as f32);
    let ty = fade(py - y0 as f32);
    let corner = |dx: i32, dy: i32| -> f32 {
        let ix = wrap_index(x0 + dx, period);
        let iy = wrap_index(y0 + dy, period);
        let hash = hash2(ix, iy);
        // Four unit gradients selected by two hash bits.
        let gx = if hash & 1 == 0 { 1.0 } else { -1.0 };
        let gy = if hash & 2 == 0 { 1.0 } else { -1.0 };
        gx * (px - (x0 + dx) as f32) + gy * (py - (y0 + dy) as f32)
    };
    let a = lerp(corner(0, 0), corner(1, 0), tx);
    let b = lerp(corner(0, 1), corner(1, 1), tx);
    lerp(a, b, ty)
}

fn perlin_fbm2(u: f32, v: f32, base_frequency: u32, octaves: u32) -> f32 {
    let mut sum = 0.0;
    let mut amplitude = 1.0;
    let mut norm = 0.0;
    let mut frequency = base_frequency;
    let mut offset_u = u;
    let mut offset_v = v;
    for _ in 0..octaves {
        sum += perlin2(offset_u, offset_v, frequency) * amplitude;
        norm += amplitude;
        amplitude *= 0.5;
        frequency *= 2;
        // Irrational offsets decorrelate octaves without breaking tiling.
        offset_u = (offset_u + 0.37).fract();
        offset_v = (offset_v + 0.61).fract();
    }
    if norm > 0.0 { sum / norm } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atlas_texel(texture: &RawTexture, x: u32, y: u32) -> [u8; 4] {
        let offset = ((y * texture.width + x) * 4) as usize;
        [
            texture.pixels[offset],
            texture.pixels[offset + 1],
            texture.pixels[offset + 2],
            texture.pixels[offset + 3],
        ]
    }

    #[test]
    fn noise_textures_have_expected_extents_and_formats() {
        let shape = shape_noise_texture();
        assert_eq!(
            (shape.width, shape.height, shape.format),
            (
                CLOUD_SHAPE_ATLAS_SIZE,
                CLOUD_SHAPE_ATLAS_SIZE,
                RawTextureFormat::Rgba8Unorm
            )
        );
        let detail = detail_noise_texture();
        assert_eq!(
            (detail.width, detail.height, detail.format),
            (
                CLOUD_DETAIL_ATLAS_WIDTH,
                CLOUD_DETAIL_ATLAS_HEIGHT,
                RawTextureFormat::Rgba8Unorm
            )
        );
        let weather = weather_texture();
        assert_eq!(
            (weather.width, weather.height, weather.format),
            (
                CLOUD_WEATHER_SIZE,
                CLOUD_WEATHER_SIZE,
                RawTextureFormat::Rgba8Unorm
            )
        );
        let lut = scatter_lut_texture();
        assert_eq!(
            (lut.width, lut.height, lut.format),
            (
                CLOUD_SCATTER_LUT_SIZE,
                CLOUD_SCATTER_LUT_SIZE,
                RawTextureFormat::Rgba16Float
            )
        );
    }

    #[test]
    fn shape_noise_is_deterministic_and_bounded() {
        let first = shape_noise_texture();
        let second = shape_noise_texture();
        assert!(std::ptr::eq(first, second), "OnceLock must cache the atlas");
        let sample = build_shape_noise_texture();
        assert_eq!(first.pixels, sample.pixels);
        let (min, max) = first
            .pixels
            .iter()
            .fold((u8::MAX, 0u8), |(min, max), value| {
                (min.min(*value), max.max(*value))
            });
        assert!(min < 64, "shape noise must contain dark values: {min}");
        assert!(max > 160, "shape noise must contain bright values: {max}");
    }

    #[test]
    fn atlas_borders_wrap_every_tile() {
        for texture in [shape_noise_texture(), detail_noise_texture()] {
            let tile_size = if texture.width == CLOUD_SHAPE_ATLAS_SIZE {
                CLOUD_SHAPE_NOISE_SIZE + 2
            } else {
                CLOUD_DETAIL_NOISE_SIZE + 2
            };
            let columns = texture.width / tile_size;
            let rows = texture.height / tile_size;
            for row in 0..rows {
                for column in 0..columns {
                    let origin_x = column * tile_size;
                    let origin_y = row * tile_size;
                    for i in 1..tile_size - 1 {
                        let left = atlas_texel(texture, origin_x, origin_y + i);
                        let wrapped_left =
                            atlas_texel(texture, origin_x + tile_size - 2, origin_y + i);
                        assert_eq!(left, wrapped_left, "left border must wrap");
                        let right = atlas_texel(texture, origin_x + tile_size - 1, origin_y + i);
                        let wrapped_right = atlas_texel(texture, origin_x + 1, origin_y + i);
                        assert_eq!(right, wrapped_right, "right border must wrap");
                        let top = atlas_texel(texture, origin_x + i, origin_y);
                        let wrapped_top =
                            atlas_texel(texture, origin_x + i, origin_y + tile_size - 2);
                        assert_eq!(top, wrapped_top, "top border must wrap");
                        let bottom = atlas_texel(texture, origin_x + i, origin_y + tile_size - 1);
                        let wrapped_bottom = atlas_texel(texture, origin_x + i, origin_y + 1);
                        assert_eq!(bottom, wrapped_bottom, "bottom border must wrap");
                    }
                }
            }
        }
    }

    #[test]
    fn noise_fields_tile_seamlessly() {
        for frequency in [4u32, 8, 16] {
            let a = perlin3([0.13, 0.71, 0.29], frequency);
            let b = perlin3([1.13, 0.71, 0.29], frequency);
            assert!((a - b).abs() < 1.0e-4, "perlin x wrap {a} vs {b}");
            let c = worley3([0.13, 0.71, 0.29], frequency);
            let d = worley3([0.13, 1.71, 0.29], frequency);
            assert!((c - d).abs() < 1.0e-4, "worley y wrap {c} vs {d}");
        }
        let a = perlin2(0.2, 0.4, 4);
        let b = perlin2(1.2, 0.4, 4);
        assert!((a - b).abs() < 1.0e-4, "2D perlin wrap {a} vs {b}");
    }

    #[test]
    fn scatter_lut_is_finite_and_decays_with_optical_depth() {
        for step in 0..16 {
            let cos_theta = -1.0 + step as f32 * 2.0 / 15.0;
            let mut previous = f32::INFINITY;
            for y in 0..32 {
                let depth = (y as f32 + 0.5) / 32.0 * CLOUD_SCATTER_MAX_OPTICAL_DEPTH;
                let value = scatter_lut_value(cos_theta, depth);
                assert!(value.is_finite(), "LUT value must be finite");
                assert!(value >= 0.0, "LUT value must be non-negative");
                assert!(
                    value <= previous + 1.0e-5,
                    "LUT must decay with depth at cos {cos_theta}: {value} > {previous}"
                );
                previous = value;
            }
        }
    }

    #[test]
    fn scatter_lut_favours_the_sun_lobe() {
        let forward = scatter_lut_value(1.0, 1.0);
        let back = scatter_lut_value(-1.0, 1.0);
        assert!(
            forward > back * 1.5,
            "forward scattering should exceed back scattering: {forward} vs {back}"
        );
    }

    #[test]
    fn half_float_packing_matches_reference_values() {
        assert_eq!(f32_to_f16_bits(0.0), 0);
        assert_eq!(f32_to_f16_bits(1.0), 0x3c00);
        assert_eq!(f32_to_f16_bits(0.5), 0x3800);
        assert_eq!(f32_to_f16_bits(2.0), 0x4000);
        assert_eq!(f32_to_f16_bits(-1.0), 0xbc00);
    }
}
