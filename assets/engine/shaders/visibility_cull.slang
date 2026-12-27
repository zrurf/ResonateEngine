#include "resonate_core.slang"

// Scene instance storage layout: model columns followed by world-space
// bounding sphere (xyz center, w radius; radius <= 0 means unbounded).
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

struct CullParams {
    float4 viewRow0;
    float4 viewRow1;
    float4 viewRow2;
    float4 viewRow3;
    uint4 params; // instanceCount, 0, 0, 0
};

RESONATE_PUSH_CONSTANT ConstantBuffer<CullParams> cullParams;
RESONATE_PASS_STORAGE_3 StructuredBuffer<InstanceData> sceneInstances;
// Raw uint view of the 20-byte DrawIndexedIndirectCommand array. Field 1 is
// instanceCount, written to 0 or 1 to include or discard each instance.
RESONATE_PASS_STORAGE_4 RWStructuredBuffer<uint> indirectCommands;

static const uint CULL_THREADS = 64u;

struct Plane {
    float3 normal;
    float distance;
    bool valid;
};

Plane makePlane(float4 coefficients)
{
    Plane plane;
    float length = length(coefficients.xyz);
    if (length > 1.0e-12 && length < 1.0e30) {
        plane.normal = coefficients.xyz / length;
        plane.distance = coefficients.w / length;
        plane.valid = true;
    } else {
        plane.normal = float3(0.0, 0.0, 0.0);
        plane.distance = 0.0;
        plane.valid = false;
    }
    return plane;
}

bool sphereOverlaps(Plane plane, float3 center, float radius)
{
    return !plane.valid || dot(plane.normal, center) + plane.distance >= -radius;
}

[shader("compute")]
[numthreads(64, 1, 1)]
void csCullInstances(uint3 groupId : SV_GroupID, uint3 threadId : SV_GroupThreadID)
{
    uint index = groupId.x * CULL_THREADS + threadId.x;
    if (index >= cullParams.params.x) {
        return;
    }

    // Commands are grouped by material rather than instance order, so the
    // indirect command stores the scene-instance index in firstInstance.
    uint sceneIndex = indirectCommands[index * 5u + 4u];
    InstanceData instance = sceneInstances[sceneIndex];
    bool visible = true;
    float radius = instance.bounds.w;
    if (radius > 0.0) {
        // Full reverse-Z viewport frustum: -w <= x,y <= w and 0 <= z <= w.
        float4 row0 = cullParams.viewRow0;
        float4 row1 = cullParams.viewRow1;
        float4 row2 = cullParams.viewRow2;
        float4 row3 = cullParams.viewRow3;
        Plane planes[6];
        planes[0] = makePlane(row0 + row3);
        planes[1] = makePlane(row3 - row0);
        planes[2] = makePlane(row1 + row3);
        planes[3] = makePlane(row3 - row1);
        planes[4] = makePlane(row3 - row2);
        planes[5] = makePlane(row2);
        float3 center = instance.bounds.xyz;
        for (uint planeIndex = 0u; planeIndex < 6u; ++planeIndex) {
            visible = visible && sphereOverlaps(planes[planeIndex], center, radius);
        }
    }

    indirectCommands[index * 5u + 1u] = visible ? 1u : 0u;
}
