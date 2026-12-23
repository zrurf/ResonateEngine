//! Vulkan validation of per-pass GPU timestamp recording.

use std::collections::BTreeMap;

use resonate_render::execution::{
    FrameDataPrepareContext, FrameDataPrepareRecorder, PassRecorder, PassTimingKind, RenderError,
    RenderFrameDriver, RenderQueues, RenderTiming,
};
use resonate_render::graph::{
    AttachmentLoadOp, AttachmentStoreOp, PassDesc, PassKind, RenderGraph, ResourceAccess,
    ResourceDesc, ResourceKind, ResourceLifetime, SizeExpr, ViewportExtent,
};
use resonate_rhi::{
    Device, DeviceDesc, Instance, QueryPoolDesc, QueryType, QueueKind, TextureFormat,
};

fn make_device() -> Device {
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

struct NoopData;

impl FrameDataPrepareRecorder for NoopData {
    fn prepare(&mut self, _context: &mut FrameDataPrepareContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }
}

struct NoopRecorder;

impl PassRecorder for NoopRecorder {}

fn build_graph() -> (RenderGraph, resonate_render::graph::ExecutionPlan) {
    let mut graph = RenderGraph::new();
    let color = graph
        .create_resource(
            ResourceDesc::new(
                "pass.color",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::ViewportScale {
                numerator: 1,
                denominator: 1,
            })
            .with_formats([TextureFormat::Rgba16Float]),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("timing.first", PassKind::Graphics)
                .never_merge()
                .write_with(
                    color,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("timing.second", PassKind::Graphics)
                .never_merge()
                .write_with(
                    color,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    (graph, plan)
}

#[test]
fn per_pass_timestamps_bracket_each_work_item_and_stay_inside_the_frame() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let (graph, plan) = build_graph();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 32,
            height: 32,
        })
        .unwrap();
    let external = BTreeMap::new();
    let mut driver =
        RenderFrameDriver::new(&device, &graph, &plan, &resolution, &external).unwrap();
    let mut data = NoopData;
    let mut recorder = NoopRecorder;
    // One frame pair plus one pair per pass of the compiled plan.
    let count = 2 * (1 + u32::try_from(plan.passes().len()).unwrap());
    let pool = device
        .create_query_pool(QueryPoolDesc {
            query_type: QueryType::Timestamp,
            count,
            ..Default::default()
        })
        .unwrap();
    device.reset_query_pool(pool, 0, count).unwrap();

    driver.prepare_frame_data(&mut data).unwrap();
    let commands = driver
        .execute_with_timing(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            &external,
            &mut recorder,
            Some(RenderTiming {
                query_pool: pool,
                start_query: 0,
                end_query: 1,
                pass_base_query: Some(2),
            }),
        )
        .unwrap();
    let brackets = commands.timing_brackets().to_vec();
    assert_eq!(
        brackets
            .iter()
            .map(|bracket| bracket.name.as_str())
            .collect::<Vec<_>>(),
        vec!["timing.first", "timing.second"]
    );
    assert!(
        brackets
            .iter()
            .all(|bracket| bracket.kind == PassTimingKind::Graphics)
    );
    assert_eq!(
        brackets
            .iter()
            .map(|bracket| bracket.first_query)
            .collect::<Vec<_>>(),
        vec![2, 4]
    );
    let (fence, value) = commands.completion_fence().unwrap();
    device.wait_fence(fence, value).unwrap();
    let results = device.query_pool_results(pool, 0, count).unwrap();
    assert!(
        results.iter().all(Option::is_some),
        "timestamps {results:?}"
    );
    let ticks = results
        .iter()
        .copied()
        .map(Option::unwrap)
        .collect::<Vec<_>>();
    let frame = ticks[1] - ticks[0];
    let mut pass_sum = 0u64;
    for bracket in &brackets {
        let begin = ticks[bracket.first_query as usize];
        let end = ticks[bracket.first_query as usize + 1];
        assert!(end > begin, "bracket {bracket:?} must advance the clock");
        pass_sum += end - begin;
    }
    assert!(
        pass_sum <= frame,
        "pass work ({pass_sum} ticks) must fit inside the frame ({frame} ticks)"
    );
    assert!(pass_sum > 0);
    commands.destroy(&device).unwrap();
    driver.destroy(&device).unwrap();
    device.destroy_query_pool(pool).unwrap();
}

#[test]
fn frame_only_timing_records_no_pass_brackets() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let (graph, plan) = build_graph();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 32,
            height: 32,
        })
        .unwrap();
    let external = BTreeMap::new();
    let mut driver =
        RenderFrameDriver::new(&device, &graph, &plan, &resolution, &external).unwrap();
    let mut data = NoopData;
    let mut recorder = NoopRecorder;
    let pool = device
        .create_query_pool(QueryPoolDesc {
            query_type: QueryType::Timestamp,
            count: 2,
            ..Default::default()
        })
        .unwrap();
    driver.prepare_frame_data(&mut data).unwrap();
    let commands = driver
        .execute_with_timing(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            &external,
            &mut recorder,
            Some(RenderTiming::frame(pool, 0, 1)),
        )
        .unwrap();
    assert!(commands.timing_brackets().is_empty());
    let (fence, value) = commands.completion_fence().unwrap();
    device.wait_fence(fence, value).unwrap();
    let results = device.query_pool_results(pool, 0, 2).unwrap();
    assert!(results.iter().all(Option::is_some));
    assert!(results[1].unwrap() >= results[0].unwrap());
    commands.destroy(&device).unwrap();
    driver.destroy(&device).unwrap();
    device.destroy_query_pool(pool).unwrap();
}
