use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use super::Figures;
use crate::allocators::Census;
use crate::hostmem::Place;

const JUMP: i64 = 12 << 20;
const CONFIRM_FRAMES: u64 = 30;
const FOLLOW_SHARE: i64 = 32;
const WINDOW: usize = 5;
const MOST_BILLED_RECORDS: u32 = 64;

const SHARDS: usize = 16;

#[repr(align(128))]
struct Shard([AtomicU64; 5]);

static INDIRECT: [Shard; SHARDS] = [const { Shard([const { AtomicU64::new(0) }; 5]) }; SHARDS];
const CALLS: usize = 0;
const COUNTED: usize = 1;
const RECORDS: usize = 2;
const BILLED: usize = 3;
const LARGEST: usize = 4;

static WATCH: Mutex<Watch> = Mutex::new(Watch::NEW);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Indirect {
    calls: u64,
    counted: u64,
    records: u64,
    billed: u64,
    largest: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Moment {
    frame: u64,
    draws_so_far: u64,
    pipelines: u64,
    indirect: Indirect,
    allocators: Census,
}

#[derive(Debug, PartialEq, Eq)]
struct Jump {
    from: i64,
    to: i64,
    before: VecDeque<Moment>,
}

struct Watch {
    settled: Option<i64>,
    departure: Option<VecDeque<Moment>>,
    recent: VecDeque<Moment>,
    peak: Indirect,
}

impl Watch {
    const NEW: Self = Self {
        settled: None,
        departure: None,
        recent: VecDeque::new(),
        peak: Indirect { calls: 0, counted: 0, records: 0, billed: 0, largest: 0 },
    };

    fn step(&mut self, moment: Moment, unnamed: i64) -> Option<Jump> {
        if self.recent.len() == WINDOW {
            self.recent.pop_front();
        }
        self.recent.push_back(moment);
        if moment.indirect.billed > self.peak.billed {
            self.peak = moment.indirect;
        }
        let settled = *self.settled.get_or_insert(unnamed);
        if (unnamed - settled).abs() < JUMP {
            self.departure = None;
            self.settled = Some(settled + (unnamed - settled) / FOLLOW_SHARE);
            return None;
        }
        let before = self.departure.take().unwrap_or_else(|| self.recent.clone());
        let began = before.back().map_or(moment.frame, |first| first.frame);
        if moment.frame.saturating_sub(began) < CONFIRM_FRAMES {
            self.departure = Some(before);
            return None;
        }
        self.settled = Some(unnamed);
        Some(Jump { from: settled, to: unnamed, before })
    }
}

fn own_shard() -> &'static [AtomicU64; 5] {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    thread_local! { static AT: usize = NEXT.fetch_add(1, Relaxed) % SHARDS; }
    &INDIRECT[AT.with(|&at| at)].0
}

pub(crate) fn note_indirect(records: u32, counted: bool) {
    let counts = own_shard();
    counts[CALLS].fetch_add(1, Relaxed);
    counts[COUNTED].fetch_add(u64::from(counted), Relaxed);
    counts[RECORDS].fetch_add(u64::from(records), Relaxed);
    counts[BILLED].fetch_add(u64::from(records.min(MOST_BILLED_RECORDS)), Relaxed);
    counts[LARGEST].fetch_max(u64::from(records), Relaxed);
}

fn take_indirect() -> Indirect {
    INDIRECT.iter().fold(Indirect::default(), |sum, shard| {
        let [calls, counted, records, billed, largest] =
            [CALLS, COUNTED, RECORDS, BILLED, LARGEST].map(|i| shard.0[i].swap(0, Relaxed));
        Indirect {
            calls: sum.calls + calls,
            counted: sum.counted + counted,
            records: sum.records + records,
            billed: sum.billed + billed,
            largest: sum.largest.max(largest),
        }
    })
}

fn locked() -> std::sync::MutexGuard<'static, Watch> {
    WATCH.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn unnamed(card: Figures) -> i64 {
    card.used as i64 - crate::hostmem::now().total(Place::Card) as i64
}

pub(super) fn take_report() -> (Indirect, Census) {
    let mut watch = locked();
    let allocators = watch.recent.back().map(|last| last.allocators).unwrap_or_default();
    (std::mem::take(&mut watch.peak), allocators)
}

pub(super) fn watch(frame: u64, card: Option<Figures>, allocators: Census) {
    let indirect = take_indirect();
    let Some(card) = card else { return };
    let [made, loaded, ..] = crate::pipeline::host_counts();
    let moment = Moment { frame, draws_so_far: crate::draw::drawn(), pipelines: made + loaded, indirect, allocators };
    let jump = locked().step(moment, unnamed(card));
    let Some(jump) = jump else { return };
    tracing::info!(
        from_mb = jump.from >> 20,
        to_mb = jump.to >> 20,
        card_mb = card.used >> 20,
        before = ?jump.before,
        now = ?moment,
        "card memory jump: memory in no pool changed at once"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: i64 = 1 << 20;

    #[test]
    fn indirect_counts_from_every_thread_add_up() {
        take_indirect();
        note_indirect(3, false);
        std::thread::spawn(|| note_indirect(70, true)).join().unwrap();
        let expected = Indirect { calls: 2, counted: 1, records: 73, billed: 3 + 64, largest: 70 };
        assert_eq!(take_indirect(), expected);
        assert_eq!(take_indirect(), Indirect::default());
    }

    fn moment(frame: u64) -> Moment {
        Moment { frame, ..Moment::default() }
    }

    fn run(watch: &mut Watch, frames: std::ops::Range<u64>, unnamed: impl Fn(u64) -> i64) -> Vec<Jump> {
        frames.filter_map(|frame| watch.step(moment(frame), unnamed(frame))).collect()
    }

    fn settled_at(unnamed: i64) -> Watch {
        Watch { settled: Some(unnamed), ..Watch::NEW }
    }

    #[test]
    fn a_lasting_jump_is_told_once_with_the_frames_that_led_to_it() {
        let mut watch = settled_at(700 * MIB);
        let jumps = run(&mut watch, 0..500, |frame| if frame < 100 { 700 * MIB } else { 721 * MIB });
        assert_eq!(jumps, [Jump { from: 700 * MIB, to: 721 * MIB, before: (96..=100).map(moment).collect() }]);
    }

    #[test]
    fn a_short_spike_is_not_a_jump() {
        let mut watch = settled_at(700 * MIB);
        assert_eq!(run(&mut watch, 0..500, |frame| if (100..120).contains(&frame) { 760 * MIB } else { 700 * MIB }), []);
    }

    #[test]
    fn slow_growth_is_followed_and_not_told() {
        let mut watch = settled_at(700 * MIB);
        assert_eq!(run(&mut watch, 0..6_000, |frame| (700 + frame as i64 / 60) * MIB), []);
    }

    #[test]
    fn the_peak_is_the_frame_that_costs_the_card_most() {
        let indirect = |calls, billed| Indirect { calls, billed, ..Indirect::default() };
        let mut watch = settled_at(0);
        for (frame, indirect) in [(1, indirect(900, 900)), (2, indirect(300, 19_200)), (3, indirect(10, 10))] {
            watch.step(Moment { indirect, ..moment(frame) }, 0);
        }
        assert_eq!(watch.peak, indirect(300, 19_200));
    }
}
