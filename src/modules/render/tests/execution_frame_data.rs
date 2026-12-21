use resonate_render::execution::{
    FrameDataPrepareContext, FrameDataPrepareRecorder, RenderError, prepare_frame_data,
};
use resonate_render::graph::{
    FrameDataError, FrameDataKey, FrameDataStorage, PassDesc, PassId, PassKind, RenderGraph,
};

struct TestRecorder {
    seen: Vec<PassId>,
    extract: PassId,
    lighting: PassId,
    fail_at_extract: bool,
    camera: FrameDataKey<[f32; 4]>,
    exposure: FrameDataKey<f32>,
}

impl FrameDataPrepareRecorder for TestRecorder {
    fn prepare(&mut self, context: &mut FrameDataPrepareContext<'_>) -> Result<(), RenderError> {
        self.seen.push(context.pass());
        if self.fail_at_extract && context.pass() == self.extract {
            context.write_value(self.exposure, &1.0)?;
            return Ok(());
        }
        if context.pass() == self.extract {
            context.write_value(self.camera, &[2.0, 4.0, 6.0, 8.0])?;
        } else if context.pass() == self.lighting {
            let camera = context.read_value(self.camera)?;
            context.write_value(self.exposure, &(camera[0] + camera[3]))?;
        }
        Ok(())
    }
}

fn sample_plan() -> (
    RenderGraph,
    PassId,
    PassId,
    FrameDataKey<[f32; 4]>,
    FrameDataKey<f32>,
) {
    let mut graph = RenderGraph::new();
    let camera: FrameDataKey<[f32; 4]> = graph
        .create_frame_data_typed("frame.camera", "test.Camera")
        .unwrap();
    let exposure: FrameDataKey<f32> = graph
        .create_frame_data_typed("frame.exposure", "test.Exposure")
        .unwrap();
    let extract = graph
        .add_pass(PassDesc::new("extract", PassKind::Compute).produce_frame_data(camera))
        .unwrap();
    let lighting = graph
        .add_pass(
            PassDesc::new("lighting", PassKind::Compute)
                .produce_frame_data(exposure)
                .consume_frame_data(camera),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("post", PassKind::Graphics)
                .consume_frame_data(exposure)
                .side_effect(),
        )
        .unwrap();
    (graph, extract, lighting, camera, exposure)
}

#[test]
fn prepare_frame_data_runs_ordered_passes_and_freezes_storage() {
    let (graph, extract, lighting, camera, exposure) = sample_plan();
    let plan = graph.compile().unwrap();
    let mut storage = FrameDataStorage::new(plan.frame_data()).unwrap();
    let mut recorder = TestRecorder {
        seen: Vec::new(),
        extract,
        lighting,
        fail_at_extract: false,
        camera,
        exposure,
    };
    prepare_frame_data(&plan, &mut storage, &mut recorder).unwrap();
    assert_eq!(recorder.seen, vec![extract, lighting]);
    assert!(storage.is_frozen());
    assert_eq!(storage.active_pass(), None);
    assert_eq!(storage.prepared_passes(), 2);
    assert_eq!(storage.read_value(camera).unwrap(), [2.0, 4.0, 6.0, 8.0]);
    assert_eq!(storage.read_value(exposure).unwrap(), 10.0);
    assert!(matches!(
        prepare_frame_data(&plan, &mut storage, &mut recorder),
        Err(RenderError::FrameData(FrameDataError::Frozen))
    ));

    storage.reset();
    recorder.seen.clear();
    prepare_frame_data(&plan, &mut storage, &mut recorder).unwrap();
    assert_eq!(recorder.seen, vec![extract, lighting]);
    assert!(storage.is_frozen());
    assert_eq!(storage.read_value(exposure).unwrap(), 10.0);
}

#[test]
fn prepare_frame_data_propagates_callback_errors_and_ends_active_pass() {
    let (graph, extract, lighting, camera, exposure) = sample_plan();
    let plan = graph.compile().unwrap();
    let mut storage = FrameDataStorage::new(plan.frame_data()).unwrap();
    let mut recorder = TestRecorder {
        seen: Vec::new(),
        extract,
        lighting,
        fail_at_extract: true,
        camera,
        exposure,
    };
    match prepare_frame_data(&plan, &mut storage, &mut recorder) {
        Err(RenderError::FrameData(FrameDataError::NotProducer { pass, key })) => {
            assert_eq!(pass, extract);
            assert_eq!(key, exposure.id());
        }
        other => panic!("unexpected prepare result {other:?}"),
    }
    assert_eq!(recorder.seen, vec![extract]);
    assert!(!storage.is_frozen());
    assert_eq!(storage.active_pass(), None);
    assert_eq!(storage.prepared_passes(), 1);

    storage.reset();
    recorder.seen.clear();
    recorder.fail_at_extract = false;
    prepare_frame_data(&plan, &mut storage, &mut recorder).unwrap();
    assert_eq!(recorder.seen, vec![extract, lighting]);
    assert_eq!(storage.read_value(exposure).unwrap(), 10.0);
}
