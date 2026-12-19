use crate::canvas::Picture;
use crate::geometry::Size;
use crate::theme::Theme;
use crate::{Limiter, Vram};

mod draw;
mod figures;
mod graph;
mod layout;

use layout::Layout;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PerfView {
    pub version: String,
    pub fps: Option<f32>,
    pub frame_ms: Option<f32>,
    pub frames_ms: Vec<f32>,
    pub frame_generation: Option<FrameGeneration>,
    pub render: Option<([u32; 2], [u32; 2])>,
    pub lows: Option<Lows>,
    pub limiter: Option<Limiter>,
    pub full: Option<Box<Full>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lows {
    pub one_percent_ms: f32,
    pub tenth_percent_ms: f32,
    pub longest_ms: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrameGeneration {
    pub backend: String,
    pub ratio: f32,
    pub fps: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Full {
    pub queue_busy: Option<f32>,
    pub copied_mb: Option<f32>,
    pub cpu: Option<Cpu>,
    pub ram: u64,
    pub ram_total: u64,
    pub vram: Option<Vram>,
    pub shared: Option<(u64, u64)>,
    pub textures: Option<Textures>,
    pub frame_warp: Option<FrameWarp>,
    pub pipelines: Pipelines,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cpu {
    pub own: f32,
    pub pc: f32,
    pub cores: Vec<f32>,
    pub threads: Vec<Thread>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Thread {
    pub name: String,
    pub percent: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Textures {
    pub pressure: u32,
    pub most_pressure: u32,
    pub thinned_far_to_near: [u32; 4],
    pub detail_drop: u32,
    pub pool: Option<StreamPool>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StreamPool {
    pub used: u64,
    pub budget: u64,
    pub refused_per_second: Option<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FrameWarp {
    Active { input_age_ms: f32, gpu_ms: f32, degrees: f32 },
    Note { text: String, problem: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pipelines {
    pub ready: u64,
    pub making: u64,
    pub queued: u64,
}

impl PerfView {
    pub fn size(&self) -> Size {
        Layout::new(self).size
    }

    pub fn draw(&self, theme: &Theme, scale: f32) -> Picture {
        self.draw_with_opacity(theme, scale, 100)
    }

    pub fn draw_with_opacity(&self, theme: &Theme, scale: f32, opacity: u32) -> Picture {
        Layout::new(self).draw(theme, scale, opacity)
    }
}

#[cfg(test)]
mod tests;
