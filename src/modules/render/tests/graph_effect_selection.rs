use resonate_render::graph::{
    DeviceCapabilities, EffectDesc, EffectRegistry, EffectSelectionError, EffectSelectionOptions,
    EffectVariant, PortContract, QualityTier,
};
use resonate_rhi::TextureFormat;

fn lighting_effect(optional: bool) -> EffectDesc {
    let scene_color = PortContract::texture([TextureFormat::Rgba16Float]);
    let effect = EffectDesc::new("Lighting", 2)
        .with_variant(
            EffectVariant::new("ray-traced")
                .require_capability("raytracing")
                .with_cost(8)
                .with_output("SceneColor", scene_color.clone()),
        )
        .with_variant(
            EffectVariant::new("clustered")
                .require_capability("async-compute")
                .require_limit("max-lights", 64)
                .with_cost(4)
                .with_output("SceneColor", scene_color.clone()),
        )
        .with_variant(
            EffectVariant::new("forward")
                .with_max_quality(QualityTier::Medium)
                .with_cost(1)
                .with_output("SceneColor", scene_color),
        );
    if optional { effect.optional() } else { effect }
}

#[test]
fn deterministic_variant_selection_prefers_first_satisfied_variant() {
    let mut registry = EffectRegistry::new();
    registry.register(lighting_effect(false)).unwrap();

    let full_device = DeviceCapabilities::new()
        .with_capability("raytracing")
        .with_capability("async-compute")
        .with_limit("max-lights", 128);
    let plan = registry
        .select(
            ["Lighting"],
            &full_device,
            EffectSelectionOptions {
                quality: QualityTier::High,
                cost_budget: Some(10),
            },
        )
        .unwrap();
    let selected = plan.selected_effect("Lighting").unwrap();
    assert_eq!(selected.variant.as_deref(), Some("ray-traced"));
    assert!(!selected.disabled);
    assert_eq!(selected.cost, 8);
    assert_eq!(selected.version, 2);
    assert_eq!(plan.remaining_budget, Some(2));
    assert_eq!(selected.outputs.len(), 1);
    assert_eq!(selected.outputs[0].port, "SceneColor");

    let clustered_device = DeviceCapabilities::new()
        .with_capability("async-compute")
        .with_limit("max-lights", 128);
    let plan = registry
        .select(
            ["Lighting"],
            &clustered_device,
            EffectSelectionOptions {
                quality: QualityTier::High,
                cost_budget: Some(10),
            },
        )
        .unwrap();
    assert_eq!(
        plan.selected_effect("Lighting").unwrap().variant.as_deref(),
        Some("clustered")
    );

    let medium_device = DeviceCapabilities::new();
    let plan = registry
        .select(
            ["Lighting"],
            &medium_device,
            EffectSelectionOptions {
                quality: QualityTier::Medium,
                cost_budget: Some(10),
            },
        )
        .unwrap();
    let selected = plan.selected_effect("Lighting").unwrap();
    assert_eq!(selected.variant.as_deref(), Some("forward"));
    assert_eq!(plan.remaining_budget, Some(9));

    let error = registry
        .select(
            ["Lighting"],
            &medium_device,
            EffectSelectionOptions {
                quality: QualityTier::High,
                cost_budget: Some(10),
            },
        )
        .unwrap_err();
    let EffectSelectionError::NoSatisfyingVariant { effect, reasons } = error else {
        panic!("expected NoSatisfyingVariant, got {error}");
    };
    assert_eq!(effect, "Lighting");
    assert!(reasons.iter().any(|reason| reason.contains("raytracing")));
    assert!(reasons.iter().any(|reason| reason.contains("max-lights")));
    assert!(reasons.iter().any(|reason| reason.contains("quality")));
}

#[test]
fn optional_effects_fall_back_to_disabled_path_and_budget_is_checked() {
    let mut registry = EffectRegistry::new();
    registry.register(lighting_effect(true)).unwrap();
    let medium_device = DeviceCapabilities::new();
    let plan = registry
        .select(
            ["Lighting"],
            &medium_device,
            EffectSelectionOptions {
                quality: QualityTier::High,
                cost_budget: Some(3),
            },
        )
        .unwrap();
    let selected = plan.selected_effect("Lighting").unwrap();
    assert!(selected.disabled);
    assert_eq!(selected.variant, None);
    assert_eq!(selected.cost, 0);
    assert_eq!(selected.outputs.len(), 1);
    assert_eq!(plan.remaining_budget, Some(3));

    let mut required_registry = EffectRegistry::new();
    required_registry.register(lighting_effect(false)).unwrap();
    let error = required_registry
        .select(
            ["Lighting"],
            &medium_device,
            EffectSelectionOptions {
                quality: QualityTier::High,
                cost_budget: Some(3),
            },
        )
        .unwrap_err();
    let EffectSelectionError::NoSatisfyingVariant { reasons, .. } = error else {
        panic!("expected NoSatisfyingVariant");
    };
    assert!(reasons.iter().any(|reason| reason.contains("budget")));
}

#[test]
fn output_contracts_must_be_consistent_and_compatible_across_effects() {
    let scene_color = PortContract::texture([TextureFormat::Rgba16Float]);
    let inconsistent = EffectDesc::new("Inconsistent", 1)
        .with_variant(EffectVariant::new("a").with_output("SceneColor", scene_color.clone()))
        .with_variant(EffectVariant::new("b").with_output(
            "SceneColor",
            PortContract::texture([TextureFormat::Rgba8Unorm]),
        ));
    let mut registry = EffectRegistry::new();
    assert_eq!(
        registry.register(inconsistent).unwrap_err(),
        EffectSelectionError::InconsistentVariantOutputs {
            effect: "Inconsistent".to_string(),
            variant: "b".to_string(),
            baseline: "a".to_string(),
            port: "SceneColor".to_string(),
        }
    );

    let duplicate_port = EffectDesc::new("DuplicatePort", 1).with_variant(
        EffectVariant::new("a")
            .with_output("Out", scene_color.clone())
            .with_output("Out", scene_color.clone()),
    );
    assert_eq!(
        registry.register(duplicate_port).unwrap_err(),
        EffectSelectionError::DuplicateOutputPort {
            effect: "DuplicatePort".to_string(),
            variant: "a".to_string(),
            port: "Out".to_string(),
        }
    );

    let mut compatible = EffectRegistry::new();
    compatible
        .register(EffectDesc::new("Geometry", 1).with_variant(
            EffectVariant::new("standard").with_output(
                "Visibility",
                PortContract::texture([TextureFormat::Rgba8Unorm, TextureFormat::Rgba16Float]),
            ),
        ))
        .unwrap();
    compatible
        .register(EffectDesc::new("Lighting", 1).with_variant(
            EffectVariant::new("standard").with_output(
                "Visibility",
                PortContract::texture([TextureFormat::Rgba16Float]),
            ),
        ))
        .unwrap();
    let plan = compatible
        .select(
            ["Geometry", "Lighting"],
            &DeviceCapabilities::new(),
            EffectSelectionOptions::default(),
        )
        .unwrap();
    assert_eq!(plan.selected.len(), 2);

    let mut conflict = EffectRegistry::new();
    conflict
        .register(
            EffectDesc::new("A", 1).with_variant(EffectVariant::new("v").with_output(
                "SceneColor",
                PortContract::texture([TextureFormat::Rgba8Unorm]),
            )),
        )
        .unwrap();
    conflict
        .register(
            EffectDesc::new("B", 1).with_variant(EffectVariant::new("v").with_output(
                "SceneColor",
                PortContract::texture([TextureFormat::Rgba16Float]),
            )),
        )
        .unwrap();
    assert_eq!(
        conflict
            .select(
                ["A", "B"],
                &DeviceCapabilities::new(),
                EffectSelectionOptions::default()
            )
            .unwrap_err(),
        EffectSelectionError::IncompatibleOutputContract {
            effect: "B".to_string(),
            port: "SceneColor".to_string(),
            existing_effect: "A".to_string(),
        }
    );
}

#[test]
fn registry_and_request_validation_are_deterministic() {
    let mut registry = EffectRegistry::new();
    let valid = EffectDesc::new("Valid", 1).with_variant(EffectVariant::new("v").with_output(
        "Out",
        PortContract::buffer(resonate_render::graph::ResourceKind::Buffer),
    ));
    registry.register(valid.clone()).unwrap();
    assert_eq!(
        registry.register(valid).unwrap_err(),
        EffectSelectionError::DuplicateEffectId {
            effect: "Valid".to_string(),
        }
    );
    assert_eq!(
        registry.register(EffectDesc::new("", 1)).unwrap_err(),
        EffectSelectionError::EmptyEffectId
    );
    assert_eq!(
        registry
            .register(EffectDesc::new("Zero", 0).with_variant(EffectVariant::new("v")))
            .unwrap_err(),
        EffectSelectionError::ZeroVersion {
            effect: "Zero".to_string(),
        }
    );
    assert_eq!(
        registry
            .register(EffectDesc::new("NoVariants", 1))
            .unwrap_err(),
        EffectSelectionError::NoVariants {
            effect: "NoVariants".to_string(),
        }
    );
    assert_eq!(
        registry
            .register(EffectDesc::new("BadVariant", 1).with_variant(EffectVariant::new(" ")))
            .unwrap_err(),
        EffectSelectionError::EmptyVariantName {
            effect: "BadVariant".to_string(),
        }
    );
    assert_eq!(
        registry
            .select(
                ["Missing"],
                &DeviceCapabilities::new(),
                EffectSelectionOptions::default()
            )
            .unwrap_err(),
        EffectSelectionError::UnknownEffect {
            effect: "Missing".to_string(),
        }
    );
    assert_eq!(
        registry
            .select(
                ["Valid", "Valid"],
                &DeviceCapabilities::new(),
                EffectSelectionOptions::default()
            )
            .unwrap_err(),
        EffectSelectionError::DuplicateRequest {
            effect: "Valid".to_string(),
        }
    );
}

#[test]
fn effect_dependencies_expand_closure_deterministically_and_detect_cycles() {
    let out = PortContract::texture([TextureFormat::Rgba8Unorm]);
    let mut registry = EffectRegistry::new();
    registry
        .register(
            EffectDesc::new("A", 1)
                .depends_on("B")
                .with_variant(EffectVariant::new("a").with_output("AOut", out.clone())),
        )
        .unwrap();
    registry
        .register(
            EffectDesc::new("B", 1)
                .depends_on("C")
                .with_variant(EffectVariant::new("b").with_output("BOut", out.clone())),
        )
        .unwrap();
    registry
        .register(
            EffectDesc::new("C", 1)
                .with_variant(EffectVariant::new("c").with_output("COut", out.clone())),
        )
        .unwrap();
    registry
        .register(
            EffectDesc::new("D", 1)
                .with_variant(EffectVariant::new("d").with_output("DOut", out.clone())),
        )
        .unwrap();
    let plan = registry
        .select(
            ["A", "D"],
            &DeviceCapabilities::new(),
            EffectSelectionOptions::default(),
        )
        .unwrap();
    let order: Vec<&str> = plan
        .selected()
        .iter()
        .map(|entry| entry.effect.as_str())
        .collect();
    assert_eq!(order, vec!["C", "B", "A", "D"]);

    let mut cyclic = EffectRegistry::new();
    cyclic
        .register(
            EffectDesc::new("X", 1)
                .depends_on("Y")
                .with_variant(EffectVariant::new("x").with_output("Out", out.clone())),
        )
        .unwrap();
    cyclic
        .register(
            EffectDesc::new("Y", 1)
                .depends_on("X")
                .with_variant(EffectVariant::new("y").with_output("Out", out.clone())),
        )
        .unwrap();
    assert_eq!(
        cyclic
            .select(
                ["X"],
                &DeviceCapabilities::new(),
                EffectSelectionOptions::default()
            )
            .unwrap_err(),
        EffectSelectionError::EffectDependencyCycle {
            cycle: vec!["X".to_string(), "Y".to_string()],
        }
    );

    let mut missing = EffectRegistry::new();
    missing
        .register(
            EffectDesc::new("E", 1)
                .depends_on("Missing")
                .with_variant(EffectVariant::new("e").with_output("Out", out)),
        )
        .unwrap();
    assert_eq!(
        missing
            .select(
                ["E"],
                &DeviceCapabilities::new(),
                EffectSelectionOptions::default()
            )
            .unwrap_err(),
        EffectSelectionError::UnknownDependency {
            effect: "E".to_string(),
            dependency: "Missing".to_string(),
        }
    );
}
