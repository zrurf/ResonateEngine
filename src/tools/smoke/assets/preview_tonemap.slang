#include "resonate_core.slang"

// Fullscreen exposure + tone mapping resolve for the HDR forward variant.
// The scene color source is linear Rec.709/D65 half-float; this pass applies a
// linear exposure multiplier and the Khronos PBR Neutral curve, then writes
// linear values into the sRGB output target (hardware performs the OETF).

RESONATE_PASS_TEXTURE_0 Texture2D<float4> tonemapSource;
RESONATE_PASS_SAMPLER_0 SamplerState tonemapSampler;

struct TonemapParams {
    float exposure;
    float reserved0;
    float reserved1;
    float reserved2;
};

RESONATE_PUSH_CONSTANT ConstantBuffer<TonemapParams> tonemapParams;

struct TonemapVSOutput {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

// Khronos PBR Neutral tone mapper: keeps mid-tones close to linear, rolls
// highlights off smoothly toward white and desaturates only the compressed
// range, so HDR values above 1.0 never hard clip.
float3 neutralTonemap(float3 color)
{
    const float startCompression = 0.8 - 0.04;
    const float desaturation = 0.15;

    float x = min(color.r, min(color.g, color.b));
    float offset = x < 0.08 ? x - 6.25 * x * x : 0.04;
    color -= float3(offset, offset, offset);

    float peak = max(color.r, max(color.g, color.b));
    if (peak < startCompression)
    {
        return color;
    }

    const float d = 1.0 - startCompression;
    float newPeak = 1.0 - d * d / (peak + d - startCompression);
    color *= newPeak / peak;

    float g = 1.0 - 1.0 / (desaturation * (peak - newPeak) + 1.0);
    return lerp(color, float3(newPeak, newPeak, newPeak), g);
}

[shader("vertex")]
TonemapVSOutput vsTonemap(uint vertexId : SV_VertexID)
{
    float2 uv = float2((vertexId << 1u) & 2u, vertexId & 2u);
    TonemapVSOutput output;
    output.position = float4(uv * 2.0 - 1.0, 0.0, 1.0);
    output.uv = uv;
    return output;
}

[shader("fragment")]
float4 fsTonemap(TonemapVSOutput input) : SV_Target
{
    float3 hdr = tonemapSource.SampleLevel(tonemapSampler, input.uv, 0.0).rgb;
    // NaN/negative values must not reach the output chain.
    hdr = float3(max(hdr.r, 0.0), max(hdr.g, 0.0), max(hdr.b, 0.0));
    if (isnan(hdr.r) || isnan(hdr.g) || isnan(hdr.b))
    {
        hdr = float3(0.0, 0.0, 0.0);
    }
    float exposure = max(tonemapParams.exposure, 0.0);
    if (isnan(exposure))
    {
        exposure = 1.0;
    }
    float3 color = neutralTonemap(hdr * exposure);
    return float4(saturate(color), 1.0);
}
