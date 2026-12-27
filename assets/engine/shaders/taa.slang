#include "resonate_core.slang"

// Temporal anti-aliasing resolve. Samples five motion vectors around the pixel,
// reprojects the history buffer, clips history in YCoCg against the 3x3
// neighborhood mean/variance of the current frame, and blends with a motion
// dependent weight. A reset flag forces the current frame through unchanged.

struct TaaParams {
    float4 texel;  // xy = 1/renderSize
    float4 params; // x = reset, y = blendMin, z = blendMax, w = clampGamma
};

RESONATE_PUSH_CONSTANT ConstantBuffer<TaaParams> taaParams;
RESONATE_PASS_TEXTURE_0 Texture2D<float4> taaColor;
RESONATE_PASS_SAMPLER_0 SamplerState taaColorSampler;
RESONATE_PASS_TEXTURE_1 Texture2D<float2> taaMotion;
RESONATE_PASS_SAMPLER_1 SamplerState taaMotionSampler;
RESONATE_PASS_TEXTURE_2 Texture2D<float4> taaHistory;
RESONATE_PASS_SAMPLER_2 SamplerState taaHistorySampler;

struct TaaVSOutput {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

[shader("vertex")]
TaaVSOutput vsTaa(uint vertexId : SV_VertexID)
{
    float2 uv = float2((vertexId << 1u) & 2u, vertexId & 2u);
    TaaVSOutput output;
    output.position = float4(uv * 2.0 - 1.0, 0.0, 1.0);
    output.uv = uv;
    return output;
}

struct TaaFSInput {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

bool isFinite2(float2 value)
{
    return !(isnan(value.x) || isnan(value.y) || isinf(value.x) || isinf(value.y));
}

bool isFinite3(float3 value)
{
    return !(isnan(value.x) || isnan(value.y) || isnan(value.z) ||
        isinf(value.x) || isinf(value.y) || isinf(value.z));
}

float2 loadMotion(float2 uv)
{
    float2 clamped = clamp(uv, float2(0.0, 0.0), float2(1.0, 1.0));
    float2 motion = taaMotion.SampleLevel(taaMotionSampler, clamped, 0.0);
    if (!isFinite2(motion)) {
        return float2(0.0, 0.0);
    }
    return motion;
}

float2 pickMotion(float2 uv)
{
    float2 texel = taaParams.texel.xy;
    float2 best = loadMotion(uv);
    float bestLength = dot(best, best);
    const float2 offsets[4] = {
        float2(1.0, 0.0),
        float2(-1.0, 0.0),
        float2(0.0, 1.0),
        float2(0.0, -1.0),
    };
    for (int index = 0; index < 4; ++index) {
        float2 candidate = loadMotion(uv + offsets[index] * texel);
        float lengthSq = dot(candidate, candidate);
        if (lengthSq < bestLength) {
            best = candidate;
            bestLength = lengthSq;
        }
    }
    return best;
}

float3 rgbToYCoCg(float3 color)
{
    return float3(
        dot(color, float3(0.25, 0.5, 0.25)),
        dot(color, float3(0.5, 0.0, -0.5)),
        dot(color, float3(-0.25, 0.5, -0.25)));
}

float3 yCoCgToRgb(float3 color)
{
    return float3(
        color.x + color.y - color.z,
        color.x + color.z,
        color.x - color.y - color.z);
}

float3 sanitize(float3 color)
{
    if (!isFinite3(color)) {
        return float3(0.0, 0.0, 0.0);
    }
    return color;
}

[shader("fragment")]
float4 fsTaa(TaaFSInput input) : SV_Target
{
    float4 currentSample = taaColor.SampleLevel(taaColorSampler, input.uv, 0.0);
    float3 currentColor = sanitize(currentSample.rgb);
    if (taaParams.params.x > 0.5) {
        return float4(currentColor, 1.0);
    }

    float2 texel = taaParams.texel.xy;
    float3 sum = float3(0.0, 0.0, 0.0);
    float3 sumSq = float3(0.0, 0.0, 0.0);
    for (int y = -1; y <= 1; ++y) {
        for (int x = -1; x <= 1; ++x) {
            float2 sampleUv = input.uv + float2(float(x), float(y)) * texel;
            float3 encoded = rgbToYCoCg(
                sanitize(taaColor.SampleLevel(taaColorSampler, sampleUv, 0.0).rgb));
            sum += encoded;
            sumSq += encoded * encoded;
        }
    }
    float3 mean = sum / 9.0;
    float3 variance = max(sumSq / 9.0 - mean * mean, float3(0.0, 0.0, 0.0));
    float3 stddev = sqrt(variance);
    float gamma = max(taaParams.params.w, 0.01);
    float3 minColor = mean - stddev * gamma;
    float3 maxColor = mean + stddev * gamma;

    float2 motion = pickMotion(input.uv);
    float2 historyUv = input.uv + motion;
    if (historyUv.x < 0.0 || historyUv.x > 1.0 || historyUv.y < 0.0 || historyUv.y > 1.0) {
        return float4(currentColor, 1.0);
    }
    float4 historySample = taaHistory.SampleLevel(taaHistorySampler, historyUv, 0.0);
    float3 historyColor = sanitize(historySample.rgb);
    if (!isFinite3(historyColor) || historySample.a < 0.5) {
        return float4(currentColor, 1.0);
    }
    float3 historyEncoded = clamp(rgbToYCoCg(historyColor), minColor, maxColor);
    historyColor = sanitize(yCoCgToRgb(historyEncoded));

    float2 motionPixels = abs(motion) / max(texel, float2(1.0e-6, 1.0e-6));
    float motionMagnitude = max(motionPixels.x, motionPixels.y);
    float blendMax = max(taaParams.params.z, taaParams.params.y);
    float alpha = lerp(taaParams.params.y, blendMax, saturate(motionMagnitude / 4.0));
    float3 result = lerp(historyColor, currentColor, clamp(alpha, 0.0, 1.0));
    return float4(sanitize(result), 1.0);
}
