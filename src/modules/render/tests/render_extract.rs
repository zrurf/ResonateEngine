use resonate_ecs::{CommandBuffer, ComponentValue, Phase, World};
use resonate_math::{Mat4, Vec3, look_at_rh_zup, perspective_rh_reverse_z};
use resonate_render::extract::{
    CAMERA_FLAG_DISABLED, CameraComponent, DirectionalLightComponent, MESH_INSTANCE_VISIBLE,
    MeshInstanceComponent, PointLightComponent, RenderExtractRequest, RenderExtractor, RenderLight,
    extract_frame,
};

fn camera_matrix() -> Mat4 {
    let view = look_at_rh_zup(
        Vec3::new(0.0, 5.0, 0.0),
        Vec3::ZERO,
        Vec3::new(0.0, 0.0, 1.0),
    )
    .unwrap();
    let projection = perspective_rh_reverse_z(60.0f32.to_radians(), 1.0, 0.1, Some(100.0)).unwrap();
    projection * view
}

fn test_world() -> (World, RenderExtractor) {
    let mut world = World::new();
    let extractor = RenderExtractor::new(&mut world).unwrap();
    let components = extractor.components();
    let mut buffer = CommandBuffer::new();
    buffer.spawn([ComponentValue::new(
        components.camera,
        CameraComponent::new(
            camera_matrix(),
            Vec3::new(0.0, 5.0, 0.0),
            [0.05, 0.1, 0.2, 1.0],
        )
        .with_layer_mask(1)
        .encode(),
    )]);
    for mesh in [
        MeshInstanceComponent::new(Mat4::IDENTITY, 11, 22).with_bounds(Vec3::ZERO, 1.0),
        MeshInstanceComponent::new(Mat4::IDENTITY, 33, 44)
            .with_bounds(Vec3::new(0.0, 10.0, 0.0), 1.0),
        MeshInstanceComponent::new(Mat4::IDENTITY, 55, 66)
            .with_bounds(Vec3::ZERO, 1.0)
            .with_flags(0),
        MeshInstanceComponent::new(Mat4::IDENTITY, 77, 88)
            .with_bounds(Vec3::ZERO, 1.0)
            .with_layer_mask(2),
    ] {
        buffer.spawn([ComponentValue::new(components.mesh_instance, mesh.encode())]);
    }
    buffer.spawn([ComponentValue::new(
        components.directional_light,
        DirectionalLightComponent::new(Vec3::new(0.0, 0.0, 1.0), Vec3::new(1.0, 0.95, 0.85), 3.0)
            .encode(),
    )]);
    buffer.spawn([ComponentValue::new(
        components.point_light,
        PointLightComponent::new(
            Vec3::new(1.0, 2.0, 3.0),
            8.0,
            Vec3::new(0.2, 0.4, 1.0),
            12.0,
        )
        .encode(),
    )]);
    let result = world.commit_one(&mut buffer);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    (world, extractor)
}

#[test]
fn extract_frame_filters_items_by_layer_visibility_and_frustum() {
    let (world, extractor) = test_world();
    let request = RenderExtractRequest {
        frame_number: 9,
        time_seconds: 1.5,
        delta_seconds: 0.016,
        reset_history: true,
    };
    let packet = extract_frame(&world, &extractor.components(), &request);
    assert_eq!(packet.frame_number, 9);
    assert!(packet.reset_history);
    let view = packet.primary_view().expect("one camera view");
    assert_eq!(view.items.len(), 1);
    assert_eq!(view.items[0].mesh_asset_id, 11);
    assert_eq!(view.items[0].material_asset_id, 22);
    assert_eq!(view.lights.len(), 2);
    assert!(matches!(view.lights[0], RenderLight::Directional { .. }));
    assert!(matches!(view.lights[1], RenderLight::Point { .. }));
    assert_eq!(packet.stats.view_count, 1);
    assert_eq!(packet.stats.item_count, 4);
    assert_eq!(packet.stats.visible_item_count, 1);
    assert_eq!(packet.stats.culled_item_count, 3);
    assert_eq!(packet.stats.directional_light_count, 1);
    assert_eq!(packet.stats.point_light_count, 1);
}

#[test]
fn render_extract_system_publishes_packet_in_render_extract_phase() {
    let (mut world, extractor) = test_world();
    let system = extractor.register_system(&mut world).unwrap();
    assert!(system > 0);
    extractor.set_request(RenderExtractRequest {
        frame_number: 0,
        time_seconds: 2.25,
        delta_seconds: 0.02,
        reset_history: false,
    });
    let run = world.run_phase(Phase::RenderExtract, None).unwrap();
    assert!(run.errors.is_empty(), "{:?}", run.errors);
    assert_eq!(run.executed.len(), 1);
    let packet = extractor.packet();
    assert_eq!(packet.time_seconds, 2.25);
    assert_eq!(packet.views.len(), 1);
    assert_eq!(packet.views[0].items.len(), 1);

    let direct = extractor.extract_now(&world);
    assert_eq!(direct.stats.visible_item_count, 1);
    assert_eq!(extractor.packet(), direct);
}

#[test]
fn disabled_camera_and_layer_filter_are_respected() {
    let mut world = World::new();
    let extractor = RenderExtractor::new(&mut world).unwrap();
    let components = extractor.components();
    let mut buffer = CommandBuffer::new();
    buffer.spawn([
        ComponentValue::new(
            components.camera,
            CameraComponent::new(camera_matrix(), Vec3::new(0.0, 5.0, 0.0), [0.0; 4])
                .with_flags(CAMERA_FLAG_DISABLED)
                .encode(),
        ),
        ComponentValue::new(
            components.mesh_instance,
            MeshInstanceComponent::new(Mat4::IDENTITY, 1, 2)
                .with_flags(MESH_INSTANCE_VISIBLE)
                .encode(),
        ),
    ]);
    let result = world.commit_one(&mut buffer);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let packet = extractor.extract_now(&world);
    assert!(packet.views.is_empty());
    assert_eq!(packet.stats.view_count, 0);
}
