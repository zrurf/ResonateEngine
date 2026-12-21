use std::collections::BTreeMap;

use resonate_render::execution::{
    FrameDataPrepareContext, FrameDataPrepareRecorder, PassRecorder, RenderError,
    RenderExecutionError, RenderFrameDriver, RenderQueues,
};
use resonate_render::graph::{
    AttachmentLoadOp, AttachmentStoreOp, FrameDataKey, PassDesc, PassId, PassKind, RenderGraph,
    ResourceAccess, ResourceDesc, ResourceId, ResourceKind, ResourceLifetime, SizeExpr,
    ViewportExtent,
};
use resonate_rhi::{CommandListState, Device, DeviceDesc, Instance, QueueKind, TextureFormat};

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

struct DataRecorder {
    extract: PassId,
    key: FrameDataKey<u32>,
    value: u32,
}

impl FrameDataPrepareRecorder for DataRecorder {
    fn prepare(&mut self, context: &mut FrameDataPrepareContext<'_>) -> Result<(), RenderError> {
        if context.pass() == self.extract {
            context.write_value(self.key, &self.value)?;
        }
        Ok(())
    }
}

struct NoopRecorder;

impl PassRecorder for NoopRecorder {}

#[test]
fn frame_driver_requires_prepared_frame_data_and_reuses_cache_per_frame() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let key: FrameDataKey<u32> = graph
        .create_frame_data_typed("frame.number", "test.FrameNumber")
        .unwrap();
    let color = graph
        .create_resource(
            ResourceDesc::new(
                "scene.color",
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
    let extract = graph
        .add_pass(
            PassDesc::new("extract", PassKind::Compute)
                .produce_frame_data(key)
                .side_effect(),
        )
        .unwrap();
    let graphics = graph
        .add_pass(
            PassDesc::new("graphics", PassKind::Graphics)
                .consume_frame_data(key)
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
    let resolution_64 = graph
        .resolve(ViewportExtent {
            width: 64,
            height: 64,
        })
        .unwrap();
    let no_external = BTreeMap::<ResourceId, resonate_render::execution::GpuResource>::new();
    let mut driver =
        RenderFrameDriver::new(&device, &graph, &plan, &resolution_64, &no_external).unwrap();
    assert_eq!(driver.cache().generation(), 1);
    assert!(!driver.frame_data().is_frozen());
    let mut pass_recorder = NoopRecorder;
    assert!(matches!(
        driver.execute(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            &no_external,
            &mut pass_recorder,
        ),
        Err(RenderExecutionError::FrameDataNotPrepared)
    ));

    let mut data = DataRecorder {
        extract,
        key,
        value: 7,
    };
    driver.prepare_frame_data(&mut data).unwrap();
    assert!(driver.frame_data().is_frozen());
    assert_eq!(driver.frame_data().read_value(key).unwrap(), 7);
    let color_handle_v1 = driver
        .cache()
        .resources()
        .get(color)
        .unwrap()
        .as_texture()
        .unwrap();
    let commands = driver
        .execute(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            &no_external,
            &mut pass_recorder,
        )
        .unwrap();
    assert_eq!(commands.submissions().len(), 2);
    assert_eq!(
        device
            .command_list_state(commands.command_lists()[0])
            .unwrap(),
        CommandListState::Submitted
    );
    commands.destroy(&device).unwrap();
    assert_eq!(driver.cache().generation(), 1);
    assert!(device.texture_desc(color_handle_v1).is_ok());

    data.value = 8;
    driver.prepare_frame_data(&mut data).unwrap();
    assert_eq!(driver.frame_data().read_value(key).unwrap(), 8);
    let commands = driver
        .execute(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            &no_external,
            &mut pass_recorder,
        )
        .unwrap();
    assert_eq!(commands.submissions().len(), 2);
    commands.destroy(&device).unwrap();
    assert_eq!(driver.cache().generation(), 1);
    assert_eq!(
        driver
            .cache()
            .resources()
            .get(color)
            .unwrap()
            .as_texture()
            .unwrap(),
        color_handle_v1
    );

    let resolution_128 = graph
        .resolve(ViewportExtent {
            width: 128,
            height: 128,
        })
        .unwrap();
    assert!(
        driver
            .set_resolution(&device, &graph, &resolution_128, &no_external)
            .unwrap()
    );
    assert_eq!(driver.cache().generation(), 2);
    driver.drain_retired(&device);
    assert!(matches!(
        device.texture_desc(color_handle_v1),
        Err(resonate_rhi::RhiError::InvalidHandle("texture"))
    ));
    let color_handle_v2 = driver
        .cache()
        .resources()
        .get(color)
        .unwrap()
        .as_texture()
        .unwrap();
    assert_eq!(device.texture_desc(color_handle_v2).unwrap().width, 128);
    assert!(
        !driver
            .set_resolution(&device, &graph, &resolution_128, &no_external)
            .unwrap()
    );
    driver.prepare_frame_data(&mut data).unwrap();
    let commands = driver
        .execute(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            &no_external,
            &mut pass_recorder,
        )
        .unwrap();
    assert_eq!(commands.submissions()[0].queue, QueueKind::Graphics);
    commands.destroy(&device).unwrap();
    driver.destroy(&device).unwrap();
    assert!(matches!(
        device.texture_desc(color_handle_v2),
        Err(resonate_rhi::RhiError::InvalidHandle("texture"))
    ));
    let _ = graphics;
}
