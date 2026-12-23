#include "resonate_core.slang"

struct PointLightData {
    float4 positionRadius;
    float4 colorIntensity;
};

struct ClusterHeader {
    uint offset;
    uint count;
};

// Keep in sync with ClusterBuildPush in resonate-render. Rows are passed in
// matrix-row order so the plane extraction matches the CPU reference path.
struct ClusterBuildParams {
    float4 viewRow0;
    float4 viewRow1;
    float4 viewRow2;
    float4 viewRow3;
    float4 grid;      // gridX, gridY, depthSlices, tileSize
    float4 viewport;  // width, height, 0, 0
    uint4 params;     // pointLightCount, maxClusterLightIndices, clusterCount, 0
};

RESONATE_PUSH_CONSTANT ConstantBuffer<ClusterBuildParams> buildParams;
RESONATE_PASS_STORAGE_0 StructuredBuffer<PointLightData> pointLights;
RESONATE_PASS_STORAGE_1 RWStructuredBuffer<ClusterHeader> clusters;
RESONATE_PASS_STORAGE_2 RWStructuredBuffer<uint> clusterLightIndices;

static const uint CLUSTER_BUILD_THREADS = 64u;
static const uint MAX_POINT_LIGHTS = 64u;

groupshared uint gHitCount;
groupshared uint gHits[MAX_POINT_LIGHTS];
groupshared uint gOffset;
groupshared uint gCount;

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
void csBuildClusters(uint3 groupId : SV_GroupID, uint3 threadId : SV_GroupThreadID)
{
    uint clusterIndex = groupId.x;
    uint clusterCount = buildParams.params.z;
    if (clusterIndex >= clusterCount) {
        return;
    }

    uint gridX = max(uint(buildParams.grid.x), 1u);
    uint gridY = max(uint(buildParams.grid.y), 1u);
    uint slices = max(uint(buildParams.grid.z), 1u);
    float tileSize = max(buildParams.grid.w, 1.0);
    float width = max(buildParams.viewport.x, 1.0);
    float height = max(buildParams.viewport.y, 1.0);

    uint tileX = clusterIndex % gridX;
    uint tileY = (clusterIndex / gridX) % gridY;
    uint slice = clusterIndex / (gridX * gridY);

    float pixelX0 = min(float(tileX) * tileSize, width);
    float pixelX1 = min(float(tileX + 1u) * tileSize, width);
    float pixelY0 = min(float(tileY) * tileSize, height);
    float pixelY1 = min(float(tileY + 1u) * tileSize, height);
    float xMin = -1.0 + 2.0 * (pixelX0 / width);
    float xMax = -1.0 + 2.0 * (pixelX1 / width);
    float yMin = -1.0 + 2.0 * (pixelY0 / height);
    float yMax = -1.0 + 2.0 * (pixelY1 / height);

    // Reverse-Z: NDC z 1 is near, 0 is far; slice 0 is nearest.
    float zHigh = 1.0 - float(slice) / float(slices);
    float zLow = 1.0 - float(slice + 1u) / float(slices);

    float4 row0 = buildParams.viewRow0;
    float4 row1 = buildParams.viewRow1;
    float4 row2 = buildParams.viewRow2;
    float4 row3 = buildParams.viewRow3;
    Plane planes[6];
    planes[0] = makePlane(row0 - row3 * xMin);
    planes[1] = makePlane(row3 * xMax - row0);
    planes[2] = makePlane(row1 - row3 * yMin);
    planes[3] = makePlane(row3 * yMax - row1);
    planes[4] = makePlane(row3 * zHigh - row2);
    planes[5] = makePlane(row2 - row3 * zLow);

    if (threadId.x == 0u) {
        gHitCount = 0u;
        gOffset = 0u;
        gCount = 0u;
    }
    GroupMemoryBarrierWithGroupSync();

    uint lightCount = min(buildParams.params.x, MAX_POINT_LIGHTS);
    for (uint lightIndex = threadId.x; lightIndex < lightCount; lightIndex += CLUSTER_BUILD_THREADS) {
        PointLightData light = pointLights[lightIndex];
        float3 center = light.positionRadius.xyz;
        float radius = light.positionRadius.w;
        bool inside = true;
        for (uint planeIndex = 0u; planeIndex < 6u; ++planeIndex) {
            inside = inside && sphereOverlaps(planes[planeIndex], center, radius);
        }
        if (inside) {
            uint slot = 0u;
            InterlockedAdd(gHitCount, 1u, slot);
            gHits[slot] = lightIndex;
        }
    }
    GroupMemoryBarrierWithGroupSync();

    if (threadId.x == 0u) {
        uint candidateCount = min(gHitCount, MAX_POINT_LIGHTS);
        uint capacity = buildParams.params.y;
        uint available = capacity > 1u ? capacity - 1u : 0u;
        uint offset = 0u;
        uint count = 0u;
        if (candidateCount > 0u && available > 0u) {
            uint oldCount = 0u;
            InterlockedAdd(clusterLightIndices[0], candidateCount, oldCount);
            if (oldCount < available) {
                count = min(candidateCount, available - oldCount);
                offset = oldCount + 1u;
            }
        }
        gOffset = offset;
        gCount = count;
        ClusterHeader header;
        header.offset = offset;
        header.count = count;
        clusters[clusterIndex] = header;
    }
    GroupMemoryBarrierWithGroupSync();

    for (uint hit = threadId.x; hit < gCount; hit += CLUSTER_BUILD_THREADS) {
        clusterLightIndices[gOffset + hit] = gHits[hit];
    }
}
