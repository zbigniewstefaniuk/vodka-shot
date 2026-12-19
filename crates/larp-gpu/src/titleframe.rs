use std::cell::Cell;
use std::time::Instant;

use crate::host::{HITCH_RENDER, HITCH_RENDER_RUN, HITCH_TICK, HITCH_TICK_RUN, note_hitch_us};

#[derive(Clone, Copy)]
struct Stamp {
    at: Instant,
    counter: u64,
    cycles: u64,
}

thread_local! {
    static TICK_START: Cell<Option<Stamp>> = const { Cell::new(None) };
    static RENDER_FRAME_START: Cell<Option<Stamp>> = const { Cell::new(None) };
}

#[cfg(windows)]
fn thread_cycles() -> Option<u64> {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Threading::GetCurrentThread;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryThreadCycleTime(thread: HANDLE, cycles: *mut u64) -> i32;
    }
    let mut cycles = 0;
    // SAFETY: the pseudo-handle is valid on this thread and the output is writable.
    let ok = unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) };
    (ok != 0).then_some(cycles)
}

#[cfg(not(windows))]
fn thread_cycles() -> Option<u64> {
    None
}

fn time_stamp_counter() -> u64 {
    // SAFETY: reads the time stamp counter.
    #[allow(unused_unsafe)]
    unsafe {
        core::arch::x86_64::_rdtsc()
    }
}

fn stamp() -> Option<Stamp> {
    let cycles = thread_cycles()?;
    Some(Stamp { at: Instant::now(), counter: time_stamp_counter(), cycles })
}

fn on_core_us(from: Stamp, to: Stamp, wall_us: u64) -> u64 {
    let counted = to.counter.saturating_sub(from.counter);
    if counted == 0 {
        return 0;
    }
    let ran = to.cycles.saturating_sub(from.cycles).min(counted);
    (u128::from(ran) * u128::from(wall_us) / u128::from(counted)) as u64
}

fn note(from: Stamp, to: Stamp, wall_slot: usize, run_slot: usize) {
    let wall_us = to.at.saturating_duration_since(from.at).as_micros() as u64;
    note_hitch_us(wall_slot, wall_us);
    note_hitch_us(run_slot, on_core_us(from, to, wall_us));
}

pub fn tick_begins() {
    TICK_START.set(stamp());
}

pub fn tick_ends() {
    if let (Some(from), Some(to)) = (TICK_START.take(), stamp()) {
        note(from, to, HITCH_TICK, HITCH_TICK_RUN);
    }
}

pub fn render_frame_begins() {
    let now = stamp();
    if let (Some(from), Some(to)) = (RENDER_FRAME_START.replace(now), now) {
        note(from, to, HITCH_RENDER, HITCH_RENDER_RUN);
    }
}

#[cfg(test)]
mod tests {
    use super::{Stamp, on_core_us};
    use std::time::Instant;

    fn at(counter: u64, cycles: u64) -> Stamp {
        Stamp { at: Instant::now(), counter, cycles }
    }

    #[test]
    fn on_core_time_is_the_share_of_counted_cycles() {
        assert_eq!(on_core_us(at(1_000, 50), at(5_000, 1_050), 40_000), 10_000);
    }

    #[test]
    fn on_core_time_never_exceeds_the_wall_time() {
        assert_eq!(on_core_us(at(0, 0), at(100, 500), 30_000), 30_000);
    }

    #[test]
    fn no_counted_cycles_gives_no_time() {
        assert_eq!(on_core_us(at(7, 0), at(7, 10), 30_000), 0);
    }
}
