#include "resonate_core.slang"

// Procedural sky background for the default forward pipeline.
//
// A fullscreen triangle reconstructs the view direction from the inverse
// view-projection matrix and evaluates the same three-band gradient and solar
// lobes as the analytic environment fallback in forward.slang. Sun direction
// and colour come from the shared frame-view block, so the sky never keeps a
// second copy of the sun state.
//
// The HDR entry point returns linear radiance for the half-float scene target.
// The LDR entry point applies the shared exposure + PBR Neutral curve and one
// code-step dither inline, exactly like the LDR forward variant, so the sky is
// never tone mapped twice.

// Mirror of the forward frame-view block. The extra fields are unused but keep
// the reflected layout identical to the scene shader so the renderer can reuse
// its frame-view encoder.
struct FrameViewData {
    float4 viewProj0;
    float4 viewProj1;
    float4 viewProj2;
    float4 viewProj3;
    float4 lightDir;
    float4 lightColor;
    float4 ambient;
    float4 clusterGrid;
    float4 viewport;
    float4 tint;
    float4 exposure;
};

// Tunables resolved by the renderer from the sky material/environment state.
// All fields are float4 so the CPU encoder can write them by reflected offset.
struct SkyParams {
    // x = cos(inner disk radius), y = cos(outer disk radius), z = disk intensity,
    // w = tight glow intensity.
    float4 sunDisk;
    // x = tight glow exponent, y = wide glow exponent, z = wide glow intensity,
    // w = star intensity.
    float4 sunGlow;
    // rgb = zenith band multiplier on the ambient colour, w = global sky scale.
    float4 zenith;
    // rgb = horizon band multiplier on the ambient colour.
    float4 horizon;
    // rgb = ground band multiplier on the ambient colour.
    float4 ground;
    // Column-major inverse view-projection used to unproject the view ray.
    float4 viewProjInv0;
    float4 viewProjInv1;
    float4 viewProjInv2;
    float4 viewProjInv3;
};

RESONATE_FRAME_VIEW_BLOCK ParameterBlock<FrameViewData> frameView;
RESONATE_MATERIAL_BLOCK ParameterBlock<SkyParams> skyParams;

struct SkyVSOutput {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

[shader("vertex")]
SkyVSOutput vsSky(uint vertexId : SV_VertexID)
{
    // Same fullscreen-triangle convention as the tonemap/blit/FXAA passes.
    float2 uv = float2((vertexId << 1u) & 2u, vertexId & 2u);
    SkyVSOutput output;
    output.position = float4(uv * 2.0 - 1.0, 0.0, 1.0);
    output.uv = uv;
    return output;
}

// Unproject the pixel centre through the inverse view-projection. The camera
// uses reverse-Z, so clip z 0 is the far plane and z 1 is the near plane.
float3 skyViewDirection(float2 uv)
{
    float2 ndc = uv * 2.0 - 1.0;
    float4 farClip = float4(ndc, 0.0, 1.0);
    float4 nearClip = float4(ndc, 1.0, 1.0);
    float4 farWorld =
        skyParams.viewProjInv0 * farClip.x +
        skyParams.viewProjInv1 * farClip.y +
        skyParams.viewProjInv2 * farClip.z +
        skyParams.viewProjInv3 * farClip.w;
    float4 nearWorld =
        skyParams.viewProjInv0 * nearClip.x +
        skyParams.viewProjInv1 * nearClip.y +
        skyParams.viewProjInv2 * nearClip.z +
        skyParams.viewProjInv3 * nearClip.w;
    float3 direction = farWorld.xyz / farWorld.w - nearWorld.xyz / nearWorld.w;
    float lengthSq = dot(direction, direction);
    return lengthSq > 1.0e-12 ? direction * rsqrt(lengthSq) : float3(0.0, 1.0, 0.0);
}

// Deterministic per-direction hash for the optional star field.
float skyStarHash(float3 direction)
{
    return frac(sin(dot(direction, float3(12.9898, 78.233, 37.719))) * 43758.5453);
}

// Equirectangular mapping shared by the static environment capture and the
// runtime environment sampling. Keeping one definition prevents the captured
// map from drifting away from what the surface shader samples.
float2 skyEquirectUv(float3 direction)
{
    float3 dir = normalize(direction);
    float u = atan2(dir.z, dir.x) / (2.0 * 3.14159265359) + 0.5;
    float v = acos(clamp(dir.y, -1.0, 1.0)) / 3.14159265359;
    return float2(u, v);
}

float3 skyEquirectDirection(float2 uv)
{
    float phi = (uv.x - 0.5) * 2.0 * 3.14159265359;
    float theta = uv.y * 3.14159265359;
    float sinTheta = sin(theta);
    return float3(sinTheta * cos(phi), cos(theta), sinTheta * sin(phi));
}

// Three-band gradient shared with the analytic fallback sign convention.
float3 skyBands(float3 direction, float3 zenith, float3 horizon, float3 ground)
{
    float up = saturate(direction.y * 0.5 + 0.5);
    float3 lower = lerp(ground, horizon, saturate(up * 2.0));
    return lerp(lower, zenith, saturate(up * 2.0 - 1.0));
}

float3 skyRadiance(float3 direction)
{
    float3 zenith = frameView.ambient.rgb * skyParams.zenith.rgb;
    float3 horizon = frameView.ambient.rgb * skyParams.horizon.rgb;
    float3 ground = frameView.ambient.rgb * skyParams.ground.rgb;
    float3 radiance = skyBands(direction, zenith, horizon, ground);

    float3 sunDir = normalize(frameView.lightDir.xyz);
    float sunCos = saturate(dot(direction, sunDir));
    // Smoothstep across the two cosine bounds produces an antialiased solar
    // disk whose angular radius stays well defined at low resolutions.
    float disk = smoothstep(skyParams.sunDisk.y, skyParams.sunDisk.x, sunCos) * skyParams.sunDisk.z;
    float glow =
        pow(sunCos, max(skyParams.sunGlow.x, 1.0)) * skyParams.sunDisk.w +
        pow(sunCos, max(skyParams.sunGlow.y, 1.0)) * skyParams.sunGlow.z;
    radiance += frameView.lightColor.rgb * (disk + glow);

    // Sparse, high-contrast points fade toward the horizon so the star field
    // never competes with the bright sky band. Keep this branchless: the
    // contribution vanishes when intensity is zero, and some drivers miscompile
    // the conditional form of this term.
    float star = smoothstep(0.996, 1.0, skyStarHash(direction));
    float starContribution =
        star * star * max(skyParams.sunGlow.w, 0.0) * saturate(direction.y);
    radiance += float3(starContribution, starContribution, starContribution);

    radiance *= max(skyParams.zenith.w, 0.0);
    if (isnan(radiance.x) || isnan(radiance.y) || isnan(radiance.z) ||
        isinf(radiance.x) || isinf(radiance.y) || isinf(radiance.z))
    {
        return float3(0.0, 0.0, 0.0);
    }
    return max(radiance, float3(0.0, 0.0, 0.0));
}

[shader("fragment")]
float4 fsSky(SkyVSOutput input) : SV_Target
{
    return float4(skyRadiance(skyViewDirection(input.uv)), 1.0);
}

// Inline LDR variant: exposure, the shared PBR Neutral curve and one sRGB code
// step of dither, matching the LDR forward fragment shader.
[shader("fragment")]
float4 fsSkyLdr(SkyVSOutput input) : SV_Target
{
    float exposure = frameView.exposure.x;
    if (isnan(exposure) || isinf(exposure))
    {
        exposure = 1.0;
    }
    float3 hdr = skyRadiance(skyViewDirection(input.uv)) * max(exposure, 0.0);
    float3 toned = saturate(resonateNeutralTonemap(hdr));
    float3 dithered = saturate(toned + resonateSrgbQuantizationDither(toned, input.position.xy));
    return float4(dithered, 1.0);
}

// Static environment capture entry point. It evaluates the same radiance
// function as the visible sky but maps the fullscreen uv directly onto the
// equirectangular environment parameterisation, so the captured map does not
// depend on the camera. The output is always linear HDR radiance: the
// environment must stay unclamped even when the visible sky uses the LDR path.
[shader("fragment")]
float4 fsSkyCapture(SkyVSOutput input) : SV_Target
{
    return float4(skyRadiance(skyEquirectDirection(input.uv)), 1.0);
}
