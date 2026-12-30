#include "resonate_core.slang"

// Procedural sky background for the default forward pipeline.
//
// A fullscreen triangle reconstructs the view direction from the inverse
// view-projection matrix and evaluates the same three-band gradient and solar
// lobes as the analytic environment fallback in forward.slang. Sun direction
// and colour come from the shared frame-view block, so the sky never keeps a
// second copy of the sun state.
//
// The HDR entry point returns linear radiance for the half-float scene target.
// The LDR entry point applies the shared exposure + PBR Neutral curve and one
// code-step dither inline, exactly like the LDR forward variant, so the sky is
// never tone mapped twice.

// Mirror of the forward frame-view block. The extra fields are unused but keep
// the reflected layout identical to the scene shader so the renderer can reuse
// its frame-view encoder.
struct FrameViewData {
    float4 viewProj0;
    float4 viewProj1;
    float4 viewProj2;
    float4 viewProj3;
    float4 lightDir;
    float4 lightColor;
    float4 ambient;
    float4 clusterGrid;
    float4 viewport;
    float4 tint;
    float4 exposure;
};

// Tunables resolved by the renderer from the sky material/environment state.
// All fields are float4 so the CPU encoder can write them by reflected offset.
struct SkyParams {
    // x = cos(inner disk radius), y = cos(outer disk radius), z = disk intensity,
    // w = tight glow intensity.
    float4 sunDisk;
    // x = tight glow exponent, y = wide glow exponent, z = wide glow intensity,
    // w = star intensity.
    float4 sunGlow;
    // rgb = zenith band multiplier on the ambient colour, w = global sky scale.
    float4 zenith;
    // rgb = horizon band multiplier on the ambient colour.
    float4 horizon;
    // rgb = ground band multiplier on the ambient colour.
    float4 ground;
    // Column-major inverse view-projection used to unproject the view ray.
    float4 viewProjInv0;
    float4 viewProjInv1;
    float4 viewProjInv2;
    float4 viewProjInv3;
    // 2.5D cloud layer. The fields are only written by materials that declare
    // them, so sky shaders cooked before clouds existed keep their old block
    // size and never read uninitialized data.
    // x = coverage, y = extinction, z = layer height, w = layer thickness.
    float4 cloudShape;
    // xy = wind offset per time unit, z = time, w = noise scale.
    float4 cloudWind;
    // x = octave detail, y = sun scatter gain, z = horizon fade, w = shadow strength.
    float4 cloudDetail;
    // rgb = cloud albedo.
    float4 cloudColor;
    // x = cloud shadow enabled, y = cloud shadow region size in world units.
    float4 cloudShadow;
    // x = atmosphere LUT enabled, y = sky intensity, z = atmosphere height in
    // metres, w = reserved.
    float4 atmosphere;
    Texture2D transmittanceLut;
    SamplerState transmittanceSampler;
    Texture2D skyViewLut;
    SamplerState skyViewSampler;
};

RESONATE_FRAME_VIEW_BLOCK ParameterBlock<FrameViewData> frameView;
RESONATE_MATERIAL_BLOCK ParameterBlock<SkyParams> skyParams;

struct SkyVSOutput {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

[shader("vertex")]
SkyVSOutput vsSky(uint vertexId : SV_VertexID)
{
    // Same fullscreen-triangle convention as the tonemap/blit/FXAA passes.
    float2 uv = float2((vertexId << 1u) & 2u, vertexId & 2u);
    SkyVSOutput output;
    output.position = float4(uv * 2.0 - 1.0, 0.0, 1.0);
    output.uv = uv;
    return output;
}

// Unproject the pixel centre through the inverse view-projection. The camera
// uses reverse-Z, so clip z 0 is the far plane and z 1 is the near plane.
float3 skyViewDirection(float2 uv)
{
    float2 ndc = uv * 2.0 - 1.0;
    float4 farClip = float4(ndc, 0.0, 1.0);
    float4 nearClip = float4(ndc, 1.0, 1.0);
    float4 farWorld =
        skyParams.viewProjInv0 * farClip.x +
        skyParams.viewProjInv1 * farClip.y +
        skyParams.viewProjInv2 * farClip.z +
        skyParams.viewProjInv3 * farClip.w;
    float4 nearWorld =
        skyParams.viewProjInv0 * nearClip.x +
        skyParams.viewProjInv1 * nearClip.y +
        skyParams.viewProjInv2 * nearClip.z +
        skyParams.viewProjInv3 * nearClip.w;
    float3 direction = farWorld.xyz / farWorld.w - nearWorld.xyz / nearWorld.w;
    float lengthSq = dot(direction, direction);
    return lengthSq > 1.0e-12 ? direction * rsqrt(lengthSq) : float3(0.0, 0.0, 1.0);
}

// Deterministic per-direction hash for the optional star field.
float skyStarHash(float3 direction)
{
    return frac(sin(dot(direction, float3(12.9898, 78.233, 37.719))) * 43758.5453);
}

// Equirectangular mapping shared by the static environment capture and the
// runtime environment sampling. Keeping one definition prevents the captured
// map from drifting away from what the surface shader samples.
float2 skyEquirectUv(float3 direction)
{
    float3 dir = normalize(direction);
    float u = atan2(dir.y, dir.x) / (2.0 * 3.14159265359) + 0.5;
    float v = acos(clamp(dir.z, -1.0, 1.0)) / 3.14159265359;
    return float2(u, v);
}

float3 skyEquirectDirection(float2 uv)
{
    float phi = (uv.x - 0.5) * 2.0 * 3.14159265359;
    float theta = uv.y * 3.14159265359;
    float sinTheta = sin(theta);
    return float3(sinTheta * cos(phi), sinTheta * sin(phi), cos(theta));
}

// Three-band gradient shared with the analytic fallback sign convention.
// The engine world is Z-up, so the elevation axis is +Z.
float3 skyBands(float3 direction, float3 zenith, float3 horizon, float3 ground)
{
    float up = saturate(direction.z * 0.5 + 0.5);
    float3 lower = lerp(ground, horizon, saturate(up * 2.0));
    return lerp(lower, zenith, saturate(up * 2.0 - 1.0));
}

// Resolved 2.5D cloud layer description shared by the visible sky, the
// environment capture and the cloud shadow map. Building it in one place keeps
// all three paths on the same parameters and noise definition.
struct ResonateCloudParams {
    float coverage;
    float density;
    float layerHeight;
    float layerThickness;
    float2 wind;
    float time;
    float noiseScale;
    float detail;
    float3 albedo;
    float sunScatter;
    float horizonFade;
    float shadowStrength;
};

ResonateCloudParams skyCloudParams()
{
    ResonateCloudParams params;
    params.coverage = saturate(skyParams.cloudShape.x);
    params.density = max(skyParams.cloudShape.y, 0.0);
    params.layerHeight = skyParams.cloudShape.z;
    params.layerThickness = max(skyParams.cloudShape.w, 0.0);
    params.wind = skyParams.cloudWind.xy;
    params.time = skyParams.cloudWind.z;
    params.noiseScale = max(skyParams.cloudWind.w, 1.0e-6);
    params.detail = saturate(skyParams.cloudDetail.x);
    params.albedo = max(skyParams.cloudColor.rgb, float3(0.0, 0.0, 0.0));
    params.sunScatter = max(skyParams.cloudDetail.y, 0.0);
    params.horizonFade = max(skyParams.cloudDetail.z, 0.0);
    params.shadowStrength = saturate(skyParams.cloudDetail.w);
    return params;
}

// Camera world position recovered from the inverse view-projection. The sky
// block deliberately omits the scene camera because only the cloud layer needs
// it, and deriving it keeps the sky shader independent of the scene storage
// buffers.
float3 skyCameraPosition()
{
    float4 nearClip = float4(0.0, 0.0, 1.0, 1.0);
    float4 world =
        skyParams.viewProjInv0 * nearClip.x +
        skyParams.viewProjInv1 * nearClip.y +
        skyParams.viewProjInv2 * nearClip.z +
        skyParams.viewProjInv3 * nearClip.w;
    if (abs(world.w) < 1.0e-6)
    {
        return float3(0.0, 0.0, 0.0);
    }
    return world.xyz / world.w;
}

// Deterministic lattice hash for the cloud noise field.
float resonateCloudHash(float2 p)
{
    return frac(sin(dot(p, float2(127.1, 311.7))) * 43758.5453);
}

// Bilinear value noise on the hash lattice. The smoothstep weights remove the
// grid pattern that plain bilinear interpolation would show on large skies.
float resonateCloudValueNoise(float2 p)
{
    float2 cell = floor(p);
    float2 local = frac(p);
    float2 weight = local * local * (3.0 - 2.0 * local);
    float a = resonateCloudHash(cell);
    float b = resonateCloudHash(cell + float2(1.0, 0.0));
    float c = resonateCloudHash(cell + float2(0.0, 1.0));
    float d = resonateCloudHash(cell + float2(1.0, 1.0));
    return lerp(lerp(a, b, weight.x), lerp(c, d, weight.x), weight.y);
}

// Four-octave fractal sum. `detail` scales the octave persistence: low values
// keep large soft masses, high values add smaller wisps.
float resonateCloudFbm(float2 p, float detail)
{
    float sum = 0.0;
    float amplitude = 0.55;
    float persistence = clamp(0.35 + detail * 0.45, 0.2, 0.8);
    float2 offset = float2(0.0, 0.0);
    for (int octave = 0; octave < 4; ++octave)
    {
        sum += resonateCloudValueNoise(p + offset) * amplitude;
        p *= 2.0;
        offset = offset * 1.7 + float2(17.3, 9.1);
        amplitude *= persistence;
    }
    return saturate(sum * 1.6);
}

// Project a view direction onto the flat cloud layer and return the noise-space
// plane coordinate. Returns false for rays that do not reach the layer.
bool resonateCloudPlanePoint(
    float3 direction,
    ResonateCloudParams params,
    float3 camera,
    out float2 plane)
{
    plane = float2(0.0, 0.0);
    if (direction.z <= 1.0e-3)
    {
        return false;
    }
    float t = (params.layerHeight - camera.z) / direction.z;
    if (!(t > 0.0) || !isfinite(t))
    {
        return false;
    }
    plane = (camera.xy + direction.xy * t) * params.noiseScale + params.wind * params.time;
    return true;
}

// Cloud opacity at a layer plane coordinate in [0, 1]. The coverage threshold
// carves the fractal field into sparse or overcast skies and the density /
// thickness product controls how opaque the covered area becomes.
float resonateCloudCoverageAt(float2 plane, ResonateCloudParams params)
{
    float noise = resonateCloudFbm(plane, params.detail);
    float threshold = 1.0 - params.coverage;
    float shape = saturate((noise - threshold) / max(1.0 - threshold, 0.15));
    shape *= shape * (3.0 - 2.0 * shape);
    float optical = saturate(params.density * (0.35 + saturate(params.layerThickness / 600.0)));
    return saturate(shape * optical);
}

// Coverage along a view direction with a smooth fade toward and below the
// horizon, where the 2.5D projection would otherwise stretch indefinitely.
float resonateCloudCoverage(
    float3 direction,
    ResonateCloudParams params,
    float3 camera)
{
    float horizon = smoothstep(0.0, max(params.horizonFade, 1.0e-3), direction.z);
    if (horizon <= 0.0)
    {
        return 0.0;
    }
    float2 plane;
    if (!resonateCloudPlanePoint(direction, params, camera, plane))
    {
        return 0.0;
    }
    return resonateCloudCoverageAt(plane, params) * horizon;
}

// Sun-lit cloud radiance. The dark side keeps the ambient tint while the side
// facing the sun picks up the shared directional light colour, so clouds never
// introduce a second sun state.
float3 resonateCloudRadiance(
    float3 direction,
    ResonateCloudParams params,
    float3 sunDir,
    float3 sunColor,
    float3 ambient)
{
    float sunFacing = saturate(dot(direction, sunDir) * 0.5 + 0.5);
    float scatter = pow(sunFacing, 4.0) * params.sunScatter;
    float3 dark = params.albedo * ambient * 0.45;
    float3 bright = params.albedo * (ambient * 1.15 + sunColor * scatter);
    return lerp(dark, bright, sunFacing);
}

// Transmittance of the directional light through the cloud layer at one world
// position. Used only by the cloud shadow map pass.
float resonateCloudTransmittance(float2 worldXY, ResonateCloudParams params)
{
    float2 plane = worldXY * params.noiseScale + params.wind * params.time;
    float coverage = resonateCloudCoverageAt(plane, params);
    return saturate(exp(-coverage * params.shadowStrength * 8.0));
}

// Transmittance of the atmosphere along a direction, sampled at the camera
// altitude from the static transmittance LUT. The vertical LUT coordinate is a
// square-root altitude distribution shared with the CPU generator.
float3 skyAtmosphereTransmittance(float3 direction)
{
    float height = max(skyParams.atmosphere.z, 1.0);
    float altitude = max(skyCameraPosition().z, 0.0);
    float v = sqrt(saturate(altitude / height));
    float theta = acos(clamp(direction.z, -1.0, 1.0));
    float u = saturate(theta / 3.14159265359);
    float3 transmittance = skyParams.transmittanceLut.SampleLevel(
        skyParams.transmittanceSampler, float2(u, v), 0.0).rgb;
    if (isnan(transmittance.x) || isnan(transmittance.y) || isnan(transmittance.z) ||
        isinf(transmittance.x) || isinf(transmittance.y) || isinf(transmittance.z))
    {
        return float3(1.0, 1.0, 1.0);
    }
    return max(transmittance, float3(0.0, 0.0, 0.0));
}

// Physical sky radiance from the sun-baked sky-view LUT. The LUT stores
// radiance per unit solar intensity for the upper hemisphere, keyed by view
// zenith angle and azimuth relative to the sun; directions below the horizon
// blend into the shared ground band so the lower hemisphere never samples the
// clamped horizon row.
float3 skyAtmosphereRadiance(float3 direction, float3 sunDir)
{
    float sunAzimuth = atan2(sunDir.y, sunDir.x);
    float viewAzimuth = atan2(direction.y, direction.x);
    float deltaAzimuth = viewAzimuth - sunAzimuth;
    deltaAzimuth = atan2(sin(deltaAzimuth), cos(deltaAzimuth));
    float u = saturate(deltaAzimuth / (2.0 * 3.14159265359) + 0.5);
    float theta = acos(clamp(direction.z, -1.0, 1.0));
    float v = saturate(theta / (0.5 * 3.14159265359));
    float3 sky = skyParams.skyViewLut.SampleLevel(
        skyParams.skyViewSampler, float2(u, v), 0.0).rgb;
    if (isnan(sky.x) || isnan(sky.y) || isnan(sky.z) ||
        isinf(sky.x) || isinf(sky.y) || isinf(sky.z))
    {
        sky = float3(0.0, 0.0, 0.0);
    }
    float intensity = max(skyParams.atmosphere.y, 0.0);
    float3 radiance = max(sky, float3(0.0, 0.0, 0.0)) * frameView.lightColor.rgb * intensity;
    // The ground band is a display-referred fallback, so it keeps the ambient
    // band scale instead of following the physical sky intensity.
    float3 ground = frameView.ambient.rgb * skyParams.ground.rgb;
    float horizonBlend = smoothstep(-0.12, 0.02, direction.z);
    return lerp(ground, radiance, horizonBlend);
}

// Gradient, solar lobes and branchless star field shared by the cloud and
// cloud-free sky variants. Keeping the pre-cloud terms in one function lets the
// cloud-free entry points compile without any cloud control flow, which matters
// for both low-end shader cost and drivers that miscompile the cloud branch.
float3 skyBaseRadiance(float3 direction)
{
    float3 sunDir = normalize(frameView.lightDir.xyz);
    float3 radiance;
    float3 sunTransmittance = float3(1.0, 1.0, 1.0);
    if (skyParams.atmosphere.x > 0.5)
    {
        radiance = skyAtmosphereRadiance(direction, sunDir);
        sunTransmittance = skyAtmosphereTransmittance(sunDir);
    }
    else
    {
        float3 zenith = frameView.ambient.rgb * skyParams.zenith.rgb;
        float3 horizon = frameView.ambient.rgb * skyParams.horizon.rgb;
        float3 ground = frameView.ambient.rgb * skyParams.ground.rgb;
        radiance = skyBands(direction, zenith, horizon, ground);
    }

    float sunCos = saturate(dot(direction, sunDir));
    // Smoothstep across the two cosine bounds produces an antialiased solar
    // disk whose angular radius stays well defined at low resolutions.
    float disk = smoothstep(skyParams.sunDisk.y, skyParams.sunDisk.x, sunCos) * skyParams.sunDisk.z;
    float glow =
        pow(sunCos, max(skyParams.sunGlow.x, 1.0)) * skyParams.sunDisk.w +
        pow(sunCos, max(skyParams.sunGlow.y, 1.0)) * skyParams.sunGlow.z;
    radiance += frameView.lightColor.rgb * sunTransmittance * (disk + glow);

    // Sparse, high-contrast points fade toward the horizon so the star field
    // never competes with the bright sky band. Keep this branchless: the
    // contribution vanishes when intensity is zero, and some drivers miscompile
    // the conditional form of this term.
    float star = smoothstep(0.996, 1.0, skyStarHash(direction));
    float starContribution =
        star * star * max(skyParams.sunGlow.w, 0.0) * saturate(direction.z);
    radiance += float3(starContribution, starContribution, starContribution);
    return radiance;
}

float3 skyFinalizeRadiance(float3 radiance)
{
    radiance *= max(skyParams.zenith.w, 0.0);
    if (isnan(radiance.x) || isnan(radiance.y) || isnan(radiance.z) ||
        isinf(radiance.x) || isinf(radiance.y) || isinf(radiance.z))
    {
        return float3(0.0, 0.0, 0.0);
    }
    return max(radiance, float3(0.0, 0.0, 0.0));
}

float3 skyRadiance(float3 direction)
{
    float3 radiance = skyBaseRadiance(direction);
    ResonateCloudParams cloudParams = skyCloudParams();
    if (cloudParams.coverage > 0.0)
    {
        float coverage = resonateCloudCoverage(direction, cloudParams, skyCameraPosition());
        if (coverage > 0.0)
        {
            float3 cloudRadiance = resonateCloudRadiance(
                direction,
                cloudParams,
                normalize(frameView.lightDir.xyz),
                frameView.lightColor.rgb,
                frameView.ambient.rgb);
            radiance = lerp(radiance, cloudRadiance, coverage);
        }
    }
    return skyFinalizeRadiance(radiance);
}

// Cloud-free variant used when the cloud layer is disabled. It evaluates only
// the shared base terms and finalizes them identically to the cloud path.
float3 skyClearRadiance(float3 direction)
{
    return skyFinalizeRadiance(skyBaseRadiance(direction));
}

float4 skyLdrColor(float3 hdrRadiance, float2 pixel)
{
    float exposure = frameView.exposure.x;
    if (isnan(exposure) || isinf(exposure))
    {
        exposure = 1.0;
    }
    float3 hdr = hdrRadiance * max(exposure, 0.0);
    float3 toned = saturate(resonateNeutralTonemap(hdr));
    float3 dithered = saturate(toned + resonateSrgbQuantizationDither(toned, pixel));
    return float4(dithered, 1.0);
}

[shader("fragment")]
float4 fsSky(SkyVSOutput input) : SV_Target
{
    return float4(skyRadiance(skyViewDirection(input.uv)), 1.0);
}

[shader("fragment")]
float4 fsSkyClear(SkyVSOutput input) : SV_Target
{
    return float4(skyClearRadiance(skyViewDirection(input.uv)), 1.0);
}

// Inline LDR variant: exposure, the shared PBR Neutral curve and one sRGB code
// step of dither, matching the LDR forward fragment shader.
[shader("fragment")]
float4 fsSkyLdr(SkyVSOutput input) : SV_Target
{
    return skyLdrColor(skyRadiance(skyViewDirection(input.uv)), input.position.xy);
}

[shader("fragment")]
float4 fsSkyLdrClear(SkyVSOutput input) : SV_Target
{
    return skyLdrColor(skyClearRadiance(skyViewDirection(input.uv)), input.position.xy);
}

// Static environment capture entry point. It evaluates the same radiance
// function as the visible sky but maps the fullscreen uv directly onto the
// equirectangular environment parameterisation, so the captured map does not
// depend on the camera. The output is always linear HDR radiance: the
// environment must stay unclamped even when the visible sky uses the LDR path.
[shader("fragment")]
float4 fsSkyCapture(SkyVSOutput input) : SV_Target
{
    return float4(skyRadiance(skyEquirectDirection(input.uv)), 1.0);
}

[shader("fragment")]
float4 fsSkyCaptureClear(SkyVSOutput input) : SV_Target
{
    return float4(skyClearRadiance(skyEquirectDirection(input.uv)), 1.0);
}

// Cloud shadow map entry point. Each texel covers one world position in a
// region centred on the camera and stores the directional-light transmittance
// through the cloud layer; 1 means fully lit. The forward pass samples this map
// with the surface world position and multiplies it into the CSM shadow, so the
// two shadow terms compose instead of replacing each other.
[shader("fragment")]
float4 fsCloudShadow(SkyVSOutput input) : SV_Target
{
    ResonateCloudParams params = skyCloudParams();
    float enabled = saturate(skyParams.cloudShadow.x);
    if (enabled <= 0.0 || params.coverage <= 0.0 || params.shadowStrength <= 0.0)
    {
        return float4(1.0, 0.0, 0.0, 1.0);
    }
    float region = max(skyParams.cloudShadow.y, 1.0);
    float3 camera = skyCameraPosition();
    float2 worldXY = camera.xy + (input.uv - 0.5) * region;
    float transmittance = resonateCloudTransmittance(worldXY, params);
    // Fade toward fully lit at the map border so the forward pass never shows a
    // hard rectangle where the projection ends.
    float edge = max(abs(input.uv.x * 2.0 - 1.0), abs(input.uv.y * 2.0 - 1.0));
    float edgeFade = smoothstep(1.0, 0.75, edge);
    transmittance = lerp(1.0, transmittance, edgeFade);
    if (isnan(transmittance) || isinf(transmittance))
    {
        transmittance = 1.0;
    }
    return float4(saturate(transmittance), 0.0, 0.0, 1.0);
}
