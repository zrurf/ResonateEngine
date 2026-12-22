#include "resonate_core.slang"

RESONATE_PASS_TEXTURE_0 Texture2D<float4> presentSource;
RESONATE_PASS_SAMPLER_0 SamplerState presentSampler;

struct BlitVSOutput {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

[shader("vertex")]
BlitVSOutput vsBlit(uint vertexId : SV_VertexID)
{
    float2 uv = float2((vertexId << 1u) & 2u, vertexId & 2u);
    BlitVSOutput output;
    output.position = float4(uv * 2.0 - 1.0, 0.0, 1.0);
    output.uv = uv;
    return output;
}

[shader("fragment")]
float4 fsBlit(BlitVSOutput input) : SV_Target
{
    return presentSource.SampleLevel(presentSampler, input.uv, 0.0);
}
