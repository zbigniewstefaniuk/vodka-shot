use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use super::Figures;

const FIT_EVERY_FRAMES: u64 = 8;
const REFRESH_EVERY_FRAMES: u64 = 64;
const START_UNDER_TARGET: u64 = 512 << 20;
const STREAMED_FLOOR: u64 = 512 << 20;
const SPARE_ROOM: i64 = 96 << 20;
const SHRINK_SHARE: i64 = 2;
const GROW_SHARE: i64 = 4;

static PLACED: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);
static RUNS: AtomicU64 = AtomicU64::new(0);
static MICROS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    Title,
    Rest,
    Fit,
}

pub fn wanted() -> bool {
    crate::enabled_by_default("LARP_IMPORTANCE_FIT")
}

pub fn placed() {
    PLACED.store(true, Relaxed);
}

pub(super) fn replaces_thinning() -> bool {
    STARTED.load(Relaxed)
}

pub fn turn() -> Turn {
    if !STARTED.load(Relaxed) {
        let nearly_full = PLACED.load(Relaxed) && super::figures().is_some_and(near_target);
        if !nearly_full {
            return Turn::Title;
        }
        STARTED.store(true, Relaxed);
        tracing::info!("card memory: streamed textures are now thinned by importance");
    }
    let frame = crate::frame::current();
    if frame.is_multiple_of(FIT_EVERY_FRAMES) && due(frame, room()) { Turn::Fit } else { Turn::Rest }
}

pub fn room() -> Option<i64> {
    if !STARTED.load(Relaxed) {
        return None;
    }
    let [heaps, taken] = crate::texheap::bytes()?;
    Some(room_for(super::figures()?, super::texture_heap_room().min(heaps), taken))
}

pub fn reserve(free: i64, room: i64) -> i64 {
    (free - room).max(0)
}

pub fn took(time: Duration) {
    RUNS.fetch_add(1, Relaxed);
    MICROS.fetch_add(time.as_micros() as u64, Relaxed);
}

pub(super) fn runs_and_mean_micros() -> (u64, u64) {
    let runs = RUNS.swap(0, Relaxed);
    (runs, MICROS.swap(0, Relaxed) / runs.max(1))
}

fn due(frame: u64, room: Option<i64>) -> bool {
    room != Some(0) || frame.is_multiple_of(REFRESH_EVERY_FRAMES)
}

fn near_target(f: Figures) -> bool {
    f.budget != 0 && f.budget < super::SHARE_UNDER && f.used + START_UNDER_TARGET > f.target()
}

fn room_for(f: Figures, heap_room: u64, streamed: u64) -> i64 {
    let room = (f.target() + heap_room) as i64 - f.used as i64;
    if room < 0 {
        (room / SHRINK_SHARE).max(-(streamed.saturating_sub(STREAMED_FLOOR) as i64))
    } else {
        (room - SPARE_ROOM).max(0) / GROW_SHARE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    fn card(used: u64) -> Figures {
        Figures { budget: 5176 * MIB, system: 5176 * MIB, used: used * MIB }
    }

    #[test]
    fn starts_before_a_small_card_is_full_and_never_on_a_large_one() {
        assert!(!near_target(card(4000)));
        assert!(near_target(card(4600)));
        assert!(!near_target(Figures { budget: 16 << 30, system: 16 << 30, used: 16 << 30 }));
        assert!(!near_target(Figures { budget: 0, system: 0, used: 16 << 30 }));
    }

    #[test]
    fn a_balanced_card_is_looked_at_less_often() {
        assert!(due(8, Some(-1)) && due(8, Some(1)) && due(8, None));
        assert!(!due(8, Some(0)));
        assert!(due(REFRESH_EVERY_FRAMES, Some(0)));
    }

    #[test]
    fn a_full_card_asks_for_its_overrun_and_leaves_the_floor() {
        let f = card(5400);
        let over = (f.used - f.target()) as i64;
        assert_eq!(room_for(f, 0, 1000 * MIB), -over / SHRINK_SHARE);
        assert_eq!(room_for(f, over as u64, 1000 * MIB), 0);
        assert_eq!(room_for(f, 0, 600 * MIB), -((88 * MIB) as i64));
        assert_eq!(room_for(f, 0, 100 * MIB), 0);
    }

    #[test]
    fn spare_room_is_given_back_slowly_and_a_little_changes_nothing() {
        let target = card(0).target();
        let left = |room: u64| room_for(Figures { used: target - room, ..card(0) }, 0, 900 * MIB);
        assert_eq!(left(0), 0);
        assert_eq!(left(SPARE_ROOM as u64), 0);
        assert_eq!(left(SPARE_ROOM as u64 + 400 * MIB), (100 * MIB) as i64);
    }

    #[test]
    fn the_title_sees_the_cards_room_and_never_more_than_its_own() {
        let (budget, used) = (3977, 2400);
        for room in [-300, 0, 200] {
            assert_eq!(budget - used - reserve(budget - used, room), room);
        }
        assert_eq!(reserve(100, 500), 0);
    }
}
