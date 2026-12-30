//! Deterministic Hillaire atmosphere lookup tables.
//!
//! The module generates two small lookup tables on the CPU so the renderer
//! needs no offline atmosphere assets and tests can lock the physical
//! behaviour:
//!
//! - A static transmittance LUT (`256x64`, `Rgba16Float`) mapping altitude and
//!   view zenith angle to the transmittance of the atmosphere. It feeds both the
//!   sky shader (sun disk attenuation) and the CPU helpers that tint clouds.
//! - A sky-view LUT (`192x108`, `Rgba16Float`) baked for one sun direction. It
//!   stores single-scattering sky radiance plus a compact multiple-scattering
//!   approximation for the upper hemisphere, parameterised by relative azimuth
//!   from the sun and view zenith angle.
//!
//! Mapping conventions are shared with `sky.slang`: `u` runs from zenith to
//! nadir for transmittance (or relative azimuth for the sky view) and the
//! vertical coordinate uses a square-root altitude distribution so the dense
//! lower atmosphere receives most of the texels.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use super::super::texture::{RawTexture, RawTextureFormat};
use super::cloud::f32_to_f16_bits;

/// Width of the transmittance LUT.
pub const ATMOSPHERE_TRANSMITTANCE_WIDTH: u32 = 256;
/// Height of the transmittance LUT.
pub const ATMOSPHERE_TRANSMITTANCE_HEIGHT: u32 = 64;
/// Width of the sky-view LUT.
pub const ATMOSPHERE_SKY_VIEW_WIDTH: u32 = 192;
/// Height of the sky-view LUT.
pub const ATMOSPHERE_SKY_VIEW_HEIGHT: u32 = 108;

/// Reserved GPU texture cache IDs for the atmosphere LUTs.
pub const ATMOSPHERE_TRANSMITTANCE_ASSET_ID: u64 = u64::MAX - 14;
pub const ATMOSPHERE_SKY_VIEW_ASSET_ID: u64 = u64::MAX - 15;

/// Default angular size of one sky-view elevation bucket in degrees.
pub const SKY_VIEW_ELEVATION_STEP_DEGREES: f32 = 2.0;
/// Default number of baked sky-view LUTs kept by [`SkyViewLutCache`].
pub const SKY_VIEW_CACHE_CAPACITY: usize = 8;
/// Default minimum interval between two sky-view rebakes.
pub const SKY_VIEW_REBAKE_INTERVAL_MS: u64 = 250;

/// Default atmospheric scattering parameters (Earth-like values in SI units).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AtmosphereParameters {
    /// Planet surface radius in metres.
    pub planet_radius: f32,
    /// Height of the atmosphere above the surface in metres.
    pub atmosphere_height: f32,
    /// Rayleigh scattering coefficient per metre for red, green and blue.
    pub rayleigh_scattering: [f32; 3],
    /// Rayleigh scale height in metres.
    pub rayleigh_scale_height: f32,
    /// Mie scattering coefficient per metre.
    pub mie_scattering: f32,
    /// Mie absorption coefficient per metre.
    pub mie_absorption: f32,
    /// Mie scale height in metres.
    pub mie_scale_height: f32,
    /// Mie phase function anisotropy in (-1, 1).
    pub mie_phase_g: f32,
    /// Ozone absorption coefficient per metre for red, green and blue.
    pub ozone_absorption: [f32; 3],
    /// Altitude of the ozone layer centre in metres.
    pub ozone_center_altitude: f32,
    /// Half-width of the ozone layer tent profile in metres.
    pub ozone_half_width: f32,
    /// Ground albedo used by the multiple-scattering approximation.
    pub ground_albedo: f32,
}

impl Default for AtmosphereParameters {
    fn default() -> Self {
        Self {
            planet_radius: 6_360_000.0,
            atmosphere_height: 100_000.0,
            rayleigh_scattering: [5.802e-6, 13.558e-6, 33.1e-6],
            rayleigh_scale_height: 8000.0,
            mie_scattering: 3.996e-6,
            mie_absorption: 4.40e-6,
            mie_scale_height: 1200.0,
            mie_phase_g: 0.8,
            ozone_absorption: [0.650e-6, 1.881e-6, 0.085e-6],
            ozone_center_altitude: 25_000.0,
            ozone_half_width: 15_000.0,
            ground_albedo: 0.3,
        }
    }
}

static TRANSMITTANCE_TEXTURE: OnceLock<RawTexture> = OnceLock::new();

/// Cached static transmittance LUT (`Rgba16Float`).
pub fn transmittance_texture() -> &'static RawTexture {
    TRANSMITTANCE_TEXTURE.get_or_init(build_transmittance_texture)
}

/// Build the sky-view LUT for one sun direction.
///
/// `sun_direction` points from the scene toward the sun and is normalised
/// internally. The camera is assumed to sit at ground level, matching the
/// preview and the sky shader's altitude lookup.
pub fn sky_view_texture(params: &AtmosphereParameters, sun_direction: [f32; 3]) -> RawTexture {
    let sun = normalize3(sun_direction).unwrap_or([0.0, 0.0, 1.0]);
    let transmittance = TransmittanceTable::from_texture(transmittance_texture());
    let sun_zenith = sun[2].clamp(-1.0, 1.0).acos();
    let local_sun = [sun_zenith.sin(), 0.0, sun_zenith.cos()];
    let width = ATMOSPHERE_SKY_VIEW_WIDTH as usize;
    let height = ATMOSPHERE_SKY_VIEW_HEIGHT as usize;
    let mut pixels = vec![0u8; width * height * 8];
    let half_pi = std::f32::consts::FRAC_PI_2;
    for y in 0..height {
        let v = (y as f32 + 0.5) / height as f32;
        let theta = v * half_pi;
        for x in 0..width {
            let u = (x as f32 + 0.5) / width as f32;
            let phi = (u * 2.0 - 1.0) * std::f32::consts::PI;
            let direction = [
                theta.sin() * phi.cos(),
                theta.sin() * phi.sin(),
                theta.cos(),
            ];
            let radiance = integrate_sky_view(params, &transmittance, direction, local_sun, 0.0);
            let offset = (y * width + x) * 8;
            for channel in 0..3 {
                let bits = f32_to_f16_bits(radiance[channel].max(0.0)).to_le_bytes();
                pixels[offset + channel * 2..offset + channel * 2 + 2].copy_from_slice(&bits);
            }
            pixels[offset + 6..offset + 8].copy_from_slice(&f32_to_f16_bits(1.0).to_le_bytes());
        }
    }
    RawTexture {
        width: ATMOSPHERE_SKY_VIEW_WIDTH,
        height: ATMOSPHERE_SKY_VIEW_HEIGHT,
        format: RawTextureFormat::Rgba16Float,
        pixels,
    }
}

/// Transmittance from `altitude` toward `sun_direction`, sampled from the
/// transmittance LUT. `altitude` is clamped to the atmosphere.
pub fn sun_transmittance(
    params: &AtmosphereParameters,
    altitude: f32,
    sun_direction: [f32; 3],
) -> [f32; 3] {
    let sun = normalize3(sun_direction).unwrap_or([0.0, 0.0, 1.0]);
    sample_transmittance_texture(transmittance_texture(), params, altitude, sun[2])
}

/// Cosine-weighted average upper-hemisphere radiance of a sky-view LUT.
///
/// This is the diffuse irradiance divided by pi, i.e. the quantity a Lambertian
/// surface multiplies by its albedo. It is used as the ambient colour reaching
/// volumetric clouds so cloud shading follows the generated sky.
pub fn sky_irradiance(sky_view: &RawTexture) -> [f32; 3] {
    if sky_view.width == 0 || sky_view.height == 0 {
        return [0.0, 0.0, 0.0];
    }
    let width = sky_view.width;
    let height = sky_view.height;
    let half_pi = std::f32::consts::FRAC_PI_2;
    let mut sum = [0.0f32; 3];
    let mut weight_sum = 0.0f32;
    for y in 0..height {
        let theta = (y as f32 + 0.5) / height as f32 * half_pi;
        let sin_theta = theta.sin();
        let weight = theta.cos() * sin_theta;
        for x in 0..width {
            let texel = read_texel(sky_view, x, y);
            for channel in 0..3 {
                sum[channel] += texel[channel] * weight;
            }
            weight_sum += weight;
        }
    }
    if weight_sum <= 0.0 {
        return [0.0, 0.0, 0.0];
    }
    [
        sum[0] / weight_sum,
        sum[1] / weight_sum,
        sum[2] / weight_sum,
    ]
}

/// Elevation in degrees of a direction pointing toward the sun.
pub fn sun_elevation_degrees(sun_direction: [f32; 3]) -> f32 {
    let sun = normalize3(sun_direction).unwrap_or([0.0, 0.0, 1.0]);
    sun[2].clamp(-1.0, 1.0).asin().to_degrees()
}

/// Direction pointing toward the sun from elevation and azimuth in degrees.
///
/// Azimuth is measured from +X toward +Y and elevation above the XY plane,
/// matching the Z-up scene convention.
pub fn sun_direction_from_angles(elevation_degrees: f32, azimuth_degrees: f32) -> [f32; 3] {
    let elevation = elevation_degrees.to_radians();
    let azimuth = azimuth_degrees.to_radians();
    let horizontal = elevation.cos();
    [
        horizontal * azimuth.cos(),
        horizontal * azimuth.sin(),
        elevation.sin(),
    ]
}

/// Quantised sun elevation key for a baked sky-view LUT.
///
/// The LUT is parameterised by sun-relative azimuth, so it only depends on the
/// solar elevation; the azimuth component of the sun direction is ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SkyViewKey {
    bucket: i32,
}

impl SkyViewKey {
    /// Quantise a sun direction into an elevation bucket.
    pub fn from_sun_direction(sun_direction: [f32; 3], step_degrees: f32) -> Self {
        let step = if step_degrees.is_finite() && step_degrees > 0.0 {
            step_degrees
        } else {
            SKY_VIEW_ELEVATION_STEP_DEGREES
        };
        let elevation = sun_elevation_degrees(sun_direction);
        Self {
            bucket: (elevation / step).floor() as i32,
        }
    }

    /// Bucket index, increasing with solar elevation.
    pub fn bucket(self) -> i32 {
        self.bucket
    }
}

/// One baked sky-view LUT kept by [`SkyViewLutCache`].
#[derive(Debug, Clone)]
pub struct SkyViewEntry {
    /// Elevation bucket this LUT was baked for.
    pub key: SkyViewKey,
    /// Solar elevation used to bake the LUT, in degrees.
    pub elevation_degrees: f32,
    /// Baked sky radiance lookup table.
    pub texture: RawTexture,
    /// Upper-hemisphere cosine-weighted irradiance of the baked sky.
    pub irradiance: [f32; 3],
}

/// Result of requesting a sky-view LUT from [`SkyViewLutCache`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkyViewDecision {
    /// The requested bucket was already cached; no GPU upload needed.
    Hit(usize),
    /// A new bucket was baked and inserted at this entry index.
    Baked(usize),
    /// A new bucket was requested but rebaking is throttled; reuse the entry
    /// with the closest elevation until the next request is allowed to bake.
    Throttled(usize),
}

/// Bounded LRU cache of sky-view LUTs quantised by solar elevation.
///
/// Baking a 192x108 sky-view LUT costs tens of milliseconds, so runtime sun
/// changes rebake only when the elevation crosses a bucket boundary and at
/// most once per [`Self::min_interval`]. Entries are ordered from least to
/// most recently used.
#[derive(Debug)]
pub struct SkyViewLutCache {
    entries: Vec<SkyViewEntry>,
    capacity: usize,
    step_degrees: f32,
    min_interval: Duration,
    last_bake: Option<Instant>,
    bakes: u64,
}

impl Default for SkyViewLutCache {
    fn default() -> Self {
        Self::new(
            SKY_VIEW_CACHE_CAPACITY,
            SKY_VIEW_ELEVATION_STEP_DEGREES,
            Duration::from_millis(SKY_VIEW_REBAKE_INTERVAL_MS),
        )
    }
}

impl SkyViewLutCache {
    /// Create a cache with an explicit capacity, elevation step and rebake
    /// throttle interval.
    pub fn new(capacity: usize, step_degrees: f32, min_interval: Duration) -> Self {
        Self {
            entries: Vec::new(),
            capacity: capacity.max(1),
            step_degrees: if step_degrees.is_finite() && step_degrees > 0.0 {
                step_degrees
            } else {
                SKY_VIEW_ELEVATION_STEP_DEGREES
            },
            min_interval,
            last_bake: None,
            bakes: 0,
        }
    }

    /// Elevation bucket step in degrees.
    pub fn step_degrees(&self) -> f32 {
        self.step_degrees
    }

    /// Number of cached entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the cache holds no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Total number of LUT bakes performed so far.
    pub fn bake_count(&self) -> u64 {
        self.bakes
    }

    /// Entry at `index`, if it exists.
    pub fn entry(&self, index: usize) -> Option<&SkyViewEntry> {
        self.entries.get(index)
    }

    /// Look up or bake the sky-view LUT for `sun_direction` at time `now`.
    ///
    /// A cached bucket is moved to the most-recently-used position. A new
    /// bucket is baked for the bucket's centre elevation when the cache is
    /// empty or the throttle interval has elapsed; otherwise the closest
    /// cached elevation is returned and the caller should retry next frame.
    pub fn request(
        &mut self,
        params: &AtmosphereParameters,
        sun_direction: [f32; 3],
        now: Instant,
    ) -> SkyViewDecision {
        let key = SkyViewKey::from_sun_direction(sun_direction, self.step_degrees);
        if let Some(position) = self.entries.iter().position(|entry| entry.key == key) {
            let entry = self.entries.remove(position);
            self.entries.push(entry);
            return SkyViewDecision::Hit(self.entries.len() - 1);
        }
        let target_elevation = ((key.bucket as f32 + 0.5) * self.step_degrees).clamp(-90.0, 90.0);
        let throttle_elapsed = self
            .last_bake
            .is_none_or(|last| now.saturating_duration_since(last) >= self.min_interval);
        if self.entries.is_empty() || throttle_elapsed {
            let texture =
                sky_view_texture(params, sun_direction_from_angles(target_elevation, 0.0));
            let irradiance = sky_irradiance(&texture);
            if self.entries.len() >= self.capacity {
                self.entries.remove(0);
            }
            self.entries.push(SkyViewEntry {
                key,
                elevation_degrees: target_elevation,
                texture,
                irradiance,
            });
            self.last_bake = Some(now);
            self.bakes += 1;
            return SkyViewDecision::Baked(self.entries.len() - 1);
        }
        let closest = self
            .entries
            .iter()
            .enumerate()
            .min_by(|(_, left), (_, right)| {
                let left_distance = (left.elevation_degrees - target_elevation).abs();
                let right_distance = (right.elevation_degrees - target_elevation).abs();
                left_distance.total_cmp(&right_distance)
            })
            .map(|(index, _)| index)
            .unwrap_or(0);
        SkyViewDecision::Throttled(closest)
    }
}

fn build_transmittance_texture() -> RawTexture {
    let params = AtmosphereParameters::default();
    let width = ATMOSPHERE_TRANSMITTANCE_WIDTH as usize;
    let height = ATMOSPHERE_TRANSMITTANCE_HEIGHT as usize;
    let mut pixels = vec![0u8; width * height * 8];
    for y in 0..height {
        let v = (y as f32 + 0.5) / height as f32;
        let altitude = v * v * params.atmosphere_height;
        for x in 0..width {
            let u = (x as f32 + 0.5) / width as f32;
            let theta = u * std::f32::consts::PI;
            let direction = [theta.sin(), 0.0, theta.cos()];
            let transmittance = integrate_transmittance(&params, altitude, direction);
            let offset = (y * width + x) * 8;
            for channel in 0..3 {
                let bits = f32_to_f16_bits(transmittance[channel].clamp(0.0, 1.0)).to_le_bytes();
                pixels[offset + channel * 2..offset + channel * 2 + 2].copy_from_slice(&bits);
            }
            pixels[offset + 6..offset + 8].copy_from_slice(&f32_to_f16_bits(1.0).to_le_bytes());
        }
    }
    RawTexture {
        width: ATMOSPHERE_TRANSMITTANCE_WIDTH,
        height: ATMOSPHERE_TRANSMITTANCE_HEIGHT,
        format: RawTextureFormat::Rgba16Float,
        pixels,
    }
}

/// Integrate the atmosphere transmittance from an altitude along a local
/// direction. Directions below the horizon integrate down to the ground.
fn integrate_transmittance(
    params: &AtmosphereParameters,
    altitude: f32,
    direction: [f32; 3],
) -> [f32; 3] {
    // A ray pointing below the local horizon is blocked by the planet: the
    // light source is occluded, not merely attenuated. Without this the LUT
    // returned a short near-unit transmittance to the ground, which left the
    // sun disk and the baked sky lit after sunset.
    if direction[2] < 0.0 {
        return [0.0, 0.0, 0.0];
    }
    let radius = params.planet_radius + altitude.max(0.0);
    let origin = [0.0, 0.0, radius];
    let top = params.planet_radius + params.atmosphere_height;
    let Some(t_top) = ray_sphere_far(origin, direction, top) else {
        return [0.0, 0.0, 0.0];
    };
    let t_ground = ray_sphere_near(origin, direction, params.planet_radius).filter(|&t| t > 0.0);
    let t_max = t_ground.map_or(t_top, |ground| ground.min(t_top));
    if !t_max.is_finite() || t_max <= 0.0 {
        return [1.0, 1.0, 1.0];
    }
    const STEPS: usize = 48;
    let mut depth = [0.0f32; 3];
    for index in 0..STEPS {
        let s = (index as f32 + 0.5) / STEPS as f32;
        let t = t_max * s * s;
        let dt = t_max * 2.0 * s / STEPS as f32;
        let position = [
            origin[0] + direction[0] * t,
            origin[1] + direction[1] * t,
            origin[2] + direction[2] * t,
        ];
        let sample_altitude = (vector_length(position) - params.planet_radius).max(0.0);
        let extinction = extinction_at(params, sample_altitude);
        for channel in 0..3 {
            depth[channel] += extinction[channel] * dt;
        }
    }
    [(-depth[0]).exp(), (-depth[1]).exp(), (-depth[2]).exp()]
}

/// Integrate single-scattering sky radiance along one view ray.
fn integrate_sky_view(
    params: &AtmosphereParameters,
    transmittance: &TransmittanceTable,
    direction: [f32; 3],
    sun_direction: [f32; 3],
    altitude: f32,
) -> [f32; 3] {
    let radius = params.planet_radius + altitude.max(0.0);
    let origin = [0.0, 0.0, radius];
    let top = params.planet_radius + params.atmosphere_height;
    let Some(t_top) = ray_sphere_far(origin, direction, top) else {
        return [0.0, 0.0, 0.0];
    };
    let t_ground = ray_sphere_near(origin, direction, params.planet_radius).filter(|&t| t > 0.0);
    let t_max = t_ground.map_or(t_top, |ground| ground.min(t_top));
    if !t_max.is_finite() || t_max <= 0.0 {
        return [0.0, 0.0, 0.0];
    }
    let cos_theta = dot3(direction, sun_direction).clamp(-1.0, 1.0);
    let rayleigh_phase = rayleigh_phase(cos_theta);
    let mie_phase = mie_phase(cos_theta, params.mie_phase_g);
    let isotropic_phase = 1.0 / (4.0 * std::f32::consts::PI);
    const STEPS: usize = 24;
    let mut view_transmittance = [1.0f32; 3];
    let mut radiance = [0.0f32; 3];
    for index in 0..STEPS {
        let s = (index as f32 + 0.5) / STEPS as f32;
        let t = t_max * s * s;
        let dt = t_max * 2.0 * s / STEPS as f32;
        let position = [
            origin[0] + direction[0] * t,
            origin[1] + direction[1] * t,
            origin[2] + direction[2] * t,
        ];
        let length = vector_length(position).max(1.0);
        let up = [
            position[0] / length,
            position[1] / length,
            position[2] / length,
        ];
        let sample_altitude = (length - params.planet_radius).max(0.0);
        let cos_sun_zenith = dot3(up, sun_direction).clamp(-1.0, 1.0);
        let sun_transmittance =
            sample_transmittance_table(transmittance, params, sample_altitude, cos_sun_zenith);
        let rayleigh_density = (-sample_altitude / params.rayleigh_scale_height).exp();
        let mie_density = (-sample_altitude / params.mie_scale_height).exp();
        let extinction = extinction_at(params, sample_altitude);
        // Luminance of the sun transmittance drives the compact multi-scatter
        // approximation: each scaled octave widens the sky glow without an
        // extra LUT.
        let sun_luma = (sun_transmittance[0] * 0.2126
            + sun_transmittance[1] * 0.7152
            + sun_transmittance[2] * 0.0722)
            .max(0.0);
        let luma_root = sun_luma.sqrt();
        let multi_scatter = 0.5 * luma_root + 0.25 * luma_root.sqrt();
        for channel in 0..3 {
            let rayleigh = params.rayleigh_scattering[channel] * rayleigh_density;
            let mie = params.mie_scattering * mie_density;
            let scattering = rayleigh * rayleigh_phase + mie * mie_phase;
            let multi = (rayleigh + mie) * multi_scatter * isotropic_phase * 0.5;
            let source = scattering + multi;
            let contribution =
                view_transmittance[channel] * sun_transmittance[channel] * source * dt;
            radiance[channel] += contribution;
            view_transmittance[channel] *= (-extinction[channel] * dt).exp();
        }
    }
    if radiance.iter().all(|value| value.is_finite()) {
        [
            radiance[0].max(0.0),
            radiance[1].max(0.0),
            radiance[2].max(0.0),
        ]
    } else {
        [0.0, 0.0, 0.0]
    }
}

/// Extinction coefficient per metre at `altitude`.
fn extinction_at(params: &AtmosphereParameters, altitude: f32) -> [f32; 3] {
    let rayleigh_density = (-altitude / params.rayleigh_scale_height).exp();
    let mie_density = (-altitude / params.mie_scale_height).exp();
    let ozone_density = ozone_density(params, altitude);
    let mie_extinction = params.mie_scattering + params.mie_absorption;
    [
        params.rayleigh_scattering[0] * rayleigh_density
            + mie_extinction * mie_density
            + params.ozone_absorption[0] * ozone_density,
        params.rayleigh_scattering[1] * rayleigh_density
            + mie_extinction * mie_density
            + params.ozone_absorption[1] * ozone_density,
        params.rayleigh_scattering[2] * rayleigh_density
            + mie_extinction * mie_density
            + params.ozone_absorption[2] * ozone_density,
    ]
}

fn ozone_density(params: &AtmosphereParameters, altitude: f32) -> f32 {
    if params.ozone_half_width <= 0.0 {
        return 0.0;
    }
    let distance = (altitude - params.ozone_center_altitude).abs();
    (1.0 - distance / params.ozone_half_width).max(0.0)
}

fn rayleigh_phase(cos_theta: f32) -> f32 {
    3.0 / (16.0 * std::f32::consts::PI) * (1.0 + cos_theta * cos_theta)
}

fn mie_phase(cos_theta: f32, g: f32) -> f32 {
    let g2 = g * g;
    let denominator = (1.0 + g2 - 2.0 * g * cos_theta).max(1.0e-4);
    (1.0 - g2) / (4.0 * std::f32::consts::PI * denominator * denominator.sqrt())
}

fn sample_transmittance_texture(
    texture: &RawTexture,
    params: &AtmosphereParameters,
    altitude: f32,
    cos_zenith: f32,
) -> [f32; 3] {
    let normalized_altitude = (altitude / params.atmosphere_height).clamp(0.0, 1.0);
    let v = normalized_altitude.sqrt();
    let theta = cos_zenith.clamp(-1.0, 1.0).acos();
    let u = theta / std::f32::consts::PI;
    sample_bilinear(texture, u, v)
}

/// Decoded f32 copy of the transmittance LUT used by the sky-view integration.
/// Sampling the table directly avoids four half-float decodes per raymarch step.
struct TransmittanceTable {
    width: u32,
    height: u32,
    samples: Vec<[f32; 3]>,
}

impl TransmittanceTable {
    fn from_texture(texture: &RawTexture) -> Self {
        let mut samples = Vec::with_capacity((texture.width * texture.height) as usize);
        for y in 0..texture.height {
            for x in 0..texture.width {
                samples.push(read_texel(texture, x, y));
            }
        }
        Self {
            width: texture.width,
            height: texture.height,
            samples,
        }
    }

    fn sample_bilinear(&self, u: f32, v: f32) -> [f32; 3] {
        if self.width == 0 || self.height == 0 {
            return [0.0, 0.0, 0.0];
        }
        let x = u.clamp(0.0, 1.0) * self.width as f32 - 0.5;
        let y = v.clamp(0.0, 1.0) * self.height as f32 - 0.5;
        let x0 = x.floor() as i32;
        let y0 = y.floor() as i32;
        let fx = x - x0 as f32;
        let fy = y - y0 as f32;
        let clamp_x = |value: i32| value.clamp(0, self.width as i32 - 1) as usize;
        let clamp_y = |value: i32| value.clamp(0, self.height as i32 - 1) as usize;
        let read = |x: usize, y: usize| self.samples[y * self.width as usize + x];
        let a = read(clamp_x(x0), clamp_y(y0));
        let b = read(clamp_x(x0 + 1), clamp_y(y0));
        let c = read(clamp_x(x0), clamp_y(y0 + 1));
        let d = read(clamp_x(x0 + 1), clamp_y(y0 + 1));
        let mut result = [0.0f32; 3];
        for channel in 0..3 {
            let top = a[channel] + (b[channel] - a[channel]) * fx;
            let bottom = c[channel] + (d[channel] - c[channel]) * fx;
            result[channel] = top + (bottom - top) * fy;
        }
        result
    }
}

fn sample_transmittance_table(
    table: &TransmittanceTable,
    params: &AtmosphereParameters,
    altitude: f32,
    cos_zenith: f32,
) -> [f32; 3] {
    let normalized_altitude = (altitude / params.atmosphere_height).clamp(0.0, 1.0);
    let v = normalized_altitude.sqrt();
    let theta = cos_zenith.clamp(-1.0, 1.0).acos();
    let u = theta / std::f32::consts::PI;
    table.sample_bilinear(u, v)
}

fn sample_bilinear(texture: &RawTexture, u: f32, v: f32) -> [f32; 3] {
    if texture.width == 0 || texture.height == 0 {
        return [0.0, 0.0, 0.0];
    }
    let x = u.clamp(0.0, 1.0) * texture.width as f32 - 0.5;
    let y = v.clamp(0.0, 1.0) * texture.height as f32 - 0.5;
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let clamp_x = |value: i32| value.clamp(0, texture.width as i32 - 1) as u32;
    let clamp_y = |value: i32| value.clamp(0, texture.height as i32 - 1) as u32;
    let a = read_texel(texture, clamp_x(x0), clamp_y(y0));
    let b = read_texel(texture, clamp_x(x0 + 1), clamp_y(y0));
    let c = read_texel(texture, clamp_x(x0), clamp_y(y0 + 1));
    let d = read_texel(texture, clamp_x(x0 + 1), clamp_y(y0 + 1));
    let mut result = [0.0f32; 3];
    for channel in 0..3 {
        let top = a[channel] + (b[channel] - a[channel]) * fx;
        let bottom = c[channel] + (d[channel] - c[channel]) * fx;
        result[channel] = top + (bottom - top) * fy;
    }
    result
}

fn read_texel(texture: &RawTexture, x: u32, y: u32) -> [f32; 3] {
    let offset = ((y * texture.width + x) * 8) as usize;
    if offset + 6 > texture.pixels.len() {
        return [0.0, 0.0, 0.0];
    }
    [
        f16_bits_to_f32(u16::from_le_bytes([
            texture.pixels[offset],
            texture.pixels[offset + 1],
        ])),
        f16_bits_to_f32(u16::from_le_bytes([
            texture.pixels[offset + 2],
            texture.pixels[offset + 3],
        ])),
        f16_bits_to_f32(u16::from_le_bytes([
            texture.pixels[offset + 4],
            texture.pixels[offset + 5],
        ])),
    ]
}

/// Decode an IEEE-754 binary16 bit pattern into `f32`.
pub(crate) fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) & 1) as u32;
    let exponent = ((bits >> 10) & 0x1f) as u32;
    let mantissa = (bits & 0x03ff) as u32;
    let value = if exponent == 0 {
        if mantissa == 0 {
            0.0
        } else {
            // Subnormal half float.
            (mantissa as f32) * 2.0f32.powi(-24)
        }
    } else if exponent == 0x1f {
        if mantissa == 0 {
            f32::INFINITY
        } else {
            f32::NAN
        }
    } else {
        let exponent = exponent as i32 - 15 + 127;
        f32::from_bits(((exponent as u32) << 23) | (mantissa << 13))
    };
    if sign != 0 { -value } else { value }
}

/// Distance to the far intersection of a ray from the sphere centre offset.
fn ray_sphere_far(origin: [f32; 3], direction: [f32; 3], radius: f32) -> Option<f32> {
    let b = dot3(origin, direction);
    let c = dot3(origin, origin) - radius * radius;
    let discriminant = b * b - c;
    if discriminant < 0.0 {
        return None;
    }
    let root = discriminant.sqrt();
    let t = -b + root;
    (t > 0.0).then_some(t)
}

/// Distance to the near intersection with the ground sphere, if any.
fn ray_sphere_near(origin: [f32; 3], direction: [f32; 3], radius: f32) -> Option<f32> {
    let b = dot3(origin, direction);
    let c = dot3(origin, origin) - radius * radius;
    let discriminant = b * b - c;
    if discriminant < 0.0 {
        return None;
    }
    let t = -b - discriminant.sqrt();
    (t > 0.0).then_some(t)
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn vector_length(value: [f32; 3]) -> f32 {
    dot3(value, value).max(0.0).sqrt()
}

fn normalize3(value: [f32; 3]) -> Option<[f32; 3]> {
    if !value.iter().all(|component| component.is_finite()) {
        return None;
    }
    let length = vector_length(value);
    if length <= 1.0e-8 {
        return None;
    }
    Some([value[0] / length, value[1] / length, value[2] / length])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_lut(texture: &RawTexture, u: f32, v: f32) -> [f32; 3] {
        sample_bilinear(texture, u, v)
    }

    #[test]
    fn luts_have_expected_extents_and_formats() {
        let transmittance = transmittance_texture();
        assert_eq!(
            (
                transmittance.width,
                transmittance.height,
                transmittance.format
            ),
            (
                ATMOSPHERE_TRANSMITTANCE_WIDTH,
                ATMOSPHERE_TRANSMITTANCE_HEIGHT,
                RawTextureFormat::Rgba16Float
            )
        );
        let sky_view = sky_view_texture(&AtmosphereParameters::default(), [0.4, 0.8, 0.6]);
        assert_eq!(
            (sky_view.width, sky_view.height, sky_view.format),
            (
                ATMOSPHERE_SKY_VIEW_WIDTH,
                ATMOSPHERE_SKY_VIEW_HEIGHT,
                RawTextureFormat::Rgba16Float
            )
        );
    }

    #[test]
    fn transmittance_is_high_overhead_and_decays_toward_the_horizon() {
        let params = AtmosphereParameters::default();
        let overhead = sun_transmittance(&params, 0.0, [0.0, 0.0, 1.0]);
        let horizon = sun_transmittance(&params, 0.0, [1.0, 0.0, 0.0]);
        for channel in 0..3 {
            assert!(
                overhead[channel].is_finite() && (0.0..=1.0).contains(&overhead[channel]),
                "overhead transmittance must be finite in [0, 1]: {overhead:?}"
            );
            assert!(
                horizon[channel] < overhead[channel],
                "horizon transmittance must be lower: {horizon:?} vs {overhead:?}"
            );
        }
        // Rayleigh scattering removes more blue than red along a long path.
        assert!(horizon[0] > horizon[2], "horizon should warm: {horizon:?}");
        // The planet occludes the sun once it drops below the local horizon.
        let below = sun_transmittance(&params, 0.0, [1.0, 0.0, -0.5]);
        assert_eq!(below, [0.0, 0.0, 0.0]);
    }

    #[test]
    fn sky_view_is_blue_and_finite() {
        let params = AtmosphereParameters::default();
        let sky_view = sky_view_texture(&params, [0.4, 0.8, 0.6]);
        for y in 0..sky_view.height {
            for x in 0..sky_view.width {
                let texel = read_texel(&sky_view, x, y);
                for channel in texel {
                    assert!(channel.is_finite() && channel >= 0.0, "sky texel {texel:?}");
                }
            }
        }
        // Zenith texel (v near 0) should be brighter in blue than in red.
        let zenith = sample_lut(&sky_view, 0.5, 0.02);
        assert!(
            zenith[2] > zenith[0],
            "clear zenith should be blue: {zenith:?}"
        );
        let irradiance = sky_irradiance(&sky_view);
        assert!(
            irradiance
                .iter()
                .all(|value| value.is_finite() && *value > 0.0),
            "irradiance must be finite and positive: {irradiance:?}"
        );
    }

    #[test]
    fn low_sun_warms_the_sky() {
        let params = AtmosphereParameters::default();
        let high = sky_irradiance(&sky_view_texture(&params, [0.2, 0.4, 0.9]));
        let low = sky_irradiance(&sky_view_texture(&params, [0.95, 0.2, 0.12]));
        let high_ratio = high[0] / high[2].max(1.0e-6);
        let low_ratio = low[0] / low[2].max(1.0e-6);
        assert!(
            low_ratio > high_ratio,
            "low sun should be redder: {low_ratio} vs {high_ratio}"
        );
    }

    #[test]
    fn half_float_decode_matches_reference_values() {
        assert_eq!(f16_bits_to_f32(0x0000), 0.0);
        assert_eq!(f16_bits_to_f32(0x3c00), 1.0);
        assert_eq!(f16_bits_to_f32(0x3800), 0.5);
        assert_eq!(f16_bits_to_f32(0x4000), 2.0);
        assert_eq!(f16_bits_to_f32(0xbc00), -1.0);
    }

    #[test]
    fn sun_angles_round_trip_the_legacy_preview_sun() {
        let legacy = normalize3([0.4, 0.8, 0.6]).unwrap();
        let elevation = sun_elevation_degrees(legacy);
        let azimuth = legacy[1].atan2(legacy[0]).to_degrees();
        assert!((elevation - 33.86).abs() < 0.05, "elevation {elevation}");
        assert!((azimuth - 63.43).abs() < 0.05, "azimuth {azimuth}");
        let rebuilt = sun_direction_from_angles(elevation, azimuth);
        for channel in 0..3 {
            assert!(
                (rebuilt[channel] - legacy[channel]).abs() < 1.0e-5,
                "channel {channel}: {rebuilt:?} vs {legacy:?}"
            );
        }
    }

    #[test]
    fn sky_view_cache_quantises_elevation_and_ignores_azimuth() {
        let params = AtmosphereParameters::default();
        let mut cache = SkyViewLutCache::new(4, 2.0, Duration::ZERO);
        let now = Instant::now();
        let first = sun_direction_from_angles(33.0, 20.0);
        let SkyViewDecision::Baked(index) = cache.request(&params, first, now) else {
            panic!("empty cache must bake the first entry");
        };
        assert_eq!(index, 0);
        assert_eq!(cache.bake_count(), 1);
        assert_eq!(cache.len(), 1);

        // Same elevation bucket with a different azimuth and slightly different
        // elevation still hits the cached LUT.
        let same_bucket = sun_direction_from_angles(33.9, 250.0);
        assert_eq!(
            cache.request(&params, same_bucket, now),
            SkyViewDecision::Hit(0)
        );
        assert_eq!(cache.bake_count(), 1);

        let next_bucket = sun_direction_from_angles(50.0, 20.0);
        let SkyViewDecision::Baked(index) = cache.request(&params, next_bucket, now) else {
            panic!("a new elevation bucket must bake");
        };
        assert_eq!(index, 1);
        assert_eq!(cache.bake_count(), 2);
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn sky_view_cache_throttles_rebakes_and_falls_back_to_closest() {
        let params = AtmosphereParameters::default();
        let mut cache = SkyViewLutCache::new(4, 2.0, Duration::from_millis(250));
        let start = Instant::now();
        let low = sun_direction_from_angles(10.0, 0.0);
        let high = sun_direction_from_angles(80.0, 0.0);
        assert_eq!(
            cache.request(&params, low, start),
            SkyViewDecision::Baked(0)
        );

        let throttled = cache.request(&params, high, start + Duration::from_millis(50));
        assert_eq!(throttled, SkyViewDecision::Throttled(0));
        assert_eq!(cache.bake_count(), 1);
        assert_eq!(cache.len(), 1);

        let rebaked = cache.request(&params, high, start + Duration::from_millis(300));
        assert_eq!(rebaked, SkyViewDecision::Baked(1));
        assert_eq!(cache.bake_count(), 2);
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn sky_view_cache_evicts_least_recently_used_bucket() {
        let params = AtmosphereParameters::default();
        let mut cache = SkyViewLutCache::new(2, 2.0, Duration::ZERO);
        let now = Instant::now();
        let cool = sun_direction_from_angles(10.0, 0.0);
        let warm = sun_direction_from_angles(30.0, 0.0);
        let hot = sun_direction_from_angles(60.0, 0.0);
        assert_eq!(cache.request(&params, cool, now), SkyViewDecision::Baked(0));
        assert_eq!(cache.request(&params, warm, now), SkyViewDecision::Baked(1));
        // Touching the cool entry makes the warm entry the eviction candidate.
        assert_eq!(cache.request(&params, cool, now), SkyViewDecision::Hit(1));
        let SkyViewDecision::Baked(index) = cache.request(&params, hot, now) else {
            panic!("a new bucket must bake when full");
        };
        assert_eq!(index, 1);
        assert_eq!(cache.len(), 2);
        let elevations: Vec<f32> = (0..cache.len())
            .filter_map(|index| cache.entry(index).map(|entry| entry.elevation_degrees))
            .collect();
        assert!(
            elevations.iter().any(|value| (*value - 11.0).abs() < 0.01),
            "cool entry should remain cached: {elevations:?}"
        );
        assert!(
            elevations.iter().any(|value| (*value - 61.0).abs() < 0.01),
            "hot entry should be cached: {elevations:?}"
        );
        assert!(
            !elevations.iter().any(|value| (*value - 31.0).abs() < 0.01),
            "warm entry should be evicted: {elevations:?}"
        );
        // The evicted bucket has to be baked again.
        assert!(matches!(
            cache.request(&params, warm, now),
            SkyViewDecision::Baked(_)
        ));
        assert_eq!(cache.bake_count(), 4);
    }

    #[test]
    fn night_sun_bakes_dark_but_finite_sky() {
        let params = AtmosphereParameters::default();
        let mut cache = SkyViewLutCache::new(2, 2.0, Duration::ZERO);
        let now = Instant::now();
        let SkyViewDecision::Baked(day_index) =
            cache.request(&params, sun_direction_from_angles(45.0, 0.0), now)
        else {
            panic!("day sky must bake");
        };
        let SkyViewDecision::Baked(night_index) =
            cache.request(&params, sun_direction_from_angles(-40.0, 0.0), now)
        else {
            panic!("night sky must bake");
        };
        let day = cache.entry(day_index).unwrap().irradiance;
        let night = cache.entry(night_index).unwrap().irradiance;
        assert!(
            night.iter().all(|value| value.is_finite() && *value >= 0.0),
            "night irradiance must be finite and non-negative: {night:?}"
        );
        let luma = |rgb: [f32; 3]| rgb[0] * 0.2126 + rgb[1] * 0.7152 + rgb[2] * 0.0722;
        assert!(
            luma(night) < luma(day) * 0.5,
            "night sky should be far darker than day: {night:?} vs {day:?}"
        );
    }
}
