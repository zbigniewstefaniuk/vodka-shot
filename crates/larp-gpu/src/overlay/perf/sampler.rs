use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::{Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use larp_overlay::PerfView;
use larp_overlay::perf::{FrameGeneration, FrameWarp, Full, Pipelines, StreamPool, Textures};

use super::cpu::CpuSampler;
use super::ring::RING;
use super::{COPIED, PRESENTS, Size, TOGGLES, publish, same_session};
use crate::overlay::{self, advisor};

const REFRESH: Duration = Duration::from_millis(500);
const GRAPH_OVER_MS: f64 = 12_000.0;
const GRAPH_MAX: usize = 3072;
const RATE_OVER_MS: f32 = 1000.0;
const LOWS_OVER_MS: f64 = 60_000.0;
const PRESENT_SAMPLES: usize = 3;
const SHARED_SHOWN_FROM: u64 = 1 << 29;
const FG_PAUSED_BELOW: f64 = 1.1;
const MOST_RATIO: f64 = 9.9;
const MOST_FPS: f64 = 9999.0;
const MICROS_PER_MS: f32 = 1000.0;

static ASKED: Mutex<bool> = Mutex::new(false);
static WAKE: Condvar = Condvar::new();

pub(super) fn start() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        if let Err(error) = std::thread::Builder::new().name("larp-perf-overlay".into()).spawn(run) {
            tracing::warn!(%error, "performance overlay: no sampling thread, the panel stays empty");
        }
    });
}

pub(super) fn wake() {
    *ASKED.lock().unwrap_or_else(PoisonError::into_inner) = true;
    WAKE.notify_one();
}

fn wait(open: bool) {
    let asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
    let mut asked = if open {
        WAKE.wait_timeout_while(asked, REFRESH, |asked| !*asked).unwrap_or_else(PoisonError::into_inner).0
    } else {
        WAKE.wait_while(asked, |asked| !*asked).unwrap_or_else(PoisonError::into_inner)
    };
    *asked = false;
}

fn run() {
    let mut sampler: Option<Sampler> = None;
    loop {
        let toggles = TOGGLES.load(Ordering::Acquire);
        if Size::of(toggles) == Size::Off {
            sampler = None;
            wait(false);
            continue;
        }
        let now = Instant::now();
        let current = match sampler.take() {
            Some(mut s) if same_session(s.toggles, toggles) => {
                s.toggles = toggles;
                s
            }
            _ => Sampler::new(toggles, RING.written()),
        };
        let s = sampler.insert(current);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            s.refresh(now);
            s.view(now)
        }));
        match result {
            Ok(view) if s.shown.as_ref() != Some(&view) => {
                s.shown = Some(view.clone());
                publish(toggles, view);
            }
            Ok(_) => {}
            Err(_) => tracing::warn!("performance overlay: sampling panicked"),
        }
        wait(true);
    }
}

#[derive(Clone, Copy, Default)]
struct FrameGen {
    each: u32,
    xess: Option<u32>,
    running: Option<crate::dlssfg::Generator>,
}

impl FrameGen {
    fn now() -> Self {
        Self {
            each: crate::dlssfg::generated_each(),
            xess: crate::xefg::status().map(|(_, shown_each)| shown_each),
            running: crate::dlssfg::running(),
        }
    }

    fn on(self) -> bool {
        self.each > 0 || self.xess.is_some()
    }

    fn backend(self) -> &'static str {
        if self.xess.is_some() {
            "XeSS"
        } else {
            self.running.map_or("", crate::dlssfg::Generator::name)
        }
    }
}

/// Adapted from recompdev/tequila v0.3.0 (49973e7, GPL-3.0).
fn frame_generation(backend: &str, presented: f64, title: f64) -> Option<FrameGeneration> {
    if !(title.is_finite() && presented.is_finite() && title > 0.0 && presented > 0.0) {
        return None;
    }
    let ratio = presented / title;
    (ratio >= FG_PAUSED_BELOW).then(|| FrameGeneration {
        backend: backend.into(),
        ratio: ratio.min(MOST_RATIO) as f32,
        fps: presented.min(MOST_FPS) as f32,
    })
}

struct Sampler {
    toggles: u32,
    read: u64,
    times: VecDeque<f32>,
    times_ms: f64,
    minute: VecDeque<f32>,
    minute_ms: f64,
    scratch: Vec<f32>,
    presents: VecDeque<(Instant, u64)>,
    cpu: CpuSampler,
    refusals: Option<(Instant, u64)>,
    shown: Option<PerfView>,
}

impl Sampler {
    fn new(toggles: u32, read: u64) -> Self {
        Self {
            toggles,
            read,
            times: VecDeque::with_capacity(GRAPH_MAX + 1),
            times_ms: 0.0,
            minute: VecDeque::new(),
            minute_ms: 0.0,
            scratch: Vec::new(),
            presents: VecDeque::with_capacity(PRESENT_SAMPLES + 1),
            cpu: CpuSampler::default(),
            refusals: None,
            shown: None,
        }
    }

    fn refresh(&mut self, now: Instant) {
        for ms in RING.drain(&mut self.read) {
            self.record(ms);
        }
        self.presents.push_back((now, PRESENTS.load(Ordering::Relaxed)));
        if self.presents.len() > PRESENT_SAMPLES {
            self.presents.pop_front();
        }
    }

    fn record(&mut self, ms: f32) {
        self.times.push_back(ms);
        self.times_ms += f64::from(ms);
        while self.times.len() > GRAPH_MAX
            || (self.times.len() > 1 && self.times_ms - f64::from(self.times[0]) >= GRAPH_OVER_MS)
        {
            self.times_ms -= f64::from(self.times.pop_front().unwrap_or(0.0));
        }
        self.minute.push_back(ms);
        self.minute_ms += f64::from(ms);
        while self.minute.len() > 1 && self.minute_ms - f64::from(self.minute[0]) >= LOWS_OVER_MS {
            self.minute_ms -= f64::from(self.minute.pop_front().unwrap_or(0.0));
        }
    }

    fn rate(&self) -> Option<(f64, f32)> {
        let mut n = 0u32;
        let mut sum = 0.0f32;
        for &ms in self.minute.iter().rev() {
            if sum >= RATE_OVER_MS {
                break;
            }
            n += 1;
            sum += ms;
        }
        (sum > 0.0).then(|| (f64::from(n) * 1000.0 / f64::from(sum), sum / n as f32))
    }

    fn generated(&self, fg: FrameGen, title: f64) -> Option<FrameGeneration> {
        let &(t0, c0) = self.presents.front()?;
        let &(t1, c1) = self.presents.back()?;
        if !fg.on() || t1 <= t0 {
            return None;
        }
        let rate = c1.saturating_sub(c0) as f64 / t1.duration_since(t0).as_secs_f64();
        frame_generation(fg.backend(), rate * f64::from(fg.xess.unwrap_or(1)), title)
    }

    fn view(&mut self, now: Instant) -> PerfView {
        let mut view = self.view_with(FrameGen::now(), advisor::latest());
        if Size::of(self.toggles) == Size::Full {
            view.full = Some(Box::new(self.full(now)));
        }
        view
    }

    fn view_with(&mut self, fg: FrameGen, diagnosis: Option<advisor::Diagnosis>) -> PerfView {
        let full = Size::of(self.toggles) == Size::Full;
        let rate = self.rate();
        PerfView {
            version: overlay::version().into(),
            fps: rate.map(|(fps, _)| fps as f32),
            frame_ms: rate.map(|(_, ms)| ms),
            frames_ms: self.times.iter().copied().collect(),
            frame_generation: rate.and_then(|(fps, _)| self.generated(fg, fps)),
            render: crate::dlss::dispatch_sizes().map(|[rw, rh, ow, oh]| ([rw, rh], [ow, oh])),
            lows: super::frame_lows(self.minute.iter().copied(), &mut self.scratch),
            limiter: diagnosis.filter(|d| full || d.is_memory()).and_then(|d| d.limiter()),
            full: full.then(Box::default),
        }
    }

    fn full(&mut self, now: Instant) -> Full {
        let copied = f32::from_bits(COPIED.load(Ordering::Relaxed));
        let groups = crate::host::host().and_then(|h| h.video_memory_groups());
        Full {
            queue_busy: super::gpu_busy(),
            copied_mb: copied.is_finite().then_some(copied),
            cpu: self.cpu.sample(now),
            ram: crate::host::private_resident(),
            ram_total: physical_ram(),
            vram: groups.map(|[local, _]| super::vram(local)),
            shared: groups.and_then(|[_, [budget, used, ..]]| (used >= SHARED_SHOWN_FROM).then_some((used, budget))),
            textures: Some(self.textures(now)),
            frame_warp: crate::framewarp::overlay_stats().map(frame_warp),
            pipelines: pipelines(crate::pipeline::host_counts()),
        }
    }

    fn textures(&mut self, now: Instant) -> Textures {
        let pressure = crate::cardmem::pressure_level();
        let pool = crate::pager::pressure_sample().map(|(for_budget, for_space, used, budget)| {
            let refused = for_budget.saturating_add(for_space);
            let refused_per_second = self.refusals.replace((now, refused))
                .and_then(|(at, before)| per_second(refused.saturating_sub(before), now.duration_since(at)));
            StreamPool { used, budget, refused_per_second }
        });
        Textures {
            pressure,
            most_pressure: crate::cardmem::MOST_PRESSURE,
            thinned_far_to_near: std::array::from_fn(|band| crate::cardmem::levels_below(pressure, band as u32)),
            detail_drop: crate::cardmem::texture_drop(),
            pool,
        }
    }
}

fn per_second(count: u64, over: Duration) -> Option<f32> {
    let seconds = over.as_secs_f64();
    (seconds > 0.0).then(|| (count as f64 / seconds) as f32)
}

fn physical_ram() -> u64 {
    static TOTAL: OnceLock<u64> = OnceLock::new();
    *TOTAL.get_or_init(|| {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        // SAFETY: status is writable and its length is set for this query.
        if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 { status.ullTotalPhys } else { 0 }
    })
}

fn pipelines([made, loaded, making, waiting]: [u64; 4]) -> Pipelines {
    Pipelines { ready: made + loaded, making, queued: waiting.saturating_sub(making) }
}

fn frame_warp(fw: crate::framewarp::OverlayStats) -> FrameWarp {
    use crate::framewarp::WarpState;
    let (text, problem) = match fw.state {
        WarpState::Ready => ("Ready", false),
        WarpState::MissingDll => ("Missing Frame Warp library", true),
        WarpState::NgxFailed => ("NVIDIA feature failed", true),
        WarpState::BlockedByFg if !fw.with_fg => ("Off with frame generation", false),
        WarpState::BlockedByFg => ("Incompatible frame generation", true),
        WarpState::FieldRefused => ("Warp rejected", true),
        WarpState::Stretched => ("Off while stretched", false),
        WarpState::CalibratingMouse => ("Calibrating mouse", false),
        WarpState::Active => return FrameWarp::Active {
            input_age_ms: fw.age_ms,
            gpu_ms: fw.gpu_us as f32 / MICROS_PER_MS,
            degrees: fw.warp_deg,
        },
    };
    FrameWarp::Note { text: text.into(), problem }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dlssfg::Generator;
    use crate::framewarp::{OverlayStats, WarpState};
    use crate::overlay::advisor::{Diagnosis, VramFix};
    use larp_overlay::perf::Lows;

    #[test]
    fn graph_retains_twelve_seconds_across_rates() {
        for fps in [60usize, 120] {
            let mut s = Sampler::new(Size::Simple as u32, 0);
            s.record(41.7);
            for _ in 0..14 * fps {
                s.record(1000.0 / fps as f32);
            }
            assert!(s.times.len().abs_diff(12 * fps) <= 1);
            assert!(s.times_ms >= GRAPH_OVER_MS && s.times_ms - f64::from(s.times[0]) < GRAPH_OVER_MS);
            assert!(!s.times.contains(&41.7));
            assert_eq!(s.minute.front(), Some(&41.7));
            let frames = s.view_with(FrameGen::default(), None).frames_ms;
            assert_eq!(s.times, frames);
        }
    }

    #[test]
    fn graph_caps_fast_frames_and_keeps_a_single_long_stall() {
        let mut s = Sampler::new(Size::Simple as u32, 0);
        s.record(9.0);
        for _ in 0..GRAPH_MAX {
            s.record(1.0);
        }
        assert_eq!(s.times.len(), GRAPH_MAX);
        assert_eq!(s.times_ms, GRAPH_MAX as f64);
        s.record(13_000.0);
        assert_eq!(s.times, [13_000.0]);
        assert_eq!(s.times_ms, 13_000.0);
        assert_eq!(s.minute.len(), GRAPH_MAX + 2);
    }

    #[test]
    fn windows_recover_after_an_overnight_suspend() {
        let mut s = Sampler::new(Size::Simple as u32, 0);
        s.record(16.5);
        s.record(12.0 * 60.0 * 60.0 * 1000.0);
        for _ in 0..4_800 {
            s.record(12.5);
        }
        assert_eq!(s.times.len(), 960);
        assert_eq!(s.times_ms, GRAPH_OVER_MS);
        assert_eq!(s.minute.len(), 4_800);
        assert_eq!(s.minute_ms, LOWS_OVER_MS);
    }

    #[test]
    fn headline_uses_a_second_independently_of_the_graph() {
        let mut s = Sampler::new(Size::Simple as u32, 0);
        let fg = FrameGen::default();
        let view = s.view_with(fg, None);
        assert_eq!((view.fps, view.frame_ms, view.lows), (None, None, None));
        s.minute.extend([20.0, 30.0]);
        let view = s.view_with(fg, None);
        assert_eq!((view.fps, view.frame_ms), (Some(40.0), Some(25.0)));
        s.minute = VecDeque::from([100.0]);
        s.minute.extend([10.0; 40]);
        s.minute.extend([5.0; 120]);
        let view = s.view_with(fg, None);
        assert_eq!((view.fps, view.frame_ms), (Some(160.0), Some(6.25)));
        assert_eq!(view.lows, Some(Lows { one_percent_ms: 55.0, tenth_percent_ms: 100.0, longest_ms: 100.0 }));
        assert!(view.full.is_none());
        s.times.extend((1..=120).map(|n| n as f32));
        let compact = s.view_with(fg, None);
        assert_eq!(compact.frames_ms, (1..=120).map(|n| n as f32).collect::<Vec<_>>());
        s.toggles = Size::Full as u32;
        let expanded = s.view_with(fg, None);
        assert!(expanded.full.is_some());
        assert_eq!(expanded.lows, view.lows);
        assert_eq!(expanded.frames_ms, compact.frames_ms);
    }

    #[test]
    fn both_sizes_estimate_generation_from_presents_and_keep_game_lows() {
        let at = Instant::now();
        let off = FrameGen::default();
        let dlss = FrameGen { each: 1, running: Some(Generator::Dlss), ..off };
        let fsr = FrameGen { each: 1, running: Some(Generator::Fsr), ..off };
        let xess = FrameGen { xess: Some(2), ..dlss };
        for size in [Size::Simple, Size::Full] {
            let mut s = Sampler::new(size as u32, 0);
            s.minute.extend([10.0; 100]);
            s.presents.push_back((at, 1000));
            assert!(s.view_with(dlss, None).frame_generation.is_none());
            s.presents.push_back((at + Duration::from_secs(1), 1200));
            let plain = s.view_with(off, None);
            assert!(plain.frame_generation.is_none());
            assert!(s.view_with(FrameGen { each: 0, ..dlss }, None).frame_generation.is_none());
            for (fg, backend) in [(dlss, "DLSS"), (fsr, "FSR"), (FrameGen { each: 1, ..off }, "")] {
                let view = s.view_with(fg, None);
                assert_eq!(view.lows, plain.lows);
                assert_eq!(view.fps, Some(100.0));
                assert_eq!(view.frame_generation, Some(FrameGeneration {
                    backend: backend.into(), fps: 200.0, ratio: 2.0,
                }));
            }
            s.presents[1].1 = 1100;
            let paused = s.view_with(dlss, None);
            assert_eq!(paused.lows, plain.lows);
            assert!(paused.frame_generation.is_none());
            assert_eq!(s.view_with(xess, None).frame_generation, Some(FrameGeneration {
                backend: "XeSS".into(), fps: 200.0, ratio: 2.0,
            }));
        }
    }

    #[test]
    fn generation_omits_paused_and_invalid_windows_and_bounds_outliers() {
        let estimate = |shown, game| frame_generation("DLSS", shown, game).map(|fg| (fg.ratio, fg.fps));
        for (shown, game) in [(109.0, 100.0), (1.0, 0.0), (0.0, 1.0), (f64::NAN, 1.0), (1.0, f64::INFINITY)] {
            assert_eq!(estimate(shown, game), None);
        }
        assert_eq!(estimate(110.0, 100.0), Some((1.1, 110.0)));
        assert_eq!(estimate(1e9, 1e-3), Some((9.9, 9999.0)));
    }

    #[test]
    fn compact_only_shows_memory_problems() {
        let mut s = Sampler::new(Size::Simple as u32, 0);
        let cap = Diagnosis::FrameCap { cap: 60 };
        let fg = FrameGen::default();
        assert!(s.view_with(fg, Some(cap)).limiter.is_none());
        for memory in [
            Diagnosis::VramFull { usage: None, fix: VramFix::TextureDetail },
            Diagnosis::LowMemory { left: 1 << 30, shared: false },
        ] {
            assert!(s.view_with(fg, Some(memory)).limiter.unwrap().urgent);
        }
        s.toggles = Size::Full as u32;
        assert_eq!(s.view_with(fg, Some(cap)).limiter, cap.limiter());
        assert!(s.view_with(fg, Some(Diagnosis::Measuring)).limiter.is_none());
    }

    #[test]
    fn refusals_become_a_rate_over_the_time_between_samples() {
        assert_eq!(per_second(1234, Duration::from_secs(1)), Some(1234.0));
        assert_eq!(per_second(600, Duration::from_millis(500)), Some(1200.0));
        assert_eq!(per_second(5, Duration::ZERO), None);
    }

    #[test]
    fn pipeline_queue_excludes_work_already_in_progress() {
        assert_eq!(pipelines([4, 10, 2, 42]), Pipelines { ready: 14, making: 2, queued: 40 });
        assert_eq!(pipelines([0, 0, 2, 1]).queued, 0);
    }

    #[test]
    fn only_active_warp_has_metrics_and_only_an_uncalibrated_mouse_is_learning() {
        let stats = OverlayStats {
            state: WarpState::Active, with_fg: true, gpu_us: 120, age_ms: 21.6, warp_deg: 1.4,
        };
        assert_eq!(frame_warp(stats), FrameWarp::Active { input_age_ms: 21.6, gpu_ms: 0.12, degrees: 1.4 });
        for (state, problem) in [
            (WarpState::Ready, false),
            (WarpState::MissingDll, true),
            (WarpState::NgxFailed, true),
            (WarpState::BlockedByFg, true),
            (WarpState::FieldRefused, true),
            (WarpState::Stretched, false),
            (WarpState::CalibratingMouse, false),
        ] {
            let FrameWarp::Note { text, problem: flagged } = frame_warp(OverlayStats { state, ..stats }) else {
                panic!("unexpected metrics for {state:?}");
            };
            assert_eq!(flagged, problem);
            assert_eq!(text.contains("Calibrating"), state == WarpState::CalibratingMouse);
            assert_eq!(text == "Ready", state == WarpState::Ready);
        }
        let disabled = OverlayStats { state: WarpState::BlockedByFg, with_fg: false, ..stats };
        assert!(matches!(frame_warp(disabled), FrameWarp::Note { problem: false, .. }));
    }
}
