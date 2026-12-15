use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use super::adapt::Window;
use crate::undo::Undone;

pub(super) const SWITCH: &str = "LARP_TRIAL";
const WINDOW: Duration = Duration::from_secs(4);
const SETTLE: Duration = Duration::from_millis(400);
const REPORT_ROUNDS: usize = 3;
const LIKE_DRAWS: f64 = 0.20;
const CAP_MARGIN: f64 = 1.03;
const FEWEST_READS: u64 = 20;
const ALIKE: f64 = 1.0;
const TITLE_THREADS: &str = "title";
const BACKLOG_MARK: char = '+';
const UNDO_MARK: char = '-';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Way {
    pub(super) translators: usize,
    pub(super) backlog: usize,
    pub(super) undone: Undone,
}

impl Way {
    pub(super) const NO_BACKLOG: usize = usize::MAX;

    pub(super) fn deferring(translators: usize) -> Self {
        Self { translators, backlog: Self::NO_BACKLOG, undone: Undone::NONE }
    }

    fn parse(text: &str, usual: usize) -> Option<Self> {
        let mut parts = text.trim().split(UNDO_MARK);
        let threads = parts.next()?;
        let undone = parts.try_fold(Undone::NONE, Undone::with)?;
        if threads.eq_ignore_ascii_case(TITLE_THREADS) {
            return Some(Self { translators: usual, backlog: 0, undone });
        }
        let (translators, backlog) = match threads.split_once(BACKLOG_MARK) {
            Some((translators, backlog)) => (translators, backlog.parse().ok()?),
            None => (threads, Self::NO_BACKLOG),
        };
        let translators = translators.parse().ok().filter(|n| (1..=super::MOST_THREADS).contains(n))?;
        Some(Self { translators, backlog, undone })
    }
}

impl std::fmt::Display for Way {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.backlog {
            0 => f.write_str(TITLE_THREADS)?,
            Self::NO_BACKLOG => write!(f, "{}", self.translators)?,
            backlog => write!(f, "{}{BACKLOG_MARK}{backlog}", self.translators)?,
        }
        self.undone.names().try_for_each(|name| write!(f, "{UNDO_MARK}{name}"))
    }
}

pub(super) fn ways(asked: Option<&str>, usual: usize) -> Vec<Way> {
    let asked = asked.map(str::trim).filter(|asked| !asked.is_empty());
    asked.and_then(|asked| asked.split(',').map(|way| Way::parse(way, usual)).collect()).unwrap_or_default()
}

static READS: AtomicU64 = AtomicU64::new(0);
static READS_US: AtomicU64 = AtomicU64::new(0);
static WAITED_US: AtomicU64 = AtomicU64::new(0);

pub(super) fn submission_waited(us: u64) {
    WAITED_US.fetch_add(us, Relaxed);
}

pub(super) fn waited_ms() -> f64 {
    WAITED_US.load(Relaxed) as f64 / 1e3
}

pub(in crate::list) fn read_landed(after: Duration) {
    READS_US.fetch_add(after.as_micros() as u64, Relaxed);
    READS.fetch_add(1, Relaxed);
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Reads {
    count: u64,
    us: u64,
}

impl Reads {
    pub(super) fn landed() -> Self {
        Self { count: READS.load(Relaxed), us: READS_US.load(Relaxed) }
    }

    fn since(self, before: Self) -> Self {
        Self { count: self.count.saturating_sub(before.count), us: self.us.saturating_sub(before.us) }
    }

    fn add(&mut self, more: Self) {
        self.count += more.count;
        self.us += more.us;
    }

    fn mean_ms(self) -> Option<f64> {
        (self.count >= FEWEST_READS).then(|| self.us as f64 / 1e3 / self.count as f64)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Measured {
    window: Window,
    processor_ms: f64,
    waited_ms: f64,
    reads: Reads,
}

impl Measured {
    fn waited_per_frame(&self) -> f64 {
        self.waited_ms / f64::from(self.window.frames().max(1))
    }

    fn processor_per_frame(&self) -> f64 {
        self.processor_ms / f64::from(self.window.frames().max(1))
    }

    fn cores(&self) -> f64 {
        self.processor_per_frame() / self.window.mean()
    }
}

#[derive(Clone, Debug, Default)]
struct Ratios {
    frame: Vec<f64>,
    processor: Vec<f64>,
    cores: Vec<f64>,
    uneven: Vec<f64>,
    waited_ms: Vec<f64>,
    first_waited_ms: Vec<f64>,
    read: Vec<f64>,
    read_ms: Vec<f64>,
}

fn median(values: &[f64]) -> Option<f64> {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    match sorted.len() {
        0 => None,
        n if n % 2 == 1 => Some(sorted[n / 2]),
        n => Some((sorted[n / 2 - 1] + sorted[n / 2]) / 2.0),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Standing {
    pub(super) way: Way,
    pub(super) rounds: usize,
    pub(super) faster_in: usize,
    pub(super) frame_ratio: f64,
    pub(super) processor_ratio: f64,
    pub(super) cores: f64,
    pub(super) uneven_ratio: f64,
    pub(super) waited_ms: f64,
    pub(super) first_waited_ms: f64,
    pub(super) read_ratio: f64,
    pub(super) read_ms: f64,
}

#[derive(Clone, Copy)]
pub(super) struct Sample {
    pub(super) now: Instant,
    pub(super) drawn: u64,
    pub(super) processor_ms: f64,
    pub(super) waited_ms: f64,
    pub(super) reads: Reads,
    pub(super) cap_ms: f64,
}

pub(super) struct Trial {
    ways: Vec<Way>,
    order: Vec<usize>,
    turn: usize,
    since: Instant,
    last: Option<Sample>,
    last_ms: Option<f64>,
    current: Measured,
    round: Vec<Measured>,
    ratios: Vec<Ratios>,
    rounds: usize,
}

impl Trial {
    pub(super) fn new(ways: Vec<Way>, now: Instant) -> Self {
        let count = ways.len();
        Self {
            ways,
            order: (0..count).collect(),
            turn: 0,
            since: now,
            last: None,
            last_ms: None,
            current: Measured::default(),
            round: vec![Measured::default(); count],
            ratios: vec![Ratios::default(); count],
            rounds: 0,
        }
    }

    pub(super) fn way(&self) -> Way {
        self.ways[self.order[self.turn]]
    }

    pub(super) fn frame(&mut self, sample: Sample) -> Option<Vec<Standing>> {
        let before = self.last.replace(sample);
        let into = sample.now.saturating_duration_since(self.since);
        if let Some(before) = before {
            let ms = sample.now.saturating_duration_since(before.now).as_secs_f64() * 1000.0;
            let step = self.last_ms.replace(ms).map(|last| (ms - last).abs());
            if into >= SETTLE {
                self.current.window.add(ms, step, sample.drawn.saturating_sub(before.drawn) as f64);
                self.current.processor_ms += (sample.processor_ms - before.processor_ms).max(0.0);
                self.current.waited_ms += sample.waited_ms - before.waited_ms;
                self.current.reads.add(sample.reads.since(before.reads));
            }
        }
        if into < WINDOW {
            return None;
        }
        self.since = sample.now;
        self.round[self.order[self.turn]] = std::mem::take(&mut self.current);
        self.turn += 1;
        if self.turn < self.order.len() {
            return None;
        }
        self.turn = 0;
        self.order.reverse();
        self.compare(sample.cap_ms);
        self.rounds += 1;
        self.rounds.is_multiple_of(REPORT_ROUNDS).then(|| self.standings())
    }

    fn compare(&mut self, cap_ms: f64) {
        let base = self.round[0];
        if base.window.score().is_none() || base.window.mean() <= cap_ms * CAP_MARGIN {
            return;
        }
        for (measured, ratios) in self.round.iter().zip(&mut self.ratios).skip(1) {
            let (draws, base_draws) = (measured.window.draws(), base.window.draws());
            let alike = (draws - base_draws).abs() <= LIKE_DRAWS * draws.max(base_draws);
            if measured.window.score().is_none() || !alike {
                continue;
            }
            ratios.frame.push(measured.window.mean() / base.window.mean());
            ratios.waited_ms.push(measured.waited_per_frame());
            ratios.first_waited_ms.push(base.waited_per_frame());
            if base.processor_ms > 0.0 {
                ratios.processor.push(measured.processor_per_frame() / base.processor_per_frame());
                ratios.cores.push(measured.cores());
            }
            if base.window.uneven() > 0.0 {
                ratios.uneven.push(measured.window.uneven() / base.window.uneven());
            }
            if let (Some(ms), Some(base_ms)) = (measured.reads.mean_ms(), base.reads.mean_ms())
                && base_ms > 0.0
            {
                ratios.read.push(ms / base_ms);
                ratios.read_ms.push(ms);
            }
        }
    }

    fn standings(&self) -> Vec<Standing> {
        self.ways
            .iter()
            .zip(&self.ratios)
            .skip(1)
            .map(|(&way, ratios)| Standing {
                way,
                rounds: ratios.frame.len(),
                faster_in: ratios.frame.iter().filter(|&&ratio| ratio < 1.0).count(),
                frame_ratio: median(&ratios.frame).unwrap_or(ALIKE),
                processor_ratio: median(&ratios.processor).unwrap_or(ALIKE),
                cores: median(&ratios.cores).unwrap_or_default(),
                uneven_ratio: median(&ratios.uneven).unwrap_or(ALIKE),
                waited_ms: median(&ratios.waited_ms).unwrap_or_default(),
                first_waited_ms: median(&ratios.first_waited_ms).unwrap_or_default(),
                read_ratio: median(&ratios.read).unwrap_or(ALIKE),
                read_ms: median(&ratios.read_ms).unwrap_or_default(),
            })
            .collect()
    }
}

#[cfg(windows)]
pub(super) fn processor_ms() -> f64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    const TICKS_PER_MS: f64 = 10_000.0;
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    let known = unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) } != 0;
    let ticks = |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    if known { (ticks(kernel) + ticks(user)) as f64 / TICKS_PER_MS } else { 0.0 }
}

#[cfg(not(windows))]
pub(super) fn processor_ms() -> f64 {
    0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAP_MS: f64 = 33.3;

    struct Frame {
        ms: f64,
        draws: u64,
        processor_ms: f64,
        waited_ms: f64,
        read_ms: f64,
    }

    impl Frame {
        fn new(ms: f64, draws: u64, processor_ms: f64) -> Self {
            Self { ms, draws, processor_ms, waited_ms: 3.0, read_ms: 5.0 }
        }
    }

    fn play(trial: &mut Trial, seconds: f64, frame: impl Fn(Way, f64) -> Frame) -> Vec<Vec<Standing>> {
        let start = trial.since;
        let (mut elapsed, mut drawn, mut processor, mut waited) = (0.0, 0, 0.0, 0.0);
        let mut reads = Reads::default();
        let mut reports = Vec::new();
        while elapsed < seconds {
            let made = frame(trial.way(), elapsed);
            elapsed += made.ms / 1000.0;
            drawn += made.draws;
            processor += made.processor_ms;
            waited += made.waited_ms;
            reads.add(Reads { count: 1, us: (made.read_ms * 1e3) as u64 });
            reports.extend(trial.frame(Sample {
                now: start + Duration::from_secs_f64(elapsed),
                drawn,
                processor_ms: processor,
                waited_ms: waited,
                reads,
                cap_ms: CAP_MS,
            }));
        }
        reports
    }

    #[test]
    fn ways_are_read_from_the_switch() {
        assert_eq!(
            ways(Some("3, title,6,4+2"), 3),
            [
                Way::deferring(3),
                Way { backlog: 0, ..Way::deferring(3) },
                Way::deferring(6),
                Way { backlog: 2, ..Way::deferring(4) },
            ]
        );
        assert_eq!(ways(Some("5"), 3), [Way::deferring(5)]);
        for asked in [None, Some(""), Some("0"), Some("3,99"), Some("3,nonsense"), Some("3,3-other")] {
            assert!(ways(asked, 3).is_empty(), "{asked:?}");
        }
        let names = "3,title-queue,4+2,3-queue-epochs,3-storage-reflex";
        let named: Vec<String> = ways(Some(names), 3).iter().map(Way::to_string).collect();
        assert_eq!(named.join(","), names);
    }

    #[test]
    fn a_faster_way_is_found_while_the_scene_grows_heavier() {
        let mut trial = Trial::new(ways(Some("3,6,title"), 3), Instant::now());
        let reports = play(&mut trial, 60.0, |way, elapsed| {
            let scene = 45.0 + elapsed * 0.1;
            let ms = match way.translators {
                6 => scene * 0.9,
                _ if way.backlog == 0 => scene * 1.1,
                _ => scene,
            };
            Frame {
                waited_ms: if way.backlog == 0 { 0.0 } else { 8.0 },
                read_ms: if way.translators == 6 { 12.0 } else { 6.0 },
                ..Frame::new(ms, 9000, ms * 5.0)
            }
        });
        let last = reports.last().unwrap();
        assert!((last[0].frame_ratio - 0.9).abs() < 0.02, "{last:?}");
        assert!((last[1].frame_ratio - 1.1).abs() < 0.02, "{last:?}");
        assert_eq!((last[0].faster_in, last[1].faster_in), (last[0].rounds, 0));
        assert!((last[0].processor_ratio - 0.9).abs() < 0.02, "{last:?}");
        assert!((last[0].cores - 5.0).abs() < 0.2, "{last:?}");
        assert!((last[0].waited_ms - 8.0).abs() < 0.01 && last[1].waited_ms == 0.0, "{last:?}");
        assert!((last[1].first_waited_ms - 8.0).abs() < 0.01, "{last:?}");
        assert_eq!((last[0].read_ratio, last[0].read_ms), (2.0, 12.0));
        assert_eq!((last[1].read_ratio, last[1].read_ms), (1.0, 6.0));
    }

    #[test]
    fn capped_light_and_unlike_rounds_say_nothing() {
        for frame in [
            |_: Way| Frame::new(33.3, 9000, 100.0),
            |_: Way| Frame::new(50.0, 100, 100.0),
            |way: Way| Frame::new(50.0, if way.translators == 6 { 4000 } else { 9000 }, 100.0),
        ] {
            let mut trial = Trial::new(ways(Some("3,6"), 3), Instant::now());
            let reports = play(&mut trial, 40.0, |way, _| frame(way));
            assert_eq!(reports.last().unwrap()[0].rounds, 0);
        }
    }

    #[test]
    fn every_other_round_runs_backwards() {
        let mut trial = Trial::new(ways(Some("3,4,5"), 3), Instant::now());
        let mut seen: Vec<usize> = Vec::new();
        let start = trial.since;
        for second in 0..24 {
            let translators = trial.way().translators;
            if second % 4 == 0 {
                seen.push(translators);
            }
            trial.frame(Sample {
                now: start + Duration::from_secs(second + 1),
                drawn: second * 9000,
                processor_ms: 0.0,
                waited_ms: 0.0,
                reads: Reads::default(),
                cap_ms: CAP_MS,
            });
        }
        assert_eq!(seen, [3, 4, 5, 5, 4, 3]);
    }
}
