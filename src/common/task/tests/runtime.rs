use resonate_task::{
    AssistPolicy, Counter, ParallelForConfig, ParallelForError, Priority, PrioritySet, TaskContext,
    TaskGroup, TaskRuntime, TaskRuntimeConfig,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

fn test_config(workers: usize, latent_quota: usize) -> TaskRuntimeConfig {
    TaskRuntimeConfig {
        worker_count: workers,
        stack_size: 256 * 1024,
        latent_quota,
        spin_loops: 8,
        worker_name_prefix: "resonate-test",
    }
}

#[test]
fn zero_worker_assist_runs_tasks_in_priority_order() {
    let rt = TaskRuntime::new(test_config(0, 1));
    let order = Arc::new(Mutex::new(Vec::new()));
    let mut counters = Vec::new();
    let entries = [
        (Priority::Latent, "latent"),
        (Priority::Normal, "normal-1"),
        (Priority::Normal, "normal-2"),
        (Priority::RenderPath, "render-path"),
        (Priority::Critical, "critical"),
    ];
    for (priority, name) in entries {
        let order = Arc::clone(&order);
        let done = rt.spawn(priority, None, name, move |_ctx: TaskContext| {
            order.lock().unwrap().push(name);
        });
        counters.push(done);
    }

    let mut ran = 0;
    while rt.assist_one(AssistPolicy::all()) {
        ran += 1;
        assert!(ran <= 5, "assist loop did not terminate");
    }
    assert_eq!(ran, 5);
    assert!(counters.iter().all(Counter::is_zero));
    assert_eq!(
        *order.lock().unwrap(),
        vec!["critical", "render-path", "normal-1", "normal-2", "latent"]
    );
    let stats = rt.stats();
    assert_eq!(stats.spawned, 5);
    assert_eq!(stats.finished, 5);
    assert_eq!(stats.panicked, 0);
}

#[test]
fn assist_respects_priority_set() {
    let rt = TaskRuntime::new(test_config(0, 1));
    let lat_ran = Arc::new(AtomicBool::new(false));
    let normal_ran = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&lat_ran);
    rt.spawn(Priority::Latent, None, "latent", move |_| {
        flag.store(true, Ordering::SeqCst);
    });
    let flag = Arc::clone(&normal_ran);
    rt.spawn(Priority::Normal, None, "normal", move |_| {
        flag.store(true, Ordering::SeqCst);
    });

    let normal_only = AssistPolicy::new(PrioritySet::NONE.with(Priority::Normal), None);
    assert!(rt.assist_one(normal_only.clone()));
    assert!(normal_ran.load(Ordering::SeqCst));
    assert!(!lat_ran.load(Ordering::SeqCst));
    assert!(!rt.assist_one(normal_only));
    assert!(rt.assist_one(AssistPolicy::all()));
    assert!(lat_ran.load(Ordering::SeqCst));
}

#[test]
fn fence_serializes_stages_with_zero_workers() {
    let rt = TaskRuntime::new(test_config(0, 1));
    let order = Arc::new(Mutex::new(Vec::new()));
    let mut builder = rt.builder(Priority::Normal, None);
    let stored = Arc::clone(&order);
    builder.dispatch("a", move |_| stored.lock().unwrap().push("a"));
    builder.fence();
    let stored = Arc::clone(&order);
    builder.dispatch("b", move |_| stored.lock().unwrap().push("b"));
    let done = builder.extract_wait_counter();

    assert!(!done.is_zero());
    assert!(rt.assist_one(AssistPolicy::all()));
    assert_eq!(*order.lock().unwrap(), vec!["a"]);
    assert!(!done.is_zero());
    assert!(rt.assist_one(AssistPolicy::all()));
    assert_eq!(*order.lock().unwrap(), vec!["a", "b"]);
    assert!(done.is_zero());
    assert!(!rt.assist_one(AssistPolicy::all()));
}

#[test]
fn builder_wait_connects_external_counter() {
    let rt = TaskRuntime::new(test_config(0, 1));
    let gate = Counter::new(1);
    let token = gate.completion_token();
    let ran = Arc::new(AtomicBool::new(false));
    let mut builder = rt.builder(Priority::Normal, None);
    builder.wait(&gate);
    let flag = Arc::clone(&ran);
    builder.dispatch("gated", move |_| flag.store(true, Ordering::SeqCst));
    let done = builder.extract_wait_counter();

    assert!(!rt.assist_one(AssistPolicy::all()));
    assert!(!ran.load(Ordering::SeqCst));
    assert!(!done.is_zero());
    token.complete();
    assert!(rt.assist_one(AssistPolicy::all()));
    assert!(ran.load(Ordering::SeqCst));
    assert!(done.is_zero());
}

#[test]
fn child_builder_shares_parent_counter() {
    let rt = TaskRuntime::new(test_config(0, 1));
    let child_ran = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&child_ran);
    let done = rt.spawn(Priority::Normal, None, "parent", move |ctx| {
        let mut child = ctx.builder(Priority::Normal);
        let flag = Arc::clone(&flag);
        child.dispatch("child", move |_| flag.store(true, Ordering::SeqCst));
    });
    assert!(rt.assist_one(AssistPolicy::all()));
    assert!(!done.is_zero(), "parent cannot complete before its child");
    assert!(!child_ran.load(Ordering::SeqCst));
    assert!(rt.assist_one(AssistPolicy::all()));
    assert!(child_ran.load(Ordering::SeqCst));
    assert!(done.is_zero());
}

#[test]
fn cancelled_group_tasks_are_skipped() {
    let rt = TaskRuntime::new(test_config(0, 1));
    let group = TaskGroup::new("cancelled");
    let gate = Counter::new(1);
    let token = gate.completion_token();
    let ran = Arc::new(AtomicBool::new(false));
    let mut builder = rt.builder(Priority::Normal, Some(group.clone()));
    builder.wait(&gate);
    let flag = Arc::clone(&ran);
    builder.dispatch("cancelled-task", move |_| {
        flag.store(true, Ordering::SeqCst)
    });
    let done = builder.extract_wait_counter();

    group.cancel();
    assert!(group.is_cancelled());
    token.complete();
    assert!(rt.assist_one(AssistPolicy::all()));
    assert!(!ran.load(Ordering::SeqCst));
    assert!(done.is_zero());
    assert_eq!(rt.stats().cancelled, 1);
}

#[test]
fn task_panic_is_captured_and_completion_still_fires() {
    let rt = TaskRuntime::new(test_config(0, 1));
    let done = rt.spawn(Priority::Normal, None, "panics", |_| {
        panic!("boom");
    });
    assert!(rt.assist_one(AssistPolicy::all()));
    assert!(done.is_zero());
    let stats = rt.stats();
    assert_eq!(stats.finished, 1);
    assert_eq!(stats.panicked, 1);
    assert!(
        rt.last_panic()
            .is_some_and(|message| message.contains("boom"))
    );
}

#[test]
fn parallel_for_processes_all_chunks_and_runs_epilogue() {
    let rt = TaskRuntime::new(test_config(2, 1));
    let sum = Arc::new(AtomicUsize::new(0));
    let chunks = Arc::new(AtomicUsize::new(0));
    let epilogue = Arc::new(AtomicUsize::new(0));
    let (sum_clone, chunks_clone, epilogue_clone) =
        (Arc::clone(&sum), Arc::clone(&chunks), Arc::clone(&epilogue));
    rt.parallel_for(
        0..100,
        ParallelForConfig::new(7, Priority::Normal),
        move |_index, range| {
            sum_clone.fetch_add(range.len(), Ordering::SeqCst);
            chunks_clone.fetch_add(1, Ordering::SeqCst);
        },
        move || {
            epilogue_clone.fetch_add(1, Ordering::SeqCst);
        },
    )
    .unwrap();
    assert_eq!(sum.load(Ordering::SeqCst), 100);
    assert_eq!(chunks.load(Ordering::SeqCst), 15);
    assert_eq!(epilogue.load(Ordering::SeqCst), 1);

    // Empty range: body never runs, epilogue runs once.
    let epilogue = Arc::new(AtomicUsize::new(0));
    let epilogue_clone = Arc::clone(&epilogue);
    rt.parallel_for(
        5..5,
        ParallelForConfig::new(4, Priority::Normal),
        |_index, _range| panic!("empty range must not run body"),
        move || {
            epilogue_clone.fetch_add(1, Ordering::SeqCst);
        },
    )
    .unwrap();
    assert_eq!(epilogue.load(Ordering::SeqCst), 1);

    let invalid_start = 5usize;
    let invalid_end = 3usize;
    assert_eq!(
        rt.parallel_for(
            invalid_start..invalid_end,
            ParallelForConfig::new(1, Priority::Normal),
            |_, _| {},
            || {}
        ),
        Err(ParallelForError::InvalidRange)
    );
    assert_eq!(
        rt.parallel_for(
            0..3,
            ParallelForConfig::new(0, Priority::Normal),
            |_, _| {},
            || {}
        ),
        Err(ParallelForError::InvalidChunkSize)
    );
}

#[test]
fn parallel_for_reports_panic_after_processing_remaining_chunks() {
    let rt = TaskRuntime::new(test_config(2, 1));
    let processed = Arc::new(AtomicUsize::new(0));
    let epilogue = Arc::new(AtomicUsize::new(0));
    let processed_clone = Arc::clone(&processed);
    let epilogue_clone = Arc::clone(&epilogue);
    let result = rt.parallel_for(
        0..10,
        ParallelForConfig::new(2, Priority::Normal),
        move |index, _range| {
            if index == 1 {
                panic!("chunk panic");
            }
            processed_clone.fetch_add(1, Ordering::SeqCst);
        },
        move || {
            epilogue_clone.fetch_add(1, Ordering::SeqCst);
        },
    );
    assert_eq!(result, Err(ParallelForError::Panicked));
    assert_eq!(processed.load(Ordering::SeqCst), 4);
    assert_eq!(epilogue.load(Ordering::SeqCst), 1);
}

#[test]
fn parallel_for_mut_touches_disjoint_chunks() {
    let rt = TaskRuntime::new(test_config(4, 2));
    let mut data: Vec<u32> = (0..10_000).collect();
    rt.parallel_for_mut(&mut data, 257, Priority::Normal, None, |chunk| {
        for value in chunk.iter_mut() {
            *value = value.wrapping_mul(2).wrapping_add(1);
        }
    })
    .unwrap();
    for (index, value) in data.iter().enumerate() {
        assert_eq!(*value, (index as u32) * 2 + 1);
    }

    let mut empty: Vec<u32> = Vec::new();
    rt.parallel_for_mut(&mut empty, 4, Priority::Normal, None, |_| {
        panic!("empty slice must not run body");
    })
    .unwrap();
    assert_eq!(
        rt.parallel_for_mut(&mut data, 0, Priority::Normal, None, |_| {}),
        Err(ParallelForError::InvalidChunkSize)
    );
}

#[test]
fn assist_keeps_ungrouped_and_grouped_queues_separate() {
    let rt = TaskRuntime::new(test_config(0, 1));
    let group = TaskGroup::new("grouped");
    let ungrouped_ran = Arc::new(AtomicBool::new(false));
    let grouped_ran = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&ungrouped_ran);
    let ungrouped = rt.spawn(Priority::Normal, None, "ungrouped", move |_| {
        flag.store(true, Ordering::SeqCst);
    });
    let flag = Arc::clone(&grouped_ran);
    let grouped = rt.spawn(
        Priority::Normal,
        Some(group.clone()),
        "grouped",
        move |_| {
            flag.store(true, Ordering::SeqCst);
        },
    );

    let exact_ungrouped = AssistPolicy::exact(PrioritySet::NONE.with(Priority::Normal), None);
    assert!(rt.assist_one(exact_ungrouped.clone()));
    assert!(ungrouped.is_zero());
    assert!(ungrouped_ran.load(Ordering::SeqCst));
    assert!(!grouped.is_zero());
    assert!(!grouped_ran.load(Ordering::SeqCst));
    assert!(!rt.assist_one(exact_ungrouped));

    let exact_group = AssistPolicy::exact(PrioritySet::NONE.with(Priority::Normal), Some(group));
    assert!(rt.assist_one(exact_group));
    assert!(grouped.is_zero());
    assert!(grouped_ran.load(Ordering::SeqCst));
}

#[test]
fn parallel_for_with_group_runs_on_workers() {
    let rt = TaskRuntime::new(test_config(4, 2));
    let group = TaskGroup::new("parallel-group");
    let total = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&total);
    rt.parallel_for(
        0..4096,
        ParallelForConfig::new(32, Priority::Normal).with_group(group),
        move |_index, range| {
            counter.fetch_add(range.len(), Ordering::Relaxed);
        },
        || {},
    )
    .unwrap();
    assert_eq!(total.load(Ordering::Relaxed), 4096);
}
