#include "resonate_core.slang"

// HDR bloom upsample and composite stages. Both sample a coarse source and a
// fine detail source, so they live in their own module: Slang reflects every
// module-level binding into the entry-point layout, and keeping the two-source
// stages separate from the single-source prefilter/downsample module keeps each
// pipeline contract exact.

struct BloomParams {
    // x/y = coarse source texel size, z/w reserved.
    float4 texel;
    // Upsample: x = coarse weight. Composite: x = intensity.
    float4 params0;
    float4 params1;
    float4 params2;
};

RESONATE_PUSH_CONSTANT ConstantBuffer<BloomParams> bloomParams;
RESONATE_PASS_TEXTURE_0 Texture2D<float4> bloomSource;
RESONATE_PASS_SAMPLER_0 SamplerState bloomSampler;
RESONATE_PASS_TEXTURE_1 Texture2D<float4> bloomDetail;
RESONATE_PASS_SAMPLER_1 SamplerState bloomDetailSampler;

struct BloomUpVSOutput {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

[shader("vertex")]
BloomUpVSOutput vsBloomUp(uint vertexId : SV_VertexID)
{
    float2 uv = float2((vertexId << 1u) & 2u, vertexId & 2u);
    BloomUpVSOutput output;
    output.position = float4(uv * 2.0 - 1.0, 0.0, 1.0);
    output.uv = uv;
    return output;
}

float3 bloomUpSanitize(float3 color)
{
    if (any(isnan(color)) || any(isinf(color)))
    {
        return float3(0.0, 0.0, 0.0);
    }
    return clamp(color, float3(0.0, 0.0, 0.0), float3(64.0, 64.0, 64.0));
}

[shader("fragment")]
float4 fsBloomUp(BloomUpVSOutput input) : SV_Target
{
    float2 texel = bloomParams.texel.xy;
    // 9-tap tent on the coarser mip. The fine mip is added with unit weight so
    // energy accumulates across the chain instead of shrinking with each level.
    float3 coarse = bloomSource.SampleLevel(bloomSampler, input.uv, 0.0).rgb * 4.0;
    coarse += bloomSource.SampleLevel(bloomSampler, input.uv + float2(-1.0, 0.0) * texel, 0.0).rgb * 2.0;
    coarse += bloomSource.SampleLevel(bloomSampler, input.uv + float2(1.0, 0.0) * texel, 0.0).rgb * 2.0;
    coarse += bloomSource.SampleLevel(bloomSampler, input.uv + float2(0.0, -1.0) * texel, 0.0).rgb * 2.0;
    coarse += bloomSource.SampleLevel(bloomSampler, input.uv + float2(0.0, 1.0) * texel, 0.0).rgb * 2.0;
    coarse += bloomSource.SampleLevel(bloomSampler, input.uv + float2(-1.0, -1.0) * texel, 0.0).rgb;
    coarse += bloomSource.SampleLevel(bloomSampler, input.uv + float2(1.0, -1.0) * texel, 0.0).rgb;
    coarse += bloomSource.SampleLevel(bloomSampler, input.uv + float2(-1.0, 1.0) * texel, 0.0).rgb;
    coarse += bloomSource.SampleLevel(bloomSampler, input.uv + float2(1.0, 1.0) * texel, 0.0).rgb;
    coarse *= 1.0 / 16.0;
    float3 fine = bloomDetail.SampleLevel(bloomDetailSampler, input.uv, 0.0).rgb;
    float weight = max(bloomParams.params0.x, 0.0);
    return float4(bloomUpSanitize(fine + coarse * weight), 1.0);
}

[shader("fragment")]
float4 fsBloomComposite(BloomUpVSOutput input) : SV_Target
{
    float3 scene = bloomSource.SampleLevel(bloomSampler, input.uv, 0.0).rgb;
    float3 bloom = bloomDetail.SampleLevel(bloomDetailSampler, input.uv, 0.0).rgb;
    float intensity = max(bloomParams.params0.x, 0.0);
    return float4(bloomUpSanitize(scene + bloom * intensity), 1.0);
}
