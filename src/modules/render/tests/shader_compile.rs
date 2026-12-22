use resonate_assets::AssetFormatRegistry;
use resonate_render::shader::{
    BindingKindArtifact, COOKED_SHADER_FORMAT_VERSION, COOKED_SHADER_KIND, CookedShader,
    ShaderArtifactError, ShaderCompileError, ShaderLayoutArtifact, ShaderStageKind,
    SlangCompileRequest, SlangCompiler, parse_slang_reflection, register_shader_format,
};
use resonate_rhi::{DeviceDesc, Instance};

const REFLECTION_FIXTURE: &str = r#"{
  "version": "1.1",
  "parameters": [
    {
      "name": "globalParams",
      "binding": {"kind": "subElementRegisterSpace", "index": 0},
      "type": {
        "kind": "parameterBlock",
        "elementType": {
          "kind": "struct",
          "name": "GlobalParams",
          "fields": [
            {
              "name": "viewProjection",
              "type": {
                "kind": "matrix",
                "rowCount": 4,
                "columnCount": 4,
                "elementType": {"kind": "scalar", "scalarType": "float32"}
              },
              "binding": {"kind": "uniform", "offset": 0, "size": 64, "elementStride": 0}
            },
            {
              "name": "tint",
              "type": {
                "kind": "vector",
                "elementCount": 4,
                "elementType": {"kind": "scalar", "scalarType": "float32"}
              },
              "binding": {"kind": "uniform", "offset": 64, "size": 16, "elementStride": 4}
            }
          ],
          "sizes": [{"kind": "uniform", "value": 80, "alignment": 16}]
        },
        "containerVarLayout": {
          "bindings": [
            {"kind": "descriptorTableSlot", "index": 0},
            {"kind": "subElementRegisterSpace", "index": 0}
          ]
        }
      }
    },
    {
      "name": "materialParams",
      "binding": {"kind": "subElementRegisterSpace", "index": 3},
      "type": {
        "kind": "parameterBlock",
        "elementType": {
          "kind": "struct",
          "name": "MaterialParams",
          "fields": [
            {
              "name": "baseColor",
              "type": {
                "kind": "vector",
                "elementCount": 4,
                "elementType": {"kind": "scalar", "scalarType": "float32"}
              },
              "binding": {"kind": "uniform", "offset": 0, "size": 16, "elementStride": 4}
            },
            {
              "name": "albedo",
              "type": {
                "kind": "resource",
                "baseShape": "texture2D",
                "resultType": {"kind": "vector", "elementCount": 4}
              },
              "binding": {"kind": "descriptorTableSlot", "index": 1}
            },
            {
              "name": "samplers",
              "type": {
                "kind": "array",
                "elementCount": 4,
                "elementType": {"kind": "samplerState"}
              },
              "binding": {"kind": "descriptorTableSlot", "index": 2}
            }
          ],
          "sizes": [
            {"kind": "descriptorTableSlot", "value": 2},
            {"kind": "uniform", "value": 16, "alignment": 16}
          ]
        },
        "containerVarLayout": {
          "bindings": [
            {"kind": "descriptorTableSlot", "index": 0},
            {"kind": "subElementRegisterSpace", "index": 0}
          ]
        }
      }
    },
    {
      "name": "pushData",
      "binding": {"kind": "pushConstantBuffer", "index": 0},
      "type": {
        "kind": "constantBuffer",
        "elementType": {
          "kind": "struct",
          "name": "PushData",
          "fields": [
            {
              "name": "color",
              "type": {
                "kind": "vector",
                "elementCount": 4,
                "elementType": {"kind": "scalar", "scalarType": "float32"}
              },
              "binding": {"kind": "uniform", "offset": 0, "size": 16, "elementStride": 4}
            }
          ],
          "sizes": [{"kind": "uniform", "value": 16, "alignment": 16}]
        }
      }
    }
  ]
}"#;

#[test]
fn reflection_maps_parameter_blocks_arrays_and_push_constants() {
    let layout = parse_slang_reflection(REFLECTION_FIXTURE, ShaderStageKind::Fragment).unwrap();
    assert_eq!(layout.bindings.len(), 4);

    let global = &layout.bindings[0];
    assert_eq!((global.group, global.binding), (0, 0));
    assert_eq!(global.kind, BindingKindArtifact::UniformBuffer);
    assert!(!global.dynamic_offset);
    assert_eq!(global.name, "globalParams.uniform");

    let material = &layout.bindings[1];
    assert_eq!((material.group, material.binding), (3, 0));
    assert_eq!(material.kind, BindingKindArtifact::UniformBuffer);
    assert!(material.dynamic_offset);

    let albedo = &layout.bindings[2];
    assert_eq!((albedo.group, albedo.binding), (3, 1));
    assert_eq!(albedo.kind, BindingKindArtifact::SampledTexture);
    assert_eq!(albedo.count, 1);
    assert_eq!(albedo.name, "materialParams.albedo");

    let samplers = &layout.bindings[3];
    assert_eq!((samplers.group, samplers.binding), (3, 2));
    assert_eq!(samplers.kind, BindingKindArtifact::Sampler);
    assert_eq!(samplers.count, 4);

    assert_eq!(layout.push_constants.len(), 1);
    assert_eq!(layout.push_constants[0].offset, 0);
    assert_eq!(layout.push_constants[0].size, 16);

    let global_block = layout.parameter_block("globalParams").unwrap();
    assert_eq!(global_block.group, 0);
    assert_eq!(global_block.size_bytes, 80);
    assert_eq!(global_block.alignment, 16);
    assert_eq!(
        global_block.field("viewProjection").unwrap().slang_type,
        "float4x4"
    );
    assert_eq!(global_block.field("tint").unwrap().offset, Some(64));

    let material_block = layout.parameter_block("materialParams").unwrap();
    assert_eq!(material_block.group, 3);
    assert_eq!(material_block.size_bytes, 16);
    assert_eq!(material_block.field("baseColor").unwrap().size, Some(16));
    let samplers_field = material_block.field("samplers").unwrap();
    assert_eq!(samplers_field.binding, Some(2));
    assert_eq!(samplers_field.slang_type, "samplerState[4]");

    let rhi_layout = layout.to_rhi_binding_layout();
    assert_eq!(rhi_layout.bindings.len(), 4);
    assert!(
        layout.to_rhi_push_constant_ranges()[0]
            .stages
            .contains(resonate_rhi::ShaderStageFlags::FRAGMENT)
    );
}

#[test]
fn layout_validation_rejects_invalid_groups_and_push_ranges() {
    let mut layout = parse_slang_reflection(REFLECTION_FIXTURE, ShaderStageKind::Vertex).unwrap();
    layout.bindings[0].group = 4;
    assert!(layout.validate().is_err());

    let mut layout = parse_slang_reflection(REFLECTION_FIXTURE, ShaderStageKind::Vertex).unwrap();
    layout.push_constants[0].size = 160;
    assert!(layout.validate().is_err());
}

#[test]
fn merged_push_constant_stages_and_overlap_validation() {
    let vertex = parse_slang_reflection(REFLECTION_FIXTURE, ShaderStageKind::Vertex).unwrap();
    let fragment = parse_slang_reflection(REFLECTION_FIXTURE, ShaderStageKind::Fragment).unwrap();
    let merged = ShaderLayoutArtifact::merge(&[&vertex, &fragment]).unwrap();
    assert_eq!(merged.push_constants.len(), 1);
    assert_eq!(
        merged.push_constant_stages(0, 16),
        resonate_rhi::ShaderStageFlags::VERTEX | resonate_rhi::ShaderStageFlags::FRAGMENT
    );
    assert!(merged.push_constant_stages(16, 4).is_empty());

    let mut overlapping = fragment;
    overlapping
        .push_constants
        .push(resonate_render::shader::PushConstantArtifact {
            stages: vec![ShaderStageKind::Vertex],
            offset: 8,
            size: 16,
        });
    assert!(overlapping.validate().is_err());
}

#[test]
fn slangc_compiles_spirv_and_parameter_layout() {
    let compiler = match SlangCompiler::discover() {
        Ok(compiler) => compiler,
        Err(ShaderCompileError::SlangcNotFound(_)) => {
            eprintln!("skipping slangc test: slangc executable was not found");
            return;
        }
        Err(error) => panic!("unexpected slangc discovery error: {error}"),
    };
    assert!(!compiler.version().is_empty());

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("surface.slang");
    std::fs::write(
        &source,
        r#"
#include "resonate_core.slang"

struct GlobalParams
{
    float4x4 viewProjection;
    float4 tint;
};

struct MaterialParams
{
    float4 baseColor;
    Texture2D albedo;
    SamplerState albedoSampler;
};

struct PushData
{
    float4 color;
};

RESONATE_GLOBAL_BLOCK ParameterBlock<GlobalParams> globalParams;
RESONATE_MATERIAL_BLOCK ParameterBlock<MaterialParams> materialParams;
RESONATE_PUSH_CONSTANT ConstantBuffer<PushData> pushData;

struct VSOutput
{
    float4 position : SV_Position;
};

[shader("vertex")]
VSOutput vsMain(uint vertexId : SV_VertexID)
{
    VSOutput output;
    output.position = mul(globalParams.viewProjection, float4(0.0, 0.0, 0.0, 1.0))
        + float4(globalParams.tint.xyz, 1.0);
    return output;
}

[shader("fragment")]
float4 fsMain(VSOutput input) : SV_Target
{
    float4 sampled = materialParams.albedo.Sample(
        materialParams.albedoSampler,
        float2(0.0, 0.0));
    return materialParams.baseColor * sampled + pushData.color;
}
"#,
    )
    .unwrap();

    let fs_request =
        SlangCompileRequest::new(&source, "test_surface", "fsMain", ShaderStageKind::Fragment);
    let fragment = compiler.compile_vulkan_spirv(&fs_request).unwrap();
    assert_eq!(fragment.format_version, COOKED_SHADER_FORMAT_VERSION);
    assert_eq!(fragment.module, "test_surface");
    assert_eq!(fragment.entry_point, "fsMain");
    assert_eq!(fragment.stage, ShaderStageKind::Fragment);
    assert_eq!(fragment.target.as_str(), "vulkan-spirv");
    assert!(fragment.toolchain.starts_with("slangc "));
    assert_ne!(fragment.source_hash, [0u8; 32]);
    assert_eq!(fragment.spirv_words[0], 0x0723_0203);
    assert!(fragment.workgroup_size.is_none());

    let material_uniform = fragment
        .layout
        .bindings
        .iter()
        .find(|binding| binding.group == 3 && binding.binding == 0)
        .unwrap();
    assert_eq!(material_uniform.kind, BindingKindArtifact::UniformBuffer);
    assert!(material_uniform.dynamic_offset);
    let albedo = fragment
        .layout
        .bindings
        .iter()
        .find(|binding| binding.name == "materialParams.albedo")
        .unwrap();
    assert_eq!(albedo.kind, BindingKindArtifact::SampledTexture);
    assert_eq!((albedo.group, albedo.binding), (3, 1));
    let sampler = fragment
        .layout
        .bindings
        .iter()
        .find(|binding| binding.name == "materialParams.albedoSampler")
        .unwrap();
    assert_eq!(sampler.kind, BindingKindArtifact::Sampler);
    assert_eq!((sampler.group, sampler.binding), (3, 2));
    assert_eq!(fragment.layout.push_constants[0].size, 16);

    let material_block = fragment.layout.parameter_block("materialParams").unwrap();
    assert_eq!(material_block.size_bytes, 16);
    assert_eq!(material_block.field("baseColor").unwrap().offset, Some(0));
    assert_eq!(
        material_block.field("baseColor").unwrap().slang_type,
        "float4"
    );

    // The produced artifact is directly usable as RHI shader/layout input.
    let device = Instance::new(Default::default())
        .unwrap()
        .create_device(0, DeviceDesc::default())
        .unwrap();
    let binding_layout = device
        .create_binding_layout(fragment.layout.to_rhi_binding_layout())
        .unwrap();
    let pipeline_layout = device
        .create_pipeline_layout(fragment.layout.to_rhi_pipeline_layout(binding_layout))
        .unwrap();
    let shader_module = device
        .create_shader_module(fragment.to_rhi_shader_module_desc().unwrap())
        .unwrap();
    device.destroy_shader_module(shader_module).unwrap();
    device.destroy_pipeline_layout(pipeline_layout).unwrap();
    device.destroy_binding_layout(binding_layout).unwrap();

    let path = temp.path().join("surface_fs.rasset");
    fragment.write_to_path(&path).unwrap();
    let loaded = CookedShader::read_from_path(&path).unwrap();
    assert_eq!(loaded, fragment);
    assert_eq!(
        loaded.content_hash().unwrap(),
        fragment.content_hash().unwrap()
    );
    let payload = fragment.to_payload().unwrap();
    assert_eq!(CookedShader::from_payload(&payload).unwrap(), fragment);
    let artifact_bytes = fragment.to_bytes().unwrap();
    assert_eq!(&artifact_bytes[0..8], b"RASSET\0\0");
    assert_eq!(
        u32::from_le_bytes(artifact_bytes[8..12].try_into().unwrap()),
        1
    );
    assert_eq!(
        u32::from_le_bytes(artifact_bytes[12..16].try_into().unwrap()),
        128
    );
    assert_eq!(
        u32::from_le_bytes(artifact_bytes[16..20].try_into().unwrap()),
        0
    );
    assert_eq!(
        u32::from_le_bytes(artifact_bytes[20..24].try_into().unwrap()),
        COOKED_SHADER_FORMAT_VERSION
    );
    assert_eq!(
        &artifact_bytes[24..24 + COOKED_SHADER_KIND.len()],
        COOKED_SHADER_KIND.as_bytes()
    );
    assert_eq!(
        u64::from_le_bytes(artifact_bytes[88..96].try_into().unwrap()) as usize,
        payload.len()
    );
    assert_eq!(&artifact_bytes[128..], payload.as_slice());
    let mut registry = AssetFormatRegistry::new();
    register_shader_format(&mut registry).unwrap();
    let decoded = registry.decode_rasset(&artifact_bytes).unwrap();
    assert_eq!(decoded.format_id, COOKED_SHADER_KIND);
    assert_eq!(decoded.downcast_ref::<CookedShader>(), Some(&fragment));
    let json_bytes = serde_json::to_vec(&fragment).unwrap();
    assert!(
        artifact_bytes.len() < json_bytes.len(),
        "binary shader {} bytes should be smaller than JSON {} bytes",
        artifact_bytes.len(),
        json_bytes.len()
    );
    assert!(
        !artifact_bytes
            .windows(11)
            .any(|window| window == b"spirv_words")
    );
    let mut bad_magic = artifact_bytes.clone();
    bad_magic[0] = b'X';
    assert!(matches!(
        CookedShader::from_bytes(&bad_magic),
        Err(ShaderArtifactError::Deserialize(message)) if message.contains("magic")
    ));
    let mut bad_hash = artifact_bytes.clone();
    let last = bad_hash.len() - 1;
    bad_hash[last] ^= 0xFF;
    assert!(matches!(
        CookedShader::from_bytes(&bad_hash),
        Err(ShaderArtifactError::Deserialize(message)) if message.contains("checksum")
    ));
    let mut wrong_kind = artifact_bytes.clone();
    wrong_kind[24..24 + COOKED_SHADER_KIND.len()].copy_from_slice(b"resonate.materi");
    assert!(matches!(
        CookedShader::from_bytes(&wrong_kind),
        Err(ShaderArtifactError::Deserialize(message)) if message.contains("expected asset format")
    ));
    let mut wrong_version = artifact_bytes.clone();
    wrong_version[20..24].copy_from_slice(&2u32.to_le_bytes());
    assert!(matches!(
        CookedShader::from_bytes(&wrong_version),
        Err(ShaderArtifactError::InvalidFormat(message))
            if message.contains("format version")
    ));
    assert!(CookedShader::from_bytes(&artifact_bytes[..artifact_bytes.len() - 1]).is_err());
    let merged = ShaderLayoutArtifact::merge(&[&fragment.layout, &fragment.layout]).unwrap();
    assert_eq!(merged, fragment.layout);

    let vertex_request =
        SlangCompileRequest::new(&source, "test_surface", "vsMain", ShaderStageKind::Vertex);
    let vertex = compiler.compile_vulkan_spirv(&vertex_request).unwrap();
    assert_eq!(vertex.stage, ShaderStageKind::Vertex);
    let merged = ShaderLayoutArtifact::merge(&[&vertex.layout, &fragment.layout]).unwrap();
    let global = merged
        .bindings
        .iter()
        .find(|binding| binding.group == 0 && binding.binding == 0)
        .unwrap();
    assert!(global.stages.contains(&ShaderStageKind::Vertex));
    assert!(global.stages.contains(&ShaderStageKind::Fragment));

    // Compute entry point reflection picks up the thread-group size.
    let compute_source = temp.path().join("compute.slang");
    std::fs::write(
        &compute_source,
        r#"
[shader("compute")]
[numthreads(8, 4, 2)]
void csMain(uint3 tid : SV_DispatchThreadID)
{
}
"#,
    )
    .unwrap();
    let compute = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &compute_source,
            "test_compute",
            "csMain",
            ShaderStageKind::Compute,
        ))
        .unwrap();
    assert_eq!(compute.workgroup_size, Some([8, 4, 2]));
    let compute_loaded = CookedShader::from_bytes(&compute.to_bytes().unwrap()).unwrap();
    assert_eq!(compute_loaded, compute);

    // Syntax errors are surfaced with slangc diagnostics.
    let bad_source = temp.path().join("bad.slang");
    std::fs::write(&bad_source, "this is not valid slang").unwrap();
    let error = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &bad_source,
            "bad",
            "main",
            ShaderStageKind::Fragment,
        ))
        .unwrap_err();
    assert!(matches!(error, ShaderCompileError::SlangcFailed { .. }));
}
