//! When to give Chromium its turn on the main thread.
//!
//! With `external_message_pump`, Chromium tells us when it has work
//! (`on_schedule_message_pump_work`, from any thread). Calling
//! `do_message_loop_work()` on every loop turn instead keeps the macOS run
//! loop permanently awake and burns a whole CPU core on a static page.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use winit::event_loop::EventLoopProxy;

/// Longest gap between turns even if nothing was scheduled (the same safety
/// net as CEF's own sample application).
const MAX_WAIT: Duration = Duration::from_millis(33);

const NOTHING: u64 = u64::MAX;

/// When the next turn is due, in µs since `epoch()`.
static DUE: AtomicU64 = AtomicU64::new(0);

static WAKER: OnceLock<EventLoopProxy<()>> = OnceLock::new();

thread_local! {
    /// Chromium is working right now, on this thread.
    static WORKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

fn now_us() -> u64 {
    epoch().elapsed().as_micros() as u64
}

pub fn set_waker(proxy: EventLoopProxy<()>) {
    let _ = WAKER.set(proxy);
}

/// Chromium asks for a turn in `delay_ms`; replaces any earlier request.
/// Called on any thread.
pub fn schedule(delay_ms: i64) {
    DUE.store(
        now_us() + delay_ms.max(0) as u64 * 1000,
        Ordering::SeqCst,
    );
    // A request made during a turn is picked up when that turn ends.
    if !WORKING.get() {
        if let Some(waker) = WAKER.get() {
            let _ = waker.send_event(());
        }
    }
}

/// Run Chromium's pending work if it is due.
pub fn run_if_due() {
    thread_local! {
        static LAST: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }
    let now = now_us();
    let overdue = now.saturating_sub(LAST.get()) >= MAX_WAIT.as_micros() as u64;
    if DUE.load(Ordering::SeqCst) > now && !overdue {
        return;
    }
    LAST.set(now);
    // Clear first: work done below may schedule the next turn.
    DUE.store(NOTHING, Ordering::SeqCst);
    WORKING.set(true);
    cef::do_message_loop_work();
    WORKING.set(false);
}
/// When the event loop must wake up at the latest.
pub fn deadline() -> Instant {
    let wait = Duration::from_micros(DUE.load(Ordering::SeqCst).saturating_sub(now_us()));
    Instant::now() + wait.min(MAX_WAIT)
}
