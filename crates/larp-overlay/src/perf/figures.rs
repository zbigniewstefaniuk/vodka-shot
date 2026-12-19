use crate::megabytes;

const GIB: f64 = (1u64 << 30) as f64;
const GIGABYTES_FROM: u64 = 10 << 30;
const MOST_RATE: f32 = 9999.0;
const WHOLE_RATE_FROM: f32 = 99.95;
const MOST_MS: f32 = 99_999.0;
const PERCENT: f32 = 100.0;
pub(super) const MISSING: &str = "-";

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Figure {
    pub value: String,
    pub unit: &'static str,
    pub warn: bool,
}

impl Figure {
    pub fn new(value: String, unit: &'static str) -> Self {
        Self { value, unit, warn: false }
    }

    pub fn text(value: impl Into<String>) -> Self {
        Self::new(value.into(), "")
    }

    pub fn warn(self, warn: bool) -> Self {
        Self { warn, ..self }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MemoryUnit {
    Megabytes,
    Gigabytes,
}

impl MemoryUnit {
    pub fn for_bytes(bytes: u64) -> Self {
        if bytes >= GIGABYTES_FROM { Self::Gigabytes } else { Self::Megabytes }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Megabytes => "MB",
            Self::Gigabytes => "GB",
        }
    }

    pub fn amount(self, bytes: u64) -> String {
        match self {
            Self::Megabytes => megabytes(bytes),
            Self::Gigabytes => format!("{:.2}", bytes as f64 / GIB),
        }
    }

    pub fn figure(self, bytes: u64) -> Figure {
        Figure::new(self.amount(bytes), self.label())
    }
}

pub(super) fn memory(bytes: u64) -> Figure {
    MemoryUnit::for_bytes(bytes).figure(bytes)
}

pub(super) fn tenths(value: f32) -> String {
    if value.is_finite() { format!("{value:.1}") } else { MISSING.into() }
}

pub(super) fn percent(value: f32) -> Figure {
    Figure::new(tenths(value.clamp(0.0, PERCENT)), "%")
}

pub(super) fn share(part: u64, whole: u64) -> Option<f32> {
    (whole > 0).then(|| (part as f64 / whole as f64 * f64::from(PERCENT)) as f32)
}

pub(super) fn rate(fps: f32) -> String {
    if !(fps.is_finite() && fps >= 0.0) {
        return MISSING.into();
    }
    let fps = fps.min(MOST_RATE);
    if fps < WHOLE_RATE_FROM { format!("{fps:.1}") } else { format!("{fps:.0}") }
}

pub(super) fn rate_of(ms: f32) -> String {
    if ms.is_finite() && ms > 0.0 { rate(1000.0 / ms) } else { MISSING.into() }
}

pub(super) fn milliseconds(ms: f32) -> String {
    if ms.is_finite() && ms >= 0.0 { format!("{:.1}", ms.min(MOST_MS)) } else { MISSING.into() }
}

pub(super) fn mean(values: &[f32]) -> Option<f32> {
    let (count, sum) = values.iter().filter(|v| v.is_finite() && **v >= 0.0)
        .fold((0u32, 0.0f64), |(n, sum), &v| (n + 1, sum + f64::from(v)));
    (count > 0).then(|| (sum / f64::from(count)) as f32)
}

pub(super) fn levels_down(levels: u32) -> String {
    match levels {
        0 => "Full".into(),
        1 => "1 level down".into(),
        n => format!("{n} levels down"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    #[test]
    fn card_memory_is_whole_megabytes_until_ten_gigabytes() {
        assert_eq!(memory(0), Figure::new("0".into(), "MB"));
        assert_eq!(memory(1536 * MIB), Figure::new("1,536".into(), "MB"));
        assert_eq!(memory(600 * MIB + MIB / 2), Figure::new("601".into(), "MB"));
        assert_eq!(memory(5300 * MIB), Figure::new("5,300".into(), "MB"));
        assert_eq!(memory((10 << 30) - MIB), Figure::new("10,239".into(), "MB"));
        assert_eq!(memory(10 << 30), Figure::new("10.00".into(), "GB"));
        assert_eq!(memory(32 << 30), Figure::new("32.00".into(), "GB"));
        assert_eq!(memory(u64::MAX).unit, "GB");
        assert_eq!(MemoryUnit::Gigabytes.amount(1536 * MIB), "1.50");
    }

    #[test]
    fn rates_keep_a_decimal_below_one_hundred() {
        assert_eq!(rate(18.44), "18.4");
        assert_eq!(rate(99.94), "99.9");
        assert_eq!(rate(99.95), "100");
        assert_eq!(rate(143.6), "144");
        assert_eq!(rate(f32::MAX), "9999");
        for bad in [f32::NAN, -1.0, f32::INFINITY] {
            assert_eq!(rate(bad), MISSING);
        }
        assert_eq!(rate_of(96.0), "10.4");
        assert_eq!(rate_of(0.0), MISSING);
    }

    #[test]
    fn times_and_percentages_keep_one_decimal() {
        assert_eq!(milliseconds(54.25), "54.2");
        assert_eq!(milliseconds(140.0), "140.0");
        assert_eq!(milliseconds(f32::MAX), "99999.0");
        assert_eq!(milliseconds(f32::NAN), MISSING);
        assert_eq!(percent(78.44), Figure::new("78.4".into(), "%"));
        assert_eq!(percent(140.0).value, "100.0");
        assert_eq!(percent(-3.0).value, "0.0");
        assert_eq!(percent(f32::NAN).value, MISSING);
        assert_eq!(share(1900, 5300).map(tenths).as_deref(), Some("35.8"));
        assert_eq!(share(1, 0), None);
    }

    #[test]
    fn mean_skips_values_the_graph_also_skips() {
        assert_eq!(mean(&[]), None);
        assert_eq!(mean(&[f32::NAN, -1.0]), None);
        assert_eq!(mean(&[50.0, 56.0, f32::INFINITY]), Some(53.0));
    }

    #[test]
    fn texture_detail_matches_the_settings_names() {
        assert_eq!(levels_down(0), "Full");
        assert_eq!(levels_down(1), "1 level down");
        assert_eq!(levels_down(2), "2 levels down");
    }
}
