//! Preparation-phase execution for frame-shared CPU data.

use crate::graph::{
    ExecutionPlan, FrameDataError, FrameDataId, FrameDataKey, FrameDataStorage, FrameDataValue,
    PassId,
};

use super::RenderError;

/// Mutable view of frame data available while one preparation pass runs.
#[derive(Debug)]
pub struct FrameDataPrepareContext<'a> {
    pass: PassId,
    storage: &'a mut FrameDataStorage,
}

impl FrameDataPrepareContext<'_> {
    pub fn pass(&self) -> PassId {
        self.pass
    }

    pub fn write_bytes(&mut self, key: FrameDataId, bytes: &[u8]) -> Result<(), FrameDataError> {
        self.storage.write(key, bytes)
    }

    pub fn write_value<T: FrameDataValue>(
        &mut self,
        key: FrameDataKey<T>,
        value: &T,
    ) -> Result<(), FrameDataError> {
        self.storage.write_value(key, value)
    }

    pub fn read_bytes(&self, key: FrameDataId) -> Result<&[u8], FrameDataError> {
        self.storage.read(key)
    }

    pub fn read_value<T: FrameDataValue>(&self, key: FrameDataKey<T>) -> Result<T, FrameDataError> {
        self.storage.read_value(key)
    }
}

/// Callback hook invoked once per preparation pass in plan order.
pub trait FrameDataPrepareRecorder {
    fn prepare(&mut self, context: &mut FrameDataPrepareContext<'_>) -> Result<(), RenderError>;
}

/// Run all declared preparation passes in deterministic order and freeze the
/// storage before command recording begins.
pub fn prepare_frame_data(
    plan: &ExecutionPlan,
    storage: &mut FrameDataStorage,
    recorder: &mut dyn FrameDataPrepareRecorder,
) -> Result<(), RenderError> {
    if storage.is_frozen() {
        return Err(FrameDataError::Frozen.into());
    }
    for &pass in plan.frame_data().prepare_passes() {
        storage.begin_pass(pass)?;
        let mut context = FrameDataPrepareContext { pass, storage };
        let result = recorder.prepare(&mut context);
        let end = context.storage.end_pass();
        result?;
        end?;
    }
    storage.freeze()?;
    Ok(())
}
