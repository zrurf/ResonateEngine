//! Runnable performance baseline covering ECS, Session, EventRouter, and assets.

use std::sync::Arc;
use std::time::{Duration, Instant};

use resonate_assets::{ChunkStore, ContentHash, MemoryVolume};
use resonate_ecs::{CommandBuffer, ComponentValue, Phase, QueryFilter, SystemSpec, World};
use resonate_events::{ConnectionSpec, EventRouter, OverflowPolicy, PortDesc, PortKind};
use resonate_runtime::Session;
use resonate_schemas::{ComponentType, TypeLayout, stable_type_id};

mod bench;

fn health_component() -> ComponentType {
    let qualified = "smoke.Health";
    ComponentType {
        type_id: stable_type_id(qualified),
        qualified_name: qualified.to_string(),
        module: "smoke".to_string(),
        name: "Health".to_string(),
        version: 1,
        derived: false,
        fields: Vec::new(),
        layout: TypeLayout { size: 4, align: 4 },
        layout_hash: "hash-Health".to_string(),
        migrations: Vec::new(),
    }
}

use resonate_smoke::window_preview;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print_usage();
        return;
    }
    if args.iter().any(|arg| arg == "--window") {
        let options = match window_preview::PreviewOptions::parse(&args) {
            Ok(options) => options,
            Err(message) => {
                eprintln!("error: {message}");
                print_usage();
                std::process::exit(2);
            }
        };
        if let Err(error) = window_preview::run(options) {
            eprintln!("window preview failed: {error}");
            std::process::exit(1);
        }
        return;
    }
    if !args.is_empty() {
        eprintln!("error: unknown argument '{}'", args[0]);
        print_usage();
        std::process::exit(2);
    }
    ecs_benchmark();
    schedule_benchmark();
    commit_scan_benchmark();
    session_benchmark();
    event_router_benchmark();
    asset_benchmark();
    bench::container_benchmark();
    bench::task_benchmark();
}

fn ecs_benchmark() {
    const ENTITIES: usize = 100_000;
    const TICKS: usize = 50;
    let health = health_component();
    let health_id = health.type_id;
    let mut world = World::new();
    world.register_component(health).unwrap();

    let started = Instant::now();
    let mut commands = CommandBuffer::new();
    for value in 0..ENTITIES {
        commands.spawn([ComponentValue::new(
            health_id,
            (value as i32).to_ne_bytes().to_vec(),
        )]);
    }
    let result = world.commit_one(&mut commands);
    assert!(result.errors.is_empty());
    let spawn_elapsed = started.elapsed();

    world
        .add_system(
            SystemSpec::new("perf.health", Phase::Update).writes(health_id),
            move |context| {
                context
                    .visit_query_blocks(QueryFilter::new().with(health_id), &[health_id], |view| {
                        let column = &view.columns[0];
                        for row in 0..view.entity_count as usize {
                            // SAFETY: column points to entity_count rows of Health.
                            unsafe {
                                *(column.data.add(row * column.stride as usize) as *mut i32) += 1;
                            }
                        }
                        Ok(())
                    })
                    .unwrap();
            },
        )
        .unwrap();

    let started = Instant::now();
    for _ in 0..TICKS {
        world.run_phase(Phase::Update, None).unwrap();
    }
    let elapsed = started.elapsed();
    let entity_updates = (ENTITIES * TICKS) as f64;
    println!(
        "ecs spawn_entities={} spawn_ms={:.3} ticks={} tick_s={:.1} entity_updates_s={:.0}",
        ENTITIES,
        spawn_elapsed.as_secs_f64() * 1e3,
        TICKS,
        TICKS as f64 / elapsed.as_secs_f64(),
        entity_updates / elapsed.as_secs_f64()
    );
}

fn percentile_ms(samples: &[Duration], percentile: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let index = ((samples.len() - 1) as f64 * percentile).round() as usize;
    samples[index.min(samples.len() - 1)].as_secs_f64() * 1000.0
}

fn print_latency_series(label: &str, mut samples: Vec<Duration>, context: &str) {
    samples.sort();
    println!(
        "{label} samples={} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3} {context}",
        samples.len(),
        percentile_ms(&samples, 0.50),
        percentile_ms(&samples, 0.95),
        percentile_ms(&samples, 0.99),
    );
}

fn schedule_benchmark() {
    const SAMPLES: usize = 100;
    for system_count in [10usize, 100, 500] {
        let mut world = World::new();
        for index in 0..system_count {
            world
                .add_system(
                    SystemSpec::new(
                        format!("perf.schedule.{system_count}.{index}"),
                        Phase::Update,
                    )
                    .main_thread(true),
                    |_| {},
                )
                .unwrap();
        }
        for _ in 0..10 {
            let mut run = world.run_phase(Phase::Update, None).unwrap();
            world.commit(&mut run.buffers);
        }
        let mut samples = Vec::with_capacity(SAMPLES);
        for _ in 0..SAMPLES {
            let started = Instant::now();
            let mut run = world.run_phase(Phase::Update, None).unwrap();
            world.commit(&mut run.buffers);
            samples.push(started.elapsed());
        }
        print_latency_series(
            &format!("schedule systems={system_count}"),
            samples,
            "scope=run_phase+empty_commit warmup=10",
        );
    }
}

fn commit_scan_benchmark() {
    const ENTITIES: usize = 100_000;
    const SAMPLES: usize = 30;
    let health = health_component();
    let health_id = health.type_id;
    for mode in ["0%", "1%", "100%"] {
        let mut world = World::new();
        world.register_component(health.clone()).unwrap();
        let mut commands = CommandBuffer::new();
        for value in 0..ENTITIES {
            commands.spawn([ComponentValue::new(
                health_id,
                (value as i32).to_ne_bytes().to_vec(),
            )]);
        }
        let result = world.commit_one(&mut commands);
        assert!(result.errors.is_empty());
        let entities = world.query_entities(&QueryFilter::new().with(health_id));
        let write_count = match mode {
            "0%" => 0,
            "1%" => (ENTITIES / 100).max(1),
            _ => entities.len(),
        };
        let targets: Arc<Vec<(resonate_ecs::Entity, Vec<u8>)>> = Arc::new(
            entities
                .iter()
                .take(write_count)
                .map(|entity| (*entity, 1i32.to_ne_bytes().to_vec()))
                .collect(),
        );
        let targets_for_system = Arc::clone(&targets);
        world
            .add_system(
                SystemSpec::new(format!("perf.commit.{mode}"), Phase::Update).writes(health_id),
                move |context| {
                    if mode == "100%" {
                        context
                            .visit_query_blocks(
                                QueryFilter::new().with(health_id),
                                &[health_id],
                                |view| {
                                    let column = &view.columns[0];
                                    for row in 0..view.entity_count as usize {
                                        // SAFETY: column points to entity_count rows of Health.
                                        unsafe {
                                            *(column.data.add(row * column.stride as usize)
                                                as *mut i32) += 1;
                                        }
                                    }
                                    Ok(())
                                },
                            )
                            .unwrap();
                    } else {
                        for (entity, bytes) in targets_for_system.iter() {
                            context.write_component(*entity, health_id, bytes).unwrap();
                        }
                    }
                },
            )
            .unwrap();
        for _ in 0..5 {
            let mut run = world.run_phase(Phase::Update, None).unwrap();
            world.commit(&mut run.buffers);
        }
        let mut samples = Vec::with_capacity(SAMPLES);
        for _ in 0..SAMPLES {
            let started = Instant::now();
            let mut run = world.run_phase(Phase::Update, None).unwrap();
            let result = world.commit(&mut run.buffers);
            assert!(result.errors.is_empty());
            samples.push(started.elapsed());
        }
        print_latency_series(
            &format!("commit_scan modified={mode} entities={ENTITIES}"),
            samples,
            "scope=run_phase+commit warmup=5",
        );
    }
}

fn session_benchmark() {
    const ENTITIES: usize = 20_000;
    const FRAMES: usize = 200;
    let health = health_component();
    let health_id = health.type_id;
    let mut world = World::new();
    world.register_component(health).unwrap();
    let mut commands = CommandBuffer::new();
    for value in 0..ENTITIES {
        commands.spawn([ComponentValue::new(
            health_id,
            (value as i32).to_ne_bytes().to_vec(),
        )]);
    }
    let result = world.commit_one(&mut commands);
    assert!(result.errors.is_empty());
    world
        .add_system(
            SystemSpec::new("perf.session.health", Phase::Update).writes(health_id),
            move |context| {
                context
                    .visit_query_blocks(QueryFilter::new().with(health_id), &[health_id], |view| {
                        let column = &view.columns[0];
                        for row in 0..view.entity_count as usize {
                            // SAFETY: column points to entity_count rows of Health.
                            unsafe {
                                *(column.data.add(row * column.stride as usize) as *mut i32) += 1;
                            }
                        }
                        Ok(())
                    })
                    .unwrap();
            },
        )
        .unwrap();
    let mut session = Session::new(world, Duration::from_millis(16)).unwrap();
    let started = Instant::now();
    for _ in 0..FRAMES {
        session
            .run_frame(Duration::from_millis(16), None, None)
            .unwrap();
    }
    let elapsed = started.elapsed();
    println!(
        "session entities={} frames={} frame_ms={:.3} frames_s={:.1}",
        ENTITIES,
        FRAMES,
        elapsed.as_secs_f64() * 1e3 / FRAMES as f64,
        FRAMES as f64 / elapsed.as_secs_f64()
    );
}

fn event_router_benchmark() {
    const MESSAGES: usize = 100_000;
    let mut router = EventRouter::new();
    let receive = router
        .add_port(PortDesc::new(
            PortKind::Receive,
            1,
            "perf",
            MESSAGES,
            OverflowPolicy::DropOldest,
        ))
        .unwrap();
    let send = router
        .add_port(PortDesc::new(
            PortKind::Send,
            1,
            "perf",
            MESSAGES,
            OverflowPolicy::Reject,
        ))
        .unwrap();
    router
        .connect(ConnectionSpec::Asymmetric {
            sends: vec![send],
            receives: vec![receive],
        })
        .unwrap();
    let payload: Arc<[u8]> = Arc::from([7u8; 8]);
    let started = Instant::now();
    for _ in 0..MESSAGES {
        router.send(send, Arc::clone(&payload), 0).unwrap();
    }
    let delivered = router.receive(receive).unwrap();
    let elapsed = started.elapsed();
    assert_eq!(delivered.len(), MESSAGES);
    println!(
        "events_router messages={} elapsed_ms={:.3} messages_s={:.0}",
        MESSAGES,
        elapsed.as_secs_f64() * 1e3,
        MESSAGES as f64 / elapsed.as_secs_f64()
    );
}

fn asset_benchmark() {
    const CHUNK_BYTES: usize = 4 * 1024 * 1024;
    const HASH_ROUNDS: usize = 5;
    const READ_ROUNDS: usize = 10;
    let data = vec![0xA5u8; CHUNK_BYTES];
    let started = Instant::now();
    let mut hash = ContentHash::hash([]);
    for _ in 0..HASH_ROUNDS {
        hash = ContentHash::hash(&data);
    }
    let hash_elapsed = started.elapsed();
    let hash_mb_s = (CHUNK_BYTES * HASH_ROUNDS) as f64 / 1e6 / hash_elapsed.as_secs_f64();
    println!(
        "assets blake3 chunk_mb={:.1} rounds={} mb_s={:.1}",
        CHUNK_BYTES as f64 / (1024.0 * 1024.0),
        HASH_ROUNDS,
        hash_mb_s
    );

    let mut volume = MemoryVolume::new();
    volume
        .insert(ChunkStore::locator_for(&hash), data.clone())
        .unwrap();
    let store = ChunkStore::new(Arc::new(volume));
    let started = Instant::now();
    for _ in 0..READ_ROUNDS {
        let bytes = store.read_chunk(&hash).unwrap();
        assert_eq!(bytes.len(), CHUNK_BYTES);
    }
    let read_elapsed = started.elapsed();
    let read_mb_s = (CHUNK_BYTES * READ_ROUNDS) as f64 / 1e6 / read_elapsed.as_secs_f64();
    println!(
        "assets chunk_store verify_reads={} mb_s={:.1}",
        READ_ROUNDS, read_mb_s
    );
}

fn print_usage() {
    println!(
        "Resonate smoke harness

usage:
    resonate-smoke                         run headless performance baseline
    resonate-smoke --window [options]      open a real Win32 + Vulkan preview window

window options:
    --width <pixels>    initial client width (default 1280)
    --height <pixels>   initial client height (default 720)
    --frames <count>    exit after presenting count frames
    --immediate         request Immediate present mode when supported
    --title <text>      window title
    --validation        enable VK_LAYER_KHRONOS_validation when available
    --pipeline-cache <path>
                        load/save a persisted pipeline cache blob
    --render-scale <scale>
                        internal render scale in [0.25, 1.0] (default 1.0);
                        values below 1.0 render offscreen and blit fullscreen
    --exposure <value>  linear exposure applied before tone mapping
                        (default 1.0, range [0.0, 16.0])
    --aa <mode>         output antialiasing: auto, none or fxaa
                        (default auto: fxaa on discrete/main, off on low-end)
    --color-pipeline <mode>
                        color output path: auto, hdr, ldr or ldr-direct
                        (default auto: hdr on discrete/main, inline ldr otherwise)
    --sky <mode>        procedural sky background: auto, basic or off
    --clouds <mode>     clouds: auto, on, off, layered or volumetric
                        (default auto: volumetric on discrete HDR Main/High)
    --ibl <mode>        captured sky environment lighting: auto or off
                        (default auto: basic when the sky assets are available)
    --ssao <mode>       screen-space ambient occlusion: auto, on or off
                        (default auto: on for discrete-GPU main/high tiers)
    --bloom <mode>      HDR bloom: auto, on or off
                        (default auto: on for discrete-GPU HDR main/high tiers)
    --point-shadows <mode>
                        point-light shadow atlas: auto, on or off
                        (default auto: on for discrete-GPU main/high tiers)
    --dynamic-resolution
                        adapt the internal render scale to the measured frame
                        time; --render-scale then sets the initial scale
    --target-fps <fps>  target frame rate for dynamic resolution
                        (default 60, range [15, 240])
    --min-render-scale <scale>
                        lowest scale dynamic resolution may pick
                        (default 0.5, range [0.25, 1.0])
    --sun-elevation <degrees>
                        sun elevation above the horizon (default 33.86,
                        range [-90, 90])
    --sun-azimuth <degrees>
                        sun azimuth from +X toward +Y (default 63.43,
                        range [-360, 360])
    --sun-cycle <seconds>
                        animate the sun around the configured direction:
                        elevation swings +/-15 degrees while the azimuth
                        completes a full turn every period (range [1, 600])
    --help, -h          show this help"
    );
}
