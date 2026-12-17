use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::{D3D12_VIEWPORT, ID3D12Resource};
use windows::core::Interface;

use crate::resource::ResourceDesc;

const FULL: (u64, u32) = (3840, 2160);
pub(crate) const HALF: (u64, u32) = (1920, 1080);
const RGBA8_UNORM: u32 = 28;
const R32G8X24_TYPELESS: u32 = 19;
const TARGET_AND_UNORDERED: u32 = 5;
const DEPTH_ONLY: u32 = 2;
const USES: u32 = 7;

static OUTPUT_LINES: AtomicU32 = AtomicU32::new(0);
static ANY: AtomicBool = AtomicBool::new(false);
static HALVED: Mutex<Vec<usize>> = Mutex::new(Vec::new());

pub fn output_settled(lines: u32) {
    OUTPUT_LINES.store(lines, Ordering::Relaxed);
}

pub(crate) fn halves_colour(desc: &ResourceDesc, address: usize) -> bool {
    address == 0 && is_full(desc, RGBA8_UNORM, TARGET_AND_UNORDERED) && wanted()
}

pub(crate) fn halves_depth(desc: &ResourceDesc) -> bool {
    is_full(desc, R32G8X24_TYPELESS, DEPTH_ONLY) && wanted()
}

fn is_full(desc: &ResourceDesc, format: u32, uses: u32) -> bool {
    (desc.width, desc.height) == FULL
        && desc.format == format
        && desc.flags & USES == uses
        && desc.mip_levels == 1
}

fn wanted() -> bool {
    shown_whole(OUTPUT_LINES.load(Ordering::Relaxed)) && crate::cardmem::share_pool()
}

fn shown_whole(lines: u32) -> bool {
    (1..=HALF.1).contains(&lines)
}

pub(crate) fn halved(texture: &ID3D12Resource) {
    let mut halved = HALVED.lock().unwrap_or_else(|e| e.into_inner());
    let address = texture.as_raw() as usize;
    if !halved.contains(&address) {
        halved.push(address);
    }
    ANY.store(true, Ordering::Release);
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        tracing::info!("interface targets: made 1920x1080 for a card short of memory and an output of at most 1080 lines")
    });
}

pub(crate) fn is_halved(texture: &ID3D12Resource) -> bool {
    ANY.load(Ordering::Acquire) && was_halved(texture.as_raw() as usize) && has_half_size(texture)
}

fn was_halved(address: usize) -> bool {
    HALVED.lock().unwrap_or_else(|e| e.into_inner()).contains(&address)
}

fn has_half_size(texture: &ID3D12Resource) -> bool {
    let desc = unsafe { texture.GetDesc() };
    (desc.Width, desc.Height) == HALF
}

pub(crate) fn exceeds(viewports: &[D3D12_VIEWPORT]) -> bool {
    viewports
        .iter()
        .any(|v| v.TopLeftX + v.Width > HALF.0 as f32 || v.TopLeftY + v.Height > HALF.1 as f32)
}

pub(crate) fn viewport(v: &D3D12_VIEWPORT) -> D3D12_VIEWPORT {
    D3D12_VIEWPORT {
        TopLeftX: v.TopLeftX * 0.5,
        TopLeftY: v.TopLeftY * 0.5,
        Width: v.Width * 0.5,
        Height: v.Height * 0.5,
        ..*v
    }
}

pub(crate) fn scissor(r: &RECT) -> RECT {
    RECT {
        left: r.left.div_euclid(2),
        top: r.top.div_euclid(2),
        right: (r.right + 1).div_euclid(2),
        bottom: (r.bottom + 1).div_euclid(2),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL_VIEWPORT: D3D12_VIEWPORT =
        D3D12_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: 3840.0, Height: 2160.0, MinDepth: 0.0, MaxDepth: 1.0 };

    fn texture(format: u32, flags: u32) -> ResourceDesc {
        let mut desc = unsafe { std::mem::zeroed::<ResourceDesc>() };
        (desc.width, desc.height) = FULL;
        desc.format = format;
        desc.flags = flags;
        desc.mip_levels = 1;
        desc
    }

    #[test]
    fn only_the_interface_colour_targets_are_taken_for_one() {
        let colour = texture(RGBA8_UNORM, TARGET_AND_UNORDERED);
        assert!(is_full(&colour, RGBA8_UNORM, TARGET_AND_UNORDERED));
        let mut with_levels = colour;
        with_levels.mip_levels = 2;
        let mut smaller = colour;
        (smaller.width, smaller.height) = HALF;
        for other in [texture(RGBA8_UNORM, 1), texture(29, TARGET_AND_UNORDERED), with_levels, smaller] {
            assert!(!is_full(&other, RGBA8_UNORM, TARGET_AND_UNORDERED));
        }
    }

    #[test]
    fn only_the_interface_depth_target_is_taken_for_one() {
        let depth = texture(R32G8X24_TYPELESS, DEPTH_ONLY);
        assert!(is_full(&depth, R32G8X24_TYPELESS, DEPTH_ONLY));
        assert!(!is_full(&texture(R32G8X24_TYPELESS, 6), R32G8X24_TYPELESS, DEPTH_ONLY));
        assert!(!is_full(&texture(53, DEPTH_ONLY), R32G8X24_TYPELESS, DEPTH_ONLY));
    }

    #[test]
    fn only_outputs_of_up_to_1080_lines_show_the_half_copy_whole() {
        assert!([720, 1080].into_iter().all(shown_whole));
        assert!(![0, 1081, 1440, 2160].into_iter().any(shown_whole));
    }

    #[test]
    fn the_full_viewport_lands_on_the_half_copy_and_a_half_one_is_left() {
        let half = viewport(&FULL_VIEWPORT);
        assert!(exceeds(&[FULL_VIEWPORT]));
        assert_eq!((half.TopLeftX, half.TopLeftY, half.Width, half.Height, half.MaxDepth), (0.0, 0.0, 1920.0, 1080.0, 1.0));
        assert!(!exceeds(&[half]));
    }

    #[test]
    fn a_halved_scissor_still_covers_every_pixel_it_touched() {
        let halved = scissor(&RECT { left: 101, top: 7, right: 3001, bottom: 2160 });
        assert_eq!((halved.left, halved.top, halved.right, halved.bottom), (50, 3, 1501, 1080));
    }
}
