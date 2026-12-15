use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc};
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_BELOW_NORMAL,
    THREAD_PRIORITY_TIME_CRITICAL,
};

const ARENA: usize = 64 << 20;
const ADDRESSES: usize = 4 * super::LARGE as usize;
const PIECE: usize = 64 << 10;
const MAKERS: usize = 3;
const BUSY_THREADS: usize = 8;
const BUSY: Duration = Duration::from_millis(4);
const REST: Duration = Duration::from_millis(1);
const SUBMISSIONS: usize = 4_000;
const BETWEEN_SUBMISSIONS: Duration = Duration::from_millis(3);

fn at_priority(priority: i32) {
    assert_ne!(unsafe { SetThreadPriority(GetCurrentThread(), priority) }, 0);
}

fn make_and_end(first: usize, stop: &AtomicBool) {
    at_priority(THREAD_PRIORITY_BELOW_NORMAL);
    while !stop.load(Relaxed) {
        for system in (first..first + ARENA / MAKERS - PIECE).step_by(PIECE) {
            super::make(system, 0, system, PIECE, 0);
        }
        for system in (first..first + ARENA / MAKERS - PIECE).step_by(PIECE) {
            super::ended(system, system);
        }
    }
}

fn keep_busy(stop: &AtomicBool) {
    at_priority(THREAD_PRIORITY_ABOVE_NORMAL);
    while !stop.load(Relaxed) {
        let started = Instant::now();
        while started.elapsed() < BUSY {
            std::hint::spin_loop();
        }
        std::thread::sleep(REST);
    }
}

fn open_arena() -> usize {
    let reserved = unsafe { VirtualAlloc(std::ptr::null(), ADDRESSES + super::LARGE as usize, MEM_RESERVE, PAGE_NOACCESS) };
    let arena = unsafe { VirtualAlloc(std::ptr::null(), ARENA, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as usize;
    assert!(!reserved.is_null() && arena != 0);
    super::open((reserved as usize).next_multiple_of(super::LARGE as usize), ADDRESSES);
    crate::pager::publish_for_test(arena, ARENA);
    arena
}

pub(crate) fn piece_in_a_new_arena() -> u64 {
    let arena = open_arena();
    super::make(arena, 0, arena, PIECE, 0).expect("room for one piece")
}

#[test]
#[ignore = "requires D3D12 and an idle PC; a timing, said and not asserted"]
fn benchmark_submission_waits() {
    let arena = open_arena();
    let stop = AtomicBool::new(false);
    let mut waits = [Vec::new(), Vec::new()];
    std::thread::scope(|scope| {
        for maker in 0..MAKERS {
            let stop = &stop;
            scope.spawn(move || make_and_end(arena + maker * (ARENA / MAKERS / PIECE * PIECE), stop));
        }
        for _ in 0..BUSY_THREADS {
            scope.spawn(|| keep_busy(&stop));
        }
        at_priority(THREAD_PRIORITY_TIME_CRITICAL);
        for submission in 0..SUBMISSIONS {
            std::thread::sleep(BETWEEN_SUBMISSIONS);
            let behind_the_state = submission.is_multiple_of(2);
            let started = Instant::now();
            if behind_the_state {
                drop(super::state());
            }
            let copies = super::take();
            waits[usize::from(behind_the_state)].push(started.elapsed().as_secs_f64() * 1e3);
            drop(copies);
        }
        stop.store(true, Relaxed);
    });
    for (name, waits) in ["own lock", "behind the state"].into_iter().zip(&mut waits) {
        waits.sort_by(f64::total_cmp);
        let at = |part: f64| waits[(waits.len() as f64 * part) as usize];
        let mean = waits.iter().sum::<f64>() / waits.len() as f64;
        let long = waits.iter().filter(|&&ms| ms > 1.0).count();
        println!(
            "{name}: median {:.4} ms, mean {mean:.4}, p99 {:.3}, p99.9 {:.3}, longest {:.3}, over 1 ms {long} of {}",
            at(0.5),
            at(0.99),
            at(0.999),
            waits[waits.len() - 1],
            waits.len()
        );
    }
}
