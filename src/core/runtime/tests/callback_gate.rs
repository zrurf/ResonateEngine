use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use resonate_events::EventBus;
use resonate_runtime::{ManagedCallbackGate, ManagedSystemDispatcher};

#[test]
fn quiesce_drains_active_callbacks_and_blocks_new_ones() {
    let gate = Arc::new(ManagedCallbackGate::new());
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let holder = {
        let gate = Arc::clone(&gate);
        thread::spawn(move || {
            let _guard = gate.enter();
            entered_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        })
    };
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(gate.active_callbacks(), 1);

    gate.close();
    assert!(!gate.is_open());
    let (b_tx, b_rx) = mpsc::channel();
    let waiter = {
        let gate = Arc::clone(&gate);
        thread::spawn(move || {
            {
                let _guard = gate.enter();
            }
            b_tx.send(()).unwrap();
        })
    };
    assert!(b_rx.recv_timeout(Duration::from_millis(80)).is_err());

    let quiesced = Arc::new(AtomicBool::new(false));
    let (q_tx, q_rx) = mpsc::channel();
    let quiesce = {
        let gate = Arc::clone(&gate);
        let quiesced = Arc::clone(&quiesced);
        thread::spawn(move || {
            gate.quiesce(|| {
                assert_eq!(gate.active_callbacks(), 0);
                quiesced.store(true, Ordering::SeqCst);
            });
            q_tx.send(()).unwrap();
        })
    };
    release_tx.send(()).unwrap();
    q_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(quiesced.load(Ordering::SeqCst));
    b_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(gate.is_open());
    holder.join().unwrap();
    waiter.join().unwrap();
    quiesce.join().unwrap();
    assert_eq!(gate.active_callbacks(), 0);
    assert!(gate.total_entries() >= 2);
}

#[test]
fn quiesce_reopens_gate_after_panic() {
    let gate = Arc::new(ManagedCallbackGate::new());
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        gate.quiesce(|| panic!("boom"));
    }));
    std::panic::set_hook(hook);
    assert!(result.is_err());
    assert!(gate.is_open());
    let _guard = gate.enter();
    assert_eq!(gate.active_callbacks(), 1);
}

#[test]
fn dispatcher_shares_callback_gate() {
    let bus = Arc::new(Mutex::new(EventBus::new()));
    let gate = Arc::new(ManagedCallbackGate::new());
    let dispatcher = ManagedSystemDispatcher::with_event_bus_and_gate(bus, Arc::clone(&gate));
    assert!(Arc::ptr_eq(&dispatcher.gate(), &gate));
}
