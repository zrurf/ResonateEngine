#include "resonate_core.slang"

struct MaterialParams {
    float4 baseColor;
    Texture2D albedo;
    SamplerState albedoSampler;
};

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
    float4 bounds; // xyz center, w radius (radius <= 0 means unbounded)
};

struct PushData {
    uint instanceIndex;
};

RESONATE_MATERIAL_BLOCK ParameterBlock<MaterialParams> materialParams;
RESONATE_FRAME_VIEW_BLOCK ParameterBlock<FrameViewData> frameView;
RESONATE_PUSH_CONSTANT ConstantBuffer<PushData> pushData;
RESONATE_PASS_STORAGE_0 StructuredBuffer<PointLightData> pointLights;
RESONATE_PASS_STORAGE_1 StructuredBuffer<ClusterHeader> clusters;
RESONATE_PASS_STORAGE_2 StructuredBuffer<uint> clusterLightIndices;
RESONATE_PASS_STORAGE_3 StructuredBuffer<InstanceData> sceneInstances;
RESONATE_PASS_STORAGE_5 StructuredBuffer<float4> shadowData;
RESONATE_PASS_TEXTURE_0 Texture2D<float> shadowMap;
RESONATE_PASS_SAMPLER_0 SamplerComparisonState shadowSampler;

struct VSInput {
    float3 position : POSITION;
    float3 normal : NORMAL;
    float2 uv : TEXCOORD0;
};

struct VSOutput {
    float4 position : SV_Position;
    float3 worldPos : TEXCOORD1;
    float3 normal : NORMAL;
    float2 uv : TEXCOORD0;
    float4 shadowCoord : TEXCOORD2;
};

float4 computeShadowCoord(float3 worldPos, float3 normalWorld)
{
    float4 params = shadowData[10];
    uint cascadeCount = uint(params.x + 0.5);
    if (cascadeCount == 0u) {
        return float4(0.0, 0.0, 0.0, 0.0);
    }
    float3 cameraPos = shadowData[8].xyz;
    float dist = distance(cameraPos, worldPos);
    float4 splits = shadowData[9];
    uint cascade = 0u;
    for (uint i = 1u; i < cascadeCount; ++i) {
        float limit = i == 1u ? splits.x : (i == 2u ? splits.y : splits.z);
        if (dist > limit) {
            cascade = i;
        }
    }
    float4 texelSizes = shadowData[11];
    float texelWorld = cascade == 0u ? texelSizes.x : (cascade == 1u ? texelSizes.y : texelSizes.z);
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

[shader("vertex")]
VSOutput vsMain(VSInput input)
{
    VSOutput output;
    InstanceData instance = sceneInstances[pushData.instanceIndex];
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
    output.uv = input.uv;
    output.shadowCoord = computeShadowCoord(world.xyz, worldNormal);
    return output;
}

struct FSInput {
    float4 position : SV_Position;
    float3 worldPos : TEXCOORD1;
    float3 normal : NORMAL;
    float2 uv : TEXCOORD0;
    float4 shadowCoord : TEXCOORD2;
};

[shader("fragment")]
float4 fsMain(FSInput input) : SV_Target
{
    float3 normal = normalize(input.normal);
    float3 lightDir = normalize(frameView.lightDir.xyz);
    float ndl = saturate(dot(normal, lightDir) * 0.5 + 0.5);
    float3 albedo = materialParams.albedo.Sample(materialParams.albedoSampler, input.uv).rgb;
    float3 base = materialParams.baseColor.rgb * albedo;
    float shadow = 1.0;
    if (input.shadowCoord.w > 0.5) {
        float4 params = shadowData[10];
        float mapSize = max(params.y, 1.0);
        float atlasWidth = max(params.z, 1.0);
        float2 texel = float2(1.0 / atlasWidth, 1.0 / mapSize);
        float cascadeWidth = mapSize / atlasWidth;
        float slice = floor(input.shadowCoord.x / cascadeWidth);
        float uMin = slice * cascadeWidth + 0.5 * texel.x;
        float uMax = (slice + 1.0) * cascadeWidth - 0.5 * texel.x;
        float vMin = 0.5 * texel.y;
        float vMax = 1.0 - 0.5 * texel.y;
        float2 uv = float2(clamp(input.shadowCoord.x, uMin, uMax), clamp(input.shadowCoord.y, vMin, vMax));
        float compareDepth = input.shadowCoord.z + (input.shadowCoord.w - 1.0);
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
        shadow = sum / 5.0;
    }
    float3 color =
        base * frameView.lightColor.rgb * (0.35 + 0.65 * ndl) * shadow +
        frameView.ambient.rgb * base;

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
        float pointNdl = saturate(dot(normal, toLight / max(dist, 0.001)));
        color += base * light.colorIntensity.rgb * (pointNdl * atten * atten);
    }
    return float4(color + frameView.tint.rgb, 1.0);
}
