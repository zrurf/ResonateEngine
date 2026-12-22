use resonate_render::material::{
    GpuMaterial, MaterialInstance, MaterialPipelineError, MaterialShaderPair,
    create_material_graphics_pipeline, parse_material_str, validate_material_contract,
};
use resonate_render::pipeline_cache::RenderPipelineCache;
use resonate_render::shader::{
    ShaderCompileError, ShaderStageKind, SlangCompileRequest, SlangCompiler,
};
use resonate_rhi::{
    ColorAttachmentDesc, DeviceDesc, DynamicState, Instance, RenderPassDesc, RhiError,
    TextureFormat,
};

fn create_validation_instance() -> Option<Instance> {
    match resonate_rhi_vulkan::create_instance_with_validation(true) {
        Ok(instance) => Some(instance),
        Err(RhiError::BackendUnavailable(_)) => None,
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    }
}

#[test]
fn slang_artifacts_build_a_validated_vulkan_pipeline_and_packed_material() {
    let compiler = match SlangCompiler::discover() {
        Ok(compiler) => compiler,
        Err(ShaderCompileError::SlangcNotFound(_)) => {
            eprintln!("skipping Slang Vulkan pipeline test: slangc not found");
            return;
        }
        Err(error) => panic!("unexpected slangc discovery error: {error}"),
    };
    let Some(instance) = create_validation_instance() else {
        eprintln!("skipping Slang Vulkan pipeline test: no Vulkan loader");
        return;
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping Slang Vulkan pipeline test: no Vulkan physical devices");
        return;
    }
    let backend_instance = resonate_rhi_vulkan::vulkan_instance(&instance).unwrap();

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("forward.slang");
    std::fs::write(
        &source,
        r#"
#include "resonate_core.slang"

struct MaterialParams
{
    float4 baseColor;
};

struct PushData
{
    float4 tint;
};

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
    float2 positions[3] = {
        float2(-0.5, -0.5),
        float2(0.5, -0.5),
        float2(0.0, 0.5)
    };
    output.position = float4(positions[vertexId], 0.0, 1.0);
    return output;
}

[shader("fragment")]
float4 fsMain(VSOutput input) : SV_Target
{
    return materialParams.baseColor + pushData.tint;
}
"#,
    )
    .unwrap();

    let vertex = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &source,
            "forward",
            "vsMain",
            ShaderStageKind::Vertex,
        ))
        .unwrap();
    let fragment = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &source,
            "forward",
            "fsMain",
            ShaderStageKind::Fragment,
        ))
        .unwrap();
    let shaders = MaterialShaderPair::new(vertex, fragment).unwrap();
    let material_block = shaders.layout.parameter_block("materialParams").unwrap();
    assert_eq!(material_block.group, 3);
    assert_eq!(material_block.size_bytes, 16);

    let definition = parse_material_str(
        "forward.rmat",
        r#"
<material name="forward_default" version="1">
  <shader model="surface_unlit" module="forward"/>
  <parameters>
    <parameter name="baseColor" type="color" value="0.8 0.4 0.2 1"/>
  </parameters>
  <render_state blend="opaque" cull="none" depth_test="false" depth_write="false"/>
</material>
"#,
    )
    .unwrap();
    let material = MaterialInstance::new(definition).unwrap();
    let block = validate_material_contract(material.definition(), &shaders.layout).unwrap();
    let packed = material.pack(block).unwrap();
    assert_eq!(packed.data.len(), 16);
    assert_eq!(
        f32::from_le_bytes(packed.data[0..4].try_into().unwrap()),
        0.8
    );

    let device = instance
        .create_device(
            0,
            DeviceDesc {
                enable_validation: true,
            },
        )
        .unwrap();
    let mut cache = RenderPipelineCache::new();
    let binding_layout = cache
        .binding_layout(&device, shaders.layout.to_rhi_binding_layout())
        .unwrap();
    let gpu_material = GpuMaterial::create(
        &device,
        binding_layout,
        &shaders.layout,
        block,
        &packed,
        |binding| {
            Err(resonate_render::material::MaterialError::Gpu {
                code: "test.unexpected-resource".to_string(),
                message: format!("unexpected material resource '{}'", binding.name),
            })
        },
    )
    .unwrap();
    let render_pass = device
        .create_render_pass(RenderPassDesc {
            color_attachments: vec![ColorAttachmentDesc {
                format: TextureFormat::Rgba8Unorm,
                sample_count: 1,
                load_op: resonate_rhi::AttachmentLoadOp::Clear,
                store_op: resonate_rhi::AttachmentStoreOp::Store,
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
            resolve_attachments: Vec::new(),
            subpass_count: 1,
            subpass_dependencies: Vec::new(),
            subpass_attachments: Vec::new(),
        })
        .unwrap();
    let pipeline = match create_material_graphics_pipeline(
        &mut cache,
        &device,
        &shaders,
        material.definition(),
        render_pass,
        Vec::new(),
        vec![DynamicState::Viewport, DynamicState::Scissor],
    ) {
        Ok(pipeline) => pipeline,
        Err(error) => {
            let report = backend_instance
                .validation_report()
                .and_then(|report| report.last_message());
            let message = match error {
                MaterialPipelineError::Rhi(error) => error.to_string(),
                other => other.to_string(),
            };
            panic!("material graphics pipeline creation failed: {message}; validation: {report:?}");
        }
    };
    let _ = pipeline;

    gpu_material.destroy(&device).unwrap();
    cache.destroy(&device).unwrap();
    device.destroy_render_pass(render_pass).unwrap();
    if let Some(report) = backend_instance.validation_report() {
        assert_eq!(
            report.error_count(),
            0,
            "unexpected validation errors while building Slang pipeline: {:?}",
            report.last_message()
        );
    }
}
