#include "resonate_core.slang"

// Prefilter one mip of the captured sky environment map.
//
// The environment is stored as an equirectangular 2D texture. Mip 0 is the raw
// HDR capture; every following mip is produced by this pass from the previous
// one, so the filter is progressive: each level widens the lobe further instead
// of convolving the full-resolution map again. Sampling a level by roughness
// therefore reproduces the roughness 0 -> 1 progression without re-filtering at
// runtime.
//
// The tap pattern is a deterministic cosine-weighted cone around the output
// direction. The weights sum to one, so a smooth environment keeps its average
// radiance and a bright sun spreads over a wider solid angle instead of
// exploding when the cone grows.

struct SkyPrefilterParams {
    // Linear roughness of the destination mip in [0, 1].
    float roughness;
    float reserved0;
    float reserved1;
    float reserved2;
};

RESONATE_PUSH_CONSTANT ConstantBuffer<SkyPrefilterParams> prefilterParams;
RESONATE_PASS_TEXTURE_0 Texture2D<float3> sourceEnvironment;
RESONATE_PASS_SAMPLER_0 SamplerState sourceSampler;

struct SkyPrefilterVSOutput {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

// Same fullscreen-triangle convention as every other post-process pass.
[shader("vertex")]
SkyPrefilterVSOutput vsSkyPrefilter(uint vertexId : SV_VertexID)
{
    float2 uv = float2((vertexId << 1u) & 2u, vertexId & 2u);
    SkyPrefilterVSOutput output;
    output.position = float4(uv * 2.0 - 1.0, 0.0, 1.0);
    output.uv = uv;
    return output;
}

// Mirrors sky.slang: the captured map and the surface shader must agree on the
// direction convention, otherwise reflections point at the wrong sky band.
float2 prefilterEquirectUv(float3 direction)
{
    float3 dir = normalize(direction);
    float u = atan2(dir.y, dir.x) / (2.0 * 3.14159265359) + 0.5;
    float v = acos(clamp(dir.z, -1.0, 1.0)) / 3.14159265359;
    return float2(u, v);
}

float3 prefilterEquirectDirection(float2 uv)
{
    float phi = (uv.x - 0.5) * 2.0 * 3.14159265359;
    float theta = uv.y * 3.14159265359;
    float sinTheta = sin(theta);
    return float3(sinTheta * cos(phi), sinTheta * sin(phi), cos(theta));
}

[shader("fragment")]
float4 fsSkyPrefilter(SkyPrefilterVSOutput input) : SV_Target
{
    float3 direction = prefilterEquirectDirection(input.uv);
    float roughness = saturate(prefilterParams.roughness);

    // Up to ~80 degrees of half-angle at roughness 1: the highest level is a
    // wide average that doubles as the diffuse irradiance proxy.
    float coneAngle = roughness * roughness * 1.4;
    float cosMax = cos(coneAngle);

    // Any tangent basis is valid because the tap pattern is rotationally
    // symmetric; pick a stable one that never degenerates at the Z poles.
    float3 up = abs(direction.z) < 0.99 ? float3(0.0, 0.0, 1.0) : float3(1.0, 0.0, 0.0);
    float3 tangent = normalize(cross(up, direction));
    float3 bitangent = cross(direction, tangent);

    const uint tapCount = 24u;
    float3 accumulated = float3(0.0, 0.0, 0.0);
    float weightSum = 0.0;
    for (uint i = 0u; i < tapCount; ++i)
    {
        float t = (float(i) + 0.5) / float(tapCount);
        // sqrt() bias packs more taps near the centre of the cone, which is
        // where the previous level carries the most detail.
        float cosTheta = lerp(1.0, cosMax, sqrt(t));
        float sinTheta = sqrt(max(0.0, 1.0 - cosTheta * cosTheta));
        float phi = float(i) * 2.39996323;
        float3 tapDirection = normalize(
            direction * cosTheta +
            tangent * (cos(phi) * sinTheta) +
            bitangent * (sin(phi) * sinTheta));
        float weight = cosTheta;
        // The source view exposes exactly one mip, so the lookup always reads
        // level 0 of that view without any LOD clamping ambiguity.
        accumulated += sourceEnvironment.SampleLevel(
            sourceSampler, prefilterEquirectUv(tapDirection), 0.0) * weight;
        weightSum += weight;
    }

    float3 filtered = accumulated / max(weightSum, 1.0e-4);
    if (isnan(filtered.x) || isnan(filtered.y) || isnan(filtered.z) ||
        isinf(filtered.x) || isinf(filtered.y) || isinf(filtered.z))
    {
        return float4(0.0, 0.0, 0.0, 1.0);
    }
    return float4(max(filtered, float3(0.0, 0.0, 0.0)), 1.0);
}
