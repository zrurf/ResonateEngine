//! Phases, systems, dependency planning, and deterministic parallel execution

use core::fmt;
use parking_lot::Mutex;
use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use resonate_schemas::stable_type_id;
use resonate_task::{AssistPolicy, Priority, PrioritySet, TaskGroup, TaskRuntime};

use crate::command::CommandBuffer;
use crate::context::{AccessSpec, SystemContext, WorldPtr};
use crate::error::{EcsError, SystemError};
use crate::ids::SystemId;
use crate::world::World;

/// Fixed simulation/presentation phases. Commit points run between phases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Phase {
    Input,
    FixedUpdate,
    Update,
    LateUpdate,
    RenderExtract,
}

impl Phase {
    pub const ALL: [Self; 5] = [
        Self::Input,
        Self::FixedUpdate,
        Self::Update,
        Self::LateUpdate,
        Self::RenderExtract,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Input => "Input",
            Self::FixedUpdate => "FixedUpdate",
            Self::Update => "Update",
            Self::LateUpdate => "LateUpdate",
            Self::RenderExtract => "RenderExtract",
        }
    }

    /// Stable numeric code shared with the managed ABI.
    pub const fn code(self) -> u32 {
        match self {
            Self::Input => 0,
            Self::FixedUpdate => 1,
            Self::Update => 2,
            Self::LateUpdate => 3,
            Self::RenderExtract => 4,
        }
    }
}

/// Cached phase dependency plan; rebuilt only when the system set changes.
#[derive(Debug)]
pub(crate) struct SchedulePlan {
    pub topo_order: Vec<SystemId>,
    pub predecessors: BTreeMap<SystemId, BTreeSet<SystemId>>,
}

/// Immutable frame/tick metadata exposed to systems during one phase run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SystemExecutionInfo {
    pub frame_number: u64,
    pub tick_id: u64,
}

/// System declaration with phase, access sets, and ordering constraints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemSpec {
    pub name: String,
    pub phase: Phase,
    pub reads: Vec<u64>,
    pub writes: Vec<u64>,
    pub reads_resources: Vec<u64>,
    pub writes_resources: Vec<u64>,
    /// Event types published into the same-phase channel by this system.
    pub emits: Vec<u64>,
    /// Event types read from the same-phase channel by this system.
    pub consumes: Vec<u64>,
    pub after: Vec<String>,
    pub before: Vec<String>,
    pub main_thread: bool,
}

impl SystemSpec {
    pub fn new(name: impl Into<String>, phase: Phase) -> Self {
        Self {
            name: name.into(),
            phase,
            reads: Vec::new(),
            writes: Vec::new(),
            reads_resources: Vec::new(),
            writes_resources: Vec::new(),
            emits: Vec::new(),
            consumes: Vec::new(),
            after: Vec::new(),
            before: Vec::new(),
            main_thread: false,
        }
    }

    pub fn reads(mut self, type_id: u64) -> Self {
        self.reads.push(type_id);
        self
    }

    pub fn writes(mut self, type_id: u64) -> Self {
        self.writes.push(type_id);
        self
    }

    pub fn reads_resource(mut self, type_id: u64) -> Self {
        self.reads_resources.push(type_id);
        self
    }

    pub fn writes_resource(mut self, type_id: u64) -> Self {
        self.writes_resources.push(type_id);
        self
    }

    /// Declare an event type published to same-phase consumers.
    pub fn emits(mut self, event_type: u64) -> Self {
        self.emits.push(event_type);
        self
    }

    /// Declare an event type consumed from earlier systems in the same phase.
    pub fn consumes(mut self, event_type: u64) -> Self {
        self.consumes.push(event_type);
        self
    }

    pub fn after(mut self, system: impl Into<String>) -> Self {
        self.after.push(system.into());
        self
    }

    pub fn before(mut self, system: impl Into<String>) -> Self {
        self.before.push(system.into());
        self
    }

    pub fn main_thread(mut self, main_thread: bool) -> Self {
        self.main_thread = main_thread;
        self
    }

    fn normalized(mut self) -> Self {
        self.reads.sort_unstable();
        self.reads.dedup();
        self.writes.sort_unstable();
        self.writes.dedup();
        self.reads_resources.sort_unstable();
        self.reads_resources.dedup();
        self.writes_resources.sort_unstable();
        self.writes_resources.dedup();
        self.emits.sort_unstable();
        self.emits.dedup();
        self.consumes.sort_unstable();
        self.consumes.dedup();
        self.after.sort();
        self.after.dedup();
        self.before.sort();
        self.before.dedup();
        self
    }
}

pub(crate) type SystemRunner = Box<dyn FnMut(&mut SystemContext) + Send + 'static>;

pub(crate) struct SystemEntry {
    pub(crate) spec: SystemSpec,
    pub(crate) runner: Mutex<SystemRunner>,
    pub(crate) commands: Mutex<CommandBuffer>,
    pub(crate) errors: Mutex<Vec<SystemError>>,
}

impl fmt::Debug for SystemEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemEntry")
            .field("spec", &self.spec)
            .finish_non_exhaustive()
    }
}

/// Output of one phase execution; commit the returned buffers at the next
/// commit point.
#[derive(Debug, Default)]
pub struct PhaseRun {
    /// Systems executed in canonical topological order.
    pub executed: Vec<SystemId>,
    /// Command buffers in canonical system order.
    pub buffers: Vec<CommandBuffer>,
    /// Captured panics from system closures.
    pub errors: Vec<SystemError>,
}

impl World {
    /// Register a system in the world.
    pub fn add_system<F>(&mut self, spec: SystemSpec, runner: F) -> Result<SystemId, EcsError>
    where
        F: FnMut(&mut SystemContext) + Send + 'static,
    {
        let spec = spec.normalized();
        if spec.name.is_empty() {
            return Err(EcsError::InvalidLayout("system name is empty".to_string()));
        }
        let id = stable_type_id(&spec.name);
        if self.systems.contains_key(&id)
            || self
                .systems
                .values()
                .any(|entry| entry.spec.name == spec.name)
        {
            return Err(EcsError::DuplicateSystem(spec.name));
        }
        for type_id in spec.reads.iter().chain(spec.writes.iter()) {
            if self.registry.component(*type_id).is_none() {
                return Err(EcsError::UnknownComponent(*type_id));
            }
        }
        self.systems.insert(
            id,
            SystemEntry {
                spec,
                runner: Mutex::new(Box::new(runner)),
                commands: Mutex::new(CommandBuffer::new()),
                errors: Mutex::new(Vec::new()),
            },
        );
        self.schedule_cache.clear();
        Ok(id)
    }

    /// Execute all systems in `phase`, optionally using the task runtime to
    /// run independent systems in parallel.
    pub fn run_phase(
        &mut self,
        phase: Phase,
        runtime: Option<&TaskRuntime>,
    ) -> Result<PhaseRun, EcsError> {
        self.run_phase_with_info(phase, runtime, SystemExecutionInfo::default())
    }

    /// Execute a phase with explicit frame/tick metadata visible to systems.
    pub fn run_phase_with_info(
        &mut self,
        phase: Phase,
        runtime: Option<&TaskRuntime>,
        info: SystemExecutionInfo,
    ) -> Result<PhaseRun, EcsError> {
        self.run_phase_with_extension(phase, runtime, info, None)
    }

    /// Execute a phase with metadata and an opaque runtime extension accessible
    /// from `SystemContext::extension`.
    pub fn run_phase_with_extension(
        &mut self,
        phase: Phase,
        runtime: Option<&TaskRuntime>,
        info: SystemExecutionInfo,
        extension: Option<Arc<dyn Any + Send + Sync>>,
    ) -> Result<PhaseRun, EcsError> {
        self.run_phase_with_extensions(
            phase,
            runtime,
            info,
            extension.into_iter().collect::<Vec<_>>(),
        )
    }

    /// Execute a phase with multiple opaque extensions; systems look them up
    /// by concrete type through `SystemContext::extension`.
    pub fn run_phase_with_extensions(
        &mut self,
        phase: Phase,
        runtime: Option<&TaskRuntime>,
        info: SystemExecutionInfo,
        extensions: Vec<Arc<dyn Any + Send + Sync>>,
    ) -> Result<PhaseRun, EcsError> {
        let ids: Vec<SystemId> = self
            .systems
            .iter()
            .filter(|(_, entry)| entry.spec.phase == phase)
            .map(|(id, _)| *id)
            .collect();
        if ids.is_empty() {
            return Ok(PhaseRun::default());
        }
        let plan = if let Some(plan) = self.schedule_cache.get(&phase) {
            Arc::clone(plan)
        } else {
            let name_to_id: BTreeMap<String, SystemId> = self
                .systems
                .iter()
                .map(|(id, entry)| (entry.spec.name.clone(), *id))
                .collect();
            // Validate ordering references resolve to existing systems in this phase.
            for id in &ids {
                let entry = &self.systems[id];
                for target in entry.spec.after.iter().chain(entry.spec.before.iter()) {
                    let Some(target_id) = name_to_id.get(target) else {
                        return Err(EcsError::UnknownSystem(target.clone()));
                    };
                    if let Some(target_entry) = self.systems.get(target_id)
                        && target_entry.spec.phase != phase
                        && *target_id != *id
                    {
                        continue;
                    }
                }
            }
            let mut successors: BTreeMap<SystemId, BTreeSet<SystemId>> = BTreeMap::new();
            let mut predecessors: BTreeMap<SystemId, BTreeSet<SystemId>> = BTreeMap::new();
            let mut add_edge = |from: SystemId, to: SystemId| {
                successors.entry(from).or_default().insert(to);
                predecessors.entry(to).or_default().insert(from);
            };
            for (index, a_id) in ids.iter().enumerate() {
                for b_id in ids.iter().skip(index + 1) {
                    let a = &self.systems[a_id];
                    let b = &self.systems[b_id];
                    let a_before_b = a.spec.before.iter().any(|name| name == &b.spec.name)
                        || b.spec.after.iter().any(|name| name == &a.spec.name)
                        || emits_consumed(&a.spec, &b.spec);
                    let b_before_a = b.spec.before.iter().any(|name| name == &a.spec.name)
                        || a.spec.after.iter().any(|name| name == &b.spec.name)
                        || emits_consumed(&b.spec, &a.spec);
                    if a_before_b {
                        add_edge(*a_id, *b_id);
                    }
                    if b_before_a {
                        add_edge(*b_id, *a_id);
                    }
                    if !a_before_b && !b_before_a && specs_conflict(&a.spec, &b.spec) {
                        // Canonical tie-break by ascending SystemId.
                        add_edge(*a_id, *b_id);
                    }
                }
            }
            let topo_order = topological_order(&ids, &successors, &predecessors, &self.systems)?;
            for id in &topo_order {
                predecessors.entry(*id).or_default();
            }
            let plan = Arc::new(SchedulePlan {
                topo_order,
                predecessors,
            });
            self.schedule_cache.insert(phase, Arc::clone(&plan));
            plan
        };
        let topo_order = &plan.topo_order;
        let predecessors = &plan.predecessors;

        if let Some(runtime) = runtime {
            let mut completed: BTreeSet<SystemId> = BTreeSet::new();
            let mut remaining: BTreeSet<SystemId> = topo_order.iter().copied().collect();
            while !remaining.is_empty() {
                let ready: Vec<SystemId> = topo_order
                    .iter()
                    .copied()
                    .filter(|id| {
                        remaining.contains(id)
                            && predecessors
                                .get(id)
                                .is_none_or(|preds| preds.iter().all(|p| completed.contains(p)))
                    })
                    .collect();
                if ready.is_empty() {
                    let names = remaining
                        .iter()
                        .filter_map(|id| self.systems.get(id).map(|e| e.spec.name.clone()))
                        .collect();
                    return Err(EcsError::ScheduleCycle(names));
                }
                let (main_ids, worker_ids): (Vec<SystemId>, Vec<SystemId>) =
                    ready.iter().copied().partition(|id| {
                        self.systems
                            .get(id)
                            .is_some_and(|entry| entry.spec.main_thread)
                    });
                let world_ptr = WorldPtr(self as *mut World);
                let mut done_counters = Vec::with_capacity(worker_ids.len());
                let phase_group = TaskGroup::new("ecs.phase");
                for system_id in &worker_ids {
                    let sys_id = *system_id;
                    let extensions = extensions.clone();
                    let group = phase_group.clone();
                    let done =
                        runtime.spawn(Priority::Normal, Some(group), "ecs.system", move |_| {
                            run_system_raw(world_ptr, sys_id, info, extensions);
                        });
                    done_counters.push(done);
                }
                for system_id in &main_ids {
                    run_system_raw(world_ptr, *system_id, info, extensions.clone());
                }
                let policy =
                    AssistPolicy::new(PrioritySet::NONE.with(Priority::Normal), Some(phase_group));
                for done in &done_counters {
                    runtime.wait_with_assist(done, policy.clone());
                }
                for id in ready {
                    remaining.remove(&id);
                    completed.insert(id);
                }
            }
        } else {
            let world_ptr = WorldPtr(self as *mut World);
            for system_id in topo_order {
                run_system_raw(world_ptr, *system_id, info, extensions.clone());
            }
        }

        let mut buffers = Vec::with_capacity(topo_order.len());
        let mut errors = Vec::new();
        for system_id in topo_order {
            let Some(entry) = self.systems.get(system_id) else {
                continue;
            };
            let buffer = {
                let mut guard = entry.commands.lock();
                std::mem::take(&mut *guard)
            };
            errors.extend(std::mem::take(&mut *entry.errors.lock()));
            buffers.push(buffer);
        }
        Ok(PhaseRun {
            executed: topo_order.clone(),
            buffers,
            errors,
        })
    }
}

fn specs_conflict(a: &SystemSpec, b: &SystemSpec) -> bool {
    overlaps(&a.writes, &b.reads)
        || overlaps(&a.writes, &b.writes)
        || overlaps(&b.writes, &a.reads)
        || overlaps(&a.writes_resources, &b.reads_resources)
        || overlaps(&a.writes_resources, &b.writes_resources)
        || overlaps(&b.writes_resources, &a.reads_resources)
}

fn overlaps(left: &[u64], right: &[u64]) -> bool {
    left.iter().any(|id| right.binary_search(id).is_ok())
}

fn emits_consumed(producer: &SystemSpec, consumer: &SystemSpec) -> bool {
    overlaps(&producer.emits, &consumer.consumes)
}

fn topological_order(
    ids: &[SystemId],
    successors: &BTreeMap<SystemId, BTreeSet<SystemId>>,
    predecessors: &BTreeMap<SystemId, BTreeSet<SystemId>>,
    systems: &BTreeMap<SystemId, SystemEntry>,
) -> Result<Vec<SystemId>, EcsError> {
    let mut indegree: BTreeMap<SystemId, usize> = ids
        .iter()
        .map(|id| (*id, predecessors.get(id).map_or(0, BTreeSet::len)))
        .collect();
    let mut ready: BTreeSet<SystemId> = indegree
        .iter()
        .filter_map(|(id, degree)| (*degree == 0).then_some(*id))
        .collect();
    let mut order = Vec::with_capacity(ids.len());
    while let Some(id) = ready.pop_first() {
        order.push(id);
        if let Some(next_ids) = successors.get(&id) {
            for next in next_ids {
                if let Some(degree) = indegree.get_mut(next) {
                    *degree -= 1;
                    if *degree == 0 {
                        ready.insert(*next);
                    }
                }
            }
        }
    }
    if order.len() != ids.len() {
        let cycle_names: Vec<String> = indegree
            .iter()
            .filter(|(_, degree)| **degree > 0)
            .filter_map(|(id, _)| systems.get(id).map(|entry| entry.spec.name.clone()))
            .collect();
        return Err(EcsError::ScheduleCycle(cycle_names));
    }
    Ok(order)
}

fn run_system_raw(
    world: WorldPtr,
    system_id: SystemId,
    info: SystemExecutionInfo,
    extensions: Vec<Arc<dyn Any + Send + Sync>>,
) {
    // SAFETY: the world pointer is valid for the phase execution window and
    // structural state is frozen while systems run.
    let world_ref: &World = unsafe { &*world.0 };
    let Some(entry) = world_ref.systems.get(&system_id) else {
        return;
    };
    let access = Arc::new(AccessSpec::from_spec(&entry.spec));
    let mut context =
        SystemContext::new(world, access, system_id, entry.spec.phase, info, extensions);
    entry.errors.lock().clear();
    let result = {
        let mut runner = entry.runner.lock();
        let runner = &mut *runner;
        catch_unwind(AssertUnwindSafe(|| runner(&mut context)))
    };
    let reported = context.take_reported_errors();
    let failed = result.is_err() || !reported.is_empty();
    if !failed {
        let commands = context.into_commands();
        let mut guard = entry.commands.lock();
        guard.commands.extend(commands.commands);
    }
    let mut errors = entry.errors.lock();
    if let Err(payload) = result {
        let message = if let Some(text) = payload.downcast_ref::<&'static str>() {
            (*text).to_string()
        } else if let Some(text) = payload.downcast_ref::<String>() {
            text.clone()
        } else {
            "non-string panic payload".to_string()
        };
        errors.push(SystemError {
            system: entry.spec.name.clone(),
            message,
            frame_number: info.frame_number,
            status: None,
            block: None,
        });
    }
    for error in reported {
        errors.push(SystemError {
            system: entry.spec.name.clone(),
            message: error.message,
            frame_number: info.frame_number,
            status: error.status,
            block: error.block,
        });
    }
}
