#include "resonate_core.slang"

// Motion-vector prepass: previous-frame UV minus current-frame UV, both
// including their subpixel jitter offsets. Adding the result to the current
// pixel UV lands on the previous frame's sampling position, so TAA cancels the
// jitter while retaining precise camera/object motion.

struct InstanceData {
    float4 model0;
    float4 model1;
    float4 model2;
    float4 model3;
    float4 previousModel0;
    float4 previousModel1;
    float4 previousModel2;
    float4 previousModel3;
    float4 bounds;
};

struct MotionVectorParams {
    float4 currentViewProj0;
    float4 currentViewProj1;
    float4 currentViewProj2;
    float4 currentViewProj3;
    float4 previousViewProj0;
    float4 previousViewProj1;
    float4 previousViewProj2;
    float4 previousViewProj3;
    // x/y = current jitter in NDC, z/w = previous jitter in NDC.
    float4 jitterParams;
};

RESONATE_FRAME_VIEW_BLOCK ParameterBlock<MotionVectorParams> motionParams;
RESONATE_PASS_STORAGE_3 StructuredBuffer<InstanceData> sceneInstances;

struct VSInput {
    float3 position : POSITION;
    uint instanceLocation : SV_StartInstanceLocation;
};

struct VSOutput {
    float4 position : SV_Position;
    float4 previousClip : TEXCOORD0;
    float4 currentClip : TEXCOORD1;
    nointerpolation uint visible : TEXCOORD2;
};

[shader("vertex")]
VSOutput vsMotionVector(VSInput input)
{
    VSOutput output;
    InstanceData instance = sceneInstances[input.instanceLocation];
    float4 world =
        instance.model0 * input.position.x +
        instance.model1 * input.position.y +
        instance.model2 * input.position.z +
        instance.model3;
    float4 previousWorld =
        instance.previousModel0 * input.position.x +
        instance.previousModel1 * input.position.y +
        instance.previousModel2 * input.position.z +
        instance.previousModel3;
    float4 currentClip =
        motionParams.currentViewProj0 * world.x +
        motionParams.currentViewProj1 * world.y +
        motionParams.currentViewProj2 * world.z +
        motionParams.currentViewProj3;
    float4 previousClip =
        motionParams.previousViewProj0 * previousWorld.x +
        motionParams.previousViewProj1 * previousWorld.y +
        motionParams.previousViewProj2 * previousWorld.z +
        motionParams.previousViewProj3;
    float2 jitter = motionParams.jitterParams.xy;
    output.position = currentClip + float4(
        jitter.x * currentClip.w,
        jitter.y * currentClip.w,
        0.0,
        0.0);
    output.previousClip = previousClip;
    output.currentClip = currentClip;
    output.visible = 1u;
    return output;
}

struct FSInput {
    float4 position : SV_Position;
    float4 previousClip : TEXCOORD0;
    float4 currentClip : TEXCOORD1;
    nointerpolation uint visible : TEXCOORD2;
};

float2 safeClipUv(float4 clip)
{
    if (!(clip.w > 1.0e-6) || clip.w > 1.0e30) {
        return float2(-1.0e9, -1.0e9);
    }
    float2 ndc = clip.xy / clip.w;
    float2 uv = ndc * 0.5 + 0.5;
    if (isnan(uv.x) || isnan(uv.y) || isinf(uv.x) || isinf(uv.y)) {
        return float2(-1.0e9, -1.0e9);
    }
    return uv;
}

[shader("fragment")]
float2 fsMotionVector(FSInput input) : SV_Target
{
    if (input.visible == 0u) {
        return float2(0.0, 0.0);
    }
    float2 currentUv = safeClipUv(input.currentClip);
    float2 previousUv = safeClipUv(input.previousClip);
    if (currentUv.x < -1.0e8 || previousUv.x < -1.0e8) {
        return float2(0.0, 0.0);
    }
    float2 jitter = motionParams.jitterParams.xy;
    float2 previousJitter = motionParams.jitterParams.zw;
    float2 motion = (previousUv + previousJitter * 0.5) - (currentUv + jitter * 0.5);
    if (isnan(motion.x) || isnan(motion.y) || isinf(motion.x) || isinf(motion.y)) {
        return float2(0.0, 0.0);
    }
    return motion;
}
