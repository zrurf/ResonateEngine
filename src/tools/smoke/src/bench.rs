//! Microbenchmarks for container selection and the native task runtime.
//!
//! These run as part of the headless smoke baseline. They intentionally avoid
//! extra benchmark dependencies so they work on every target and can be run on
//! low-end Android devices as well.

use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::BuildHasherDefault;
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use hashbrown::HashMap as HashBrownMap;
use resonate_assets::ContentHash;
use resonate_task::{AssistPolicy, Priority, TaskRuntime, TaskRuntimeConfig};

type FastHasher = BuildHasherDefault<DefaultHasher>;
type FastMap<K, V> = HashBrownMap<K, V, FastHasher>;

const LOOKUP_ROUNDS: usize = 5;

fn median_per_op(mut run: impl FnMut(), operations: usize) -> f64 {
    let mut samples = Vec::with_capacity(LOOKUP_ROUNDS);
    for _ in 0..LOOKUP_ROUNDS {
        let started = Instant::now();
        run();
        samples.push(started.elapsed().as_secs_f64() * 1e9 / operations as f64);
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    samples[samples.len() / 2]
}

fn median_micros(mut run: impl FnMut()) -> f64 {
    let mut samples = Vec::with_capacity(LOOKUP_ROUNDS);
    for _ in 0..LOOKUP_ROUNDS {
        let started = Instant::now();
        run();
        samples.push(started.elapsed().as_secs_f64() * 1e6);
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    samples[samples.len() / 2]
}

fn next_token(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *state
}

fn run_dense_u32(n: usize) {
    let keys: Vec<u32> = (0..n as u32).collect();
    let query_count = 40_000usize;
    let mut state = 0x1234_5678_9abc_def0u64;
    let queries: Vec<u32> = (0..query_count)
        .map(|_| {
            let value = next_token(&mut state);
            if value & 1 == 0 {
                (value % n as u64) as u32
            } else {
                (n as u32).wrapping_add((value % (n as u64 * 4).max(1)) as u32)
            }
        })
        .collect();

    let build_btree = median_micros(|| {
        let mut map = BTreeMap::new();
        for (index, key) in keys.iter().enumerate() {
            map.insert(*key, index as u32);
        }
        black_box(map.len());
    });
    let btree: BTreeMap<u32, u32> = keys
        .iter()
        .enumerate()
        .map(|(i, k)| (*k, i as u32))
        .collect();
    let btree_lookup = median_per_op(
        || {
            let mut sum = 0u64;
            for key in &queries {
                if let Some(value) = btree.get(key) {
                    sum = sum.wrapping_add(u64::from(*value));
                }
            }
            black_box(sum);
        },
        query_count,
    );

    let build_hash = median_micros(|| {
        let mut map: FastMap<u32, u32> = FastMap::default();
        for (index, key) in keys.iter().enumerate() {
            map.insert(*key, index as u32);
        }
        black_box(map.len());
    });
    let hash: FastMap<u32, u32> = keys
        .iter()
        .enumerate()
        .map(|(i, k)| (*k, i as u32))
        .collect();
    let hash_lookup = median_per_op(
        || {
            let mut sum = 0u64;
            for key in &queries {
                if let Some(value) = hash.get(key) {
                    sum = sum.wrapping_add(u64::from(*value));
                }
            }
            black_box(sum);
        },
        query_count,
    );

    let vec: Vec<u32> = (0..n as u32).collect();
    let vec_lookup = median_per_op(
        || {
            let mut sum = 0u64;
            for key in &queries {
                if let Some(value) = vec.get(*key as usize) {
                    sum = sum.wrapping_add(u64::from(*value));
                }
            }
            black_box(sum);
        },
        query_count,
    );

    let mut sorted: Vec<(u32, u32)> = keys
        .iter()
        .enumerate()
        .map(|(i, k)| (*k, i as u32))
        .collect();
    sorted.sort_unstable_by_key(|entry| entry.0);
    let sorted_lookup = median_per_op(
        || {
            let mut sum = 0u64;
            for key in &queries {
                if let Ok(index) = sorted.binary_search_by_key(key, |entry| entry.0) {
                    sum = sum.wrapping_add(u64::from(sorted[index].1));
                }
            }
            black_box(sum);
        },
        query_count,
    );

    println!(
        "containers map_u32_dense n={} lookup_ns btree={:.2} hashbrown={:.2} vec={:.2} sorted_vec={:.2} build_us btree={:.2} hashbrown={:.2}",
        n, btree_lookup, hash_lookup, vec_lookup, sorted_lookup, build_btree, build_hash
    );
}

fn run_sparse_u64(n: usize) {
    let keys: Vec<u64> = (0..n as u64)
        .map(|value| value.wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .collect();
    let query_count = 40_000usize;
    let mut state = 0xfeed_face_cafe_beefu64;
    let queries: Vec<u64> = (0..query_count)
        .map(|_| {
            let value = next_token(&mut state);
            let index = (value as usize) % n;
            if value & 1 == 0 {
                keys[index]
            } else {
                keys[index].wrapping_add(0xDEAD_BEEF)
            }
        })
        .collect();

    let build_btree = median_micros(|| {
        let mut map = BTreeMap::new();
        for (index, key) in keys.iter().enumerate() {
            map.insert(*key, index as u32);
        }
        black_box(map.len());
    });
    let btree: BTreeMap<u64, u32> = keys
        .iter()
        .enumerate()
        .map(|(i, k)| (*k, i as u32))
        .collect();
    let btree_lookup = median_per_op(
        || {
            let mut sum = 0u64;
            for key in &queries {
                if let Some(value) = btree.get(key) {
                    sum = sum.wrapping_add(u64::from(*value));
                }
            }
            black_box(sum);
        },
        query_count,
    );

    let build_hash = median_micros(|| {
        let mut map: FastMap<u64, u32> = FastMap::default();
        for (index, key) in keys.iter().enumerate() {
            map.insert(*key, index as u32);
        }
        black_box(map.len());
    });
    let hash: FastMap<u64, u32> = keys
        .iter()
        .enumerate()
        .map(|(i, k)| (*k, i as u32))
        .collect();
    let hash_lookup = median_per_op(
        || {
            let mut sum = 0u64;
            for key in &queries {
                if let Some(value) = hash.get(key) {
                    sum = sum.wrapping_add(u64::from(*value));
                }
            }
            black_box(sum);
        },
        query_count,
    );

    let mut sorted: Vec<(u64, u32)> = keys
        .iter()
        .enumerate()
        .map(|(i, k)| (*k, i as u32))
        .collect();
    sorted.sort_unstable_by_key(|entry| entry.0);
    let sorted_lookup = median_per_op(
        || {
            let mut sum = 0u64;
            for key in &queries {
                if let Ok(index) = sorted.binary_search_by_key(key, |entry| entry.0) {
                    sum = sum.wrapping_add(u64::from(sorted[index].1));
                }
            }
            black_box(sum);
        },
        query_count,
    );

    println!(
        "containers map_u64_sparse n={} lookup_ns btree={:.2} hashbrown={:.2} sorted_vec={:.2} build_us btree={:.2} hashbrown={:.2}",
        n, btree_lookup, hash_lookup, sorted_lookup, build_btree, build_hash
    );
}

fn run_string(n: usize) {
    let keys: Vec<String> = (0..n)
        .map(|index| format!("resonate.render.pass.forward.color.{index:04}"))
        .collect();
    let query_count = 20_000usize;
    let mut state = 0x0ddc0ffeebadf00du64;
    let queries: Vec<String> = (0..query_count)
        .map(|_| {
            let value = next_token(&mut state);
            let index = (value as usize) % n;
            if value & 1 == 0 {
                keys[index].clone()
            } else {
                format!("{}.miss", keys[index])
            }
        })
        .collect();

    let build_btree = median_micros(|| {
        let mut map = BTreeMap::new();
        for (index, key) in keys.iter().enumerate() {
            map.insert(key.clone(), index as u32);
        }
        black_box(map.len());
    });
    let btree: BTreeMap<String, u32> = keys
        .iter()
        .enumerate()
        .map(|(index, key)| (key.clone(), index as u32))
        .collect();
    let btree_lookup = median_per_op(
        || {
            let mut sum = 0u64;
            for key in &queries {
                if let Some(value) = btree.get(key.as_str()) {
                    sum = sum.wrapping_add(u64::from(*value));
                }
            }
            black_box(sum);
        },
        query_count,
    );

    let build_hash = median_micros(|| {
        let mut map: FastMap<String, u32> = FastMap::default();
        for (index, key) in keys.iter().enumerate() {
            map.insert(key.clone(), index as u32);
        }
        black_box(map.len());
    });
    let hash: FastMap<String, u32> = keys
        .iter()
        .enumerate()
        .map(|(index, key)| (key.clone(), index as u32))
        .collect();
    let hash_lookup = median_per_op(
        || {
            let mut sum = 0u64;
            for key in &queries {
                if let Some(value) = hash.get(key.as_str()) {
                    sum = sum.wrapping_add(u64::from(*value));
                }
            }
            black_box(sum);
        },
        query_count,
    );

    let mut sorted_keys = keys.clone();
    sorted_keys.sort_unstable();
    let sorted_lookup = median_per_op(
        || {
            let mut sum = 0u64;
            for key in &queries {
                if let Ok(index) =
                    sorted_keys.binary_search_by(|probe| probe.as_str().cmp(key.as_str()))
                {
                    sum = sum.wrapping_add(index as u64);
                }
            }
            black_box(sum);
        },
        query_count,
    );

    println!(
        "containers map_string n={} lookup_ns btree={:.2} hashbrown={:.2} sorted_vec={:.2} build_us btree={:.2} hashbrown={:.2}",
        n, btree_lookup, hash_lookup, sorted_lookup, build_btree, build_hash
    );
}

fn run_content_hash(n: usize) {
    let keys: Vec<ContentHash> = (0..n as u64)
        .map(|value| {
            let mut bytes = [0u8; 32];
            bytes[..8].copy_from_slice(&value.to_le_bytes());
            bytes[24..].copy_from_slice(&value.wrapping_mul(0x9E37_79B9_7F4A_7C15).to_le_bytes());
            ContentHash::from_bytes(bytes)
        })
        .collect();
    let query_count = 20_000usize;
    let mut state = 0xabc0_def0_1234_5678u64;
    let queries: Vec<ContentHash> = (0..query_count)
        .map(|_| {
            let value = next_token(&mut state);
            let index = (value as usize) % n;
            if value & 1 == 0 {
                keys[index]
            } else {
                let mut bytes = *keys[index].as_bytes();
                bytes[0] ^= 0xFF;
                ContentHash::from_bytes(bytes)
            }
        })
        .collect();

    let build_btree = median_micros(|| {
        let mut map = BTreeMap::new();
        for (index, key) in keys.iter().enumerate() {
            map.insert(*key, index as u32);
        }
        black_box(map.len());
    });
    let btree: BTreeMap<ContentHash, u32> = keys
        .iter()
        .enumerate()
        .map(|(index, key)| (*key, index as u32))
        .collect();
    let btree_lookup = median_per_op(
        || {
            let mut sum = 0u64;
            for key in &queries {
                if let Some(value) = btree.get(key) {
                    sum = sum.wrapping_add(u64::from(*value));
                }
            }
            black_box(sum);
        },
        query_count,
    );

    let build_hash = median_micros(|| {
        let mut map: FastMap<ContentHash, u32> = FastMap::default();
        for (index, key) in keys.iter().enumerate() {
            map.insert(*key, index as u32);
        }
        black_box(map.len());
    });
    let hash: FastMap<ContentHash, u32> = keys
        .iter()
        .enumerate()
        .map(|(index, key)| (*key, index as u32))
        .collect();
    let hash_lookup = median_per_op(
        || {
            let mut sum = 0u64;
            for key in &queries {
                if let Some(value) = hash.get(key) {
                    sum = sum.wrapping_add(u64::from(*value));
                }
            }
            black_box(sum);
        },
        query_count,
    );

    println!(
        "containers map_content_hash n={} lookup_ns btree={:.2} hashbrown={:.2} build_us btree={:.2} hashbrown={:.2}",
        n, btree_lookup, hash_lookup, build_btree, build_hash
    );
}

pub fn container_benchmark() {
    run_dense_u32(16);
    run_dense_u32(256);
    run_dense_u32(4096);
    run_sparse_u64(16);
    run_sparse_u64(256);
    run_sparse_u64(4096);
    run_string(16);
    run_string(256);
    run_string(2048);
    run_content_hash(64);
    run_content_hash(1024);
}

fn run_task_dispatch(workers: usize) {
    const TASKS: usize = 50_000;
    const ROUNDS: usize = 5;
    let latent_quota = workers.saturating_sub(1).max(1);
    let runtime = TaskRuntime::new(TaskRuntimeConfig {
        worker_count: workers,
        stack_size: 512 * 1024,
        latent_quota,
        spin_loops: 128,
        worker_name_prefix: "resonate-bench",
    });
    let mut samples = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        let started = Instant::now();
        let mut builder = runtime.builder(Priority::Normal, None);
        for _ in 0..TASKS {
            builder.dispatch("bench-dispatch", |_| {
                black_box(1u32);
            });
        }
        let done = builder.extract_wait_counter();
        runtime.wait_with_assist(&done, AssistPolicy::all());
        let elapsed = started.elapsed();
        assert!(done.is_zero());
        samples.push(elapsed);
    }
    samples.sort();
    let median = samples[samples.len() / 2];
    println!(
        "task dispatch workers={} tasks={} median_ms={:.3} tasks_s={:.0}",
        workers,
        TASKS,
        median.as_secs_f64() * 1e3,
        TASKS as f64 / median.as_secs_f64()
    );
}

fn run_task_assist() {
    const TASKS: usize = 20_000;
    const ROUNDS: usize = 5;
    let runtime = TaskRuntime::new(TaskRuntimeConfig {
        worker_count: 0,
        stack_size: 512 * 1024,
        latent_quota: 1,
        spin_loops: 0,
        worker_name_prefix: "resonate-bench",
    });
    let mut samples = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        let started = Instant::now();
        let mut builder = runtime.builder(Priority::Normal, None);
        for _ in 0..TASKS {
            builder.dispatch("bench-assist", |_| {
                black_box(1u32);
            });
        }
        let done = builder.extract_wait_counter();
        runtime.wait_with_assist(&done, AssistPolicy::all());
        let elapsed = started.elapsed();
        assert!(done.is_zero());
        samples.push(elapsed);
    }
    samples.sort();
    let median = samples[samples.len() / 2];
    println!(
        "task assist_zero_workers tasks={} median_ms={:.3} tasks_s={:.0}",
        TASKS,
        median.as_secs_f64() * 1e3,
        TASKS as f64 / median.as_secs_f64()
    );
}

fn run_parallel_for(workers: usize) {
    const ELEMENTS: usize = 1_000_000;
    const CHUNK: usize = 64;
    const ROUNDS: usize = 5;
    let runtime = TaskRuntime::new(TaskRuntimeConfig {
        worker_count: workers,
        stack_size: 512 * 1024,
        latent_quota: workers.saturating_sub(1).max(1),
        spin_loops: 128,
        worker_name_prefix: "resonate-bench",
    });
    let mut samples = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        let total = AtomicUsize::new(0);
        let started = Instant::now();
        runtime
            .parallel_for(
                0..ELEMENTS,
                resonate_task::ParallelForConfig::new(CHUNK, Priority::Normal),
                |_index, range| {
                    black_box(range.end - range.start);
                    total.fetch_add(range.len(), Ordering::Relaxed);
                },
                || {},
            )
            .unwrap();
        let elapsed = started.elapsed();
        assert_eq!(total.load(Ordering::Relaxed), ELEMENTS);
        samples.push(elapsed);
    }
    samples.sort();
    let median = samples[samples.len() / 2];
    println!(
        "task parallel_for workers={} elements={} chunk={} median_ms={:.3}",
        workers,
        ELEMENTS,
        CHUNK,
        median.as_secs_f64() * 1e3
    );
}

pub fn task_benchmark() {
    let available = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(4);
    println!("task runtime available_parallelism={available}");
    run_task_assist();
    run_task_dispatch(1);
    run_task_dispatch(4.min(available.max(1)));
    if available >= 8 {
        run_task_dispatch(8);
    }
    if available >= 16 {
        run_task_dispatch(16);
    }
    run_parallel_for(4.min(available.max(1)));
    if available >= 8 {
        run_parallel_for(8);
    }
}
