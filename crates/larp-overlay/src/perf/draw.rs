use super::figures::{self, Figure};
use super::layout::{
    BAND_HEADER, BUSY_FROM, Block, CORE_BAR, LABEL, LABEL_WIDTH, LOWS_HEADER, LOWS_MS_WIDTH, Layout, POOL_NAME_X,
    POOL_SWATCH, ROW, SECTION, SECTION_RULE, SMALL, Side, TITLE, UNIT_GAP, UNIT_WIDTH, VALUE, VALUE_WIDTH,
};
use super::{FrameGeneration, Lows, Vram, graph};
use crate::text::{Face, TextStyle, baseline, fit, measure};
use crate::{Canvas, Picture, Point, Pool, Rect, Rgb, Theme, widgets};

const LABEL_LIFT: f32 = 0.35;
const CORNER: f32 = 10.0;
const METER_HEIGHT: f32 = 5.0;
const METER_TO_VALUE: f32 = 6.0;
const LABEL_TO_VALUE: f32 = 10.0;
const BAND_WIDTH: f32 = 30.0;
const BAND_GAP: f32 = 4.0;
const BAND_RADIUS: f32 = 3.0;
const BANDS: f32 = 4.0;
const CORE_GAP: f32 = 4.0;
const CORE_GAP_MANY: f32 = 1.0;
const CORE_GAP_MANY_FROM: usize = 17;
const CORE_RADIUS: f32 = 2.0;
const CORE_WIDEST_LABEL: &str = "100";
const MEMORY_RADIUS: f32 = 3.0;
const SEGMENT_GAP: f32 = 1.0;
const MARK_WIDTH: f32 = 3.0;
const MARK_EXTRA: f32 = 3.0;
const MARK_RADIUS: f32 = 2.0;
const SWATCH_RADIUS: f32 = 2.0;
const SHARE_TO_VALUE: f32 = 10.0;
const NAME_TO_SHARE: f32 = 6.0;

pub(super) fn label_ink(t: &Theme) -> Rgb {
    t.muted.mix(t.fg, LABEL_LIFT)
}

fn value_right(r: Rect) -> f32 {
    r.right() - UNIT_WIDTH - UNIT_GAP
}

impl Layout<'_> {
    pub fn draw(self, t: &Theme, scale: f32, opacity: u32) -> Picture {
        let mut canvas = Canvas::panel(self.size, scale, t.bg, opacity);
        for (r, block) in self.blocks {
            let y = r.center().y;
            match block {
                Block::Header(version) => {
                    widgets::logo(&mut canvas, t, Point::new(r.x, r.y), ROW);
                    let brand = TextStyle::new(Face::ItalicBlack, 15.0);
                    let end = left(&mut canvas, r.x + ROW + 7.0, y, "VODKA", brand, t.fg);
                    let version = fit(version, VALUE, r.right() - end - 10.0);
                    right(&mut canvas, r.right(), y, &version, VALUE, t.muted);
                }
                Block::Rate { displayed, side } => rate(&mut canvas, t, r, displayed, side),
                Block::Resolution(render, fg) => resolution(&mut canvas, t, r, render, fg),
                Block::Graph(view) => graph::draw(&mut canvas, t, r, view),
                Block::Lows(lows) => lows_table(&mut canvas, t, r, lows),
                Block::Limiter { heading, tip, urgent } => {
                    canvas.surface(r, 0.0, t.surface);
                    let x = r.x + super::layout::PAD;
                    let mut middle = r.y + 9.0 + ROW / 2.0;
                    for line in heading {
                        left(&mut canvas, x, middle, &line, TITLE, if urgent { t.warn } else { t.fg });
                        middle += ROW;
                    }
                    for line in tip {
                        left(&mut canvas, x, middle, &line, LABEL, label_ink(t));
                        middle += ROW;
                    }
                }
                Block::Section { title, figure, note, rule } => section(&mut canvas, t, r, title, figure, &note, rule),
                Block::Meter { label, figure, fraction } => meter(&mut canvas, t, r, label, &figure, fraction),
                Block::Line { label, figure } => line(&mut canvas, t, r, label, &figure),
                Block::Caption(text) => {
                    left(&mut canvas, r.x, y, text, SMALL, t.muted);
                }
                Block::Cores(cores) => cores_row(&mut canvas, t, r, cores),
                Block::Bands(levels) => bands(&mut canvas, t, r, levels),
                Block::MemoryBar(vram) => memory_bar(&mut canvas, t, r, vram),
                Block::Pool { pool, figure, share } => pool_row(&mut canvas, t, r, pool, &figure, share),
            }
        }
        canvas.outline(Rect::new(0.0, 0.0, self.size.width, self.size.height), CORNER, 1.0, t.line);
        canvas.finish(CORNER)
    }
}

pub(super) fn left(c: &mut Canvas, x: f32, y: f32, text: &str, style: TextStyle, colour: Rgb) -> f32 {
    x + c.text(Point::new(x, baseline(y, style)), text, style, colour)
}

pub(super) fn right(c: &mut Canvas, x: f32, y: f32, text: &str, style: TextStyle, colour: Rgb) -> f32 {
    let start = x - measure(text, style);
    left(c, start, y, text, style, colour);
    start
}

fn centred(c: &mut Canvas, x: f32, y: f32, text: &str, style: TextStyle, colour: Rgb) {
    left(c, x - measure(text, style) / 2.0, y, text, style, colour);
}

fn figure_at(c: &mut Canvas, t: &Theme, r: Rect, y: f32, figure: &Figure, room: f32) -> f32 {
    if !figure.unit.is_empty() {
        left(c, r.right() - UNIT_WIDTH, y, figure.unit, SMALL, t.muted);
    }
    let colour = if figure.warn { t.warn } else { t.fg };
    right(c, value_right(r), y, &fit(&figure.value, VALUE, room.max(0.0)), VALUE, colour)
}

fn line(c: &mut Canvas, t: &Theme, r: Rect, label: &str, figure: &Figure) {
    let y = r.center().y;
    let label_width = if label.is_empty() { 0.0 } else { measure(label, LABEL).min(LABEL_WIDTH) + LABEL_TO_VALUE };
    let start = figure_at(c, t, r, y, figure, value_right(r) - r.x - label_width);
    if !label.is_empty() {
        left(c, r.x, y, &fit(label, LABEL, start - LABEL_TO_VALUE - r.x), LABEL, label_ink(t));
    }
}

fn meter(c: &mut Canvas, t: &Theme, r: Rect, label: &str, figure: &Figure, fraction: Option<f32>) {
    let y = r.center().y;
    left(c, r.x, y, &fit(label, LABEL, LABEL_WIDTH - METER_TO_VALUE), LABEL, label_ink(t));
    let bar_right = value_right(r) - VALUE_WIDTH - METER_TO_VALUE;
    let bar = Rect::new(r.x + LABEL_WIDTH, y - METER_HEIGHT / 2.0, bar_right - r.x - LABEL_WIDTH, METER_HEIGHT);
    if let Some(f) = fraction.filter(|f| f.is_finite()) {
        c.rounded(bar, METER_HEIGHT / 2.0, t.line_strong);
        let ink = if figure.warn { t.warn } else { t.fg };
        c.rounded(Rect { width: bar.width * f.clamp(0.0, 1.0), ..bar }, METER_HEIGHT / 2.0, ink);
    }
    figure_at(c, t, r, y, figure, VALUE_WIDTH);
}

fn section(c: &mut Canvas, t: &Theme, r: Rect, title: &str, figure: Option<Figure>, note: &str, rule: bool) {
    if rule {
        c.fill(Rect::new(r.x, r.y, r.width, 1.0), t.line);
    }
    let y = r.y + if rule { SECTION_RULE } else { 0.0 } + ROW / 2.0;
    let end = left(c, r.x, y, title, SECTION, t.accent);
    let room = r.right() - end - LABEL_TO_VALUE;
    let note = fit(note, LABEL, room);
    let at = right(c, r.right(), y, &note, LABEL, label_ink(t));
    if let Some(figure) = figure {
        let colour = if figure.warn { t.warn } else { t.fg };
        right(c, at, y, &fit(&figure.value, VALUE, (at - end - LABEL_TO_VALUE).max(0.0)), VALUE, colour);
    }
}

fn cores_row(c: &mut Canvas, t: &Theme, r: Rect, cores: &[f32]) {
    let bar_middle = r.y + CORE_BAR / 2.0;
    left(c, r.x, bar_middle, "Each processor", LABEL, label_ink(t));
    let count = cores.len();
    let gap = if count >= CORE_GAP_MANY_FROM { CORE_GAP_MANY } else { CORE_GAP };
    let x0 = r.x + LABEL_WIDTH;
    let width = (r.right() - x0 - gap * (count.saturating_sub(1)) as f32) / count.max(1) as f32;
    if width.is_nan() || width <= 0.0 {
        return;
    }
    let labelled = width >= measure(CORE_WIDEST_LABEL, SMALL);
    for (i, &load) in cores.iter().enumerate() {
        let x = x0 + i as f32 * (width + gap);
        let track = Rect::new(x, r.y, width, CORE_BAR);
        c.rounded(track, CORE_RADIUS, t.line_strong);
        let fraction = if load.is_finite() { (load / 100.0).clamp(0.0, 1.0) } else { 0.0 };
        let colour = if load >= BUSY_FROM { t.warn } else { t.fg };
        let filled = CORE_BAR * fraction;
        c.clipped(Rect::new(x, r.y + CORE_BAR - filled, width, filled), |c| c.rounded(track, CORE_RADIUS, colour));
        if labelled {
            let text = if load.is_finite() { format!("{:.0}", load.clamp(0.0, 100.0)) } else { figures::MISSING.into() };
            centred(c, x + width / 2.0, r.bottom() - (r.height - CORE_BAR) / 2.0, &text, SMALL, colour);
        }
    }
}

fn bands(c: &mut Canvas, t: &Theme, r: Rect, levels: [u32; 4]) {
    let x0 = r.right() - BANDS * BAND_WIDTH - (BANDS - 1.0) * BAND_GAP;
    let header = r.y + BAND_HEADER / 2.0;
    left(c, x0, header, "far", SMALL, t.muted);
    right(c, r.right(), header, "near", SMALL, t.muted);
    let y = r.y + BAND_HEADER + ROW / 2.0;
    left(c, r.x, y, &fit("Levels thinned", LABEL, x0 - r.x - LABEL_TO_VALUE), LABEL, label_ink(t));
    for (i, level) in levels.into_iter().enumerate() {
        let x = x0 + i as f32 * (BAND_WIDTH + BAND_GAP);
        let (fill, ink) = if level > 0 { (t.warn, t.on_warn) } else { (t.line_strong, t.fg) };
        c.rounded(Rect::new(x, y - ROW / 2.0 + 1.0, BAND_WIDTH, ROW - 2.0), BAND_RADIUS, fill);
        centred(c, x + BAND_WIDTH / 2.0, y, &level.to_string(), VALUE, ink);
    }
}

fn memory_bar(c: &mut Canvas, t: &Theme, r: Rect, vram: &Vram) {
    let pooled: u128 = vram.pools.iter().map(|pool| u128::from(pool.bytes)).sum();
    let scale = pooled.max(u128::from(vram.budget.max(vram.used))).max(1);
    let position = |bytes: u128| r.x + r.width * (bytes.min(scale) as f64 / scale as f64) as f32;
    c.rounded(r, MEMORY_RADIUS, t.line_strong);
    let mut start = 0u128;
    for pool in &vram.pools {
        let end = start + u128::from(pool.bytes);
        let (from, to) = (position(start), position(end) - SEGMENT_GAP);
        if to > from {
            c.clipped(Rect::new(from, r.y, to - from, r.height), |c| c.rounded(r, MEMORY_RADIUS, pool.colour));
        }
        start = end;
    }
    let limit = vram.target.filter(|&n| n > 0).unwrap_or(vram.budget);
    if limit > 0 {
        let mark = position(u128::from(limit)).min(r.right() - MARK_WIDTH);
        let marker = Rect::new(mark, r.y - MARK_EXTRA, MARK_WIDTH, r.height + 2.0 * MARK_EXTRA);
        c.rounded(marker, MARK_RADIUS, t.fg);
    }
}

fn pool_row(c: &mut Canvas, t: &Theme, r: Rect, pool: &Pool, figure: &Figure, share: Option<f32>) {
    let y = r.center().y;
    c.rounded(Rect::new(r.x, y - POOL_SWATCH / 2.0, POOL_SWATCH, POOL_SWATCH), SWATCH_RADIUS, pool.colour);
    let share_right = value_right(r) - VALUE_WIDTH + SHARE_TO_VALUE;
    figure_at(c, t, r, y, figure, VALUE_WIDTH - SHARE_TO_VALUE);
    let share_left = match share {
        Some(share) => right(c, share_right, y, &format!("{}%", figures::tenths(share)), SMALL, t.muted),
        None => share_right,
    };
    let name = fit(&pool.name, LABEL, share_left - NAME_TO_SHARE - r.x - POOL_NAME_X);
    left(c, r.x + POOL_NAME_X, y, &name, LABEL, label_ink(t));
}

fn lows_table(c: &mut Canvas, t: &Theme, r: Rect, lows: Lows) {
    let ms_right = value_right(r);
    let fps_right = ms_right - LOWS_MS_WIDTH;
    let header = r.y + LOWS_HEADER / 2.0;
    right(c, fps_right, header, "FPS", SMALL, t.muted);
    right(c, ms_right, header, "ms", SMALL, t.muted);
    let rows = [
        ("1% low", Some(lows.one_percent_ms)),
        ("0.1% low", Some(lows.tenth_percent_ms)),
        ("Longest, last minute", None),
    ];
    for (i, (label, low)) in rows.into_iter().enumerate() {
        let y = r.y + LOWS_HEADER + ROW * (i as f32 + 0.5);
        left(c, r.x, y, label, LABEL, label_ink(t));
        let ms = low.unwrap_or(lows.longest_ms);
        right(c, ms_right, y, &fit(&figures::milliseconds(ms), VALUE, LOWS_MS_WIDTH - 4.0), VALUE, t.fg);
        if let Some(ms) = low {
            right(c, fps_right, y, &fit(&figures::rate_of(ms), VALUE, LOWS_MS_WIDTH - 4.0), VALUE, t.fg);
        }
    }
}

fn rate(c: &mut Canvas, t: &Theme, r: Rect, displayed: f32, side: Side) {
    let units = TextStyle::new(Face::ItalicBold, 16.0);
    let number = TextStyle::new(Face::Bold, 22.0);
    let label = TextStyle::new(Face::Bold, 13.5);
    let (value, side_label, real) = match side {
        Side::Real(real) => (Some(figures::rate(real)), "real FPS", true),
        Side::FrameMs(ms) => (Some(figures::milliseconds(ms)), "ms", false),
        Side::Nothing => (None, "", false),
    };
    let side_width = value.as_ref().map_or(0.0, |v| measure(v, number) + 5.0 + measure(side_label, label));
    let fps_width = measure("FPS", units);
    let reserved = if real { side_width.max(fps_width) } else { fps_width + 12.0 + side_width };
    let big = figures::rate(displayed);
    let mut style = TextStyle::new(Face::ItalicBlack, 50.0);
    style.size *= ((r.width - 8.0 - reserved) / measure(&big, style)).clamp(0.0, 1.0);
    let x = left(c, r.x, r.center().y - 0.5, &big, style, t.fg) + 8.0;
    let base = r.bottom() - 6.0;
    if real {
        left(c, x, r.y + 8.5, "FPS", units, t.muted);
    } else {
        left(c, x, r.bottom() - 10.0, "FPS", units, t.muted);
    }
    let Some(value) = value else { return };
    if real {
        let advance = c.text(Point::new(x, base), &value, number, t.fg);
        c.text(Point::new(x + advance + 5.0, base), side_label, label, t.muted);
    } else {
        let label_x = r.right() - measure(side_label, label);
        c.text(Point::new(label_x, base), side_label, label, t.muted);
        c.text(Point::new(label_x - 5.0 - measure(&value, number), base), &value, number, t.fg);
    }
}

fn badge(fg: &FrameGeneration) -> String {
    let backend = if fg.backend.is_empty() { "Frame gen" } else { &fg.backend };
    let ratio = fg.ratio;
    let nearest = ratio.round();
    if (nearest - 0.15..=nearest + 0.15).contains(&ratio) {
        format!("{backend} {nearest:.0}x")
    } else {
        format!("{backend} {ratio:.1}x")
    }
}

fn resolution(c: &mut Canvas, t: &Theme, r: Rect, render: Option<([u32; 2], [u32; 2])>, fg: Option<&FrameGeneration>) {
    let y = r.center().y;
    let mut end = r.right();
    if let Some(fg) = fg {
        let width = if render.is_some() { r.width * 0.4 } else { r.width };
        end = right(c, end, y, &fit(&badge(fg), VALUE, width), VALUE, t.fg) - 10.0;
    }
    if let Some(([w, h], [ow, oh])) = render {
        let from = fit(&format!("{w}×{h}"), VALUE, (end - r.x) * 0.5);
        let x = left(c, r.x, y, &from, VALUE, t.fg);
        left(c, x, y, &fit(&format!(" to {ow}×{oh}"), LABEL, end - x), LABEL, label_ink(t));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::perf::layout::PAD;

    #[test]
    fn four_digit_rate_keeps_the_side_column_inside_the_padding() {
        let theme = Theme::EMBER;
        for side in [Side::Real(312.0), Side::FrameMs(3.2)] {
            let mut canvas = Canvas::new(crate::Size::new(280.0, 40.0), 1.0, theme.bg);
            rate(&mut canvas, &theme, Rect::new(PAD, 0.0, 280.0 - 2.0 * PAD, 40.0), 1248.0, side);
            let picture = canvas.finish(0.0);
            for row in picture.pixels.chunks_exact(280) {
                assert!(row[264..].iter().all(|pixel| *pixel == theme.bg.0));
            }
            let ink = |x| picture.pixels.chunks_exact(280).skip(18).any(|row| row[x] != theme.bg.0);
            assert!((250..264).any(ink));
        }
    }

    #[test]
    fn generation_badge_snaps_near_whole_multipliers() {
        let badge_for = |backend: &str, ratio| badge(&FrameGeneration { backend: backend.into(), ratio, fps: 124.0 });
        for ratio in [1.85, 2.0, 2.15] {
            assert_eq!(badge_for("DLSS", ratio), "DLSS 2x");
        }
        assert_eq!(badge_for("FSR", 3.0), "FSR 3x");
        assert_eq!(badge_for("DLSS", 3.99), "DLSS 4x");
        assert_eq!(badge_for("XeSS", 1.6), "XeSS 1.6x");
        assert_eq!(badge_for("", 2.0), "Frame gen 2x");
    }

    #[test]
    fn labels_are_brighter_than_muted_text_on_every_preset() {
        for preset in ["ember", "obsidian", "paper", "vice", "ocean", "leonida", "zinc", "chalk", "ink"] {
            let t = Theme::parse(preset).for_opacity(80);
            let distance = |a: Rgb, b: Rgb| a.0.iter().zip(b.0).map(|(x, y)| i32::from(x.abs_diff(y))).sum::<i32>();
            assert!(distance(label_ink(&t), t.bg) > distance(t.muted, t.bg), "{preset}");
        }
    }
}
