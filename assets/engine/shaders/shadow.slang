#include "resonate_core.slang"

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

// Keep in sync with encode_shadow_push in resonate-render. The four float4
// columns form the cascade or point-light face matrix; the instance index is
// the indirect command's firstInstance exposed as SV_StartInstanceLocation.
struct ShadowPush {
    float4 m0;
    float4 m1;
    float4 m2;
    float4 m3;
    uint4 params;
};

RESONATE_PUSH_CONSTANT ConstantBuffer<ShadowPush> shadowPush;
RESONATE_PASS_STORAGE_3 StructuredBuffer<InstanceData> sceneInstances;

struct VSInput {
    float3 position : POSITION;
    uint instanceLocation : SV_StartInstanceLocation;
};

struct VSOutput {
    float4 position : SV_Position;
};

[shader("vertex")]
VSOutput vsShadow(VSInput input)
{
    VSOutput output;
    InstanceData instance = sceneInstances[input.instanceLocation];
    float4 world =
        instance.model0 * input.position.x +
        instance.model1 * input.position.y +
        instance.model2 * input.position.z +
        instance.model3;
    output.position =
        shadowPush.m0 * world.x +
        shadowPush.m1 * world.y +
        shadowPush.m2 * world.z +
        shadowPush.m3;
    return output;
}
