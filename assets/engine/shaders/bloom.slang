#include "resonate_core.slang"

// HDR bloom chain: soft-knee threshold extraction, downsample mips and tent
// upsample accumulation. All stages run on half-float targets and a separate
// composite keeps exposure/tonemapping exactly once in the following tonemap
// pass. The chain is HDR-only; the pipeline drops the request on LDR paths.

struct BloomParams {
    // x/y = source texel size, z/w reserved.
    float4 texel;
    // Prefilter: x = threshold, y = knee, z = intensity.
    // Upsample: x = coarse weight.
    // Composite: x = intensity.
    float4 params0;
    float4 params1;
    float4 params2;
};

RESONATE_PUSH_CONSTANT ConstantBuffer<BloomParams> bloomParams;
RESONATE_PASS_TEXTURE_0 Texture2D<float4> bloomSource;
RESONATE_PASS_SAMPLER_0 SamplerState bloomSampler;

struct BloomVSOutput {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

[shader("vertex")]
BloomVSOutput vsBloom(uint vertexId : SV_VertexID)
{
    float2 uv = float2((vertexId << 1u) & 2u, vertexId & 2u);
    BloomVSOutput output;
    output.position = float4(uv * 2.0 - 1.0, 0.0, 1.0);
    output.uv = uv;
    return output;
}

float3 bloomSanitize(float3 color)
{
    if (any(isnan(color)) || any(isinf(color)))
    {
        return float3(0.0, 0.0, 0.0);
    }
    return clamp(color, float3(0.0, 0.0, 0.0), float3(64.0, 64.0, 64.0));
}

[shader("fragment")]
float4 fsBloomPrefilter(BloomVSOutput input) : SV_Target
{
    float3 color = bloomSource.SampleLevel(bloomSampler, input.uv, 0.0).rgb;
    color = bloomSanitize(color);
    float brightness = max(color.r, max(color.g, color.b));
    float threshold = max(bloomParams.params0.x, 0.0);
    float knee = max(bloomParams.params0.y, 1.0e-4);
    float contribution = max(brightness - threshold, 0.0);
    contribution = contribution / max(contribution + knee, 1.0e-4);
    float scale = brightness > 0.0 ? contribution / brightness : 0.0;
    return float4(bloomSanitize(color * scale), 1.0);
}

[shader("fragment")]
float4 fsBloomDown(BloomVSOutput input) : SV_Target
{
    float2 texel = bloomParams.texel.xy;
    // Four bilinear taps form a 2x2 box that downsamples by exactly one level
    // without the fireflies of a single bilinear fetch.
    float3 color = bloomSource.SampleLevel(bloomSampler, input.uv + float2(-0.5, -0.5) * texel, 0.0).rgb;
    color += bloomSource.SampleLevel(bloomSampler, input.uv + float2(0.5, -0.5) * texel, 0.0).rgb;
    color += bloomSource.SampleLevel(bloomSampler, input.uv + float2(-0.5, 0.5) * texel, 0.0).rgb;
    color += bloomSource.SampleLevel(bloomSampler, input.uv + float2(0.5, 0.5) * texel, 0.0).rgb;
    return float4(bloomSanitize(color * 0.25), 1.0);
}
