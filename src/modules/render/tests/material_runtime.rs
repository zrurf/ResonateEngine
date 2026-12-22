use resonate_render::material::{
    GpuMaterial, MaterialBlendMode, MaterialError, MaterialInstance, MaterialPackCache,
    MaterialRenderState, MaterialResourceBinding, MaterialResourceValue, MaterialSampler,
    MaterialShaderPair, MaterialValue, PackedMaterialParameters, create_material_graphics_pipeline,
    find_material_parameter_block, parse_material_str, validate_material_contract,
};
use resonate_render::pipeline_cache::RenderPipelineCache;
use resonate_render::shader::{
    BindingArtifact, BindingKindArtifact, CookedShader, ParameterBlockArtifact,
    ParameterFieldArtifact, PushConstantArtifact, ShaderLayoutArtifact, ShaderStageKind,
    ShaderTarget,
};
use resonate_rhi::{
    AccessFlags, BindingResource, ColorAttachmentDesc, Device, DeviceDesc, DynamicState, Instance,
    MemoryKind, PipelineStage, RenderPassDesc, SamplerDesc, TextureAspect, TextureDesc,
    TextureDimension, TextureFormat, TextureLayout, TextureState, TextureUsage, TextureViewDesc,
    TextureViewType,
};

fn test_device() -> Device {
    let instance = Instance::new(Default::default()).unwrap();
    instance
        .create_device(
            0,
            DeviceDesc {
                enable_validation: true,
            },
        )
        .unwrap()
}

const MATERIAL_XML: &str = r#"
<material name="runtime_test" version="1">
  <shader model="surface_pbr" module="runtime_test"/>
  <parameters>
    <parameter name="baseColor" type="color" value="0.8 0.4 0.2 1"/>
    <parameter name="roughness" type="scalar" value="0.5"/>
    <parameter name="albedo" type="texture" value="textures/albedo"/>
    <parameter name="albedoSampler" type="sampler" value="linear_repeat"/>
  </parameters>
  <render_state blend="opaque" cull="back" depth_test="true" depth_write="true"/>
</material>
"#;

fn material_block() -> ParameterBlockArtifact {
    ParameterBlockArtifact {
        name: "materialParams".to_string(),
        group: 3,
        size_bytes: 32,
        alignment: 16,
        fields: vec![
            ParameterFieldArtifact {
                name: "baseColor".to_string(),
                slang_type: "float4".to_string(),
                offset: Some(0),
                size: Some(16),
                binding: None,
                kind: None,
            },
            ParameterFieldArtifact {
                name: "roughness".to_string(),
                slang_type: "float".to_string(),
                offset: Some(16),
                size: Some(4),
                binding: None,
                kind: None,
            },
            ParameterFieldArtifact {
                name: "albedo".to_string(),
                slang_type: "Texture2D".to_string(),
                offset: None,
                size: None,
                binding: Some(1),
                kind: Some(BindingKindArtifact::SampledTexture),
            },
            ParameterFieldArtifact {
                name: "albedoSampler".to_string(),
                slang_type: "SamplerState".to_string(),
                offset: None,
                size: None,
                binding: Some(2),
                kind: Some(BindingKindArtifact::Sampler),
            },
        ],
    }
}

fn material_layout() -> ShaderLayoutArtifact {
    ShaderLayoutArtifact {
        bindings: vec![
            BindingArtifact {
                group: 3,
                binding: 0,
                kind: BindingKindArtifact::UniformBuffer,
                stages: vec![ShaderStageKind::Fragment],
                count: 1,
                dynamic_offset: true,
                partially_bound: false,
                name: "materialParams.uniform".to_string(),
            },
            BindingArtifact {
                group: 3,
                binding: 1,
                kind: BindingKindArtifact::SampledTexture,
                stages: vec![ShaderStageKind::Fragment],
                count: 1,
                dynamic_offset: false,
                partially_bound: false,
                name: "materialParams.albedo".to_string(),
            },
            BindingArtifact {
                group: 3,
                binding: 2,
                kind: BindingKindArtifact::Sampler,
                stages: vec![ShaderStageKind::Fragment],
                count: 1,
                dynamic_offset: false,
                partially_bound: false,
                name: "materialParams.albedoSampler".to_string(),
            },
        ],
        push_constants: vec![PushConstantArtifact {
            stages: vec![ShaderStageKind::Fragment],
            offset: 0,
            size: 16,
        }],
        parameter_blocks: vec![material_block()],
    }
}

fn synthetic_shader(stage: ShaderStageKind, layout: ShaderLayoutArtifact) -> CookedShader {
    CookedShader {
        format_version: resonate_render::shader::COOKED_SHADER_FORMAT_VERSION,
        module: "runtime_test".to_string(),
        entry_point: match stage {
            ShaderStageKind::Vertex => "vsMain",
            ShaderStageKind::Fragment => "fsMain",
            ShaderStageKind::Compute => "csMain",
        }
        .to_string(),
        stage,
        target: ShaderTarget::VulkanSpirv,
        toolchain: "test".to_string(),
        source_hash: [0u8; 32],
        workgroup_size: None,
        spirv_words: vec![0x0723_0203, 0, 0, 0, 0],
        layout,
    }
}

#[test]
fn material_instances_validate_and_pack_overrides() {
    let definition = parse_material_str("runtime.rmat", MATERIAL_XML).unwrap();
    let block = material_block();
    let mut instance = MaterialInstance::new(definition.clone()).unwrap();
    assert_eq!(
        instance.parameter("roughness"),
        Some(&resonate_render::material::MaterialValue::Scalar(0.5))
    );
    let default_hash = instance.content_hash().unwrap();
    let default_packed = instance.pack(&block).unwrap();
    assert_eq!(
        f32::from_le_bytes(default_packed.data[16..20].try_into().unwrap()),
        0.5
    );

    instance
        .set_override(
            "roughness",
            resonate_render::material::MaterialValue::Scalar(0.25),
        )
        .unwrap();
    assert_ne!(instance.content_hash().unwrap(), default_hash);
    let overridden = instance.resolved_definition();
    assert_eq!(
        overridden.parameters["roughness"].value,
        resonate_render::material::MaterialValue::Scalar(0.25)
    );
    let packed = instance.pack(&block).unwrap();
    assert_eq!(
        f32::from_le_bytes(packed.data[16..20].try_into().unwrap()),
        0.25
    );
    assert!(instance.remove_override("roughness"));
    assert_eq!(instance.content_hash().unwrap(), default_hash);

    let error = instance
        .set_override(
            "unknown",
            resonate_render::material::MaterialValue::Scalar(1.0),
        )
        .unwrap_err();
    assert!(
        matches!(error, MaterialError::Instance { code, .. } if code == "material.override-unknown")
    );
    let error = instance
        .set_override(
            "roughness",
            resonate_render::material::MaterialValue::Color([1.0; 4]),
        )
        .unwrap_err();
    assert!(
        matches!(error, MaterialError::Instance { code, .. } if code == "material.override-type")
    );
    let error = instance
        .set_override(
            "roughness",
            resonate_render::material::MaterialValue::Scalar(f32::NAN),
        )
        .unwrap_err();
    assert!(
        matches!(error, MaterialError::Instance { code, .. } if code == "material.override-invalid")
    );
}

#[test]
fn preview_material_declares_pbr_scalar_defaults_and_overrides() {
    let xml = include_str!("../../../tools/smoke/assets/preview_forward.rmat");
    let definition = parse_material_str("preview.rmat", xml).unwrap();
    assert_eq!(definition.shader.model, "surface_pbr");
    let mut instance = MaterialInstance::new(definition).unwrap();
    assert_eq!(
        instance.parameter("metallic"),
        Some(&resonate_render::material::MaterialValue::Scalar(0.0))
    );
    assert_eq!(
        instance.parameter("roughness"),
        Some(&resonate_render::material::MaterialValue::Scalar(0.6))
    );
    instance
        .set_override(
            "metallic",
            resonate_render::material::MaterialValue::Scalar(1.0),
        )
        .unwrap();
    instance
        .set_override(
            "roughness",
            resonate_render::material::MaterialValue::Scalar(0.25),
        )
        .unwrap();
    let resolved = instance.resolved_definition();
    assert_eq!(
        resolved.parameters["metallic"].value,
        resonate_render::material::MaterialValue::Scalar(1.0)
    );
    assert_eq!(
        resolved.parameters["roughness"].value,
        resonate_render::material::MaterialValue::Scalar(0.25)
    );
}

#[test]
fn material_sampler_config_is_per_material_and_overridable() {
    fn instance(name: &str, sampler: &str) -> MaterialInstance {
        let document = format!(
            r#"
<material name="{name}" version="1">
  <shader model="surface_pbr"/>
  <parameters>
    <parameter name="baseColor" type="color" value="0.8 0.4 0.2 1"/>
    <parameter name="roughness" type="scalar" value="0.5"/>
    <parameter name="albedo" type="texture" value="textures/albedo"/>
    {sampler}
  </parameters>
</material>
"#
        );
        MaterialInstance::new(parse_material_str("sampler.rmat", &document).unwrap()).unwrap()
    }
    fn sampler_of(packed: &PackedMaterialParameters) -> MaterialSampler {
        let binding = packed
            .resources
            .iter()
            .find(|binding| binding.name == "albedoSampler")
            .unwrap();
        let MaterialResourceValue::Sampler(sampler) = &binding.resource else {
            panic!("expected sampler resource binding");
        };
        sampler.clone()
    }

    let block = material_block();
    let nearest = instance(
        "nearest_material",
        r#"<parameter name="albedoSampler" type="sampler"><sampler mag_filter="nearest" min_filter="nearest" mipmap_filter="nearest" address_u="repeat" address_v="repeat" address_w="repeat"/></parameter>"#,
    );
    let filtered = instance(
        "filtered_material",
        r#"<parameter name="albedoSampler" type="sampler"><sampler mag_filter="linear" min_filter="linear" mipmap_filter="linear" address_u="clamp_to_edge" address_v="clamp_to_edge" address_w="clamp_to_edge" max_anisotropy="4" lod_max_clamp="8"/></parameter>"#,
    );

    let nearest_sampler = sampler_of(&nearest.pack(&block).unwrap());
    let filtered_sampler = sampler_of(&filtered.pack(&block).unwrap());
    assert_eq!(
        nearest_sampler.to_sampler_desc().mag_filter,
        resonate_rhi::FilterMode::Nearest
    );
    assert_eq!(
        nearest_sampler.to_sampler_desc().address_u,
        resonate_rhi::AddressMode::Repeat
    );
    assert_eq!(filtered_sampler.to_sampler_desc().max_anisotropy, 4);
    assert_eq!(filtered_sampler.to_sampler_desc().lod_max_clamp, 8.0);
    assert_ne!(
        nearest_sampler.to_sampler_desc(),
        filtered_sampler.to_sampler_desc()
    );

    let mut overridden = filtered.clone();
    let original_hash = filtered.content_hash().unwrap();
    overridden
        .set_override(
            "albedoSampler",
            MaterialValue::Sampler(nearest_sampler.clone()),
        )
        .unwrap();
    assert_ne!(overridden.content_hash().unwrap(), original_hash);
    assert_eq!(
        sampler_of(&overridden.pack(&block).unwrap()),
        nearest_sampler
    );
    assert_eq!(
        sampler_of(&filtered.pack(&block).unwrap()),
        filtered_sampler,
        "overriding one material instance must not mutate another material"
    );

    let mut invalid = filtered;
    let error = invalid
        .set_override(
            "albedoSampler",
            MaterialValue::Sampler(MaterialSampler {
                max_anisotropy: 0,
                ..MaterialSampler::default()
            }),
        )
        .unwrap_err();
    assert!(
        matches!(error, MaterialError::Instance { code, .. } if code == "material.override-invalid")
    );
}

#[test]
fn material_contract_validation_and_pack_cache() {
    let definition = parse_material_str("runtime.rmat", MATERIAL_XML).unwrap();
    let layout = material_layout();
    let block = validate_material_contract(&definition, &layout).unwrap();
    assert_eq!(block, &material_block());
    assert!(find_material_parameter_block(&layout).is_some());

    let mut missing_layout = layout.clone();
    missing_layout.parameter_blocks.clear();
    let error = validate_material_contract(&definition, &missing_layout).unwrap_err();
    assert!(
        matches!(error, MaterialError::Contract { code, .. } if code == "material.contract-missing-block")
    );

    let mut missing_parameter_layout = layout.clone();
    missing_parameter_layout.parameter_blocks[0].fields.pop();
    let error = validate_material_contract(&definition, &missing_parameter_layout).unwrap_err();
    assert!(
        matches!(error, MaterialError::Contract { code, .. } if code == "material.parameter-unknown")
    );

    let instance = MaterialInstance::new(definition).unwrap();
    let mut cache = MaterialPackCache::new();
    let first = cache.pack(&instance, block).unwrap().clone();
    let second = cache.pack(&instance, block).unwrap().clone();
    assert_eq!(first, second);
    assert_eq!(cache.len(), 1);
    let mut overridden = instance.clone();
    overridden
        .set_override(
            "roughness",
            resonate_render::material::MaterialValue::Scalar(0.1),
        )
        .unwrap();
    cache.pack(&overridden, block).unwrap();
    assert_eq!(cache.len(), 2);
    cache.clear();
    assert!(cache.is_empty());
}

#[test]
fn material_render_state_maps_to_rhi_state() {
    let opaque = MaterialRenderState::default();
    assert!(opaque.rhi_blend_state().is_none());
    assert_eq!(opaque.rhi_cull_mode(), resonate_rhi::CullMode::Back);
    let depth = opaque.rhi_depth_stencil(true).unwrap().unwrap();
    assert!(depth.depth_test && depth.depth_write);
    assert!(matches!(
        opaque.rhi_depth_stencil(false),
        Err(MaterialError::RenderState { code, .. }) if code == "material.depth-attachment-missing"
    ));

    let alpha = MaterialRenderState {
        blend: MaterialBlendMode::Alpha,
        cull: resonate_render::material::MaterialCullMode::None,
        depth_test: false,
        depth_write: false,
    };
    let blend = alpha.rhi_blend_state().unwrap();
    assert_eq!(blend.color.src_factor, resonate_rhi::BlendFactor::SrcAlpha);
    assert_eq!(
        blend.color.dst_factor,
        resonate_rhi::BlendFactor::OneMinusSrcAlpha
    );
    assert_eq!(alpha.rhi_cull_mode(), resonate_rhi::CullMode::None);
    assert!(alpha.rhi_depth_stencil(false).unwrap().is_none());
    assert!(alpha.rhi_depth_stencil(true).unwrap().is_some());

    let premultiplied = MaterialRenderState {
        blend: MaterialBlendMode::Premultiplied,
        ..Default::default()
    };
    assert_eq!(
        premultiplied.rhi_blend_state().unwrap().color.src_factor,
        resonate_rhi::BlendFactor::One
    );
    let additive = MaterialRenderState {
        blend: MaterialBlendMode::Additive,
        ..Default::default()
    };
    assert_eq!(
        additive.rhi_blend_state().unwrap().color.dst_factor,
        resonate_rhi::BlendFactor::One
    );

    let invalid = r#"<material name="x" version="1"><shader model="unlit"/><render_state depth_test="false" depth_write="true"/></material>"#;
    let error = parse_material_str("invalid.rmat", invalid).unwrap_err();
    assert!(
        matches!(error, MaterialError::Validation { code, .. } if code == "material.invalid-render-state")
    );
    let mut invalid_state = opaque;
    invalid_state.depth_test = false;
    invalid_state.depth_write = true;
    assert!(matches!(
        invalid_state.rhi_depth_stencil(true),
        Err(MaterialError::RenderState { code, .. }) if code == "material.invalid-render-state"
    ));
}

#[test]
fn gpu_material_uploads_parameters_and_resolves_resources() {
    let device = test_device();
    let definition = parse_material_str("runtime.rmat", MATERIAL_XML).unwrap();
    let mut instance = MaterialInstance::new(definition).unwrap();
    let layout_artifact = material_layout();
    let block = material_block();
    let binding_layout = device
        .create_binding_layout(layout_artifact.to_rhi_binding_layout())
        .unwrap();
    let texture = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 4,
            height: 4,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })
        .unwrap();
    let view = device
        .create_texture_view(TextureViewDesc {
            texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect: TextureAspect::Color,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        })
        .unwrap();
    let sampler = device.create_sampler(SamplerDesc::default()).unwrap();
    let packed = instance.pack(&block).unwrap();
    let gpu = GpuMaterial::create(
        &device,
        binding_layout,
        &layout_artifact,
        &block,
        &packed,
        |binding: &MaterialResourceBinding| match binding.kind {
            BindingKindArtifact::SampledTexture => Ok(BindingResource::TextureView(view)),
            BindingKindArtifact::Sampler => Ok(BindingResource::Sampler(sampler)),
            other => Err(MaterialError::Gpu {
                code: "test.unsupported".to_string(),
                message: format!("unsupported {other:?}"),
            }),
        },
    )
    .unwrap();
    assert_eq!(gpu.group(), 3);
    assert_eq!(gpu.uniform_binding(), Some(0));
    assert_eq!(gpu.dynamic_offsets(), &[0]);
    assert_eq!(gpu.block_size(), 32);
    let writes = device.binding_set_writes(gpu.binding_set()).unwrap();
    assert_eq!(writes.len(), 3);
    assert!(writes.iter().any(|write| write.group == 3
        && write.binding == 0
        && matches!(write.resource, BindingResource::Buffer { .. })));
    assert!(writes.iter().any(|write| write.group == 3
        && write.binding == 1
        && write.resource == BindingResource::TextureView(view)));
    assert!(writes.iter().any(|write| write.group == 3
        && write.binding == 2
        && write.resource == BindingResource::Sampler(sampler)));

    let buffer = gpu.buffer().unwrap();
    {
        let mapping = device.map_buffer(buffer, 0, 32).unwrap();
        assert_eq!(f32::from_le_bytes(mapping[0..4].try_into().unwrap()), 0.8);
        assert_eq!(f32::from_le_bytes(mapping[16..20].try_into().unwrap()), 0.5);
    }
    instance
        .set_override(
            "roughness",
            resonate_render::material::MaterialValue::Scalar(0.1),
        )
        .unwrap();
    let updated = instance.pack(&block).unwrap();
    gpu.write_parameters(&device, &updated).unwrap();
    {
        let mapping = device.map_buffer(buffer, 0, 32).unwrap();
        assert_eq!(f32::from_le_bytes(mapping[16..20].try_into().unwrap()), 0.1);
    }
    let wrong = PackedMaterialParameters {
        data: vec![0; 4],
        resources: Vec::new(),
    };
    assert!(matches!(
        gpu.write_parameters(&device, &wrong),
        Err(resonate_render::material::MaterialGpuError::Material(
            MaterialError::Gpu { code, .. }
        )) if code == "material.parameter-size"
    ));

    gpu.destroy(&device).unwrap();
    device.destroy_sampler(sampler).unwrap();
    device.destroy_texture_view(view).unwrap();
    device.destroy_texture(texture).unwrap();
    device.destroy_binding_layout(binding_layout).unwrap();
}

#[test]
fn material_pipeline_builds_with_render_state_and_validates_contract() {
    let device = test_device();
    let layout = material_layout();
    let vertex_layout = ShaderLayoutArtifact {
        push_constants: layout.push_constants.clone(),
        ..Default::default()
    };
    let pair = MaterialShaderPair::new(
        synthetic_shader(ShaderStageKind::Vertex, vertex_layout),
        synthetic_shader(ShaderStageKind::Fragment, layout),
    )
    .unwrap();
    assert!(pair.layout.parameter_block("materialParams").is_some());

    let definition = parse_material_str(
        "runtime.rmat",
        r#"
<material name="pipeline_test" version="1">
  <shader model="surface_pbr"/>
  <parameters>
    <parameter name="baseColor" type="color" value="1 1 1 1"/>
    <parameter name="roughness" type="scalar" value="0.5"/>
    <parameter name="albedo" type="texture" value="albedo.tex"/>
    <parameter name="albedoSampler" type="sampler" value="linear"/>
  </parameters>
  <render_state blend="alpha" cull="front" depth_test="false" depth_write="false"/>
</material>
"#,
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
    let mut cache = RenderPipelineCache::new();
    let pipeline = create_material_graphics_pipeline(
        &mut cache,
        &device,
        &pair,
        &definition,
        render_pass,
        Vec::new(),
        vec![DynamicState::Viewport, DynamicState::Scissor],
    )
    .unwrap();
    let desc = device.graphics_pipeline_desc(pipeline).unwrap();
    assert_eq!(desc.rasterization.cull_mode, resonate_rhi::CullMode::Front);
    let blend = desc.color_targets[0].blend.unwrap();
    assert_eq!(blend.color.src_factor, resonate_rhi::BlendFactor::SrcAlpha);
    assert!(desc.depth_stencil.is_none());
    cache.destroy(&device).unwrap();
    device.destroy_render_pass(render_pass).unwrap();

    let invalid_pair = MaterialShaderPair::new(
        synthetic_shader(ShaderStageKind::Fragment, ShaderLayoutArtifact::default()),
        synthetic_shader(ShaderStageKind::Fragment, ShaderLayoutArtifact::default()),
    );
    assert!(invalid_pair.is_err());

    let unknown_parameter = parse_material_str(
        "bad.rmat",
        r#"
<material name="bad" version="1">
  <shader model="surface_pbr"/>
  <parameters>
    <parameter name="notInShader" type="scalar" value="1"/>
  </parameters>
  <render_state depth_test="false" depth_write="false"/>
</material>
"#,
    )
    .unwrap();
    let render_pass2 = device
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
    let mut cache2 = RenderPipelineCache::new();
    let error = create_material_graphics_pipeline(
        &mut cache2,
        &device,
        &pair,
        &unknown_parameter,
        render_pass2,
        Vec::new(),
        Vec::new(),
    )
    .unwrap_err();
    assert!(matches!(
        error,
        resonate_render::material::MaterialPipelineError::Material(
            MaterialError::Contract { code, .. }
        ) if code == "material.parameter-missing"
    ));
    cache2.destroy(&device).unwrap();
    device.destroy_render_pass(render_pass2).unwrap();
}
