#include "resonate_core.slang"

// Fullscreen LDR antialiasing (FXAA) for the default output chain.
//
// The source is the tone-mapped LDR scene color and the pass runs at render
// resolution, so a scaled render target is antialiased before the present blit
// upscales it. Sampling an sRGB source decodes to linear and writing an sRGB
// target re-encodes, so the luma weights below apply to linear values without
// an explicit gamma conversion.

RESONATE_PASS_TEXTURE_0 Texture2D<float4> fxaaSource;
RESONATE_PASS_SAMPLER_0 SamplerState fxaaSampler;

struct FxaaParams {
    float2 texelSize;
    float reserved0;
    float reserved1;
};

RESONATE_PUSH_CONSTANT ConstantBuffer<FxaaParams> fxaaParams;

struct FxaaVSOutput {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

// Rec.709 luma; the filter only needs a perceptually ordered scalar.
float fxaaLuma(float3 color)
{
    return dot(color, float3(0.2126, 0.7152, 0.0722));
}

float3 fxaaSample(float2 uv)
{
    return fxaaSource.SampleLevel(fxaaSampler, uv, 0.0).rgb;
}

[shader("vertex")]
FxaaVSOutput vsFxaa(uint vertexId : SV_VertexID)
{
    float2 uv = float2((vertexId << 1u) & 2u, vertexId & 2u);
    FxaaVSOutput output;
    output.position = float4(uv * 2.0 - 1.0, 0.0, 1.0);
    output.uv = uv;
    return output;
}

// Luma edge detect with directional cross-edge blending: the low-cost
// antialiasing variant of the output chain. The blend offset is half a texel at
// most, so a pixel can only average with its immediate neighbours and flat
// regions are never touched.
[shader("fragment")]
float4 fsFxaa(FxaaVSOutput input) : SV_Target
{
    const float edgeThreshold = 0.166;
    const float edgeThresholdMin = 0.0833;

    // Zero-sized or unset sources must not produce NaN tap coordinates.
    float2 texel = max(fxaaParams.texelSize, float2(1.0e-6, 1.0e-6));
    float2 uv = saturate(input.uv);
    float3 center = fxaaSample(uv);
    float lumaM = fxaaLuma(center);

    float lumaN = fxaaLuma(fxaaSample(uv + float2(0.0, -texel.y)));
    float lumaS = fxaaLuma(fxaaSample(uv + float2(0.0, texel.y)));
    float lumaE = fxaaLuma(fxaaSample(uv + float2(texel.x, 0.0)));
    float lumaW = fxaaLuma(fxaaSample(uv + float2(-texel.x, 0.0)));

    float lumaMin = min(lumaM, min(min(lumaN, lumaS), min(lumaE, lumaW)));
    float lumaMax = max(lumaM, max(max(lumaN, lumaS), max(lumaE, lumaW)));
    float lumaRange = lumaMax - lumaMin;
    // Flat neighborhoods pass through unchanged, which keeps the pass from
    // softening interior gradients and text.
    if (lumaRange < max(edgeThresholdMin, lumaMax * edgeThreshold))
    {
        return float4(center, 1.0);
    }

    float2 halfTexel = texel * 0.5;
    float lumaNW = fxaaLuma(fxaaSample(uv + float2(-halfTexel.x, -halfTexel.y)));
    float lumaNE = fxaaLuma(fxaaSample(uv + float2(halfTexel.x, -halfTexel.y)));
    float lumaSW = fxaaLuma(fxaaSample(uv + float2(-halfTexel.x, halfTexel.y)));
    float lumaSE = fxaaLuma(fxaaSample(uv + float2(halfTexel.x, halfTexel.y)));

    // Luma curvature along each axis; the dominant axis is the edge direction,
    // so the blend is applied across the weaker one.
    float edgeVert =
        abs(0.25 * lumaNW - 0.5 * lumaN + 0.25 * lumaNE) +
        abs(0.25 * lumaSW - 0.5 * lumaS + 0.25 * lumaSE);
    float edgeHorz =
        abs(0.25 * lumaNW - 0.5 * lumaW + 0.25 * lumaSW) +
        abs(0.25 * lumaNE - 0.5 * lumaE + 0.25 * lumaSE);
    bool horizontalEdge = edgeHorz >= edgeVert;
    float2 perpendicular = horizontalEdge ? float2(0.0, texel.y) : float2(texel.x, 0.0);

    // Strong edges blend across the full half texel; faint gradients blend
    // proportionally less so their detail survives.
    float strength = saturate(lumaRange / max(lumaMax, 0.001));
    float offset = 0.5 * strength;
    float3 filtered = 0.5 * (fxaaSample(uv + perpendicular * offset) +
                             fxaaSample(uv - perpendicular * offset));
    return float4(saturate(filtered), 1.0);
}
