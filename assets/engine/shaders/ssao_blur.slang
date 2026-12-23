#include "resonate_core.slang"

// Depth-aware 3x3 blur for the half-resolution SSAO result.
//
// Neighbours are weighted by their view-space depth difference so foreground
// occlusion never bleeds onto a background surface behind a depth edge. It
// shares the push-constant layout and projection convention of `ssao.slang`.

// x = P00, y = P11, z = P22, w = P23.
struct SsaoBlurParams {
    float4 projInfo;
    // x = 1/width, y = 1/height of the raw AO target.
    float4 texel;
    // x = view-depth difference threshold, z = P32, w = P33.
    float4 depthParams;
    float4 reserved;
};

RESONATE_PUSH_CONSTANT ConstantBuffer<SsaoBlurParams> ssaoBlurParams;
RESONATE_PASS_TEXTURE_0 Texture2D<float> ssaoDepth;
RESONATE_PASS_SAMPLER_0 SamplerState ssaoDepthSampler;
RESONATE_PASS_TEXTURE_1 Texture2D<float> ssaoSource;
RESONATE_PASS_SAMPLER_1 SamplerState ssaoSourceSampler;

struct SsaoBlurVSOutput {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

[shader("vertex")]
SsaoBlurVSOutput vsSsaoBlur(uint vertexId : SV_VertexID)
{
    float2 uv = float2((vertexId << 1u) & 2u, vertexId & 2u);
    SsaoBlurVSOutput output;
    output.position = float4(uv * 2.0 - 1.0, 0.0, 1.0);
    output.uv = uv;
    return output;
}

float ssaoBlurViewDepth(float depth, float4 projInfo, float4 depthParams)
{
    float denominator = depth * depthParams.z - projInfo.z;
    if (abs(denominator) < 1.0e-7)
    {
        return -1.0e9;
    }
    return (projInfo.w - depth * depthParams.w) / denominator;
}

[shader("fragment")]
float4 fsSsaoBlur(SsaoBlurVSOutput input) : SV_Target
{
    const float4 projInfo = ssaoBlurParams.projInfo;
    const float4 depthParams = ssaoBlurParams.depthParams;
    const float2 texel = max(ssaoBlurParams.texel.xy, float2(1.0e-6, 1.0e-6));
    const float threshold = max(depthParams.x, 1.0e-4);
    const float2 uv = input.position.xy * texel;

    float centerDepth = ssaoDepth.SampleLevel(ssaoDepthSampler, saturate(uv), 0.0);
    if (centerDepth <= 1.0e-6 || centerDepth >= 1.0)
    {
        return float4(1.0, 0.0, 0.0, 1.0);
    }
    float centerZ = ssaoBlurViewDepth(centerDepth, projInfo, depthParams);

    float sum = 0.0;
    float weightSum = 0.0;
    for (int y = -1; y <= 1; ++y)
    {
        for (int x = -1; x <= 1; ++x)
        {
            float2 sampleUv = saturate(uv + float2(float(x), float(y)) * texel);
            float neighbourDepth = ssaoDepth.SampleLevel(ssaoDepthSampler, sampleUv, 0.0);
            float neighbourZ = ssaoBlurViewDepth(neighbourDepth, projInfo, depthParams);
            float weight = 1.0 / (1.0 + abs(neighbourZ - centerZ) / threshold);
            float occlusionValue = ssaoSource.SampleLevel(ssaoSourceSampler, sampleUv, 0.0);
            if (isnan(occlusionValue) || isinf(occlusionValue))
            {
                occlusionValue = 1.0;
            }
            sum += saturate(occlusionValue) * weight;
            weightSum += weight;
        }
    }
    float blurred = weightSum > 0.0 ? sum / weightSum : 1.0;
    return float4(saturate(blurred), 0.0, 0.0, 1.0);
}
