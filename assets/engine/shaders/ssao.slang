#include "resonate_core.slang"

// Half-resolution screen-space ambient occlusion generation.
//
// The pass reconstructs view-space positions from the depth-prepass result,
// derives the normal from position derivatives and accumulates a small
// deterministic hemisphere kernel. A separate depth-aware blur pass removes the
// sampling noise. The forward pass samples the blurred result with linear
// filtering.
//
// The projection convention matches `perspective_rh_reverse_z`: reverse-Z with
// view-space depth `z` negative in front of the camera, clip.w = P32*z + P33.

// Shared push-constant layout with the blur pass:
// x = P00, y = P11, z = P22, w = P23.
struct SsaoParams {
    float4 projInfo;
    // x = viewport width, y = viewport height, z = radius in view units,
    // w = depth bias in view units.
    float4 screenParams;
    // x = intensity, y = per-frame rotation seed, z = P32, w = P33.
    float4 shadeParams;
    // x = near fade distance, y = far fade start, z = far fade end.
    float4 fadeParams;
};

RESONATE_PUSH_CONSTANT ConstantBuffer<SsaoParams> ssaoParams;
RESONATE_PASS_TEXTURE_0 Texture2D<float> ssaoDepth;
RESONATE_PASS_SAMPLER_0 SamplerState ssaoDepthSampler;

// Same fullscreen-triangle convention as the blit/tonemap/sky passes. `uv` is
// the normalized framebuffer coordinate, matching the depth texture.
struct SsaoVSOutput {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

[shader("vertex")]
SsaoVSOutput vsSsao(uint vertexId : SV_VertexID)
{
    float2 uv = float2((vertexId << 1u) & 2u, vertexId & 2u);
    SsaoVSOutput output;
    output.position = float4(uv * 2.0 - 1.0, 0.0, 1.0);
    output.uv = uv;
    return output;
}

// Reverse the projection for one non-linear depth sample and return view-space
// z. The denominator is guarded so a malformed depth can never divide by zero.
float ssaoViewDepth(float depth, float4 projInfo, float4 shadeParams)
{
    float denominator = depth * shadeParams.z - projInfo.z;
    if (abs(denominator) < 1.0e-7)
    {
        return -1.0e9;
    }
    return (projInfo.w - depth * shadeParams.w) / denominator;
}

float3 ssaoViewPosition(float2 uv, float depth, float4 projInfo, float4 shadeParams)
{
    float z = ssaoViewDepth(depth, projInfo, shadeParams);
    float w = shadeParams.z * z + shadeParams.w;
    float2 ndc = uv * 2.0 - 1.0;
    return float3(
        ndc.x * w / max(abs(projInfo.x), 1.0e-6),
        ndc.y * w / max(abs(projInfo.y), 1.0e-6),
        z);
}

// Project a view-space point and return normalized framebuffer coordinates.
float2 ssaoProject(float3 position, float4 projInfo, float4 shadeParams)
{
    float clipX = projInfo.x * position.x;
    float clipY = projInfo.y * position.y;
    float clipW = shadeParams.z * position.z + shadeParams.w;
    if (clipW <= 1.0e-5)
    {
        return float2(-1.0, -1.0);
    }
    return float2(clipX, clipY) / clipW * 0.5 + 0.5;
}

[shader("fragment")]
float4 fsSsao(SsaoVSOutput input) : SV_Target
{
    const float4 projInfo = ssaoParams.projInfo;
    const float4 shade = ssaoParams.shadeParams;
    const float2 size = max(ssaoParams.screenParams.xy, float2(1.0, 1.0));
    const float radius = max(ssaoParams.screenParams.z, 1.0e-4);
    const float bias = max(ssaoParams.screenParams.w, 0.0);
    const float intensity = max(shade.x, 0.0);
    const float2 uv = input.position.xy / size;

    float depth = ssaoDepth.SampleLevel(ssaoDepthSampler, saturate(uv), 0.0);
    // Reverse-Z 0 is the far plane; the background receives no occlusion.
    if (isnan(depth) || isinf(depth) || depth <= 1.0e-6 || depth >= 1.0)
    {
        return float4(1.0, 0.0, 0.0, 1.0);
    }

    float3 viewPosition = ssaoViewPosition(uv, depth, projInfo, shade);
    if (!isfinite(viewPosition.x) || !isfinite(viewPosition.y) || !isfinite(viewPosition.z))
    {
        return float4(1.0, 0.0, 0.0, 1.0);
    }

    // Normal from the reconstructed positions. The graph is rasterized with a
    // Y-flipped NDC/framebuffer mapping, so flip the derivative normal toward
    // the camera instead of assuming a fixed winding.
    float3 normal = cross(ddx(viewPosition), ddy(viewPosition));
    float normalLengthSq = dot(normal, normal);
    normal = normalLengthSq > 1.0e-12
        ? normal * rsqrt(normalLengthSq)
        : normalize(-viewPosition);
    if (dot(normal, -viewPosition) < 0.0)
    {
        normal = -normal;
    }

    // Deterministic tangent frame rotated per pixel by interleaved gradient
    // noise. The frame only orients the fixed kernel, so no frame-to-frame
    // history is involved.
    float noise = resonateInterleavedGradientNoise(input.position.xy + shade.y);
    float rotation = noise * 6.28318530718;
    float3 helper = abs(normal.z) < 0.99 ? float3(0.0, 0.0, 1.0) : float3(1.0, 0.0, 0.0);
    float3 tangent = normalize(cross(normal, helper));
    float3 bitangent = cross(normal, tangent);

    float occlusion = 0.0;
    const int SAMPLE_COUNT = 8;
    for (int sampleIndex = 0; sampleIndex < SAMPLE_COUNT; ++sampleIndex)
    {
        float fraction = (float(sampleIndex) + 0.5) / float(SAMPLE_COUNT);
        float angle = rotation + float(sampleIndex) * 2.39996322973;
        float2 disk = float2(cos(angle), sin(angle)) * sqrt(fraction);
        float lift = sqrt(max(1.0 - fraction, 0.0));
        float3 direction = tangent * disk.x + bitangent * disk.y + normal * lift;
        float3 samplePosition = viewPosition + direction * radius;
        float2 sampleUv = ssaoProject(samplePosition, projInfo, shade);
        if (sampleUv.x < 0.0 || sampleUv.x > 1.0 || sampleUv.y < 0.0 || sampleUv.y > 1.0)
        {
            continue;
        }
        float sampledDepth = ssaoDepth.SampleLevel(ssaoDepthSampler, sampleUv, 0.0);
        if (sampledDepth <= 1.0e-6 || sampledDepth >= 1.0)
        {
            continue;
        }
        float occluderZ = ssaoViewDepth(sampledDepth, projInfo, shade);
        // View-space z is negative in front of the camera: an occluder closer
        // than the sample has a larger (less negative) z.
        float dz = samplePosition.z - occluderZ;
        if (dz < -bias && dz > -2.0 * radius)
        {
            occlusion += 1.0;
        }
    }

    float distanceToCamera = -viewPosition.z;
    float nearFade = smoothstep(0.0, max(ssaoParams.fadeParams.x, 1.0e-3), distanceToCamera);
    float farStart = max(ssaoParams.fadeParams.y, ssaoParams.fadeParams.x);
    float farEnd = max(ssaoParams.fadeParams.z, farStart + 1.0e-3);
    float farFade = 1.0 - smoothstep(farStart, farEnd, distanceToCamera);
    float ao = 1.0 - saturate(occlusion / float(SAMPLE_COUNT)) * intensity;
    ao = saturate(lerp(1.0, ao, saturate(nearFade * farFade)));
    if (isnan(ao) || isinf(ao))
    {
        ao = 1.0;
    }
    return float4(ao, 0.0, 0.0, 1.0);
}
