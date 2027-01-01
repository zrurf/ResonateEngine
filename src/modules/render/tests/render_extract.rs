use resonate_ecs::{CommandBuffer, ComponentValue, Phase, SystemExecutionInfo, World};
use resonate_math::{Mat4, Quat, Transform, Vec3, look_at_rh_zup, perspective_rh_reverse_z};
use resonate_render::extract::{
    CAMERA_FLAG_DISABLED, CameraComponent, DirectionalLightComponent, MESH_INSTANCE_CAST_SHADOW,
    MESH_INSTANCE_VISIBLE, MeshInstanceComponent, PointLightComponent, RenderExtractRequest,
    RenderExtractor, RenderLight, apply_view_jitter, extract_frame, halton, halton_jitter,
    jittered_point_uv, motion_vector_uv, projected_uv,
};
use resonate_scene::Scene;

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
    // The offscreen mesh with a cast-shadow flag stays in the caster list even
    // though camera visibility culling removed it from `items`.
    assert_eq!(view.shadow_casters.len(), 2);
    assert_eq!(view.shadow_casters[0], view.items[0]);
    assert_eq!(view.shadow_casters[1].mesh_asset_id, 33);
    assert_eq!(packet.stats.shadow_caster_count, 2);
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
fn render_extract_system_uses_execution_info_frame_and_request_delta() {
    let (mut world, extractor) = test_world();
    extractor.register_system(&mut world).unwrap();
    for (frame, delta_ms) in [(7u64, 8.0f32), (8, 17.0), (9, 33.0)] {
        extractor.set_request(RenderExtractRequest {
            frame_number: 0,
            time_seconds: frame as f32 * 0.01,
            delta_seconds: delta_ms / 1000.0,
            reset_history: false,
        });
        let run = world
            .run_phase_with_info(
                Phase::RenderExtract,
                None,
                SystemExecutionInfo {
                    frame_number: frame,
                    tick_id: frame,
                },
            )
            .unwrap();
        assert!(run.errors.is_empty(), "{:?}", run.errors);
        let packet = extractor.packet();
        assert_eq!(packet.frame_number, frame);
        assert_eq!(packet.delta_seconds, delta_ms / 1000.0);
        assert_eq!(packet.time_seconds, frame as f32 * 0.01);
        assert_eq!(packet.views.len(), 1);
    }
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

fn perspective_matrix(width: u32, height: u32, eye: Vec3, target: Vec3, yaw: f32) -> Mat4 {
    let rotated_target = {
        let offset = target - eye;
        let (sin, cos) = yaw.sin_cos();
        Vec3::new(
            offset.x * cos - offset.z * sin,
            offset.y,
            offset.x * sin + offset.z * cos,
        ) + eye
    };
    let view = look_at_rh_zup(eye, rotated_target, Vec3::new(0.0, 1.0, 0.0)).unwrap();
    let projection = perspective_rh_reverse_z(
        60.0f32.to_radians(),
        width as f32 / height.max(1) as f32,
        0.1,
        Some(100.0),
    )
    .unwrap();
    projection * view
}

#[test]
fn halton_jitter_is_centered_and_reset_aware() {
    assert_eq!(halton(0, 2), 0.0);
    assert_eq!(halton(1, 2), 0.5);
    assert_eq!(halton(2, 2), 0.25);
    assert_eq!(halton(3, 2), 0.75);
    assert!((halton(1, 3) - 1.0 / 3.0).abs() < 1.0e-6);
    assert!((halton(2, 3) - 2.0 / 3.0).abs() < 1.0e-6);
    assert!((halton(3, 3) - 1.0 / 9.0).abs() < 1.0e-6);
    assert_eq!(halton_jitter(1), [0.0, halton(1, 3) - 0.5]);
    for index in 1..=128 {
        let jitter = halton_jitter(index);
        for value in jitter {
            assert!((-0.5..0.5).contains(&value), "jitter {value} at {index}");
        }
    }

    let mut world = World::new();
    let extractor = RenderExtractor::new(&mut world).unwrap();
    let components = extractor.components();
    let mut buffer = CommandBuffer::new();
    buffer.spawn([ComponentValue::new(
        components.camera,
        CameraComponent::new(
            perspective_matrix(1280, 720, Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, 0.0),
            Vec3::new(0.0, 0.0, 5.0),
            [0.0; 4],
        )
        .encode(),
    )]);
    let result = world.commit_one(&mut buffer);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    for frame in 1..=3u64 {
        extractor.set_request(RenderExtractRequest {
            frame_number: frame,
            time_seconds: frame as f32 * 0.016,
            delta_seconds: 0.016,
            reset_history: false,
        });
        let packet = extractor.extract_now(&world);
        let view = packet.primary_view().unwrap();
        assert_eq!(view.jitter_pixels, halton_jitter(frame));
        let expected_previous = if frame == 1 {
            halton_jitter(1)
        } else {
            halton_jitter(frame - 1)
        };
        assert_eq!(view.previous_jitter_pixels, expected_previous);
        assert_eq!(packet.reset_history, frame == 1);
    }
    // A frame gap resets the low-discrepancy sequence back to sample 1.
    extractor.set_request(RenderExtractRequest {
        frame_number: 6,
        time_seconds: 0.1,
        delta_seconds: 0.016,
        reset_history: false,
    });
    let packet = extractor.extract_now(&world);
    assert!(packet.reset_history);
    let view = packet.primary_view().unwrap();
    assert_eq!(view.jitter_pixels, halton_jitter(1));
    assert_eq!(view.previous_jitter_pixels, halton_jitter(1));
}

#[test]
fn temporal_contract_tracks_previous_state_and_falls_back_on_reset() {
    let mut world = World::new();
    let extractor = RenderExtractor::new(&mut world).unwrap();
    let components = extractor.components();
    let start = perspective_matrix(1280, 720, Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, 0.0);
    let mut buffer = CommandBuffer::new();
    buffer.spawn([ComponentValue::new(
        components.camera,
        CameraComponent::new(start, Vec3::new(0.0, 0.0, 5.0), [0.0; 4]).encode(),
    )]);
    let transform_a = Mat4::from_trs(
        Vec3::new(-0.5, 0.0, 0.0),
        resonate_math::Quat::IDENTITY,
        Vec3::new(1.0, 1.0, 1.0),
    )
    .unwrap();
    buffer.spawn([ComponentValue::new(
        components.mesh_instance,
        MeshInstanceComponent::new(transform_a, 1, 2)
            .with_bounds(Vec3::ZERO, 1.0)
            .with_flags(MESH_INSTANCE_VISIBLE | MESH_INSTANCE_CAST_SHADOW)
            .encode(),
    )]);
    let result = world.commit_one(&mut buffer);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let mesh_entity =
        world.query_entities(&resonate_ecs::QueryFilter::new().with(components.mesh_instance))[0];

    extractor.set_request(RenderExtractRequest {
        frame_number: 1,
        time_seconds: 0.0,
        delta_seconds: 0.016,
        reset_history: false,
    });
    let first = extractor.extract_now(&world);
    assert!(first.reset_history);
    let first_view = first.primary_view().unwrap();
    assert_eq!(first_view.previous_view_proj, start);
    assert_eq!(first_view.previous_jitter_pixels, first_view.jitter_pixels);
    assert_eq!(first_view.items[0].transform, transform_a);
    assert_eq!(first_view.items[0].previous_transform, transform_a);
    assert_eq!(
        motion_vector_uv(
            first_view.view_proj,
            first_view.previous_view_proj,
            first_view.jitter_pixels,
            first_view.previous_jitter_pixels,
            first_view.items[0].transform,
            first_view.items[0].previous_transform,
            Vec3::ZERO,
            1280,
            720,
        ),
        [0.0, 0.0],
        "first-frame fallback must produce zero motion for a static object",
    );

    let transform_b = Mat4::from_trs(
        Vec3::new(0.5, 0.25, 0.0),
        resonate_math::Quat::IDENTITY,
        Vec3::new(1.0, 1.0, 1.0),
    )
    .unwrap();
    let components_later = extractor.components();
    let mut update = CommandBuffer::new();
    update.set_component(
        mesh_entity,
        ComponentValue::new(
            components_later.mesh_instance,
            MeshInstanceComponent::new(transform_b, 1, 2)
                .with_bounds(Vec3::ZERO, 1.0)
                .with_flags(MESH_INSTANCE_VISIBLE | MESH_INSTANCE_CAST_SHADOW)
                .encode(),
        ),
    );
    let result = world.commit_one(&mut update);
    assert!(result.errors.is_empty(), "{:?}", result.errors);

    extractor.set_request(RenderExtractRequest {
        frame_number: 2,
        time_seconds: 0.016,
        delta_seconds: 0.016,
        reset_history: false,
    });
    let second = extractor.extract_now(&world);
    assert!(!second.reset_history);
    let second_view = second.primary_view().unwrap();
    assert_eq!(second_view.previous_view_proj, first_view.view_proj);
    assert_eq!(second_view.previous_jitter_pixels, first_view.jitter_pixels);
    assert_eq!(second_view.items[0].transform, transform_b);
    assert_eq!(second_view.items[0].previous_transform, transform_a);

    // A continuous camera move keeps history and records the previous
    // projection so motion vectors can reproject across the move.
    let moved = perspective_matrix(1280, 720, Vec3::new(1.0, 0.0, 5.0), Vec3::ZERO, 0.0);
    let components_later = extractor.components();
    let mut camera_update = CommandBuffer::new();
    let camera_entity =
        world.query_entities(&resonate_ecs::QueryFilter::new().with(components_later.camera))[0];
    camera_update.set_component(
        camera_entity,
        ComponentValue::new(
            components_later.camera,
            CameraComponent::new(moved, Vec3::new(1.0, 0.0, 5.0), [0.0; 4]).encode(),
        ),
    );
    let result = world.commit_one(&mut camera_update);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    extractor.set_request(RenderExtractRequest {
        frame_number: 3,
        time_seconds: 0.032,
        delta_seconds: 0.016,
        reset_history: false,
    });
    let third = extractor.extract_now(&world);
    assert!(!third.reset_history);
    let third_view = third.primary_view().unwrap();
    assert_eq!(third_view.view_proj, moved);
    assert_eq!(third_view.previous_view_proj, second_view.view_proj);
    assert_eq!(third_view.items[0].previous_transform, transform_b);
    assert_eq!(third_view.jitter_pixels, halton_jitter(3));

    // An explicit camera-cut reset falls back to current values.
    extractor.set_request(RenderExtractRequest {
        frame_number: 4,
        time_seconds: 0.048,
        delta_seconds: 0.016,
        reset_history: true,
    });
    let fourth = extractor.extract_now(&world);
    assert!(fourth.reset_history);
    let fourth_view = fourth.primary_view().unwrap();
    assert_eq!(fourth_view.previous_view_proj, moved);
    assert_eq!(
        fourth_view.previous_jitter_pixels,
        fourth_view.jitter_pixels
    );
    assert_eq!(fourth_view.items[0].previous_transform, transform_b);
    assert_eq!(fourth_view.jitter_pixels, halton_jitter(1));

    // Switching the active camera entity also resets the history.
    let replacement = perspective_matrix(
        1280,
        720,
        Vec3::new(0.0, 1.5, 4.0),
        Vec3::new(0.0, 0.0, -2.0),
        0.0,
    );
    let mut spawn_camera = CommandBuffer::new();
    spawn_camera.spawn([ComponentValue::new(
        components_later.camera,
        CameraComponent::new(replacement, Vec3::new(0.0, 1.5, 4.0), [0.0; 4]).encode(),
    )]);
    let result = world.commit_one(&mut spawn_camera);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    extractor.set_request(RenderExtractRequest {
        frame_number: 5,
        time_seconds: 0.064,
        delta_seconds: 0.016,
        reset_history: false,
    });
    let switched = extractor.extract_now(&world);
    assert!(switched.reset_history);
    assert_eq!(switched.views.len(), 2);
    for view in &switched.views {
        assert_eq!(view.previous_view_proj, view.view_proj);
        assert_eq!(view.previous_jitter_pixels, view.jitter_pixels);
    }
}

#[test]
fn view_jitter_units_and_motion_vector_signs_match_shader_contract() {
    let width = 800u32;
    let height = 600u32;
    let view_proj = perspective_matrix(width, height, Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO, 0.0);
    let world_point = Vec3::new(0.4, -0.2, 0.0);
    let base = projected_uv(view_proj, world_point).unwrap();

    let jitter = [0.25, -0.5];
    let jittered = apply_view_jitter(view_proj, jitter, width, height);
    let shifted = projected_uv(jittered, world_point).unwrap();
    assert!((shifted[0] - (base[0] + jitter[0] / width as f32)).abs() < 1.0e-6);
    assert!((shifted[1] - (base[1] + jitter[1] / height as f32)).abs() < 1.0e-6);
    let helper = jittered_point_uv(
        view_proj,
        jitter,
        Mat4::IDENTITY,
        world_point,
        width,
        height,
    )
    .unwrap();
    assert!((helper[0] - shifted[0]).abs() < 1.0e-6);
    assert!((helper[1] - shifted[1]).abs() < 1.0e-6);

    // Camera translating right makes the static object move left on screen:
    // previous UV is to the right of current UV, so motion.x is positive.
    let previous_view =
        perspective_matrix(width, height, Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO, 0.0);
    let current_view = perspective_matrix(width, height, Vec3::new(0.5, 0.0, 6.0), Vec3::ZERO, 0.0);
    let camera_motion = motion_vector_uv(
        current_view,
        previous_view,
        [0.0, 0.0],
        [0.0, 0.0],
        Mat4::IDENTITY,
        Mat4::IDENTITY,
        world_point,
        width,
        height,
    );
    assert!(
        camera_motion[0] > 0.0,
        "camera right translation motion must point left on screen: {camera_motion:?}"
    );

    // Camera yaw rotates the projection and produces a horizontal motion
    // whose magnitude grows with distance from the screen center.
    let rotated_view = perspective_matrix(width, height, Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO, 0.1);
    let rotation_motion = motion_vector_uv(
        rotated_view,
        previous_view,
        [0.0, 0.0],
        [0.0, 0.0],
        Mat4::IDENTITY,
        Mat4::IDENTITY,
        world_point,
        width,
        height,
    );
    assert!(
        rotation_motion[0].abs() > 0.005,
        "camera rotation must produce measurable motion: {rotation_motion:?}"
    );

    // Object translating right moves right on screen, so previous minus
    // current UV is negative.
    let moved_transform = Mat4::from_trs(
        Vec3::new(0.8, 0.0, 0.0),
        resonate_math::Quat::IDENTITY,
        Vec3::new(1.0, 1.0, 1.0),
    )
    .unwrap();
    let object_motion = motion_vector_uv(
        previous_view,
        previous_view,
        [0.0, 0.0],
        [0.0, 0.0],
        moved_transform,
        Mat4::IDENTITY,
        world_point,
        width,
        height,
    );
    assert!(
        object_motion[0] < 0.0,
        "object right translation motion must be negative: {object_motion:?}"
    );

    // Non-uniform object scale changes the projected position and therefore
    // produces motion even with a static camera.
    let scaled_transform = Mat4::from_trs(
        Vec3::ZERO,
        resonate_math::Quat::IDENTITY,
        Vec3::new(2.0, 0.5, 1.0),
    )
    .unwrap();
    let scale_motion = motion_vector_uv(
        previous_view,
        previous_view,
        [0.0, 0.0],
        [0.0, 0.0],
        scaled_transform,
        Mat4::IDENTITY,
        world_point,
        width,
        height,
    );
    assert!(scale_motion[0].abs() > 0.01 || scale_motion[1].abs() > 0.01);

    // Jitter offsets must cancel when current and previous jitter match.
    let static_unjittered = motion_vector_uv(
        previous_view,
        previous_view,
        [0.3, -0.2],
        [0.3, -0.2],
        Mat4::IDENTITY,
        Mat4::IDENTITY,
        world_point,
        width,
        height,
    );
    assert!(static_unjittered[0].abs() < 1.0e-6);
    assert!(static_unjittered[1].abs() < 1.0e-6);
    let jitter_delta = motion_vector_uv(
        previous_view,
        previous_view,
        [0.3, -0.2],
        [-0.1, 0.4],
        Mat4::IDENTITY,
        Mat4::IDENTITY,
        world_point,
        width,
        height,
    );
    assert!(jitter_delta[0] < 0.0 && jitter_delta[1] > 0.0);

    // A resolution change that resets history falls back to zero motion for a
    // static object because previous state equals current state.
    let resized = perspective_matrix(640, 360, Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO, 0.0);
    let reset_motion = motion_vector_uv(
        resized,
        resized,
        halton_jitter(1),
        halton_jitter(1),
        Mat4::IDENTITY,
        Mat4::IDENTITY,
        world_point,
        640,
        360,
    );
    assert!(reset_motion[0].abs() < 1.0e-6 && reset_motion[1].abs() < 1.0e-6);

    // Projected motion in normalized UV is resolution independent when jitter
    // is excluded.
    let full_res = motion_vector_uv(
        current_view,
        previous_view,
        [0.0, 0.0],
        [0.0, 0.0],
        Mat4::IDENTITY,
        Mat4::IDENTITY,
        world_point,
        1280,
        720,
    );
    let half_res = motion_vector_uv(
        perspective_matrix(400, 300, Vec3::new(0.5, 0.0, 6.0), Vec3::ZERO, 0.0),
        perspective_matrix(400, 300, Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO, 0.0),
        [0.0, 0.0],
        [0.0, 0.0],
        Mat4::IDENTITY,
        Mat4::IDENTITY,
        world_point,
        400,
        300,
    );
    assert!((full_res[0] - half_res[0]).abs() < 1.0e-5);
    assert!((full_res[1] - half_res[1]).abs() < 1.0e-5);

    // A point behind the camera cannot be projected and yields zero motion.
    let behind = Vec3::new(0.0, 0.0, 10.0);
    assert_eq!(projected_uv(view_proj, behind), None);
    assert_eq!(
        motion_vector_uv(
            current_view,
            previous_view,
            [0.0, 0.0],
            [0.0, 0.0],
            Mat4::IDENTITY,
            Mat4::IDENTITY,
            behind,
            width,
            height,
        ),
        [0.0, 0.0]
    );
}

#[test]
fn motion_vector_math_covers_rotation_scale_and_resolution() {
    use resonate_render::extract::{
        apply_view_jitter, halton_jitter, jittered_point_uv, motion_vector_uv, projected_uv,
    };
    let current = camera_matrix();
    let local = Vec3::new(0.25, 0.0, 0.0);
    // Static point under an unchanged camera has zero motion.
    let still = motion_vector_uv(
        current,
        current,
        [0.0, 0.0],
        [0.0, 0.0],
        Mat4::IDENTITY,
        Mat4::IDENTITY,
        local,
        640,
        360,
    );
    assert!(still[0].abs() < 1.0e-6 && still[1].abs() < 1.0e-6);

    // Camera rotation moves a static point; the vector matches the UV
    // difference computed from the projected positions.
    let rotated_view = look_at_rh_zup(
        Vec3::new(0.5, 5.0, 0.0),
        Vec3::ZERO,
        Vec3::new(0.0, 0.0, 1.0),
    )
    .unwrap();
    let rotated = perspective_rh_reverse_z(60.0f32.to_radians(), 1.0, 0.1, Some(100.0)).unwrap()
        * rotated_view;
    let rotation_local = Vec3::new(2.0, 0.0, 0.0);
    let rotation_motion = motion_vector_uv(
        current,
        rotated,
        [0.0, 0.0],
        [0.0, 0.0],
        Mat4::IDENTITY,
        Mat4::IDENTITY,
        rotation_local,
        640,
        360,
    );
    let current_local_uv = projected_uv(current, local).unwrap();
    let previous_uv = projected_uv(rotated, rotation_local).unwrap();
    let rotation_current_uv = projected_uv(current, rotation_local).unwrap();
    assert!((rotation_motion[0] - (previous_uv[0] - rotation_current_uv[0])).abs() < 1.0e-5);
    assert!((rotation_motion[1] - (previous_uv[1] - rotation_current_uv[1])).abs() < 1.0e-5);
    assert!(rotation_motion[0].abs() > 1.0e-3);

    // Object scale animation reports the previous position minus current.
    let scaled = Mat4::from_trs(
        Vec3::ZERO,
        resonate_math::Quat::IDENTITY,
        Vec3::new(2.0, 2.0, 2.0),
    )
    .unwrap();
    let scale_motion = motion_vector_uv(
        current,
        current,
        [0.0, 0.0],
        [0.0, 0.0],
        scaled,
        Mat4::IDENTITY,
        local,
        640,
        360,
    );
    let scaled_uv = projected_uv(current, Vec3::new(0.5, 0.0, 0.0)).unwrap();
    assert!((scale_motion[0] - (current_local_uv[0] - scaled_uv[0])).abs() < 1.0e-5);
    assert!((scale_motion[1] - (current_local_uv[1] - scaled_uv[1])).abs() < 1.0e-5);

    // Jitter is expressed in render-resolution pixels; the same pixel offset
    // covers half the UV distance at twice the resolution, and adding the
    // jitter delta cancels in the motion vector when camera/object are static.
    let low = jittered_point_uv(current, [0.4, -0.2], Mat4::IDENTITY, local, 320, 180).unwrap();
    let high = jittered_point_uv(current, [0.4, -0.2], Mat4::IDENTITY, local, 640, 360).unwrap();
    assert!(
        ((low[0] - current_local_uv[0]) - 2.0 * (high[0] - current_local_uv[0])).abs() < 1.0e-5
    );
    let jittered_static = motion_vector_uv(
        current,
        current,
        halton_jitter(2),
        halton_jitter(1),
        Mat4::IDENTITY,
        Mat4::IDENTITY,
        local,
        640,
        360,
    );
    let expected = [
        (halton_jitter(1)[0] - halton_jitter(2)[0]) / 640.0,
        (halton_jitter(1)[1] - halton_jitter(2)[1]) / 360.0,
    ];
    assert!((jittered_static[0] - expected[0]).abs() < 1.0e-5);
    assert!((jittered_static[1] - expected[1]).abs() < 1.0e-5);
    // Reset uses the same jitter for previous and current, so the jitter
    // delta cancels exactly.
    let reset_static = motion_vector_uv(
        current,
        current,
        halton_jitter(1),
        halton_jitter(1),
        Mat4::IDENTITY,
        Mat4::IDENTITY,
        local,
        640,
        360,
    );
    assert!(reset_static[0].abs() < 1.0e-6 && reset_static[1].abs() < 1.0e-6);

    // Applying jitter to the projection matches the CPU UV offset convention.
    let jitter = [0.35f32, -0.2];
    let jittered_projection = apply_view_jitter(current, jitter, 640, 360);
    let direct_uv = projected_uv(jittered_projection, local).unwrap();
    let cpu_uv = jittered_point_uv(current, jitter, Mat4::IDENTITY, local, 640, 360).unwrap();
    assert!((direct_uv[0] - cpu_uv[0]).abs() < 1.0e-5);
    assert!((direct_uv[1] - cpu_uv[1]).abs() < 1.0e-5);
}

#[test]
fn halton_sequence_range_and_reset_are_stable() {
    use resonate_render::extract::{halton, halton_jitter};
    assert_eq!(halton(0, 2), 0.0);
    assert_eq!(halton(0, 3), 0.0);
    for index in 1..=64u64 {
        let [x, y] = halton_jitter(index);
        assert!((0.0..1.0).contains(&halton(index, 2)));
        assert!((0.0..1.0).contains(&halton(index, 3)));
        assert!((-0.5..0.5).contains(&x));
        assert!((-0.5..0.5).contains(&y));
    }
    // Known radical-inverse values lock the Halton sequence used for jitter.
    assert!((halton(1, 2) - 0.5).abs() < 1.0e-6);
    assert!((halton(2, 2) - 0.25).abs() < 1.0e-6);
    assert!((halton(3, 2) - 0.75).abs() < 1.0e-6);
    assert!((halton(4, 2) - 0.125).abs() < 1.0e-6);
    assert!((halton(1, 3) - 1.0 / 3.0).abs() < 1.0e-6);
    assert!((halton(2, 3) - 2.0 / 3.0).abs() < 1.0e-6);
    // Determinism and distinct samples across frames.
    assert_eq!(halton_jitter(1), [-0.0, 1.0 / 3.0 - 0.5]);
    assert_ne!(halton_jitter(1), halton_jitter(2));
}

fn assert_translation_near(matrix: Mat4, expected: Vec3) {
    let actual = matrix.transform_point(Vec3::ZERO);
    assert!(
        (actual.x - expected.x).abs() < 1.0e-4
            && (actual.y - expected.y).abs() < 1.0e-4
            && (actual.z - expected.z).abs() < 1.0e-4,
        "{actual:?} != {expected:?}"
    );
}

const HIERARCHY_SCENE_XML: &str = r#"<scene>
  <node key="root" type="game.Root" position="2 0 0">
    <node key="mesh" type="game.Mesh" position="0 3 0"/>
  </node>
</scene>"#;

fn hierarchy_world() -> (World, RenderExtractor, Scene) {
    let mut world = World::new();
    let extractor = RenderExtractor::new(&mut world).unwrap();
    let mut scene = Scene::new(&mut world).unwrap();
    let components = extractor.components();
    let mut buffer = CommandBuffer::new();
    buffer.spawn([ComponentValue::new(
        components.camera,
        CameraComponent::new(camera_matrix(), Vec3::new(0.0, 5.0, 0.0), [0.0; 4]).encode(),
    )]);
    let commit = scene
        .load_xml(&mut world, "hierarchy.rscene", HIERARCHY_SCENE_XML)
        .unwrap();
    let mesh_entity = scene.entity_for_key(commit.document_id, "mesh").unwrap();
    let mesh = MeshInstanceComponent::new(
        Transform::new(Vec3::new(1.0, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE)
            .to_matrix()
            .unwrap(),
        11,
        22,
    )
    .with_bounds(Vec3::new(3.0, 3.0, 0.0), 50.0);
    buffer.add_component(
        mesh_entity,
        ComponentValue::new(components.mesh_instance, mesh.encode()),
    );
    let result = world.commit_one(&mut buffer);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    (world, extractor, scene)
}

#[test]
fn scene_transform_hierarchy_drives_mesh_model_matrix_and_history() {
    let (mut world, extractor, mut scene) = hierarchy_world();
    let root = scene.documents().next().unwrap().root;
    extractor.set_request(RenderExtractRequest {
        frame_number: 1,
        time_seconds: 0.0,
        delta_seconds: 0.016,
        reset_history: false,
    });
    let first = extractor.extract_now(&world);
    let first_view = first.primary_view().unwrap();
    assert_eq!(first_view.items.len(), 1);
    let first_item = first_view.items[0];
    // root T(2,0,0) * child T(0,3,0) * mesh model T(1,0,0)
    assert_translation_near(first_item.transform, Vec3::new(3.0, 3.0, 0.0));
    assert_translation_near(first_item.previous_transform, Vec3::new(3.0, 3.0, 0.0));

    scene
        .set_local_transform(
            &mut world,
            root,
            Transform::new(Vec3::new(8.0, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
        )
        .unwrap();
    extractor.set_request(RenderExtractRequest {
        frame_number: 2,
        time_seconds: 0.016,
        delta_seconds: 0.016,
        reset_history: false,
    });
    let second = extractor.extract_now(&world);
    let second_item = second.primary_view().unwrap().items[0];
    assert_translation_near(second_item.transform, Vec3::new(9.0, 3.0, 0.0));
    assert_translation_near(second_item.previous_transform, Vec3::new(3.0, 3.0, 0.0));
}

#[test]
fn render_extract_system_reads_scene_transform_hierarchy() {
    let (mut world, extractor, scene) = hierarchy_world();
    extractor.register_system(&mut world).unwrap();
    extractor.set_request(RenderExtractRequest {
        frame_number: 1,
        time_seconds: 0.0,
        delta_seconds: 0.016,
        reset_history: false,
    });
    let run = world.run_phase(Phase::RenderExtract, None).unwrap();
    assert!(run.errors.is_empty(), "{:?}", run.errors);
    let packet = extractor.packet();
    let item = packet.primary_view().unwrap().items[0];
    assert_translation_near(item.transform, Vec3::new(3.0, 3.0, 0.0));
    assert_eq!(
        scene.local_transform(&world, scene.documents().next().unwrap().root),
        Some(Transform::new(
            Vec3::new(2.0, 0.0, 0.0),
            Quat::IDENTITY,
            Vec3::ONE
        ))
    );
}
