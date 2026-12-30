use resonate_assets::AssetFormatRegistry;
use resonate_render::material::{
    COOKED_MATERIAL_FORMAT_VERSION, COOKED_MATERIAL_KIND, CookedMaterial, MaterialBlendMode,
    MaterialCullMode, MaterialError, MaterialParameterType, MaterialResourceValue, MaterialValue,
    pack_material_parameters, parse_material_str, register_material_format,
};
use resonate_render::shader::{
    BindingKindArtifact, ParameterBlockArtifact, ParameterFieldArtifact, ShaderStageKind,
    SlangCompileRequest, SlangCompiler,
};

const VALID_MATERIAL: &str = r#"
<material name="test_pbr" version="1">
  <shader model="surface_pbr" module="test_surface"/>
  <static name="alpha_mode" value="opaque"/>
  <static name="use_normal_map" value="true"/>
  <parameters>
    <parameter name="baseColor" type="color" value="0.8, 0.7, 0.6, 1.0"/>
    <parameter name="roughness" type="scalar" value="0.35"/>
    <parameter name="albedo" type="texture" value="textures/default_albedo"/>
  </parameters>
  <render_state blend="opaque" cull="back" depth_test="true" depth_write="false"/>
</material>
"#;

#[test]
fn rmat_parses_defaults_and_cooks_deterministically() {
    let definition = parse_material_str("test.rmat", VALID_MATERIAL).unwrap();
    assert_eq!(definition.name, "test_pbr");
    assert_eq!(definition.version, 1);
    assert_eq!(definition.shader.model, "surface_pbr");
    assert_eq!(definition.shader.module.as_deref(), Some("test_surface"));
    assert_eq!(definition.static_features.len(), 2);
    assert_eq!(
        definition
            .static_features
            .get("alpha_mode")
            .map(String::as_str),
        Some("opaque")
    );
    let base_color = &definition.parameters["baseColor"];
    assert_eq!(base_color.kind, MaterialParameterType::Color);
    assert_eq!(base_color.value, MaterialValue::Color([0.8, 0.7, 0.6, 1.0]));
    let roughness = &definition.parameters["roughness"];
    assert_eq!(roughness.kind, MaterialParameterType::Scalar);
    assert_eq!(roughness.value, MaterialValue::Scalar(0.35));
    assert_eq!(
        definition.parameters["albedo"].value,
        MaterialValue::Resource("textures/default_albedo".to_string())
    );
    assert_eq!(definition.render_state.blend, MaterialBlendMode::Opaque);
    assert_eq!(definition.render_state.cull, MaterialCullMode::Back);
    assert!(definition.render_state.depth_test);
    assert!(!definition.render_state.depth_write);

    let cooked = CookedMaterial::new(definition, VALID_MATERIAL.as_bytes()).unwrap();
    assert_eq!(cooked.format_version, COOKED_MATERIAL_FORMAT_VERSION);
    let bytes = cooked.to_bytes().unwrap();
    let loaded = CookedMaterial::from_bytes(&bytes).unwrap();
    assert_eq!(loaded, cooked);
    assert_eq!(
        loaded.content_hash().unwrap(),
        cooked.content_hash().unwrap()
    );

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("test.rasset");
    cooked.write_to_path(&path).unwrap();
    assert_eq!(CookedMaterial::read_from_path(&path).unwrap(), cooked);
}

#[test]
fn rmat_rejects_invalid_documents_and_values() {
    let cases = [
        (
            r#"<material name="x" version="1"><shader model="unlit"/><unknown/></material>"#,
            "material.unknown-element",
        ),
        (
            r#"<material name="x" version="1" extra="1"><shader model="unlit"/></material>"#,
            "material.unknown-attribute",
        ),
        (
            r#"<material name="x" version="1"></material>"#,
            "material.missing-shader",
        ),
        (
            r#"<material name="x" version="0"><shader model="unlit"/></material>"#,
            "material.invalid-version",
        ),
        (
            r#"<material name="x" version="1"><shader model="unlit"/><render_state blend="unknown"/></material>"#,
            "material.invalid-render-state",
        ),
        (
            r#"<material name="x" version="1"><shader model="unlit"/><render_state depth_test="maybe"/></material>"#,
            "material.invalid-render-state",
        ),
        (
            r#"<material name="x" version="1"><shader model="unlit"/><parameters><parameter name="p" type="scalar" value="1,2"/></parameters></material>"#,
            "material.invalid-parameter",
        ),
        (
            r#"<material name="x" version="1"><shader model="unlit"/><parameters><parameter name="p" type="float2" value="1"/></parameters></material>"#,
            "material.invalid-parameter",
        ),
        (
            r#"<material name="x" version="1"><shader model="unlit"/><parameters><parameter name="p" type="scalar" value="NaN"/></parameters></material>"#,
            "material.invalid-parameter",
        ),
        (
            r#"<material name="x" version="1"><shader model="unlit"/><parameters><parameter name="p" type="scalar" value="1"/><parameter name="p" type="scalar" value="2"/></parameters></material>"#,
            "material.duplicate-parameter",
        ),
    ];
    for (document, expected_code) in cases {
        let error = parse_material_str("bad.rmat", document).unwrap_err();
        match error {
            MaterialError::Validation { code, .. } => assert_eq!(code, expected_code),
            other => panic!("expected validation error {expected_code}, got {other:?}"),
        }
    }
    assert!(matches!(
        parse_material_str("bad.rmat", "<not-material/>").unwrap_err(),
        MaterialError::Validation { .. }
    ));
    assert!(matches!(
        parse_material_str("bad.rmat", "<material><unclosed>").unwrap_err(),
        MaterialError::Xml(_)
    ));
}

#[test]
fn parameter_block_packing_writes_bytes_and_resolves_resources() {
    let definition = parse_material_str("test.rmat", VALID_MATERIAL).unwrap();
    let block = ParameterBlockArtifact {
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
                slang_type: "texture2D".to_string(),
                offset: None,
                size: None,
                binding: Some(2),
                kind: Some(BindingKindArtifact::SampledTexture),
            },
        ],
    };
    let packed = pack_material_parameters(&block, &definition).unwrap();
    assert_eq!(packed.data.len(), 32);
    assert_eq!(
        f32::from_le_bytes(packed.data[0..4].try_into().unwrap()),
        0.8
    );
    assert_eq!(
        f32::from_le_bytes(packed.data[12..16].try_into().unwrap()),
        1.0
    );
    assert_eq!(
        f32::from_le_bytes(packed.data[16..20].try_into().unwrap()),
        0.35
    );
    assert_eq!(packed.resources.len(), 1);
    assert_eq!(packed.resources[0].name, "albedo");
    assert_eq!(packed.resources[0].binding, 2);
    assert_eq!(
        packed.resources[0].kind,
        BindingKindArtifact::SampledTexture
    );
    assert_eq!(
        packed.resources[0].resource,
        resonate_render::material::MaterialResourceValue::Resource(
            "textures/default_albedo".to_string()
        )
    );

    let mut missing_block = block.clone();
    missing_block.fields.push(ParameterFieldArtifact {
        name: "metallic".to_string(),
        slang_type: "float".to_string(),
        offset: Some(20),
        size: Some(4),
        binding: None,
        kind: None,
    });
    assert!(matches!(
        pack_material_parameters(&missing_block, &definition).unwrap_err(),
        MaterialError::Packing { code, .. } if code == "material.parameter-missing"
    ));

    let mut wrong_type = block.clone();
    wrong_type.fields[0].slang_type = "float3".to_string();
    assert!(matches!(
        pack_material_parameters(&wrong_type, &definition).unwrap_err(),
        MaterialError::Packing { code, .. } if code == "material.parameter-type"
    ));

    let mut extra_block = block;
    extra_block.fields.pop();
    assert!(matches!(
        pack_material_parameters(&extra_block, &definition).unwrap_err(),
        MaterialError::Packing { code, .. } if code == "material.parameter-unknown"
    ));
}

#[test]
fn material_packs_against_compiled_slang_parameter_block() {
    let compiler = match SlangCompiler::discover() {
        Ok(compiler) => compiler,
        Err(resonate_render::shader::ShaderCompileError::SlangcNotFound(_)) => {
            eprintln!("skipping compiled material packing test: slangc not found");
            return;
        }
        Err(error) => panic!("unexpected slangc discovery error: {error}"),
    };
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("material.slang");
    std::fs::write(
        &source,
        r#"
#include "resonate_core.slang"
struct MaterialParams {
    float4 baseColor;
    Texture2D albedo;
    SamplerState albedoSampler;
};
RESONATE_MATERIAL_BLOCK ParameterBlock<MaterialParams> materialParams;
[shader("fragment")]
float4 fsMain() : SV_Target {
    return materialParams.baseColor *
        materialParams.albedo.Sample(materialParams.albedoSampler, float2(0.0, 0.0));
}
"#,
    )
    .unwrap();
    let fragment = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &source,
            "material",
            "fsMain",
            ShaderStageKind::Fragment,
        ))
        .unwrap();
    let block = fragment.layout.parameter_block("materialParams").unwrap();
    let document = r#"
<material name="compiled" version="1">
  <shader model="surface_pbr" module="material"/>
  <parameters>
    <parameter name="baseColor" type="color" value="1 0.5 0.25 1"/>
    <parameter name="albedo" type="texture" value="albedo.tex"/>
    <parameter name="albedoSampler" type="sampler" value="linear_repeat"/>
  </parameters>
</material>
"#;
    let definition = parse_material_str("compiled.rmat", document).unwrap();
    let packed = pack_material_parameters(block, &definition).unwrap();
    assert_eq!(packed.resources.len(), 2);
    assert_eq!(
        f64::from(f32::from_le_bytes(packed.data[4..8].try_into().unwrap())),
        0.5
    );
}

/// Materials authored before PBR texture channels existed only declare the
/// base scalar and albedo parameters. Packing against the current forward
/// shader fills the optional texture-channel fields with neutral defaults:
/// channels disabled, unit scales, black emissive and neutral placeholder
/// textures.
#[test]
fn legacy_material_packs_against_forward_shader_with_neutral_channel_defaults() {
    let compiler = match SlangCompiler::discover() {
        Ok(compiler) => compiler,
        Err(resonate_render::shader::ShaderCompileError::SlangcNotFound(_)) => {
            eprintln!("skipping legacy material packing test: slangc not found");
            return;
        }
        Err(error) => panic!("unexpected slangc discovery error: {error}"),
    };
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("forward.slang");
    std::fs::write(
        &source,
        include_str!("../../../../assets/engine/shaders/forward.slang"),
    )
    .unwrap();
    let fragment = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &source,
            "forward",
            "fsMain",
            ShaderStageKind::Fragment,
        ))
        .unwrap();
    let block = fragment.layout.parameter_block("materialParams").unwrap();
    let legacy = r#"
<material name="legacy_pbr" version="1">
  <shader model="surface_pbr" module="forward"/>
  <parameters>
    <parameter name="baseColor" type="color" value="0.8 0.7 0.6 1"/>
    <parameter name="metallic" type="scalar" value="0"/>
    <parameter name="roughness" type="scalar" value="0.6"/>
    <parameter name="albedo" type="texture" value="texture:2"/>
    <parameter name="albedoSampler" type="sampler" value="nearest_repeat"/>
  </parameters>
</material>
"#;
    let definition = parse_material_str("legacy.rmat", legacy).unwrap();
    let packed = pack_material_parameters(block, &definition).unwrap();

    let resource = |name: &str| {
        packed
            .resources
            .iter()
            .find(|binding| binding.name == name)
            .unwrap_or_else(|| panic!("missing resource binding '{name}'"))
    };
    assert_eq!(
        resource("albedo").resource,
        MaterialResourceValue::Resource("texture:2".to_string())
    );
    assert_eq!(
        resource("normalMap").resource,
        MaterialResourceValue::Resource("default:normal".to_string())
    );
    assert_eq!(
        resource("emissiveMap").resource,
        MaterialResourceValue::Resource("default:black".to_string())
    );
    for name in ["metallicMap", "roughnessMap", "occlusionMap"] {
        assert_eq!(
            resource(name).resource,
            MaterialResourceValue::Resource("default:white".to_string()),
            "missing '{name}' should default to the neutral white placeholder"
        );
    }
    for name in [
        "normalSampler",
        "metallicSampler",
        "roughnessSampler",
        "occlusionSampler",
        "emissiveSampler",
    ] {
        assert!(matches!(
            resource(name).resource,
            MaterialResourceValue::Sampler(_)
        ));
    }

    let offset = |name: &str| {
        block
            .fields
            .iter()
            .find(|field| field.name == name)
            .unwrap_or_else(|| panic!("missing parameter field '{name}'"))
            .offset
            .unwrap() as usize
    };
    let scalar =
        |name: &str| f32::from_le_bytes(packed.data[offset(name)..][..4].try_into().unwrap());
    let integer =
        |name: &str| i32::from_le_bytes(packed.data[offset(name)..][..4].try_into().unwrap());
    assert_eq!(scalar("normalScale"), 1.0);
    assert_eq!(scalar("emissiveStrength"), 1.0);
    let emissive_color = offset("emissiveColor");
    for channel in 0..4 {
        let start = emissive_color + channel * 4;
        let value = f32::from_le_bytes(packed.data[start..start + 4].try_into().unwrap());
        assert_eq!(value, if channel == 3 { 1.0 } else { 0.0 });
    }
    assert_eq!(integer("normalEnabled"), 0);
    assert_eq!(integer("emissiveEnabled"), 0);
    assert_eq!(integer("metallicChannel"), -1);
    assert_eq!(integer("roughnessChannel"), -1);
    assert_eq!(integer("occlusionChannel"), -1);
    assert_eq!(scalar("metallic"), 0.0);
    assert_eq!(scalar("roughness"), 0.6);
}

#[test]
fn rmat_binary_container_is_compact_and_checksummed() {
    let definition = parse_material_str("test.rmat", VALID_MATERIAL).unwrap();
    let cooked = CookedMaterial::new(definition, VALID_MATERIAL.as_bytes()).unwrap();
    let payload = cooked.to_payload().unwrap();
    assert_eq!(CookedMaterial::from_payload(&payload).unwrap(), cooked);
    let legacy = parse_material_str(
        "legacy.rmat",
        r#"<material name="legacy" version="1"><shader model="surface_unlit"/><parameters><parameter name="s" type="sampler" value="linear_clamp"/></parameters></material>"#,
    )
    .unwrap();
    assert_eq!(
        legacy.parameters["s"].value,
        MaterialValue::Sampler(resonate_render::material::MaterialSampler::default())
    );
    let bytes = cooked.to_bytes().unwrap();
    assert_eq!(&bytes[0..8], b"RASSET\0\0");
    assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 1);
    assert_eq!(u32::from_le_bytes(bytes[12..16].try_into().unwrap()), 128);
    assert_eq!(
        u32::from_le_bytes(bytes[20..24].try_into().unwrap()),
        COOKED_MATERIAL_FORMAT_VERSION
    );
    assert_eq!(
        &bytes[24..24 + COOKED_MATERIAL_KIND.len()],
        COOKED_MATERIAL_KIND.as_bytes()
    );
    assert_eq!(
        u64::from_le_bytes(bytes[88..96].try_into().unwrap()) as usize,
        payload.len()
    );
    assert_eq!(&bytes[128..], payload.as_slice());
    let mut registry = AssetFormatRegistry::new();
    register_material_format(&mut registry).unwrap();
    let decoded = registry.decode_rasset(&bytes).unwrap();
    assert_eq!(decoded.format_id, COOKED_MATERIAL_KIND);
    assert_eq!(decoded.into_value::<CookedMaterial>().unwrap(), cooked);
    let json = serde_json::to_vec(&cooked).unwrap();
    assert!(
        bytes.len() < json.len(),
        "binary material {} bytes should be smaller than JSON {} bytes",
        bytes.len(),
        json.len()
    );
    assert!(!bytes.windows(10).any(|window| window == b"parameters"));

    let mut bad_magic = bytes.clone();
    bad_magic[0] = b'X';
    assert!(matches!(
        CookedMaterial::from_bytes(&bad_magic),
        Err(MaterialError::Artifact(message)) if message.contains("magic")
    ));
    let mut bad_hash = bytes.clone();
    let last = bad_hash.len() - 1;
    bad_hash[last] ^= 0xFF;
    assert!(matches!(
        CookedMaterial::from_bytes(&bad_hash),
        Err(MaterialError::Artifact(message)) if message.contains("checksum")
    ));
    let mut wrong_kind = bytes.clone();
    wrong_kind[24..24 + COOKED_MATERIAL_KIND.len()].copy_from_slice(b"resonate.otherxyz");
    assert!(matches!(
        CookedMaterial::from_bytes(&wrong_kind),
        Err(MaterialError::Artifact(message)) if message.contains("expected asset format")
    ));
    let mut wrong_version = bytes.clone();
    wrong_version[20..24].copy_from_slice(&2u32.to_le_bytes());
    assert!(matches!(
        CookedMaterial::from_bytes(&wrong_version),
        Err(MaterialError::Artifact(message)) if message.contains("format version")
    ));
    assert!(CookedMaterial::from_bytes(&bytes[..bytes.len() - 1]).is_err());
}

#[test]
fn rmat_parses_structured_sampler_configuration_and_rejects_invalid_values() {
    use resonate_render::material::{
        MaterialAddressMode, MaterialBorderColor, MaterialCompareOp, MaterialFilterMode,
        MaterialSampler,
    };

    let document = r#"
<material name="sampler_test" version="1">
  <shader model="surface_unlit"/>
  <parameters>
    <parameter name="s" type="sampler">
      <sampler mag_filter="nearest" min_filter="linear" mipmap_filter="nearest"
               address_u="repeat" address_v="mirror_repeat" address_w="clamp_to_border"
               compare="greater_equal" border_color="opaque_black"
               max_anisotropy="8" lod_min_clamp="0.5" lod_max_clamp="10"/>
    </parameter>
  </parameters>
</material>
"#;
    let definition = parse_material_str("sampler.rmat", document).unwrap();
    let MaterialValue::Sampler(sampler) = &definition.parameters["s"].value else {
        panic!("expected sampler parameter");
    };
    assert_eq!(sampler.mag_filter, MaterialFilterMode::Nearest);
    assert_eq!(sampler.min_filter, MaterialFilterMode::Linear);
    assert_eq!(sampler.mipmap_filter, MaterialFilterMode::Nearest);
    assert_eq!(sampler.address_u, MaterialAddressMode::Repeat);
    assert_eq!(sampler.address_v, MaterialAddressMode::MirrorRepeat);
    assert_eq!(sampler.address_w, MaterialAddressMode::ClampToBorder);
    assert_eq!(sampler.compare, Some(MaterialCompareOp::GreaterOrEqual));
    assert_eq!(sampler.border_color, MaterialBorderColor::OpaqueBlack);
    assert_eq!(sampler.max_anisotropy, 8);
    assert_eq!(sampler.lod_min_clamp, 0.5);
    assert_eq!(sampler.lod_max_clamp, 10.0);
    let desc = sampler.to_sampler_desc();
    assert_eq!(desc.mag_filter, resonate_rhi::FilterMode::Nearest);
    assert_eq!(desc.address_w, resonate_rhi::AddressMode::ClampToBorder);
    assert_eq!(desc.compare, Some(resonate_rhi::CompareOp::GreaterOrEqual));

    let cooked = CookedMaterial::new(definition, document.as_bytes()).unwrap();
    let bytes = cooked.to_bytes().unwrap();
    assert_eq!(CookedMaterial::from_bytes(&bytes).unwrap(), cooked);

    let defaults = parse_material_str(
        "defaults.rmat",
        r#"<material name="defaults" version="1"><shader model="surface_unlit"/><parameters><parameter name="s" type="sampler"><sampler/></parameter></parameters></material>"#,
    )
    .unwrap();
    assert_eq!(
        defaults.parameters["s"].value,
        MaterialValue::Sampler(MaterialSampler::default())
    );

    let cases = [
        (
            r#"<parameter name="s" type="sampler" value="bogus"/>"#,
            "material.invalid-sampler",
        ),
        (
            r#"<parameter name="s" type="sampler" value="linear_clamp"><sampler/></parameter>"#,
            "material.invalid-sampler",
        ),
        (
            r#"<parameter name="s" type="sampler"><sampler mag_filter="cubic"/></parameter>"#,
            "material.invalid-sampler",
        ),
        (
            r#"<parameter name="s" type="sampler"><sampler address_u="wrong"/></parameter>"#,
            "material.invalid-sampler",
        ),
        (
            r#"<parameter name="s" type="sampler"><sampler compare="near"/></parameter>"#,
            "material.invalid-sampler",
        ),
        (
            r#"<parameter name="s" type="sampler"><sampler border_color="pink"/></parameter>"#,
            "material.invalid-sampler",
        ),
        (
            r#"<parameter name="s" type="sampler"><sampler max_anisotropy="0"/></parameter>"#,
            "material.invalid-sampler",
        ),
        (
            r#"<parameter name="s" type="sampler"><sampler lod_min_clamp="4" lod_max_clamp="2"/></parameter>"#,
            "material.invalid-sampler",
        ),
        (
            r#"<parameter name="s" type="sampler"><sampler mag_filter="nearest"/><sampler/></parameter>"#,
            "material.invalid-sampler",
        ),
        (
            r#"<parameter name="s" type="sampler"><sampler unknown="1"/></parameter>"#,
            "material.unknown-attribute",
        ),
    ];
    for (parameter, expected_code) in cases {
        let document = format!(
            r#"<material name="bad" version="1"><shader model="surface_unlit"/><parameters>{parameter}</parameters></material>"#
        );
        match parse_material_str("bad.rmat", &document).unwrap_err() {
            MaterialError::Validation { code, .. } => assert_eq!(code, expected_code),
            other => panic!("expected validation error {expected_code}, got {other:?}"),
        }
    }
}

#[test]
fn rmat_binary_roundtrips_all_parameter_types_and_render_modes() {
    let document = r#"
<material name="all_types" version="3">
  <shader model="surface_pbr" module="all_types"/>
  <static name="alpha_mode" value="masked"/>
  <static name="use_normal_map" value="false"/>
  <parameters>
    <parameter name="a" type="scalar" value="1.5"/>
    <parameter name="b" type="bool" value="true"/>
    <parameter name="c" type="int" value="-42"/>
    <parameter name="d" type="float2" value="1 2"/>
    <parameter name="e" type="float3" value="1 2 3"/>
    <parameter name="f" type="float4" value="1 2 3 4"/>
    <parameter name="g" type="color" value="0.1 0.2 0.3 0.4"/>
    <parameter name="t" type="texture" value="tex/a"/>
    <parameter name="s" type="sampler">
      <sampler mag_filter="linear" min_filter="nearest" mipmap_filter="linear"
               address_u="repeat" address_v="mirror_repeat" address_w="clamp_to_border"
               compare="less_equal" border_color="opaque_white"
               max_anisotropy="8" lod_min_clamp="0.5" lod_max_clamp="12"/>
    </parameter>
  </parameters>
  <render_state blend="premultiplied" cull="none" depth_test="false" depth_write="false"/>
</material>
"#;
    let definition = parse_material_str("all_types.rmat", document).unwrap();
    let cooked = CookedMaterial::new(definition, document.as_bytes()).unwrap();
    let bytes = cooked.to_bytes().unwrap();
    let loaded = CookedMaterial::from_bytes(&bytes).unwrap();
    assert_eq!(loaded, cooked);
    assert_eq!(
        loaded.content_hash().unwrap(),
        cooked.content_hash().unwrap()
    );
}
