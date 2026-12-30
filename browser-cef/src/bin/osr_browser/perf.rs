//! Opt-in performance counters: `ILLINOR_PERF=1` prints one line per second
//! with frames painted, bytes uploaded, window redraws and loop wake-ups.
//! Costs one boolean check when off.

use std::cell::RefCell;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Counters {
    paints: [u32; 2],
    bytes: u64,
    paint_time: Duration,
    renders: u32,
    render_time: Duration,
    turns: u32,
}

thread_local! {
    static COUNTERS: RefCell<(Option<Instant>, Counters)> = RefCell::default();
}

pub fn enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("ILLINOR_PERF").is_some())
}

/// A frame arrived from Chromium (slot 0 = page, 1 = toolbar).
pub fn paint(slot: u8, bytes: usize, took: Duration) {
    if enabled() {
        COUNTERS.with_borrow_mut(|(_, c)| {
            c.paints[slot.min(1) as usize] += 1;
            c.bytes += bytes as u64;
            c.paint_time += took;
        });
    }
}

/// The window was redrawn.
pub fn render(took: Duration) {
    if enabled() {
        COUNTERS.with_borrow_mut(|(_, c)| {
            c.renders += 1;
            c.render_time += took;
        });
    }
}

/// One turn of the event loop.
pub fn turn() {
    if !enabled() {
        return;
    }
    COUNTERS.with_borrow_mut(|(since, c)| {
        c.turns += 1;
        let start = *since.get_or_insert_with(Instant::now);
        let secs = start.elapsed().as_secs_f64();
        if secs >= 1.0 {
            eprintln!(
                "[illinor-perf] page {:.0}/s toolbar {:.0}/s upload {:.1} MB/s paint {:.1} ms/s | redraw {:.0}/s {:.1} ms/s | loop {:.0}/s",
                c.paints[0] as f64 / secs,
                c.paints[1] as f64 / secs,
                c.bytes as f64 / 1e6 / secs,
                c.paint_time.as_secs_f64() * 1e3 / secs,
                c.renders as f64 / secs,
                c.render_time.as_secs_f64() * 1e3 / secs,
                c.turns as f64 / secs,
            );
            *c = Counters::default();
            *since = Some(Instant::now());
        }
    });
}
