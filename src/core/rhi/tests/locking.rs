use std::any::Any;
use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};
use std::thread;
use std::time::Duration;

use resonate_rhi::{
    AccessFlags, AdapterInfo, BackendDevice, BackendInstance, BackendKind, BindingLayoutDesc,
    BufferDesc, BufferHandle, BufferState, BufferUsage, CommandListHandle, CommandPoolDesc,
    ComputePipelineDesc, ComputePipelineHandle, DeviceCaps, DeviceDesc, DeviceType, Instance,
    InstanceDesc, MemoryKind, PipelineLayoutDesc, PipelineStage, QueueHandle, QueueKind,
    RhiDiagnostic, RhiDiagnosticSeverity, RhiError, ShaderModuleDesc, ShaderStage, SubmitInfo,
    register_backend,
};

#[derive(Default)]
struct Gate {
    state: Mutex<GateState>,
    changed: Condvar,
}

#[derive(Default)]
struct GateState {
    arrivals: usize,
    released: bool,
}

impl Gate {
    fn arrive_and_wait(&self) {
        let mut state = self.state.lock().unwrap();
        state.arrivals += 1;
        self.changed.notify_all();
        while !state.released {
            state = self.changed.wait(state).unwrap();
        }
    }

    fn wait_arrivals(&self, count: usize) {
        let mut state = self.state.lock().unwrap();
        while state.arrivals < count {
            state = self.changed.wait(state).unwrap();
        }
    }

    fn release(&self) {
        self.state.lock().unwrap().released = true;
        self.changed.notify_all();
    }
}

struct Gates {
    create_pipeline: Gate,
    submit: Gate,
    record: Gate,
}

fn gates() -> &'static Arc<Gates> {
    static GATES: OnceLock<Arc<Gates>> = OnceLock::new();
    GATES.get_or_init(|| {
        Arc::new(Gates {
            create_pipeline: Gate::default(),
            submit: Gate::default(),
            record: Gate::default(),
        })
    })
}

#[derive(Debug)]
struct FakeInstance {
    adapters: Vec<AdapterInfo>,
}

impl BackendInstance for FakeInstance {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn adapters(&self) -> &[AdapterInfo] {
        &self.adapters
    }

    fn create_device(
        &self,
        adapter_index: usize,
        _desc: DeviceDesc,
    ) -> Result<Arc<dyn BackendDevice>, RhiError> {
        if adapter_index >= self.adapters.len() {
            return Err(RhiError::AdapterNotFound {
                index: adapter_index,
                count: self.adapters.len(),
            });
        }
        Ok(Arc::new(FakeDevice))
    }
}

#[derive(Debug)]
struct FakeDevice;

impl BackendDevice for FakeDevice {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn backend_kind(&self) -> BackendKind {
        BackendKind::D3D12
    }

    fn create_buffer(&self, _handle: BufferHandle, _desc: &BufferDesc) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_queue(&self, _handle: QueueHandle, _kind: QueueKind) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_command_pool(
        &self,
        _handle: resonate_rhi::CommandPoolHandle,
        _desc: &CommandPoolDesc,
    ) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_command_list(
        &self,
        _handle: CommandListHandle,
        _pool: resonate_rhi::CommandPoolHandle,
    ) -> Result<(), RhiError> {
        Ok(())
    }

    fn begin_command_list(&self, _handle: CommandListHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn end_command_list(&self, _handle: CommandListHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_shader_module(
        &self,
        _handle: resonate_rhi::ShaderModuleHandle,
        _desc: &ShaderModuleDesc,
    ) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_binding_layout(
        &self,
        _handle: resonate_rhi::BindingLayoutHandle,
        _desc: &BindingLayoutDesc,
    ) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_pipeline_layout(
        &self,
        _handle: resonate_rhi::PipelineLayoutHandle,
        _desc: &PipelineLayoutDesc,
    ) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_compute_pipeline(
        &self,
        _handle: ComputePipelineHandle,
        _desc: &ComputePipelineDesc,
    ) -> Result<(), RhiError> {
        gates().create_pipeline.arrive_and_wait();
        Ok(())
    }

    fn command_set_compute_pipeline(
        &self,
        _list: CommandListHandle,
        _pipeline: ComputePipelineHandle,
    ) -> Result<(), RhiError> {
        Ok(())
    }

    fn command_dispatch(
        &self,
        _list: CommandListHandle,
        _x: u32,
        _y: u32,
        _z: u32,
    ) -> Result<(), RhiError> {
        gates().record.arrive_and_wait();
        Ok(())
    }

    fn submit(&self, _info: &SubmitInfo) -> Result<(), RhiError> {
        gates().submit.arrive_and_wait();
        Ok(())
    }

    fn drain_diagnostics(&self) -> Vec<RhiDiagnostic> {
        vec![RhiDiagnostic {
            severity: RhiDiagnosticSeverity::Info,
            message: "fake backend diagnostic".to_string(),
        }]
    }
}

fn fake_factory(_desc: &InstanceDesc) -> Result<Arc<dyn BackendInstance>, RhiError> {
    Ok(Arc::new(FakeInstance {
        adapters: vec![AdapterInfo {
            backend: BackendKind::D3D12,
            name: "Blocking Test Backend".to_string(),
            device_type: DeviceType::DiscreteGpu,
            vendor_id: 1,
            device_id: 2,
            driver_version: 3,
            pipeline_cache_uuid: [0; 16],
            caps: DeviceCaps::null(),
        }],
    }))
}

#[test]
fn backend_creates_and_submits_do_not_hold_global_device_state_lock() {
    register_backend(BackendKind::D3D12, fake_factory).unwrap();
    let instance = Instance::new(InstanceDesc::new(BackendKind::D3D12)).unwrap();
    let device = Arc::new(instance.create_device(0, DeviceDesc::default()).unwrap());
    let diagnostics = device.drain_diagnostics();
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].severity, RhiDiagnosticSeverity::Info);
    assert_eq!(diagnostics[0].message, "fake backend diagnostic");

    let buffer = device
        .create_buffer(BufferDesc {
            size: 64,
            usage: BufferUsage::UNIFORM,
            memory: MemoryKind::DeviceLocal,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })
        .unwrap();

    let shader = device
        .create_shader_module(ShaderModuleDesc::new(
            "main",
            ShaderStage::Compute,
            vec![1, 2, 3, 4],
        ))
        .unwrap();
    let binding_layout = device
        .create_binding_layout(BindingLayoutDesc::new())
        .unwrap();
    let pipeline_layout = device
        .create_pipeline_layout(PipelineLayoutDesc::new(binding_layout))
        .unwrap();
    let pipeline_desc = ComputePipelineDesc::new(pipeline_layout, shader);

    let creating_device = Arc::clone(&device);
    let create_thread =
        thread::spawn(move || creating_device.create_compute_pipeline(pipeline_desc));
    gates().create_pipeline.wait_arrivals(1);

    let (tx, rx) = mpsc::channel();
    let probing_device = Arc::clone(&device);
    let probe_buffer = buffer;
    thread::spawn(move || {
        let result = probing_device.buffer_desc(probe_buffer);
        let _ = tx.send(result);
    });
    let result = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("state query must not block while backend pipeline creation is in flight");
    assert!(result.is_ok());
    gates().create_pipeline.release();
    let pipeline = create_thread
        .join()
        .expect("pipeline creation thread panicked")
        .expect("pipeline creation should succeed");

    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(pool).unwrap();
    device.begin_command_list(list).unwrap();
    device.end_command_list(list).unwrap();

    let submitting_device = Arc::clone(&device);
    let submit_thread = thread::spawn(move || {
        submitting_device.submit_with_info(SubmitInfo {
            queue,
            command_lists: vec![list],
            waits: Vec::new(),
            signal: None,
            presentation: None,
        })
    });
    gates().submit.wait_arrivals(1);

    let (tx, rx) = mpsc::channel();
    let probing_device = Arc::clone(&device);
    thread::spawn(move || {
        let result = probing_device.create_buffer(BufferDesc {
            size: 16,
            usage: BufferUsage::UNIFORM,
            memory: MemoryKind::DeviceLocal,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        });
        let _ = tx.send(result);
    });
    let result = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("resource creation must not block while backend submit is in flight");
    assert!(result.is_ok());
    gates().submit.release();
    let submission = submit_thread
        .join()
        .expect("submit thread panicked")
        .expect("submission should succeed");
    assert_eq!(submission.0, 1);

    let mut record_threads = Vec::new();
    for thread_index in 0..2 {
        let recording_device = Arc::clone(&device);
        record_threads.push(thread::spawn(move || -> Result<(), RhiError> {
            let pool = recording_device.create_command_pool(CommandPoolDesc {
                queue: QueueKind::Graphics,
                thread: thread_index,
                frame_slot: 0,
            })?;
            let list = recording_device.create_command_list(pool)?;
            recording_device.begin_command_list(list)?;
            let encoder = recording_device.begin_compute_encoder(list)?;
            encoder.set_compute_pipeline(pipeline)?;
            encoder.dispatch(1, 1, 1)?;
            encoder.end()?;
            recording_device.end_command_list(list)?;
            recording_device.destroy_command_list(list)?;
            recording_device.destroy_command_pool(pool)?;
            Ok(())
        }));
    }
    gates().record.wait_arrivals(2);
    gates().record.release();
    for thread in record_threads {
        thread
            .join()
            .expect("recording thread panicked")
            .expect("parallel recording should succeed");
    }

    let owner_pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 2,
            frame_slot: 0,
        })
        .unwrap();
    let owner_list = device.create_command_list(owner_pool).unwrap();
    let (begun_tx, begun_rx) = mpsc::channel();
    let (finish_tx, finish_rx) = mpsc::channel();
    let owner_device = Arc::clone(&device);
    let owner_thread = thread::spawn(move || -> Result<(), RhiError> {
        owner_device.begin_command_list(owner_list)?;
        begun_tx.send(()).unwrap();
        finish_rx.recv().unwrap();
        owner_device.end_command_list(owner_list)
    });
    begun_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("owner thread should begin recording");
    assert!(matches!(
        device.begin_compute_encoder(owner_list),
        Err(RhiError::CommandListWrongThread)
    ));
    assert!(matches!(
        device.end_command_list(owner_list),
        Err(RhiError::CommandListWrongThread)
    ));
    let _ = finish_tx.send(());
    owner_thread
        .join()
        .expect("owner thread panicked")
        .expect("owner thread should end the command list");
    device.destroy_command_list(owner_list).unwrap();
    device.destroy_command_pool(owner_pool).unwrap();

    device.destroy_command_list(list).unwrap();
    device.destroy_command_pool(pool).unwrap();
    device.destroy_queue(queue).unwrap();
    device.destroy_buffer(buffer).unwrap();
}
