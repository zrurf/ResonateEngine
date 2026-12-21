use resonate_render::graph::{
    DeviceCapabilities, PortContract, ProducerRegistry, ProducerRequest, ProducerResolutionError,
    ProducerSelectionOptions, QualityTier, ResourceProducer, TextureFormat,
};

#[test]
fn producer_registry_resolves_dependencies_and_skips_unsatisfied_candidates() {
    let depth_contract = PortContract::texture([TextureFormat::D32Float]);
    let shadow_contract = PortContract::texture([TextureFormat::R32Float]);
    let mut registry = ProducerRegistry::new();
    registry
        .register(ResourceProducer::new(
            "depth-main",
            "Depth",
            depth_contract.clone(),
        ))
        .unwrap();
    registry
        .register(
            ResourceProducer::new("shadow-rt", "ShadowAtlas", shadow_contract.clone())
                .require_capability("raytracing")
                .depend_port("Depth"),
        )
        .unwrap();
    registry
        .register(
            ResourceProducer::new("shadow-csm", "ShadowAtlas", shadow_contract.clone())
                .require_limit("maxShadowCascades", 4)
                .depend_port("Depth"),
        )
        .unwrap();

    let device = DeviceCapabilities::new().with_limit("maxShadowCascades", 4);
    let plan = registry
        .resolve(
            &[
                ProducerRequest::with_contract("ShadowAtlas", shadow_contract.clone()),
                ProducerRequest::new("Depth"),
            ],
            &device,
        )
        .unwrap();
    let ports: Vec<&str> = plan
        .producers()
        .iter()
        .map(|producer| producer.port.as_str())
        .collect();
    assert_eq!(ports, ["Depth", "ShadowAtlas"]);
    assert_eq!(plan.producers()[0].id, "depth-main");
    assert_eq!(plan.producers()[1].id, "shadow-csm");
    assert_eq!(plan.producers()[1].dependencies, ["Depth"]);
    assert_eq!(plan.producer_for("Depth").unwrap().contract, depth_contract);
    assert_eq!(
        plan.outputs().get("ShadowAtlas").cloned(),
        Some(shadow_contract)
    );
    assert_eq!(plan.outputs().len(), 2);
}

#[test]
fn producer_registry_enforces_contracts_and_device_requirements() {
    let rgba = PortContract::texture([TextureFormat::Rgba8Unorm]);
    let bgra = PortContract::texture([TextureFormat::Bgra8Unorm]);
    let mut registry = ProducerRegistry::new();
    registry
        .register(
            ResourceProducer::new("normal-bgra", "Normal", bgra.clone())
                .require_capability("fastNormals"),
        )
        .unwrap();
    registry
        .register(ResourceProducer::new("normal-rgba", "Normal", rgba.clone()))
        .unwrap();
    let device = DeviceCapabilities::new();
    let plan = registry
        .resolve(
            &[ProducerRequest::with_contract("Normal", rgba.clone())],
            &device,
        )
        .unwrap();
    assert_eq!(plan.producers().len(), 1);
    assert_eq!(plan.producers()[0].id, "normal-rgba");

    let unrestricted = registry
        .resolve(
            &[ProducerRequest::new("Normal")],
            &DeviceCapabilities::new().with_capability("fastNormals"),
        )
        .unwrap();
    assert_eq!(unrestricted.producers()[0].id, "normal-bgra");

    let error = registry
        .resolve(
            &[ProducerRequest::with_contract(
                "Normal",
                PortContract::texture([TextureFormat::R32Float]),
            )],
            &device,
        )
        .unwrap_err();
    match error {
        ProducerResolutionError::NoProducer { port, reasons } => {
            assert_eq!(port, "Normal");
            assert_eq!(reasons.len(), 2);
            assert!(reasons.iter().all(|reason| reason.contains("incompatible")));
        }
        other => panic!("unexpected error {other:?}"),
    }

    let samples_error = registry
        .resolve(
            &[ProducerRequest::with_contract(
                "Normal",
                rgba.with_sample_counts([4]),
            )],
            &device,
        )
        .unwrap_err();
    assert!(matches!(
        samples_error,
        ProducerResolutionError::NoProducer { .. }
    ));
}

#[test]
fn producer_registry_reports_cycles_missing_dependencies_and_validation_errors() {
    let contract = PortContract::texture([TextureFormat::Rgba16Float]);
    let mut registry = ProducerRegistry::new();
    registry
        .register(
            ResourceProducer::new("a", "A", contract.clone())
                .depends_on(ProducerRequest::with_contract("B", contract.clone())),
        )
        .unwrap();
    registry
        .register(ResourceProducer::new("b", "B", contract.clone()).depend_port("A"))
        .unwrap();
    let error = registry
        .resolve(&[ProducerRequest::new("A")], &DeviceCapabilities::new())
        .unwrap_err();
    match error {
        ProducerResolutionError::NoProducer { port, reasons } => {
            assert_eq!(port, "A");
            assert!(
                reasons
                    .iter()
                    .any(|reason| reason.contains("dependency cycle"))
            );
        }
        other => panic!("unexpected error {other:?}"),
    }

    let mut missing = ProducerRegistry::new();
    missing
        .register(ResourceProducer::new("c", "C", contract.clone()).depend_port("Missing"))
        .unwrap();
    let error = missing
        .resolve(&[ProducerRequest::new("C")], &DeviceCapabilities::new())
        .unwrap_err();
    match error {
        ProducerResolutionError::NoProducer { port, reasons } => {
            assert_eq!(port, "C");
            assert!(
                reasons
                    .iter()
                    .any(|reason| reason.contains("no producer registered"))
            );
        }
        other => panic!("unexpected error {other:?}"),
    }

    let mut conflicting = ProducerRegistry::new();
    conflicting
        .register(ResourceProducer::new("p1", "P", contract.clone()))
        .unwrap();
    conflicting
        .register(
            ResourceProducer::new("p2", "Q", contract.clone()).depends_on(
                ProducerRequest::with_contract(
                    "P",
                    PortContract::texture([TextureFormat::D32Float]),
                ),
            ),
        )
        .unwrap();
    let error = conflicting
        .resolve(&[ProducerRequest::new("Q")], &DeviceCapabilities::new())
        .unwrap_err();
    match error {
        ProducerResolutionError::NoProducer { port, reasons } => {
            assert_eq!(port, "Q");
            assert!(reasons.iter().any(|reason| reason.contains("incompatible")));
        }
        other => panic!("unexpected error {other:?}"),
    }

    assert_eq!(
        registry.register(ResourceProducer::new("a", "Other", contract.clone())),
        Err(ProducerResolutionError::DuplicateProducerId {
            id: "a".to_string()
        })
    );
    assert_eq!(
        registry.register(ResourceProducer::new("", "Other", contract.clone())),
        Err(ProducerResolutionError::EmptyProducerId)
    );
    assert_eq!(
        registry.register(ResourceProducer::new("empty-port", "", contract)),
        Err(ProducerResolutionError::EmptyPort {
            id: "empty-port".to_string()
        })
    );
}

#[test]
fn producer_registry_ranks_by_cost_and_filters_quality_and_budget() {
    let contract = PortContract::texture([TextureFormat::Rgba16Float]);
    let mut registry = ProducerRegistry::new();
    registry
        .register(
            ResourceProducer::new("gpu-hq", "Color", contract.clone())
                .with_cost(10)
                .with_min_quality(QualityTier::High),
        )
        .unwrap();
    registry
        .register(
            ResourceProducer::new("balanced", "Color", contract.clone())
                .with_cost(4)
                .with_min_quality(QualityTier::Low)
                .with_max_quality(QualityTier::High),
        )
        .unwrap();
    registry
        .register(
            ResourceProducer::new("fallback", "Color", contract.clone())
                .with_cost(1)
                .with_max_quality(QualityTier::Low),
        )
        .unwrap();
    registry
        .register(
            ResourceProducer::new("post", "Post", contract.clone())
                .with_cost(3)
                .depend_port("Color"),
        )
        .unwrap();
    let device = DeviceCapabilities::new();

    let medium = registry
        .resolve(&[ProducerRequest::new("Color")], &device)
        .unwrap();
    assert_eq!(medium.producers()[0].id, "balanced");
    assert_eq!(medium.producers()[0].cost, 4);
    assert_eq!(medium.total_cost(), 4);

    let high = registry
        .resolve_with_bound_and_options(
            &[ProducerRequest::new("Color")],
            &Default::default(),
            &device,
            ProducerSelectionOptions {
                quality: QualityTier::High,
                cost_budget: None,
            },
        )
        .unwrap();
    // `balanced` is cheaper than `gpu-hq` and remains valid at High quality.
    assert_eq!(high.producers()[0].id, "balanced");

    let low = registry
        .resolve_with_bound_and_options(
            &[ProducerRequest::new("Color")],
            &Default::default(),
            &device,
            ProducerSelectionOptions {
                quality: QualityTier::Low,
                cost_budget: None,
            },
        )
        .unwrap();
    assert_eq!(low.producers()[0].id, "fallback");
    assert_eq!(low.total_cost(), 1);

    let budgeted = registry
        .resolve_with_bound_and_options(
            &[ProducerRequest::new("Post")],
            &Default::default(),
            &device,
            ProducerSelectionOptions {
                quality: QualityTier::Low,
                cost_budget: Some(4),
            },
        )
        .unwrap();
    assert_eq!(
        budgeted
            .producers()
            .iter()
            .map(|producer| producer.id.as_str())
            .collect::<Vec<_>>(),
        ["fallback", "post"]
    );
    assert_eq!(budgeted.total_cost(), 4);

    let over_budget = registry
        .resolve_with_bound_and_options(
            &[ProducerRequest::new("Post")],
            &Default::default(),
            &device,
            ProducerSelectionOptions {
                quality: QualityTier::Low,
                cost_budget: Some(3),
            },
        )
        .unwrap_err();
    match over_budget {
        ProducerResolutionError::NoProducer { port, reasons } => {
            assert_eq!(port, "Post");
            assert!(reasons.iter().any(|reason| reason.contains("budget")));
        }
        other => panic!("unexpected error {other:?}"),
    }

    let mut invalid = ProducerRegistry::new();
    assert_eq!(
        invalid.register(
            ResourceProducer::new("bad-range", "Color", contract)
                .with_min_quality(QualityTier::High)
                .with_max_quality(QualityTier::Low),
        ),
        Err(ProducerResolutionError::InvalidQualityRange {
            id: "bad-range".to_string(),
            min: QualityTier::High,
            max: QualityTier::Low,
        })
    );
}
