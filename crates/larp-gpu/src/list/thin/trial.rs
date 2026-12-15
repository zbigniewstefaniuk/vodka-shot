use std::time::{Duration, Instant};

use super::adapt::Window;

pub(super) const SWITCH: &str = "LARP_TRIAL";
const WINDOW: Duration = Duration::from_secs(4);
const SETTLE: Duration = Duration::from_millis(400);
const REPORT_ROUNDS: usize = 3;
const LIKE_DRAWS: f64 = 0.20;
const CAP_MARGIN: f64 = 1.03;
const TITLE_THREADS: &str = "title";
const BACKLOG_MARK: char = '+';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Way {
    pub(super) translators: usize,
    pub(super) backlog: usize,
}

impl Way {
    pub(super) const NO_BACKLOG: usize = usize::MAX;

    fn parse(text: &str, usual: usize) -> Option<Self> {
        let text = text.trim();
        if text.eq_ignore_ascii_case(TITLE_THREADS) {
            return Some(Self { translators: usual, backlog: 0 });
        }
        let (translators, backlog) = match text.split_once(BACKLOG_MARK) {
            Some((translators, backlog)) => (translators, backlog.parse().ok()?),
            None => (text, Self::NO_BACKLOG),
        };
        let translators = translators.parse().ok().filter(|n| (1..=super::MOST_THREADS).contains(n))?;
        Some(Self { translators, backlog })
    }
}

impl std::fmt::Display for Way {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.backlog {
            0 => f.write_str(TITLE_THREADS),
            Self::NO_BACKLOG => write!(f, "{}", self.translators),
            backlog => write!(f, "{}{BACKLOG_MARK}{backlog}", self.translators),
        }
    }
}

pub(super) fn ways(asked: Option<&str>, usual: usize) -> Vec<Way> {
    let asked = asked.map(str::trim).filter(|asked| !asked.is_empty());
    asked.and_then(|asked| asked.split(',').map(|way| Way::parse(way, usual)).collect()).unwrap_or_default()
}

#[derive(Clone, Copy, Debug, Default)]
struct Measured {
    window: Window,
    processor_ms: f64,
}

impl Measured {
    fn processor_per_frame(&self) -> f64 {
        self.processor_ms / f64::from(self.window.frames().max(1))
    }
}

#[derive(Clone, Debug, Default)]
struct Ratios {
    frame: Vec<f64>,
    processor: Vec<f64>,
    uneven: Vec<f64>,
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    match sorted.len() {
        0 => 1.0,
        n if n % 2 == 1 => sorted[n / 2],
        n => (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Standing {
    pub(super) way: Way,
    pub(super) rounds: usize,
    pub(super) faster_in: usize,
    pub(super) frame_ratio: f64,
    pub(super) processor_ratio: f64,
    pub(super) uneven_ratio: f64,
}

#[derive(Clone, Copy)]
pub(super) struct Sample {
    pub(super) now: Instant,
    pub(super) drawn: u64,
    pub(super) processor_ms: f64,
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
            if base.processor_ms > 0.0 {
                ratios.processor.push(measured.processor_per_frame() / base.processor_per_frame());
            }
            if base.window.uneven() > 0.0 {
                ratios.uneven.push(measured.window.uneven() / base.window.uneven());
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
                frame_ratio: median(&ratios.frame),
                processor_ratio: median(&ratios.processor),
                uneven_ratio: median(&ratios.uneven),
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
    }

    fn play(trial: &mut Trial, seconds: f64, frame: impl Fn(Way, f64) -> Frame) -> Vec<Vec<Standing>> {
        let start = trial.since;
        let (mut elapsed, mut drawn, mut processor) = (0.0, 0, 0.0);
        let mut reports = Vec::new();
        while elapsed < seconds {
            let made = frame(trial.way(), elapsed);
            elapsed += made.ms / 1000.0;
            drawn += made.draws;
            processor += made.processor_ms;
            reports.extend(trial.frame(Sample {
                now: start + Duration::from_secs_f64(elapsed),
                drawn,
                processor_ms: processor,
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
                Way { translators: 3, backlog: Way::NO_BACKLOG },
                Way { translators: 3, backlog: 0 },
                Way { translators: 6, backlog: Way::NO_BACKLOG },
                Way { translators: 4, backlog: 2 },
            ]
        );
        assert_eq!(ways(Some("5"), 3), [Way { translators: 5, backlog: Way::NO_BACKLOG }]);
        for asked in [None, Some(""), Some("0"), Some("3,99"), Some("3,nonsense")] {
            assert!(ways(asked, 3).is_empty(), "{asked:?}");
        }
        let named: Vec<String> = ways(Some("3,title,4+2"), 3).iter().map(Way::to_string).collect();
        assert_eq!(named, ["3", "title", "4+2"]);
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
            Frame { ms, draws: 9000, processor_ms: ms * 5.0 }
        });
        let last = reports.last().unwrap();
        assert!((last[0].frame_ratio - 0.9).abs() < 0.02, "{last:?}");
        assert!((last[1].frame_ratio - 1.1).abs() < 0.02, "{last:?}");
        assert_eq!((last[0].faster_in, last[1].faster_in), (last[0].rounds, 0));
        assert!((last[0].processor_ratio - 0.9).abs() < 0.02, "{last:?}");
    }

    #[test]
    fn capped_light_and_unlike_rounds_say_nothing() {
        for frame in [
            |_: Way| Frame { ms: 33.3, draws: 9000, processor_ms: 100.0 },
            |_: Way| Frame { ms: 50.0, draws: 100, processor_ms: 100.0 },
            |way: Way| Frame { ms: 50.0, draws: if way.translators == 6 { 4000 } else { 9000 }, processor_ms: 100.0 },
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
                cap_ms: CAP_MS,
            });
        }
        assert_eq!(seen, [3, 4, 5, 5, 4, 3]);
    }
}
