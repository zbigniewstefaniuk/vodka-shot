use super::figures::{self, Figure, MemoryUnit};
use super::{Cpu, FrameGeneration, FrameWarp, Full, Lows, PerfView, Pipelines, Textures};
use crate::text::{self, Face, TextStyle};
use crate::{Limiter, Pool, Rect, Size, Vram, count};

pub(super) const PAD: f32 = 16.0;
pub(super) const ROW: f32 = 19.0;
pub(super) const CAPTION: f32 = 6.0 + ROW;
pub(super) const LABEL: TextStyle = TextStyle::new(Face::Regular, 14.0);
pub(super) const VALUE: TextStyle = TextStyle::new(Face::SemiBold, 14.0);
pub(super) const SMALL: TextStyle = TextStyle::new(Face::Regular, 12.5);
pub(super) const SECTION: TextStyle = TextStyle::new(Face::Bold, 12.5);
pub(super) const TITLE: TextStyle = TextStyle::new(Face::Bold, 15.0);
pub(super) const UNIT_WIDTH: f32 = 26.0;
pub(super) const UNIT_GAP: f32 = 4.0;
pub(super) const LABEL_WIDTH: f32 = 112.0;
pub(super) const VALUE_WIDTH: f32 = 64.0;
pub(super) const SECTION_RULE: f32 = 7.0;
pub(super) const CORE_BAR: f32 = 20.0;
pub(super) const BAND_HEADER: f32 = 14.0;
pub(super) const LOWS_HEADER: f32 = 14.0;
pub(super) const LOWS_MS_WIDTH: f32 = 64.0;
pub(super) const MEMORY_BAR: f32 = 9.0;
pub(super) const POOL_SWATCH: f32 = 9.0;
pub(super) const POOL_NAME_X: f32 = 15.0;
pub(super) const BUSY_FROM: f32 = 90.0;
const COMPACT_WIDTH: f32 = 280.0;
const COLUMN_WIDTH: f32 = 292.0;
const COLUMN_GAP: f32 = 24.0;
pub(super) const FULL_WIDTH: f32 = 2.0 * PAD + 2.0 * COLUMN_WIDTH + COLUMN_GAP;
const HEADER_GAP: f32 = 12.0;
const SECTION_GAP: f32 = 12.0;
const LINE_GAP: f32 = 1.0;
const METER_GAP: f32 = 3.0;
const BLOCK_GAP: f32 = 9.0;
const RATE_HEIGHT: f32 = 40.0;
const FULL_GRAPH: f32 = CAPTION + 80.0;
const COMPACT_GRAPH: f32 = CAPTION + 38.0;
const CORE_ROW: f32 = CORE_BAR + 16.0;
const BOTTOM_PAD: f32 = 14.0;
const COMPACT_BOTTOM_PAD: f32 = 12.0;
const POOL_FULL_FROM: f32 = 90.0;
const THREADS_CAPTION: &str = "Busiest threads, of one core";

pub(super) struct Layout<'a> {
    pub size: Size,
    pub blocks: Vec<(Rect, Block<'a>)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Side {
    Real(f32),
    FrameMs(f32),
    Nothing,
}

pub(super) enum Block<'a> {
    Header(&'a str),
    Rate { displayed: f32, side: Side },
    Resolution(Option<([u32; 2], [u32; 2])>, Option<&'a FrameGeneration>),
    Graph(&'a PerfView),
    Lows(Lows),
    Limiter { heading: Vec<String>, tip: Vec<String>, urgent: bool },
    Section { title: &'static str, figure: Option<Figure>, note: String, rule: bool },
    Meter { label: &'a str, figure: Figure, fraction: Option<f32> },
    Line { label: &'a str, figure: Figure },
    Caption(&'static str),
    Cores(&'a [f32]),
    Bands([u32; 4]),
    MemoryBar(&'a Vram),
    Pool { pool: &'a Pool, figure: Figure, share: Option<f32> },
}

struct Stack<'a> {
    x: f32,
    width: f32,
    y: f32,
    blocks: Vec<(Rect, Block<'a>)>,
}

impl<'a> Stack<'a> {
    fn new(x: f32, width: f32, y: f32) -> Self {
        Self { x, width, y, blocks: Vec::with_capacity(32) }
    }

    fn push(&mut self, gap: f32, height: f32, block: Block<'a>) {
        self.push_at(gap, height, block, self.x, self.width);
    }

    fn push_at(&mut self, gap: f32, height: f32, block: Block<'a>, x: f32, width: f32) {
        let rect = Rect::new(x, self.y + gap, width, height);
        self.y = rect.bottom();
        self.blocks.push((rect, block));
    }

    fn after_meter(&self) -> bool {
        matches!(self.blocks.last(), Some((_, Block::Meter { .. })))
    }

    fn meter(&mut self, label: &'a str, figure: Figure, fraction: Option<f32>) {
        let gap = if self.after_meter() { METER_GAP } else { LINE_GAP + METER_GAP };
        self.push(gap, ROW, Block::Meter { label, figure, fraction });
    }

    fn line(&mut self, label: &'a str, figure: Figure) {
        self.push(LINE_GAP, ROW, Block::Line { label, figure });
    }

    fn section(&mut self, title: &'static str, figure: Option<Figure>, note: String) {
        let rule = !self.blocks.is_empty();
        let (gap, height) = if rule { (SECTION_GAP, SECTION_RULE + ROW) } else { (0.0, ROW) };
        self.push(gap, height, Block::Section { title, figure, note, rule });
    }

    fn rate(&mut self, view: &'a PerfView) {
        let fg = view.frame_generation.as_ref();
        if let Some(displayed) = fg.map(|f| f.fps).or(view.fps) {
            let side = match (fg, view.fps, view.frame_ms) {
                (Some(_), Some(real), _) => Side::Real(real),
                (None, _, Some(ms)) => Side::FrameMs(ms),
                _ => Side::Nothing,
            };
            self.push(8.0, RATE_HEIGHT, Block::Rate { displayed, side });
        }
        if view.render.is_some() || fg.is_some() {
            self.push(BLOCK_GAP, ROW, Block::Resolution(view.render, fg));
        }
    }

    fn processor(&mut self, cpu: &'a Cpu) {
        let note = if cpu.cores.is_empty() { String::new() } else { format!("{} processors", cpu.cores.len()) };
        self.section("PROCESSOR", None, note);
        self.meter("Game", busy(cpu.own), Some(cpu.own / 100.0));
        self.meter("Whole PC", busy(cpu.pc), Some(cpu.pc / 100.0));
        if !cpu.cores.is_empty() {
            self.push(METER_GAP + 1.0, CORE_ROW, Block::Cores(&cpu.cores));
        }
        if !cpu.threads.is_empty() {
            self.push(METER_GAP, ROW, Block::Caption(THREADS_CAPTION));
            for thread in &cpu.threads {
                self.meter(&thread.name, busy(thread.percent), Some(thread.percent / 100.0));
            }
        }
    }

    fn graphics_card(&mut self, full: &'a Full) {
        self.section("GRAPHICS CARD", None, String::new());
        if let Some(percent) = full.queue_busy {
            self.meter("Queue busy", figures::percent(percent), Some(percent / 100.0));
        }
        if let Some(mb) = full.copied_mb.filter(|mb| mb.is_finite()) {
            self.line("Copied per frame", Figure::new(format!("{mb:.2}"), "MB"));
        }
        self.pipelines(full.pipelines);
        if let Some(warp) = &full.frame_warp {
            self.warp(warp);
        }
    }

    fn pipelines(&mut self, p: Pipelines) {
        self.line("Pipelines ready", Figure::text(count(p.ready)));
        if p.making > 0 || p.queued > 0 {
            self.line("In progress", Figure::text(format!("{} + {} queued", count(p.making), count(p.queued))));
        }
    }

    fn warp(&mut self, warp: &'a FrameWarp) {
        const LABEL_TEXT: &str = "Frame Warp";
        match warp {
            FrameWarp::Note { text, problem } => {
                let room = self.width - UNIT_WIDTH - UNIT_GAP;
                if text::measure(text, VALUE) + text::measure(LABEL_TEXT, LABEL) + 10.0 <= room {
                    self.line(LABEL_TEXT, Figure::text(text.clone()).warn(*problem));
                } else {
                    self.line(LABEL_TEXT, Figure::text(""));
                    for line in text::wrap(text, VALUE, room, 2) {
                        self.line("", Figure::text(line).warn(*problem));
                    }
                }
            }
            FrameWarp::Active { input_age_ms, gpu_ms, degrees } => {
                self.line(LABEL_TEXT, Figure::new(figures::tenths(*degrees), "°"));
                self.line("Input age", Figure::new(figures::milliseconds(*input_age_ms), "ms"));
                self.line("Warp GPU time", Figure::new(format!("{gpu_ms:.2}"), "ms"));
            }
        }
    }

    fn card_memory(&mut self, vram: &'a Vram) {
        let limit = vram.target.filter(|&n| n > 0).unwrap_or(vram.budget);
        let unit = MemoryUnit::for_bytes(vram.used.max(limit));
        let used = unit.figure(vram.used).warn(limit > 0 && vram.used > limit);
        let note = match (limit, vram.target.is_some_and(|n| n > 0)) {
            (0, _) => format!(" {} used", unit.label()),
            (_, true) => format!(" of {} {} target", unit.amount(limit), unit.label()),
            (_, false) => format!(" of {} {} budget", unit.amount(limit), unit.label()),
        };
        self.section("CARD MEMORY", Some(used), note);
        self.push(5.0, MEMORY_BAR, Block::MemoryBar(vram));
        let mut gap = 6.0;
        for pool in &vram.pools {
            let share = figures::share(pool.bytes, vram.used.max(1));
            self.push(gap, ROW, Block::Pool { pool, figure: unit.figure(pool.bytes), share });
            gap = LINE_GAP;
        }
        if vram.budget > 0 && vram.target.is_some_and(|target| target > 0 && target != vram.budget) {
            self.line("Windows budget", unit.figure(vram.budget).warn(vram.used > vram.budget));
        }
    }

    fn shared(&mut self, (used, budget): (u64, u64)) {
        self.line("Shared, in PC memory", figures::memory(used).warn(budget > 0 && used >= budget));
    }

    fn textures(&mut self, t: &Textures) {
        self.section("TEXTURES", None, String::new());
        let pressure = Figure::text(format!("{} of {}", t.pressure, t.most_pressure)).warn(t.pressure > 0);
        self.line("Streaming pressure", pressure);
        self.push(LINE_GAP, BAND_HEADER + ROW, Block::Bands(t.thinned_far_to_near));
        self.line("Texture detail (F10)", Figure::text(figures::levels_down(t.detail_drop)));
        let Some(pool) = t.pool else { return };
        let fraction = figures::share(pool.used, pool.budget);
        let percent = fraction.map_or_else(|| Figure::new(figures::MISSING.into(), "%"), figures::percent);
        let full = fraction.is_some_and(|f| f >= POOL_FULL_FROM);
        self.meter("Title's pool", percent.warn(full), fraction.map(|f| f / 100.0));
        let unit = MemoryUnit::for_bytes(pool.used.max(pool.budget));
        let held = format!("{} / {}", unit.amount(pool.used), unit.amount(pool.budget));
        self.line("Held / budget", Figure::new(held, unit.label()));
        if let Some(per_second) = pool.refused_per_second.filter(|r| r.is_finite() && *r >= 0.0) {
            let refused = Figure::new(count(per_second.round() as u64), "/s").warn(per_second >= 0.5);
            self.line("Loads refused", refused);
        }
    }

    fn pc_memory(&mut self, full: &Full) {
        self.section("PC MEMORY", None, String::new());
        let fraction = (full.ram_total > 0).then(|| full.ram as f32 / full.ram_total as f32);
        self.meter("Game", figures::memory(full.ram), fraction);
        if full.ram_total > 0 {
            self.line("Installed", figures::memory(full.ram_total));
        }
    }
}

fn busy(percent: f32) -> Figure {
    figures::percent(percent).warn(percent >= BUSY_FROM)
}

fn limiter_block(limit: &Limiter, width: f32) -> (f32, Block<'static>) {
    let text_width = width - 2.0 * PAD;
    let headline = match &limit.figure {
        Some(figure) => format!("{}, {figure}", limit.headline),
        None => limit.headline.clone(),
    };
    let heading = text::wrap(&headline, TITLE, text_width, 2);
    let tip = limit.tip.as_deref().filter(|s| !s.is_empty())
        .map(|s| wrap_tip(s, text_width)).unwrap_or_default();
    let height = 9.0 + ROW * (heading.len() + tip.len()) as f32 + 10.0;
    (height, Block::Limiter { heading, tip, urgent: limit.urgent })
}

impl<'a> Layout<'a> {
    pub fn new(view: &'a PerfView) -> Self {
        match view.full.as_deref() {
            Some(full) => Self::full(view, full),
            None => Self::compact(view),
        }
    }

    fn compact(view: &'a PerfView) -> Self {
        let mut stack = Stack::new(PAD, COMPACT_WIDTH - 2.0 * PAD, 0.0);
        stack.push(HEADER_GAP, ROW, Block::Header(&view.version));
        stack.rate(view);
        if let Some(limit) = &view.limiter {
            let (height, block) = limiter_block(limit, COMPACT_WIDTH);
            stack.push_at(10.0, height, block, 0.0, COMPACT_WIDTH);
        }
        let height = if view.frames_ms.is_empty() {
            stack.y + COMPACT_BOTTOM_PAD
        } else {
            let gap = if view.limiter.is_some() { 0.0 } else { 10.0 };
            stack.push_at(gap, COMPACT_GRAPH, Block::Graph(view), 0.0, COMPACT_WIDTH);
            stack.y
        };
        Self { size: Size::new(COMPACT_WIDTH, height), blocks: stack.blocks }
    }

    fn full(view: &'a PerfView, full: &'a Full) -> Self {
        let mut header = Stack::new(PAD, FULL_WIDTH - 2.0 * PAD, 0.0);
        header.push(HEADER_GAP, ROW, Block::Header(&view.version));
        let top = header.y;

        let mut left = Stack::new(PAD, COLUMN_WIDTH, top);
        left.rate(view);
        if !view.frames_ms.is_empty() {
            left.push_at(10.0, FULL_GRAPH, Block::Graph(view), 0.0, 2.0 * PAD + COLUMN_WIDTH);
        }
        if let Some(lows) = view.lows {
            left.push(BLOCK_GAP, LOWS_HEADER + 3.0 * ROW, Block::Lows(lows));
        }
        if let Some(cpu) = &full.cpu {
            left.processor(cpu);
        }
        left.pc_memory(full);

        let mut right = Stack::new(PAD + COLUMN_WIDTH + COLUMN_GAP, COLUMN_WIDTH, top + 8.0);
        if let Some(vram) = &full.vram {
            right.card_memory(vram);
        }
        if let Some(shared) = full.shared.filter(|&(used, _)| used > 0) {
            right.shared(shared);
        }
        if let Some(textures) = &full.textures {
            right.textures(textures);
        }
        right.graphics_card(full);

        let bottom = left.y.max(right.y);
        let mut blocks = header.blocks;
        blocks.append(&mut left.blocks);
        blocks.append(&mut right.blocks);
        let height = match &view.limiter {
            Some(limit) => {
                let (height, block) = limiter_block(limit, FULL_WIDTH);
                let rect = Rect::new(0.0, bottom + SECTION_GAP, FULL_WIDTH, height);
                blocks.push((rect, block));
                rect.bottom()
            }
            None => bottom + BOTTOM_PAD,
        };
        Self { size: Size::new(FULL_WIDTH, height), blocks }
    }
}

fn wrap_tip(tip: &str, width: f32) -> Vec<String> {
    let lines = text::wrap(tip, LABEL, width, 3);
    if lines.len() != 2 {
        return lines;
    }
    let mut best = width;
    let mut split = None;
    for (i, _) in tip.match_indices(' ') {
        let left = text::measure(&tip[..i], LABEL);
        if left > width {
            break;
        }
        let longest = left.max(text::measure(&tip[i + 1..], LABEL));
        if longest < best {
            best = longest;
            split = Some(i);
        }
    }
    match split {
        Some(i) => vec![tip[..i].to_owned(), tip[i + 1..].to_owned()],
        None => lines,
    }
}
