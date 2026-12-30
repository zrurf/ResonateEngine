#include "resonate_core.slang"

// Volumetric cloud passes for the default forward pipeline.
//
// The shader is compiled into four entry points that share one reflected
// parameter block: the fullscreen vertex shader, the half-resolution ray-march
// pass, the depth-aware composite and the low-resolution cloud shadow pass.
// Noise volumes are sampled from 2D slice atlases whose tiles carry a
// one-texel wrapped border; the linear clamp sampler then performs the
// in-slice bilinear lookup and the shader lerps between two adjacent slices.
//
// World convention: the engine world is Z-up, so the cloud layer is a slab in
// world Z and the weather noise is projected on world XY.

struct CloudParams {
    // Column-major inverse view-projection used to unproject view rays.
    float4 viewProjInv0;
    float4 viewProjInv1;
    float4 viewProjInv2;
    float4 viewProjInv3;
    // Column-major previous-frame view-projection for temporal reprojection.
    float4 prevViewProj0;
    float4 prevViewProj1;
    float4 prevViewProj2;
    float4 prevViewProj3;
    // xyz = camera world position, w = time in seconds.
    float4 cameraPos;
    // xyz = normalized direction toward the sun, w = reserved.
    float4 sunDir;
    // rgb = directional light colour times intensity, w = reserved.
    float4 sunColor;
    // rgb = ambient colour, w = ambient gain.
    float4 ambient;
    // x = layer base height, y = layer thickness, z = coverage, w = extinction.
    float4 layer;
    // x = shape noise scale, y = detail noise scale, z = weather scale,
    // w = detail erosion.
    float4 shape;
    // xy = wind offset per second in world units, z/w = reserved.
    float4 wind;
    // rgb = cloud albedo, w = powder strength.
    float4 lighting;
    // x = forward scattering g, y = back scattering g, z = lobe mix,
    // w = multi-scatter strength.
    float4 phase;
    // x = march steps, y = light steps, z = max distance, w = history weight.
    float4 steps;
    // x = half-res width, y = half-res height, z = 1/width, w = 1/height.
    float4 viewport;
    // x = shadow region size, y = reset history flag, z = shadow strength,
    // w = frame index.
    float4 shadow;
    // x = shadow enabled, y = LUT max optical depth, z/w = reserved.
    float4 misc;
    Texture2D shapeNoise;
    SamplerState shapeNoiseSampler;
    Texture2D detailNoise;
    SamplerState detailNoiseSampler;
    Texture2D weatherMap;
    SamplerState weatherSampler;
    Texture2D scatterLut;
    SamplerState scatterSampler;
    Texture2D<float> sceneDepth;
    SamplerState sceneDepthSampler;
    Texture2D cloudHistory;
    SamplerState cloudHistorySampler;
    Texture2D cloudSource;
    SamplerState cloudSourceSampler;
};

RESONATE_MATERIAL_BLOCK ParameterBlock<CloudParams> cloudParams;

static const float CLOUD_SHAPE_SIZE = 64.0;
static const float CLOUD_SHAPE_TILES = 8.0;
static const float CLOUD_SHAPE_ATLAS = 528.0;
static const float CLOUD_DETAIL_SIZE = 32.0;
static const float CLOUD_DETAIL_TILES_X = 8.0;
static const float CLOUD_DETAIL_ATLAS_WIDTH = 272.0;
static const float CLOUD_DETAIL_ATLAS_HEIGHT = 136.0;
static const float CLOUD_PI = 3.14159265359;

struct CloudVSOutput {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

[shader("vertex")]
CloudVSOutput vsCloud(uint vertexId : SV_VertexID)
{
    // Same fullscreen-triangle convention as the sky/blit/TAA passes.
    float2 uv = float2((vertexId << 1u) & 2u, vertexId & 2u);
    CloudVSOutput output;
    output.position = float4(uv * 2.0 - 1.0, 0.0, 1.0);
    output.uv = uv;
    return output;
}

float4 cloudMulInv(float4 clip)
{
    return cloudParams.viewProjInv0 * clip.x +
        cloudParams.viewProjInv1 * clip.y +
        cloudParams.viewProjInv2 * clip.z +
        cloudParams.viewProjInv3 * clip.w;
}

float4 cloudMulPrev(float4 world)
{
    return cloudParams.prevViewProj0 * world.x +
        cloudParams.prevViewProj1 * world.y +
        cloudParams.prevViewProj2 * world.z +
        cloudParams.prevViewProj3 * world.w;
}

float3 cloudViewDirection(float2 uv)
{
    float2 ndc = uv * 2.0 - 1.0;
    float4 farClip = float4(ndc, 0.0, 1.0);
    float4 nearClip = float4(ndc, 1.0, 1.0);
    float4 farWorld = cloudMulInv(farClip);
    float4 nearWorld = cloudMulInv(nearClip);
    float3 direction = farWorld.xyz / farWorld.w - nearWorld.xyz / nearWorld.w;
    float lengthSq = dot(direction, direction);
    return lengthSq > 1.0e-12 ? direction * rsqrt(lengthSq) : float3(0.0, 0.0, 1.0);
}

bool cloudFinite3(float3 value)
{
    return !(isnan(value.x) || isnan(value.y) || isnan(value.z) ||
        isinf(value.x) || isinf(value.y) || isinf(value.z));
}

float cloudSceneDistance(float2 uv)
{
    float depth = cloudParams.sceneDepth.SampleLevel(
        cloudParams.sceneDepthSampler, saturate(uv), 0.0);
    float maxDistance = max(cloudParams.steps.z, 1.0);
    // Reverse-Z depth 0 is the far plane, where the scene is effectively open.
    if (isnan(depth) || isinf(depth) || depth <= 1.0e-6)
    {
        return maxDistance;
    }
    float2 ndc = uv * 2.0 - 1.0;
    float4 clip = float4(ndc, depth, 1.0);
    float4 world = cloudMulInv(clip);
    if (abs(world.w) < 1.0e-6)
    {
        return maxDistance;
    }
    float3 position = world.xyz / world.w;
    float distanceToScene = distance(position, cloudParams.cameraPos.xyz);
    if (!isfinite(distanceToScene) || distanceToScene <= 0.0)
    {
        return maxDistance;
    }
    return min(distanceToScene, maxDistance);
}

bool cloudLayerInterval(float3 origin, float3 direction, float limit, out float t0, out float t1)
{
    t0 = 0.0;
    t1 = 0.0;
    float base = cloudParams.layer.x;
    float thickness = max(cloudParams.layer.y, 1.0);
    float top = base + thickness;
    float dz = direction.z;
    if (abs(dz) < 1.0e-5)
    {
        if (origin.z < base || origin.z > top)
        {
            return false;
        }
        t0 = 0.0;
        t1 = limit;
        return t1 > t0;
    }
    float ta = (base - origin.z) / dz;
    float tb = (top - origin.z) / dz;
    t0 = max(min(ta, tb), 0.0);
    t1 = min(max(ta, tb), limit);
    return t1 > t0;
}

float4 cloudShapeSlice(float2 xy, int slice)
{
    int tileX = slice % 8;
    int tileY = slice / 8;
    float2 origin = float2(float(tileX), float(tileY)) * (CLOUD_SHAPE_SIZE + 2.0);
    // Texel-centre mapping: content pixel 0 sits at atlas pixel origin + 1.
    float2 uv = (origin + 1.5 + xy * CLOUD_SHAPE_SIZE) / CLOUD_SHAPE_ATLAS;
    return cloudParams.shapeNoise.SampleLevel(cloudParams.shapeNoiseSampler, uv, 0.0);
}

float4 cloudSampleShape(float3 position)
{
    float3 wrapped = frac(position);
    float zf = wrapped.z * CLOUD_SHAPE_SIZE;
    float z0f = floor(zf);
    float fz = zf - z0f;
    int z0 = int(z0f) % 64;
    int z1 = (z0 + 1) % 64;
    float4 a = cloudShapeSlice(wrapped.xy, z0);
    float4 b = cloudShapeSlice(wrapped.xy, z1);
    return lerp(a, b, fz);
}

float4 cloudDetailSlice(float2 xy, int slice)
{
    int tileX = slice % 8;
    int tileY = slice / 8;
    float2 origin = float2(float(tileX), float(tileY)) * (CLOUD_DETAIL_SIZE + 2.0);
    float2 uv = (origin + 1.5 + xy * CLOUD_DETAIL_SIZE) /
        float2(CLOUD_DETAIL_ATLAS_WIDTH, CLOUD_DETAIL_ATLAS_HEIGHT);
    return cloudParams.detailNoise.SampleLevel(cloudParams.detailNoiseSampler, uv, 0.0);
}

float4 cloudSampleDetail(float3 position)
{
    float3 wrapped = frac(position);
    float zf = wrapped.z * CLOUD_DETAIL_SIZE;
    float z0f = floor(zf);
    float fz = zf - z0f;
    int z0 = int(z0f) % 32;
    int z1 = (z0 + 1) % 32;
    float4 a = cloudDetailSlice(wrapped.xy, z0);
    float4 b = cloudDetailSlice(wrapped.xy, z1);
    return lerp(a, b, fz);
}

// Weather lookup on world XY plus the animated wind offset. The result is
// wrapped because the weather map is tileable.
float4 cloudSampleWeather(float2 worldXY)
{
    float2 windOffset = cloudParams.wind.xy * cloudParams.cameraPos.w;
    float2 uv = (worldXY + windOffset) * cloudParams.shape.z;
    return cloudParams.weatherMap.SampleLevel(cloudParams.weatherSampler, frac(uv), 0.0);
}

// Base density without the fine detail erosion, used by the light march.
float cloudDensityBase(float3 worldPos)
{
    float base = cloudParams.layer.x;
    float thickness = max(cloudParams.layer.y, 1.0);
    float height = saturate((worldPos.z - base) / thickness);
    // Cumulus profile: rounded base, domed top.
    float heightGradient = smoothstep(0.0, 0.18, height) * (1.0 - smoothstep(0.55, 1.0, height));
    if (heightGradient <= 0.0)
    {
        return 0.0;
    }
    float maxDistance = max(cloudParams.steps.z, 1.0);
    float viewDistance = distance(worldPos, cloudParams.cameraPos.xyz);
    float distanceFade = saturate((maxDistance - viewDistance) / max(maxDistance * 0.75, 1.0));
    if (distanceFade <= 0.0)
    {
        return 0.0;
    }
    float4 weather = cloudSampleWeather(worldPos.xy);
    float coverage = saturate(cloudParams.layer.z * (0.15 + weather.r * 0.75));
    if (coverage <= 0.0)
    {
        return 0.0;
    }
    float2 windOffset = cloudParams.wind.xy * cloudParams.cameraPos.w;
    float3 noisePosition = float3(
        worldPos.x + windOffset.x,
        worldPos.y + windOffset.y,
        worldPos.z) * cloudParams.shape.x;
    // Weather-driven domain warp breaks up the visible 3D noise tiling without
    // smearing the cloud silhouettes.
    noisePosition.xy += (weather.gb - 0.5) * 0.25;
    noisePosition.z += (weather.b - 0.5) * 0.05;
    float4 shapeSample = cloudSampleShape(noisePosition);
    float threshold = 1.0 - coverage;
    float rawDensity = saturate((shapeSample.r - threshold) / max(1.0 - threshold, 0.15));
    // A tighter smoothstep keeps the cloud edge transition narrow and the core
    // solid instead of fading across the whole density range.
    float density = smoothstep(0.0, 0.5, rawDensity);
    density *= heightGradient * distanceFade;
    return density * cloudParams.layer.w;
}

// Detailed density with a single erosion octave, used by the sun light march so
// fine billows cast shadows instead of only modulating opacity.
float cloudDensityLight(float3 worldPos)
{
    float baseDensity = cloudDensityBase(worldPos);
    if (baseDensity <= 0.0)
    {
        return 0.0;
    }
    float4 weather = cloudSampleWeather(worldPos.xy);
    float2 windOffset = cloudParams.wind.xy * cloudParams.cameraPos.w;
    float3 detailPosition = float3(
        worldPos.x + windOffset.x,
        worldPos.y + windOffset.y,
        worldPos.z) * cloudParams.shape.y;
    detailPosition.xy += (weather.gb - 0.5) * 0.25;
    detailPosition.z += (weather.b - 0.5) * 0.05;
    float4 detailSample = cloudSampleDetail(detailPosition);
    float detailMask = saturate(
        detailSample.r * 0.6 + detailSample.g * 0.3 + detailSample.b * 0.1);
    float viewDistance = distance(worldPos, cloudParams.cameraPos.xyz);
    float detailFade = saturate(1.0 - viewDistance / 7000.0);
    float erosion = cloudParams.shape.w * (0.5 + weather.g * 0.5) * detailFade;
    float normalized = baseDensity / max(cloudParams.layer.w, 1.0e-5);
    float eroded = saturate(normalized - detailMask * erosion * 3.0);
    return eroded * cloudParams.layer.w;
}

float cloudDensity(float3 worldPos)
{
    float baseDensity = cloudDensityBase(worldPos);
    if (baseDensity <= 0.0)
    {
        return 0.0;
    }
    float4 weather = cloudSampleWeather(worldPos.xy);
    float2 windOffset = cloudParams.wind.xy * cloudParams.cameraPos.w;
    float3 detailPosition = float3(
        worldPos.x + windOffset.x,
        worldPos.y + windOffset.y,
        worldPos.z) * cloudParams.shape.y;
    detailPosition.xy += (weather.gb - 0.5) * 0.25;
    detailPosition.z += (weather.b - 0.5) * 0.05;
    float4 detailSample = cloudSampleDetail(detailPosition);
    float detailMask = saturate(
        detailSample.r * 0.6 + detailSample.g * 0.3 + detailSample.b * 0.1);
    // A second higher-frequency octave adds small wisps near the camera while
    // fading out before it can alias in the distance.
    float4 fineSample = cloudSampleDetail(
        detailPosition * 2.17 + float3(0.37, 0.71, 0.19));
    float fineMask = saturate(fineSample.r * 0.65 + fineSample.g * 0.35);
    float viewDistance = distance(worldPos, cloudParams.cameraPos.xyz);
    float detailFade = saturate(1.0 - viewDistance / 7000.0);
    float fineFade = saturate(1.0 - viewDistance / 3500.0);
    float erosion = cloudParams.shape.w * (0.5 + weather.g * 0.5) * detailFade;
    float normalized = baseDensity / max(cloudParams.layer.w, 1.0e-5);
    // Carve the detail noise through the whole cloud body so dense interiors keep
    // billowy structure instead of only eroding the thin outer rim.
    float eroded = saturate(normalized - detailMask * erosion * 3.0);
    eroded = saturate(eroded - fineMask * erosion * 1.0 * fineFade);
    return eroded * cloudParams.layer.w;
}

// Optical depth from a point toward the sun through the cloud slab.
float cloudLightOpticalDepth(float3 position, float3 sunDir, float stepLength)
{
    int lightSteps = max(int(cloudParams.steps.y), 1);
    float depth = 0.0;
    float t = stepLength * 0.5;
    for (int index = 0; index < lightSteps; ++index)
    {
        float3 samplePosition = position + sunDir * t;
        depth += cloudDensityLight(samplePosition) * stepLength;
        t += stepLength;
    }
    return depth;
}

float cloudHenyeyGreenstein(float cosTheta, float g)
{
    float g2 = g * g;
    float denominator = max(1.0 + g2 - 2.0 * g * cosTheta, 1.0e-4);
    return (1.0 - g2) / (denominator * sqrt(denominator));
}

float cloudDualLobePhase(float cosTheta)
{
    float forward = cloudHenyeyGreenstein(cosTheta, cloudParams.phase.x);
    float back = cloudHenyeyGreenstein(cosTheta, cloudParams.phase.y);
    float mix = saturate(cloudParams.phase.z);
    return forward * mix + back * (1.0 - mix);
}

float cloudInterleavedGradientNoise(float2 pixel)
{
    return frac(52.9829189 * frac(dot(pixel, float2(0.06711056, 0.00583715))));
}

// March the cloud slab along one view ray. Returns premultiplied scattered
// radiance in rgb and transmittance in a.
float4 cloudMarch(float3 origin, float3 direction, float2 uv, float sceneDistance)
{
    float t0;
    float t1;
    if (!cloudLayerInterval(origin, direction, sceneDistance, t0, t1))
    {
        return float4(0.0, 0.0, 0.0, 1.0);
    }
    int steps = clamp(int(cloudParams.steps.x), 8, 128);
    float stepLength = (t1 - t0) / float(steps);
    if (!(stepLength > 0.0))
    {
        return float4(0.0, 0.0, 0.0, 1.0);
    }
    float2 pixel = uv * max(cloudParams.viewport.xy, float2(1.0, 1.0));
    float jitter = cloudInterleavedGradientNoise(pixel + cloudParams.shadow.w * 5.588238);
    float t = t0 + stepLength * jitter;

    float3 sunDir = normalize(cloudParams.sunDir.xyz);
    float cosTheta = dot(direction, sunDir);
    float lutU = saturate(cosTheta * 0.5 + 0.5);
    float directPhase = cloudDualLobePhase(cosTheta);
    float maxOpticalDepth = max(cloudParams.misc.y, 1.0);
    float thickness = max(cloudParams.layer.y, 1.0);
    int lightSteps = max(int(cloudParams.steps.y), 1);
    float lightStep = thickness / float(lightSteps);
    // Fade the whole layer contribution as its entry distance approaches the
    // ray limit, which removes the hard cut where the slab stops intersecting.
    float horizonFade = saturate(
        (cloudParams.steps.z - t0) / max(cloudParams.steps.z * 0.8, 1.0));

    float3 albedo = max(cloudParams.lighting.rgb, float3(0.0, 0.0, 0.0));
    float3 sunColor = max(cloudParams.sunColor.rgb, float3(0.0, 0.0, 0.0)) * albedo;
    float3 ambientColor = max(cloudParams.ambient.rgb, float3(0.0, 0.0, 0.0)) *
        max(cloudParams.ambient.w, 0.0) * albedo;
    float powderStrength = saturate(cloudParams.lighting.w);
    float multiScatter = max(cloudParams.phase.w, 0.0);
    float base = cloudParams.layer.x;

    float3 scattered = float3(0.0, 0.0, 0.0);
    float transmittance = 1.0;
    for (int index = 0; index < steps; ++index)
    {
        float3 position = origin + direction * t;
        float sigma = cloudDensity(position) * horizonFade;
        if (sigma > 1.0e-5)
        {
            float lightDepth = cloudLightOpticalDepth(position, sunDir, lightStep);
            float lut = cloudParams.scatterLut.SampleLevel(
                cloudParams.scatterSampler,
                float2(lutU, saturate(lightDepth / maxOpticalDepth)),
                0.0).r;
            float singleTransmittance = exp(-lightDepth);
            float powder = lerp(1.0, 1.0 - exp(-sigma * 25.0), powderStrength);
            // Thick clouds keep a residual multiple-scattering glow instead of
            // collapsing to black where the single-scatter term vanishes.
            float residualScatter = 0.3 * (1.0 - singleTransmittance);
            float3 sunLight = sunColor * (
                directPhase * singleTransmittance +
                (lut * multiScatter + directPhase * residualScatter)) * powder;
            float height = saturate((position.z - base) / thickness);
            float3 ambientLight = ambientColor * (0.5 + 0.5 * height);
            float3 radiance = sunLight + ambientLight;
            float stepTransmittance = exp(-sigma * stepLength);
            scattered += transmittance * radiance * (1.0 - stepTransmittance);
            transmittance *= stepTransmittance;
            if (transmittance < 0.01)
            {
                transmittance = 0.0;
                break;
            }
        }
        t += stepLength;
    }

    if (!cloudFinite3(scattered))
    {
        scattered = float3(0.0, 0.0, 0.0);
    }
    scattered = max(scattered, float3(0.0, 0.0, 0.0));
    transmittance = saturate(transmittance);

    // Temporal reprojection of the cloud slab midpoint. The history buffer
    // holds the previous frame's premultiplied radiance and transmittance.
    float historyWeight = saturate(cloudParams.steps.w);
    if (historyWeight > 0.0 && cloudParams.shadow.y <= 0.5)
    {
        float midHeight = base + thickness * 0.5;
        float tRep = abs(direction.z) > 1.0e-4
            ? (midHeight - origin.z) / direction.z
            : (t0 + t1) * 0.5;
        tRep = clamp(tRep, t0, t1);
        float3 representative = origin + direction * tRep;
        float4 clip = cloudMulPrev(float4(representative, 1.0));
        if (clip.w > 1.0e-5)
        {
            float2 historyUv = clip.xy / clip.w * 0.5 + 0.5;
            if (historyUv.x >= 0.0 && historyUv.x <= 1.0 &&
                historyUv.y >= 0.0 && historyUv.y <= 1.0)
            {
                float4 history = cloudParams.cloudHistory.SampleLevel(
                    cloudParams.cloudHistorySampler, historyUv, 0.0);
                if (cloudFinite3(history.rgb) && isfinite(history.a) &&
                    (history.a < 0.995 || dot(history.rgb, history.rgb) > 1.0e-6))
                {
                    // Reduce the history contribution when the reprojection
                    // moves across the screen or crosses a depth discontinuity so
                    // camera motion does not smear cloud detail.
                    float2 motion = (historyUv - uv) *
                        max(cloudParams.viewport.xy, float2(1.0, 1.0));
                    float motionWeight = saturate(1.0 - length(motion) * 0.05);
                    float historySceneDistance = cloudSceneDistance(historyUv);
                    float depthDelta = abs(historySceneDistance - sceneDistance);
                    float depthWeight = saturate(
                        1.0 - depthDelta / max(sceneDistance * 0.05, 100.0));
                    float blend = historyWeight * motionWeight * depthWeight;
                    scattered = lerp(scattered, max(history.rgb, float3(0.0, 0.0, 0.0)), blend);
                    transmittance = lerp(transmittance, saturate(history.a), blend);
                }
            }
        }
    }
    return float4(scattered, transmittance);
}

[shader("fragment")]
float4 fsCloudMarch(CloudVSOutput input) : SV_Target
{
    float2 uv = saturate(input.uv);
    float3 origin = cloudParams.cameraPos.xyz;
    float3 direction = cloudViewDirection(uv);
    float sceneDistance = cloudSceneDistance(uv);
    return cloudMarch(origin, direction, uv, sceneDistance);
}

// Catmull-Rom upsample of the half-resolution cloud result. Bilinear upsampling
// visibly softens cloud silhouettes, so the full-resolution composite reconstructs
// a sharper signal from the 4x4 half-resolution neighbourhood.
float4 cloudSampleUpsampled(float2 uv)
{
    float2 texel = float2(cloudParams.viewport.z, cloudParams.viewport.w) * 2.0;
    float2 coord = uv / texel - 0.5;
    float2 base = floor(coord);
    float2 f = coord - base;
    float2 f2 = f * f;
    float2 f3 = f2 * f;
    float2 w0 = -0.5 * f3 + f2 - 0.5 * f;
    float2 w1 = 1.5 * f3 - 2.5 * f2 + 1.0;
    float2 w2 = -1.5 * f3 + 2.0 * f2 + 0.5 * f;
    float2 w3 = 0.5 * f3 - 0.5 * f2;
    float4 sum = float4(0.0, 0.0, 0.0, 0.0);
    for (int row = 0; row < 4; ++row)
    {
        float wy = row == 0 ? w0.y : (row == 1 ? w1.y : (row == 2 ? w2.y : w3.y));
        for (int col = 0; col < 4; ++col)
        {
            float wx = col == 0 ? w0.x : (col == 1 ? w1.x : (col == 2 ? w2.x : w3.x));
            float2 sampleUv = (base + float2(float(col), float(row)) + 0.5) * texel;
            sum += cloudParams.cloudSource.SampleLevel(
                cloudParams.cloudSourceSampler, sampleUv, 0.0) * (wx * wy);
        }
    }
    return sum;
}

[shader("fragment")]
float4 fsCloudComposite(CloudVSOutput input) : SV_Target
{
    float2 uv = saturate(input.uv);
    float3 origin = cloudParams.cameraPos.xyz;
    float3 direction = cloudViewDirection(uv);
    float sceneDistance = cloudSceneDistance(uv);
    float t0;
    float t1;
    if (!cloudLayerInterval(origin, direction, cloudParams.steps.z, t0, t1))
    {
        return float4(0.0, 0.0, 0.0, 1.0);
    }
    // Geometry in front of the cloud layer hides it completely.
    if (sceneDistance <= t0)
    {
        return float4(0.0, 0.0, 0.0, 1.0);
    }
    float4 cloud = cloudSampleUpsampled(uv);
    // Recover some high-frequency contrast lost to half-resolution marching by
    // adding a fraction of the bicubic-vs-bilinear difference.
    float4 bilinear = cloudParams.cloudSource.SampleLevel(
        cloudParams.cloudSourceSampler, uv, 0.0);
    cloud = cloud + (cloud - bilinear) * 0.35;
    if (!cloudFinite3(cloud.rgb) || !isfinite(cloud.a))
    {
        return float4(0.0, 0.0, 0.0, 1.0);
    }
    return float4(max(cloud.rgb, float3(0.0, 0.0, 0.0)), saturate(cloud.a));
}

[shader("fragment")]
float4 fsCloudShadowVolumetric(CloudVSOutput input) : SV_Target
{
    float enabled = saturate(cloudParams.misc.x);
    float strength = saturate(cloudParams.shadow.z);
    float coverage = saturate(cloudParams.layer.z);
    if (enabled <= 0.0 || strength <= 0.0 || coverage <= 0.0)
    {
        return float4(1.0, 0.0, 0.0, 1.0);
    }
    float region = max(cloudParams.shadow.x, 1.0);
    float3 camera = cloudParams.cameraPos.xyz;
    float2 worldXY = camera.xy + (input.uv - 0.5) * region;
    float base = cloudParams.layer.x;
    float thickness = max(cloudParams.layer.y, 1.0);
    float3 position = float3(worldXY.x, worldXY.y, base + thickness * 0.5);
    float3 sunDir = normalize(cloudParams.sunDir.xyz);
    int lightSteps = max(int(cloudParams.steps.y), 1);
    float lightStep = thickness / float(lightSteps);
    float opticalDepth = 0.0;
    float t = lightStep * 0.5;
    for (int index = 0; index < lightSteps; ++index)
    {
        opticalDepth += cloudDensityBase(position + sunDir * t) * lightStep;
        t += lightStep;
    }
    float transmittance = exp(-opticalDepth * strength);
    // Fade to fully lit at the map border so the projection never shows a hard
    // rectangle.
    float edge = max(abs(input.uv.x * 2.0 - 1.0), abs(input.uv.y * 2.0 - 1.0));
    float edgeFade = 1.0 - smoothstep(0.75, 1.0, edge);
    transmittance = lerp(1.0, transmittance, edgeFade);
    if (isnan(transmittance) || isinf(transmittance))
    {
        transmittance = 1.0;
    }
    return float4(saturate(transmittance), 0.0, 0.0, 1.0);
}
