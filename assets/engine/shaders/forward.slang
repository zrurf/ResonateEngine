#include "resonate_core.slang"

// Default preview forward surface shader.
//
// Lighting is energy-conserving metallic/roughness PBR: Cook-Torrance GGX
// specular plus Lambert diffuse for the directional light and clustered point
// lights, and a procedural hemisphere environment fallback for the ambient /
// image-based term (no probe or cubemap assets are required). The fragment
// shader writes linear scene color without clamping or gamma encoding so the
// HDR tonemap pass (or the sRGB swapchain format) performs the output
// transform.

struct MaterialParams {
    float4 baseColor;
    float metallic;
    float roughness;
    float normalScale;
    float emissiveStrength;
    float4 emissiveColor;
    int normalEnabled;
    int emissiveEnabled;
    int metallicChannel;
    int roughnessChannel;
    int occlusionChannel;
    Texture2D albedo;
    SamplerState albedoSampler;
    Texture2D normalMap;
    SamplerState normalSampler;
    Texture2D metallicMap;
    SamplerState metallicSampler;
    Texture2D roughnessMap;
    SamplerState roughnessSampler;
    Texture2D occlusionMap;
    SamplerState occlusionSampler;
    Texture2D emissiveMap;
    SamplerState emissiveSampler;
};

struct FrameViewData {
    float4 viewProj0;
    float4 viewProj1;
    float4 viewProj2;
    float4 viewProj3;
    float4 lightDir;
    float4 lightColor;
    float4 ambient; // rgb neutral ambient color, w environment intensity
    float4 clusterGrid;
    float4 viewport;
    float4 tint;
    // Linear exposure multiplier. Only the inline LDR variant reads it; the HDR
    // variant applies exposure in the separate tonemap pass instead.
    float4 exposure;
    // Captured environment state: x = 1 when a valid capture is bound, y = the
    // widest prefiltered mip index. A uniform switch keeps the analytic fallback
    // available in the same shader instead of duplicating the whole variant.
    float4 environment;
    // Cloud shadow state: x = 1 when the cloud shadow map is bound, y = shadow
    // strength, z = world-space region size covered by the map, w = cloud
    // occlusion applied to the environment/IBL term. Zero keeps the cloud
    // factor at 1.0 for shaders recorded without a cloud pass.
    float4 cloud;
    // Screen-space ambient occlusion state: x = 1 when the blurred AO map is
    // bound, y = radius, z = intensity, w = reserved. Zero keeps the ambient
    // term unoccluded for pipelines recorded without SSAO.
    float4 ssao;
};

struct PointLightData {
    float4 positionRadius;
    float4 colorIntensity;
};

struct ClusterHeader {
    uint offset;
    uint count;
};

struct InstanceData {
    float4 model0;
    float4 model1;
    float4 model2;
    float4 model3;
    float4 previousModel0;
    float4 previousModel1;
    float4 previousModel2;
    float4 previousModel3;
    float4 bounds; // xyz center, w radius (radius <= 0 means unbounded)
};

RESONATE_MATERIAL_BLOCK ParameterBlock<MaterialParams> materialParams;
RESONATE_FRAME_VIEW_BLOCK ParameterBlock<FrameViewData> frameView;
RESONATE_PASS_STORAGE_0 StructuredBuffer<PointLightData> pointLights;
RESONATE_PASS_STORAGE_1 StructuredBuffer<ClusterHeader> clusters;
RESONATE_PASS_STORAGE_2 StructuredBuffer<uint> clusterLightIndices;
RESONATE_PASS_STORAGE_3 StructuredBuffer<InstanceData> sceneInstances;
RESONATE_PASS_STORAGE_5 StructuredBuffer<float4> shadowData;
RESONATE_PASS_TEXTURE_0 Texture2D<float> shadowMap;
RESONATE_PASS_SAMPLER_0 SamplerComparisonState shadowSampler;

// Captured sky environment. The descriptors are always declared so one forward
// shader serves both modes; frameView.environment.x decides whether they are
// sampled or the analytic fallback runs.
RESONATE_PASS_TEXTURE_1 Texture2D<float3> environmentMap;
RESONATE_PASS_SAMPLER_1 SamplerState environmentSampler;

// Low-resolution cloud shadow map. It stores directional-light transmittance
// (1 = lit) and is declared unconditionally for the same reason: the renderer
// binds a 1x1 fully lit placeholder when clouds are disabled, so the analytic
// shading path needs no separate shader variant.
RESONATE_PASS_TEXTURE_2 Texture2D<float> cloudShadowMap;
RESONATE_PASS_SAMPLER_2 SamplerState cloudShadowSampler;

// Blurred screen-space ambient occlusion in [0, 1] (1 = unoccluded). Declared
// unconditionally like the other optional maps: the renderer binds a 1x1
// placeholder and keeps frameView.ssao.x at zero until the SSAO passes exist.
RESONATE_PASS_TEXTURE_3 Texture2D<float> ssaoMap;
RESONATE_PASS_SAMPLER_3 SamplerState ssaoSampler;

// Point-light shadow atlas: one 3x2 grid of square depth tiles per selected
// light. Entries stay disabled until a light is selected, so one shader serves
// scenes with zero, one, or up to four shadowed point lights.
RESONATE_PASS_TEXTURE_4 Texture2D<float> pointShadowMap;
RESONATE_PASS_SAMPLER_4 SamplerComparisonState pointShadowSampler;

struct PointShadowEntry {
    // Six face matrices (four columns each), then near/far/bias/enabled and
    // the light position/radius used to match the entry to a point light.
    float4 faces[24];
    float4 params;
    float4 positionRadius;
};

static const uint MAX_POINT_SHADOWS = 4;
RESONATE_PASS_STORAGE_4 StructuredBuffer<PointShadowEntry> pointShadowLights;

static const float PI = 3.14159265359;
// Roughness floor keeps the GGX denominator and the specular lobe away from
// the singularity at roughness zero.
static const float MIN_ROUGHNESS = 0.045;
// Dielectric reflectance at normal incidence.
static const float3 DIELECTRIC_F0 = float3(0.04, 0.04, 0.04);

struct VSInput {
    float3 position : POSITION;
    float3 normal : NORMAL;
    float2 uv : TEXCOORD0;
    float4 tangent : TANGENT;
    uint instanceLocation : SV_StartInstanceLocation;
};

struct VSOutput {
    float4 position : SV_Position;
    float3 worldPos : TEXCOORD1;
    float3 normal : NORMAL;
    float2 uv : TEXCOORD0;
    float4 tangent : TANGENT;
    float4 shadowCoord : TEXCOORD2;
    float4 shadowCoordNext : TEXCOORD3;
    float4 shadowBlend : TEXCOORD4;
};

struct ShadowCoords {
    float4 coord;
    float4 nextCoord;
    float4 blend;
};

float4 computeCascadeCoord(float3 worldPos, float3 normalWorld, uint cascade, float4 params, float4 texelSizes)
{
    float texelWorld = cascade == 0u ? texelSizes.x : (cascade == 1u ? texelSizes.y : (cascade == 2u ? texelSizes.z : texelSizes.w));
    float3 n = normalize(normalWorld);
    float3 biasedWorldPos = worldPos + n * (texelWorld * 1.5);
    float4 m0 = shadowData[cascade * 4u + 0u];
    float4 m1 = shadowData[cascade * 4u + 1u];
    float4 m2 = shadowData[cascade * 4u + 2u];
    float4 m3 = shadowData[cascade * 4u + 3u];
    float4 clip =
        m0 * biasedWorldPos.x +
        m1 * biasedWorldPos.y +
        m2 * biasedWorldPos.z +
        m3;
    if (clip.w <= 1.0e-5) {
        return float4(0.0, 0.0, 0.0, 0.0);
    }
    float3 ndc = clip.xyz / clip.w;
    if (ndc.x < -1.0 || ndc.x > 1.0 || ndc.y < -1.0 || ndc.y > 1.0 ||
        ndc.z < 0.0 || ndc.z > 1.0) {
        return float4(0.0, 0.0, 0.0, 0.0);
    }
    float2 uv = ndc.xy * 0.5 + 0.5;
    float mapSize = max(params.y, 1.0);
    float atlasWidth = max(params.z, 1.0);
    float cascadeWidth = mapSize / atlasWidth;
    float atlasU = (float(cascade) + uv.x) * cascadeWidth;
    return float4(atlasU, uv.y, ndc.z, 1.0 + max(params.w, 0.0));
}

ShadowCoords computeShadowCoords(float3 worldPos, float3 normalWorld)
{
    ShadowCoords result;
    result.coord = float4(0.0, 0.0, 0.0, 0.0);
    result.nextCoord = float4(0.0, 0.0, 0.0, 0.0);
    result.blend = float4(0.0, 0.0, 0.0, 0.0);
    float4 params = shadowData[18];
    uint cascadeCount = uint(max(params.x, 0.0) + 0.5);
    if (cascadeCount == 0u || cascadeCount > 4u) {
        return result;
    }
    float3 cameraPos = shadowData[16].xyz;
    float dist = distance(cameraPos, worldPos);
    if (!(dist >= 0.0) || dist > 1.0e30) {
        return result;
    }
    float4 splits = shadowData[17];
    float farLimit = cascadeCount == 2u ? splits.y : (cascadeCount == 3u ? splits.z : splits.w);
    if (dist > farLimit) {
        return result;
    }
    uint cascade = 0u;
    for (uint i = 1u; i < cascadeCount; ++i) {
        if (dist > splits[i - 1u]) {
            cascade = i;
        }
    }
    float4 texelSizes = shadowData[19];
    result.coord = computeCascadeCoord(worldPos, normalWorld, cascade, params, texelSizes);
    float overlap = max(shadowData[20].x, 0.0);
    if (cascade + 1u < cascadeCount && overlap > 0.0 && result.coord.w > 0.5) {
        float previousSplit = cascade == 0u ? 0.0 : splits[cascade - 1u];
        float boundary = splits[cascade];
        float range = max(boundary - previousSplit, 1.0e-4);
        float fadeStart = boundary - overlap * range;
        if (dist > fadeStart) {
            float weight = saturate((dist - fadeStart) / max(boundary - fadeStart, 1.0e-4));
            float4 nextCoord = computeCascadeCoord(worldPos, normalWorld, cascade + 1u, params, texelSizes);
            if (nextCoord.w > 0.5) {
                result.nextCoord = nextCoord;
                result.blend.x = weight;
            }
        }
    }
    return result;
}

[shader("vertex")]
VSOutput vsMain(VSInput input)
{
    VSOutput output;
    InstanceData instance = sceneInstances[input.instanceLocation];
    float4 world =
        instance.model0 * input.position.x +
        instance.model1 * input.position.y +
        instance.model2 * input.position.z +
        instance.model3;
    output.position =
        frameView.viewProj0 * world.x +
        frameView.viewProj1 * world.y +
        frameView.viewProj2 * world.z +
        frameView.viewProj3;
    output.worldPos = world.xyz;
    float3 worldNormal =
        instance.model0.xyz * input.normal.x +
        instance.model1.xyz * input.normal.y +
        instance.model2.xyz * input.normal.z;
    output.normal = worldNormal;
    float3 worldTangent =
        instance.model0.xyz * input.tangent.x +
        instance.model1.xyz * input.tangent.y +
        instance.model2.xyz * input.tangent.z;
    output.tangent = float4(worldTangent, input.tangent.w);
    output.uv = input.uv;
    ShadowCoords shadow = computeShadowCoords(world.xyz, worldNormal);
    output.shadowCoord = shadow.coord;
    output.shadowCoordNext = shadow.nextCoord;
    output.shadowBlend = shadow.blend;
    return output;
}

struct FSInput {
    float4 position : SV_Position;
    float3 worldPos : TEXCOORD1;
    float3 normal : NORMAL;
    float2 uv : TEXCOORD0;
    float4 tangent : TANGENT;
    float4 shadowCoord : TEXCOORD2;
    float4 shadowCoordNext : TEXCOORD3;
    float4 shadowBlend : TEXCOORD4;
};

// Select one channel from a sampled scalar map. Channel indices follow
// R = 0, G = 1, B = 2, A = 3; out-of-range selectors stay neutral.
float selectChannel(float4 value, int channel)
{
    if (channel == 0) return value.r;
    if (channel == 1) return value.g;
    if (channel == 2) return value.b;
    if (channel == 3) return value.a;
    return 1.0;
}

float3 fresnelSchlick(float cosTheta, float3 f0)
{
    return f0 + (float3(1.0, 1.0, 1.0) - f0) * pow(saturate(1.0 - cosTheta), 5.0);
}

// Trowbridge-Reitz (GGX) normal distribution.
float distributionGGX(float ndh, float roughness)
{
    float a = roughness * roughness;
    float a2 = a * a;
    float d = ndh * ndh * (a2 - 1.0) + 1.0;
    return a2 / max(PI * d * d, 1.0e-7);
}

// Height-correlated Smith visibility term, already divided by 4*NdotL*NdotV so
// the specular lobe is `D * vis * F` without a grazing-angle division.
float geometrySmithVisibility(float ndv, float ndl, float roughness)
{
    float a = roughness;
    float a2 = a * a;
    float lambdaV = ndl * sqrt(ndv * ndv * (1.0 - a2) + a2);
    float lambdaL = ndv * sqrt(ndl * ndl * (1.0 - a2) + a2);
    return 0.5 / max(lambdaV + lambdaL, 1.0e-5);
}

// Cook-Torrance BRDF for one light sample. `diffuseColor` is already scaled by
// (1 - metallic), so metals keep only their specular response.
float3 evaluateBrdf(
    float3 n,
    float3 v,
    float3 l,
    float3 diffuseColor,
    float3 f0,
    float roughness)
{
    float ndl = saturate(dot(n, l));
    if (ndl <= 0.0) {
        return float3(0.0, 0.0, 0.0);
    }
    float ndv = max(saturate(dot(n, v)), 1.0e-4);
    float3 h = normalize(v + l);
    float ndh = saturate(dot(n, h));
    float vdh = saturate(dot(v, h));
    float3 f = fresnelSchlick(vdh, f0);
    float d = distributionGGX(ndh, roughness);
    float vis = geometrySmithVisibility(ndv, ndl, roughness);
    float3 specular = d * vis * f;
    return (diffuseColor / PI + specular) * ndl;
}

// Procedural sky bands used as the environment fallback: ground, horizon and
// zenith colors derived from the neutral ambient color. The engine world is
// Z-up, so elevation is the +Z component.
float3 skyBands(float3 dir, float3 zenith, float3 horizon, float3 ground)
{
    float up = saturate(dir.z * 0.5 + 0.5);
    float3 lower = lerp(ground, horizon, saturate(up * 2.0));
    return lerp(lower, zenith, saturate(up * 2.0 - 1.0));
}

// Sky radiance including a broad glow and a tight solar lobe. The directional
// light already carries the sun's direct contribution, so these lobes only
// shape environment reflections (metals stay plausible without a probe).
float3 skyRadiance(float3 dir, float3 sunDir, float3 sunColor, float3 zenith, float3 horizon, float3 ground)
{
    float3 bands = skyBands(dir, zenith, horizon, ground);
    float sun = saturate(dot(dir, sunDir));
    return bands + sunColor * (pow(sun, 128.0) * 0.35 + pow(sun, 8.0) * 0.02);
}

// Hemisphere-averaged sky band radiance around `n`, approximating the diffuse
// irradiance integral without a prefiltered probe. Elevation is +Z.
float3 hemisphereRadiance(float3 n, float3 zenith, float3 horizon, float3 ground)
{
    float3 up = skyBands(float3(0.0, 0.0, 1.0), zenith, horizon, ground);
    float3 down = skyBands(float3(0.0, 0.0, -1.0), zenith, horizon, ground);
    float2 side = n.xy;
    float sideLength = length(side);
    float3 sideDir = sideLength > 1.0e-4
        ? float3(side.x / sideLength, side.y / sideLength, 0.0)
        : float3(1.0, 0.0, 0.0);
    float3 around = skyBands(sideDir, zenith, horizon, ground);
    float t = saturate(n.z * 0.5 + 0.5);
    float3 low = lerp(down, around, saturate(t * 2.0));
    return lerp(low, up, saturate(t * 2.0 - 1.0));
}

// Karis' analytic split-sum approximation for the environment BRDF.
float3 environmentBrdf(float3 f0, float roughness, float ndv)
{
    const float4 c0 = float4(-1.0, -0.0275, -0.572, 0.022);
    const float4 c1 = float4(1.0, 0.0425, 1.04, -0.04);
    float4 r = roughness * c0 + c1;
    float a004 = min(r.x * r.x, exp2(-9.28 * ndv)) * r.x + r.y;
    float2 ab = float2(-1.04, 1.04) * a004 + r.zw;
    return f0 * ab.x + float3(ab.y, ab.y, ab.y);
}

// Equirectangular lookup shared with sky.slang; the captured environment map is
// stored in that parameterisation so reflections and the visible sky agree.
// The pole is +Z to match the engine's Z-up world.
float2 environmentEquirectUv(float3 direction)
{
    float3 dir = normalize(direction);
    float u = atan2(dir.y, dir.x) / (2.0 * 3.14159265359) + 0.5;
    float v = acos(clamp(dir.z, -1.0, 1.0)) / 3.14159265359;
    return float2(u, v);
}

float3 sanitizeColor(float3 color)
{
    if (isnan(color.x) || isnan(color.y) || isnan(color.z) ||
        isinf(color.x) || isinf(color.y) || isinf(color.z)) {
        return float3(0.0, 0.0, 0.0);
    }
    return max(color, float3(0.0, 0.0, 0.0));
}

bool isFiniteVector(float3 value)
{
    return !(isnan(value.x) || isnan(value.y) || isnan(value.z) ||
        isinf(value.x) || isinf(value.y) || isinf(value.z));
}

float sampleCascadeShadow(float4 shadowCoord)
{
    if (shadowCoord.w <= 0.5) {
        return 1.0;
    }
    float4 params = shadowData[18];
    float mapSize = max(params.y, 1.0);
    float atlasWidth = max(params.z, 1.0);
    float2 texel = float2(1.0 / atlasWidth, 1.0 / mapSize);
    float cascadeWidth = mapSize / atlasWidth;
    float slice = floor(shadowCoord.x / cascadeWidth);
    float uMin = slice * cascadeWidth + 0.5 * texel.x;
    float uMax = (slice + 1.0) * cascadeWidth - 0.5 * texel.x;
    float vMin = 0.5 * texel.y;
    float vMax = 1.0 - 0.5 * texel.y;
    float2 uv = float2(clamp(shadowCoord.x, uMin, uMax), clamp(shadowCoord.y, vMin, vMax));
    float compareDepth = shadowCoord.z + (shadowCoord.w - 1.0);
    // Hardware-filtered comparison sampling performs bilinear PCF per tap.
    // Five taps spread across +/-1 texel produce a continuous ~3x3-texel
    // penumbra without discrete PCF shade bands.
    float sum = shadowMap.SampleCmpLevelZero(shadowSampler, uv, compareDepth);
    const float2 offsets[4] = {
        float2(1.0, 1.0),
        float2(-1.0, 1.0),
        float2(1.0, -1.0),
        float2(-1.0, -1.0),
    };
    for (int i = 0; i < 4; ++i)
    {
        float2 tapUv = float2(
            clamp(uv.x + offsets[i].x * texel.x, uMin, uMax),
            clamp(uv.y + offsets[i].y * texel.y, vMin, vMax));
        sum += shadowMap.SampleCmpLevelZero(shadowSampler, tapUv, compareDepth);
    }
    return sum / 5.0;
}

float sampleDirectionalShadow(float4 shadowCoord, float4 shadowCoordNext, float blend)
{
    float current = sampleCascadeShadow(shadowCoord);
    if (blend > 0.0 && shadowCoordNext.w > 0.5) {
        float next = sampleCascadeShadow(shadowCoordNext);
        current = lerp(current, next, saturate(blend));
    }
    return current;
}

// Sample the point-light shadow atlas for one selected slot. The faces are
// chosen by the dominant axis of the light-to-surface vector, which matches the
// six matrices the renderer uploads.
float samplePointShadow(uint slot, float3 worldPos)
{
    PointShadowEntry entry = pointShadowLights[slot];
    if (entry.params.w <= 0.5) {
        return 1.0;
    }
    float3 offset = worldPos - entry.positionRadius.xyz;
    float3 absOffset = abs(offset);
    uint face = 0;
    if (absOffset.x >= absOffset.y && absOffset.x >= absOffset.z) {
        face = offset.x >= 0.0 ? 0 : 1;
    } else if (absOffset.y >= absOffset.z) {
        face = offset.y >= 0.0 ? 2 : 3;
    } else {
        face = offset.z >= 0.0 ? 4 : 5;
    }
    float4 m0 = entry.faces[face * 4 + 0];
    float4 m1 = entry.faces[face * 4 + 1];
    float4 m2 = entry.faces[face * 4 + 2];
    float4 m3 = entry.faces[face * 4 + 3];
    float4 clip = m0 * worldPos.x + m1 * worldPos.y + m2 * worldPos.z + m3;
    if (clip.w <= 1.0e-5) {
        return 1.0;
    }
    float3 ndc = clip.xyz / clip.w;
    if (ndc.x < -1.0 || ndc.x > 1.0 || ndc.y < -1.0 || ndc.y > 1.0 ||
        ndc.z < 0.0 || ndc.z > 1.0) {
        return 1.0;
    }
    // Each light occupies a 3x2 block of tiles; the atlas stacks the blocks
    // vertically. `params.y` is the total tile-row count (2 per light).
    float rows = max(entry.params.y, 2.0);
    float columns = 3.0;
    float2 tileSize = float2(1.0 / columns, 1.0 / rows);
    float2 tile = float2(float(face % 3), float(slot) * 2.0 + float(face / 3));
    float2 uv = ndc.xy * 0.5 + 0.5;
    float2 atlasUv = (tile + uv) * tileSize;
    float2 texel = tileSize / max(entry.params.x, 1.0);
    float2 uvMin = tile * tileSize + 0.5 * texel;
    float2 uvMax = (tile + 1.0) * tileSize - 0.5 * texel;
    float compareDepth = ndc.z + entry.params.z;
    // A 3x3 tap grid inside the tile gives a compact PCF penumbra without
    // sampling neighbouring faces.
    float sum = 0.0;
    for (int y = -1; y <= 1; ++y)
    {
        for (int x = -1; x <= 1; ++x)
        {
            float2 tap = clamp(atlasUv + float2(float(x), float(y)) * texel, uvMin, uvMax);
            sum += pointShadowMap.SampleCmpLevelZero(pointShadowSampler, tap, compareDepth);
        }
    }
    return sum / 9.0;
}

// Find the atlas slot of a point light by matching its position and radius.
// Entries are unique per light, and lights outside the selection keep the term
// fully lit.
float samplePointLightShadow(float3 worldPos, PointLightData light)
{
    for (uint slot = 0; slot < MAX_POINT_SHADOWS; ++slot)
    {
        PointShadowEntry entry = pointShadowLights[slot];
        if (entry.params.w <= 0.5) {
            continue;
        }
        if (distance(entry.positionRadius.xyz, light.positionRadius.xyz) < 1.0e-4) {
            return samplePointShadow(slot, worldPos);
        }
    }
    return 1.0;
}

// Sample the cloud shadow map for a world position. The map is centred on the
// camera and covers a fixed world-space region; outside it, and when no cloud
// pass was recorded, the factor stays at 1.0 so only the CSM term darkens the
// directional light.
float sampleCloudShadow(float3 worldPos)
{
    if (frameView.cloud.x <= 0.5) {
        return 1.0;
    }
    float region = max(frameView.cloud.z, 1.0);
    float3 cameraPos = shadowData[16].xyz;
    float2 uv = 0.5 + (worldPos.xy - cameraPos.xy) / region;
    float edge = max(abs(uv.x * 2.0 - 1.0), abs(uv.y * 2.0 - 1.0));
    float fade = smoothstep(1.0, 0.75, edge);
    float sampled = cloudShadowMap.SampleLevel(cloudShadowSampler, clamp(uv, 0.0, 1.0), 0.0);
    if (isnan(sampled) || isinf(sampled)) {
        return 1.0;
    }
    return lerp(1.0, saturate(sampled), fade);
}

// Surface shading shared by both fragment entry points. The result is linear
// scene radiance; only the entry point decides how it reaches the LDR target.
float3 shadeSurface(FSInput input)
{
    float3 geometricNormal = normalize(input.normal);
    if (!isFiniteVector(geometricNormal) || dot(geometricNormal, geometricNormal) < 1.0e-8) {
        geometricNormal = float3(0.0, 0.0, 1.0);
    }
    float3 n = geometricNormal;
    if (materialParams.normalEnabled != 0) {
        float3 tangentNormal =
            materialParams.normalMap.Sample(materialParams.normalSampler, input.uv).rgb * 2.0 - 1.0;
        if (isFiniteVector(tangentNormal)) {
            tangentNormal.xy *= materialParams.normalScale;
            float3 tangent =
                input.tangent.xyz - geometricNormal * dot(geometricNormal, input.tangent.xyz);
            float tangentLengthSq = dot(tangent, tangent);
            if (isFiniteVector(tangent) && tangentLengthSq > 1.0e-8) {
                tangent *= rsqrt(tangentLengthSq);
                float sign = input.tangent.w < 0.0 ? -1.0 : 1.0;
                float3 bitangent = cross(geometricNormal, tangent) * sign;
                float3 mapped =
                    tangent * tangentNormal.x +
                    bitangent * tangentNormal.y +
                    geometricNormal * tangentNormal.z;
                if (isFiniteVector(mapped) && dot(mapped, mapped) > 1.0e-8) {
                    n = normalize(mapped);
                }
            }
        }
    }
    float3 v = normalize(shadowData[16].xyz - input.worldPos);
    if (!isFiniteVector(v) || dot(v, v) < 1.0e-8) {
        v = n;
    }

    float4 albedo = materialParams.albedo.Sample(materialParams.albedoSampler, input.uv);
    float3 base = materialParams.baseColor.rgb * albedo.rgb;
    float metallic = saturate(materialParams.metallic);
    if (materialParams.metallicChannel >= 0) {
        float4 sample = materialParams.metallicMap.Sample(materialParams.metallicSampler, input.uv);
        metallic = saturate(metallic * selectChannel(sample, materialParams.metallicChannel));
    }
    float roughness = clamp(materialParams.roughness, MIN_ROUGHNESS, 1.0);
    if (materialParams.roughnessChannel >= 0) {
        float4 sample = materialParams.roughnessMap.Sample(materialParams.roughnessSampler, input.uv);
        roughness = clamp(
            roughness * selectChannel(sample, materialParams.roughnessChannel),
            MIN_ROUGHNESS,
            1.0);
    }
    float materialOcclusion = 1.0;
    if (materialParams.occlusionChannel >= 0) {
        float4 sample = materialParams.occlusionMap.Sample(materialParams.occlusionSampler, input.uv);
        materialOcclusion = saturate(selectChannel(sample, materialParams.occlusionChannel));
    }
    float3 emissive = float3(0.0, 0.0, 0.0);
    if (materialParams.emissiveEnabled != 0) {
        float3 emissiveSample =
            materialParams.emissiveMap.Sample(materialParams.emissiveSampler, input.uv).rgb;
        emissive = materialParams.emissiveColor.rgb * emissiveSample *
            max(materialParams.emissiveStrength, 0.0);
        if (!isFiniteVector(emissive)) {
            emissive = float3(0.0, 0.0, 0.0);
        }
    }
    float3 diffuseColor = base * (1.0 - metallic);
    float3 f0 = lerp(DIELECTRIC_F0, base, metallic);

    float cloudShadow = sampleCloudShadow(input.worldPos);
    float shadow = sampleDirectionalShadow(input.shadowCoord, input.shadowCoordNext, input.shadowBlend.x)
        * cloudShadow;
    float3 sunDir = normalize(frameView.lightDir.xyz);
    float3 sunRadiance = frameView.lightColor.rgb * shadow;
    float3 color = evaluateBrdf(n, v, sunDir, diffuseColor, f0, roughness) * sunRadiance;

    uint gridX = max(uint(frameView.clusterGrid.x), 1u);
    uint gridY = max(uint(frameView.clusterGrid.y), 1u);
    uint slices = max(uint(frameView.clusterGrid.z), 1u);
    float tileSize = max(frameView.clusterGrid.w, 1.0);
    uint tileX = min(uint(max(input.position.x, 0.0) / tileSize), gridX - 1u);
    uint tileY = min(uint(max(input.position.y, 0.0) / tileSize), gridY - 1u);
    uint slice = min(uint(saturate(1.0 - input.position.z) * float(slices)), slices - 1u);
    uint clusterIndex = (slice * gridY + tileY) * gridX + tileX;
    ClusterHeader header = clusters[clusterIndex];
    for (uint i = 0u; i < header.count; ++i)
    {
        uint lightIndex = clusterLightIndices[header.offset + i];
        PointLightData light = pointLights[lightIndex];
        float3 toLight = light.positionRadius.xyz - input.worldPos;
        float dist = length(toLight);
        float radius = max(light.positionRadius.w, 0.001);
        float atten = saturate(1.0 - dist / radius);
        float3 l = toLight / max(dist, 0.001);
        float3 radiance = light.colorIntensity.rgb * (atten * atten);
        float pointShadow = samplePointLightShadow(input.worldPos, light);
        color += evaluateBrdf(n, v, l, diffuseColor, f0, roughness) * radiance *
            pointShadow;
    }

    // Environment term. The intensity is shared with the analytic fallback
    // through the frame-view ambient alpha, so switching to the captured
    // environment never introduces a second global strength knob.
    float environmentIntensity = max(frameView.ambient.w, 0.0);
    // Cloud occlusion also attenuates the environment/IBL term under the cloud
    // shadow so a cloud deck darkens indirect light instead of only direct sun.
    if (frameView.cloud.x > 0.5)
    {
        environmentIntensity *= lerp(1.0, cloudShadow, saturate(frameView.cloud.w));
    }
    float ndv = max(saturate(dot(n, v)), 1.0e-4);
    float3 irradiance;
    float3 radiance;
    if (frameView.environment.x > 0.5) {
        // Captured environment: the diffuse term reads the widest prefiltered
        // mip (an energy-averaged irradiance proxy) and the specular term reads
        // the roughness-mapped mip. The prefilter already widens the lobe with
        // roughness, so the reflection vector is used raw instead of being
        // lerped toward the normal, which would blur the lobe twice.
        float maxEnvironmentLod = max(frameView.environment.y, 0.0);
        irradiance = environmentMap.SampleLevel(
            environmentSampler, environmentEquirectUv(n), maxEnvironmentLod);
        float3 capturedReflection = normalize(reflect(-v, n));
        radiance = environmentMap.SampleLevel(
            environmentSampler,
            environmentEquirectUv(capturedReflection),
            roughness * maxEnvironmentLod);
    } else {
        // Procedural hemisphere environment: no probe assets are required, and
        // the surrounding sky color is driven by the neutral ambient color plus
        // the directional light so metals still receive a plausible reflection.
        float3 zenith = frameView.ambient.rgb * 1.35;
        float3 horizon = frameView.ambient.rgb * 0.85;
        float3 ground = frameView.ambient.rgb * 0.32;
        irradiance = hemisphereRadiance(n, zenith, horizon, ground);
        float3 reflected = reflect(-v, n);
        reflected = normalize(lerp(reflected, n, roughness * roughness));
        radiance = skyRadiance(reflected, sunDir, frameView.lightColor.rgb, zenith, horizon, ground);
    }
    // Screen-space ambient occlusion attenuates only the indirect
    // (environment) term. Direct sunlight and clustered point lights keep their
    // full intensity, so contact shadows never darken a lit surface beyond the
    // occlusion it actually receives from the surrounding geometry. The
    // material occlusion map combines with SSAO on the same indirect term.
    float ambientOcclusion = 1.0;
    if (frameView.ssao.x > 0.5)
    {
        float sampledOcclusion =
            ssaoMap.SampleLevel(ssaoSampler, input.position.xy * frameView.viewport.zw, 0.0);
        if (!isnan(sampledOcclusion) && !isinf(sampledOcclusion))
        {
            ambientOcclusion = saturate(sampledOcclusion);
        }
    }
    ambientOcclusion = saturate(ambientOcclusion * materialOcclusion);
    float3 environment = (irradiance * diffuseColor + radiance * environmentBrdf(f0, roughness, ndv))
        * (environmentIntensity * ambientOcclusion);

    return sanitizeColor(color + environment + emissive + frameView.tint.rgb);
}

[shader("fragment")]
float4 fsMain(FSInput input) : SV_Target
{
    // HDR variant: keep linear scene color so the exposure/tonemap pass can
    // resolve it and future HDR post-processing has unclamped radiance.
    return float4(shadeSurface(input), 1.0);
}

// Inline LDR variant used when the pipeline has no HDR scene target. It applies
// the same exposure + PBR Neutral curve as the HDR resolve pass and then
// dithers by one sRGB code step, because the 8-bit sRGB attachment quantises
// right after this shader.
[shader("fragment")]
float4 fsMainLdr(FSInput input) : SV_Target
{
    float exposure = frameView.exposure.x;
    if (isnan(exposure) || isinf(exposure)) {
        exposure = 1.0;
    }
    float3 exposed = sanitizeColor(shadeSurface(input) * max(exposure, 0.0));
    float3 toned = saturate(resonateNeutralTonemap(exposed));
    float3 dithered = saturate(toned + resonateSrgbQuantizationDither(toned, input.position.xy));
    return float4(dithered, 1.0);
}
