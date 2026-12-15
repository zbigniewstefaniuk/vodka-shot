use std::collections::HashSet;
use std::mem::{size_of_val, transmute_copy};
use std::ops::Range;
use std::sync::{LazyLock, Mutex, OnceLock, PoisonError};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;

use super::{
    ACCESS_COMMON, ACCESS_COPY_DEST, ACCESS_RENDER_TARGET, ALL_SUBRESOURCES, BARRIER_FLAG_DISCARD,
    LAYOUT_COPY_DEST, LAYOUT_DIRECT_UNORDERED_ACCESS, LAYOUT_RENDER_TARGET, LAYOUT_UNDEFINED,
    LAYOUT_UNORDERED_ACCESS, SYNC_ALL, SYNC_COPY, SYNC_RENDER_TARGET, Texture, record,
    subresources_overlap, written_layout,
};
use crate::host::{Host, HostList, host};

const FORMATS: usize = 256;
const ZERO_BUFFER_BYTES: u64 = 8 << 20;
const TYPELESS_FORMATS: [u32; 22] = [
    1, 5, 9, 15, 19, 23, 27, 33, 39, 44, 48, 53, 60, 70, 73, 76, 79, 82, 90, 92, 94, 97,
];
const TRANSPARENT_BLACK: [f32; 4] = [0.0; 4];
pub(super) const SWITCH: &str = "LARP_POOL_ZEROS";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Zeroing {
    Clear,
    Copy,
}

#[derive(Clone, Copy)]
pub(super) struct Zeroed {
    pub(super) entry: usize,
    pub(super) zeroing: Zeroing,
}

struct Detour {
    zeroing: Zeroing,
    there: Texture,
    back: Texture,
}

struct TexelBox {
    top: u32,
    front: u32,
    height: u32,
    depth: u32,
}

pub(super) fn enabled() -> bool {
    static ENABLED: LazyLock<bool> =
        LazyLock::new(|| std::env::var(SWITCH).is_ok_and(|value| value.trim() == "1"));
    *ENABLED
}

pub(super) fn zeroing(layout: [u32; 2], flags: u32, desc: &D3D12_RESOURCE_DESC) -> Option<Zeroing> {
    let [before, after] = layout;
    let taken_with_discard = before == LAYOUT_UNDEFINED
        && after != LAYOUT_UNDEFINED
        && flags & BARRIER_FLAG_DISCARD != 0;
    let unordered = matches!(
        after,
        LAYOUT_UNORDERED_ACCESS | LAYOUT_DIRECT_UNORDERED_ACCESS
    );
    let shaders_read = unordered || !written_layout(after);
    if !taken_with_discard || !shaders_read || desc.SampleDesc.Count != 1 {
        return None;
    }
    let is_target = desc.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    if is_target {
        return (!is_typeless(desc.Format.0 as u32)).then_some(Zeroing::Clear);
    }
    desc.Flags
        .contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)
        .then_some(Zeroing::Copy)
}

pub(crate) fn clearable(flags: u32, format: u32, samples: u32) -> bool {
    enabled() && clearable_where(flags, format, samples, renders_to)
}

fn clearable_where(flags: u32, format: u32, samples: u32, renders: impl Fn(u32) -> bool) -> bool {
    let flags = D3D12_RESOURCE_FLAGS(flags as i32);
    flags.contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)
        && !flags.contains(D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET)
        && !flags.contains(D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)
        && samples == 1
        && !is_typeless(format)
        && renders(format)
}

fn is_typeless(format: u32) -> bool {
    TYPELESS_FORMATS.contains(&format)
}

fn renders_to(format: u32) -> bool {
    static ANSWERS: [OnceLock<bool>; FORMATS] = [const { OnceLock::new() }; FORMATS];
    let (Some(answer), Some(host)) = (ANSWERS.get(format as usize), host()) else {
        return false;
    };
    *answer.get_or_init(|| {
        let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT {
            Format: DXGI_FORMAT(format as i32),
            ..Default::default()
        };
        let size = size_of_val(&support) as u32;
        let asked = unsafe {
            host.device.CheckFeatureSupport(
                D3D12_FEATURE_FORMAT_SUPPORT,
                (&raw mut support).cast(),
                size,
            )
        };
        asked.is_ok()
            && support
                .Support1
                .contains(D3D12_FORMAT_SUPPORT1_RENDER_TARGET)
    })
}

pub(super) fn record_zeros(list: &HostList, textures: &[Texture], zeroed: &[Zeroed]) {
    let detours = detours(textures, zeroed);
    let Some(host) = host().filter(|_| !detours.is_empty()) else {
        return;
    };
    let there: Vec<Texture> = detours.iter().map(|d| d.there).collect();
    let back: Vec<Texture> = detours.iter().map(|d| d.back).collect();
    record(&list.list7, &[], &there);
    for detour in &detours {
        let Some(texture) = detour.there.resource() else {
            continue;
        };
        log_once(texture, detour);
        match detour.zeroing {
            Zeroing::Clear => clear(host, list, texture, detour.there.sub),
            Zeroing::Copy => copy_zeros(host, list, texture, detour.there.sub),
        }
    }
    record(&list.list7, &[], &back);
}

fn log_once(texture: &ID3D12Resource, detour: &Detour) {
    static LOGGED: LazyLock<Mutex<HashSet<(i32, u64, u32, u16, u32)>>> =
        LazyLock::new(Mutex::default);
    let desc = unsafe { texture.GetDesc() };
    let layout = detour.back.layout[1];
    let key = (
        desc.Format.0,
        desc.Width,
        desc.Height,
        desc.DepthOrArraySize,
        layout,
    );
    let mut logged = LOGGED.lock().unwrap_or_else(PoisonError::into_inner);
    if logged.insert(key) {
        tracing::info!(
            format = desc.Format.0,
            width = desc.Width,
            height = desc.Height,
            depth = desc.DepthOrArraySize,
            mips = desc.MipLevels,
            flags = desc.Flags.0,
            layout,
            zeroing = ?detour.zeroing,
            "alias pool: a discarded texture is given zeros"
        );
    }
}

fn detours(textures: &[Texture], zeroed: &[Zeroed]) -> Vec<Detour> {
    let mut detours: Vec<Detour> = Vec::with_capacity(zeroed.len());
    for &Zeroed { entry, zeroing } in zeroed {
        let Some(&last) = last_transition(textures, entry) else {
            continue;
        };
        if detours
            .iter()
            .any(|d| d.there.resource == last.resource && d.there.sub == last.sub)
        {
            continue;
        }
        let (sync, access, layout) = match zeroing {
            Zeroing::Clear => (
                SYNC_RENDER_TARGET,
                ACCESS_RENDER_TARGET,
                LAYOUT_RENDER_TARGET,
            ),
            Zeroing::Copy => (SYNC_COPY, ACCESS_COPY_DEST, LAYOUT_COPY_DEST),
        };
        let there = Texture {
            sync: [SYNC_ALL, sync],
            access: [ACCESS_COMMON, access],
            layout: [last.layout[1], layout],
            flags: 0,
            ..last
        };
        let back = Texture {
            sync: [sync, last.sync[1]],
            access: [access, last.access[1]],
            layout: [layout, last.layout[1]],
            flags: 0,
            ..last
        };
        detours.push(Detour {
            zeroing,
            there,
            back,
        });
    }
    detours
}

fn last_transition(textures: &[Texture], entry: usize) -> Option<&Texture> {
    let taken = &textures[entry];
    let overlaps_partly = textures.iter().any(|t| {
        t.resource == taken.resource && t.sub != taken.sub && subresources_overlap(t.sub, taken.sub)
    });
    if overlaps_partly {
        return None;
    }
    textures
        .iter()
        .rfind(|t| t.resource == taken.resource && t.sub == taken.sub)
        .filter(|t| t.layout[1] != LAYOUT_UNDEFINED)
}

fn array_slices(desc: &D3D12_RESOURCE_DESC) -> u32 {
    if desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D {
        1
    } else {
        u32::from(desc.DepthOrArraySize)
    }
}

fn mips_and_slices(desc: &D3D12_RESOURCE_DESC, sub: [u32; 6]) -> (Range<u32>, Range<u32>) {
    let mips = u32::from(desc.MipLevels);
    let slices = array_slices(desc);
    let [first_mip, mip_count, first_slice, slice_count, ..] = sub;
    if first_mip == ALL_SUBRESOURCES {
        return (0..mips, 0..slices);
    }
    if mip_count == 0 {
        let (mip, slice) = (first_mip % mips, (first_mip / mips) % slices);
        return (mip..mip + 1, slice..slice + 1);
    }
    let last_mip = first_mip.saturating_add(mip_count).min(mips);
    let last_slice = first_slice.saturating_add(slice_count).min(slices);
    (first_mip..last_mip, first_slice..last_slice)
}

fn clear(host: &Host, list: &HostList, texture: &ID3D12Resource, sub: [u32; 6]) {
    let desc = unsafe { texture.GetDesc() };
    let (mips, slices) = mips_and_slices(&desc, sub);
    for mip in mips {
        let view = target_view(&desc, mip, &slices);
        let target = host.rtv(0, Some(texture), Some(&view));
        unsafe {
            list.list
                .ClearRenderTargetView(target, &TRANSPARENT_BLACK, None)
        };
    }
}

fn target_view(
    desc: &D3D12_RESOURCE_DESC,
    mip: u32,
    slices: &Range<u32>,
) -> D3D12_RENDER_TARGET_VIEW_DESC {
    let (dimension, shape) = match desc.Dimension {
        D3D12_RESOURCE_DIMENSION_TEXTURE3D => (
            D3D12_RTV_DIMENSION_TEXTURE3D,
            D3D12_RENDER_TARGET_VIEW_DESC_0 {
                Texture3D: D3D12_TEX3D_RTV {
                    MipSlice: mip,
                    FirstWSlice: 0,
                    WSize: u32::MAX,
                },
            },
        ),
        D3D12_RESOURCE_DIMENSION_TEXTURE1D => (
            D3D12_RTV_DIMENSION_TEXTURE1DARRAY,
            D3D12_RENDER_TARGET_VIEW_DESC_0 {
                Texture1DArray: D3D12_TEX1D_ARRAY_RTV {
                    MipSlice: mip,
                    FirstArraySlice: slices.start,
                    ArraySize: slices.end - slices.start,
                },
            },
        ),
        _ => (
            D3D12_RTV_DIMENSION_TEXTURE2DARRAY,
            D3D12_RENDER_TARGET_VIEW_DESC_0 {
                Texture2DArray: D3D12_TEX2D_ARRAY_RTV {
                    MipSlice: mip,
                    FirstArraySlice: slices.start,
                    ArraySize: slices.end - slices.start,
                    PlaneSlice: 0,
                },
            },
        ),
    };
    D3D12_RENDER_TARGET_VIEW_DESC {
        Format: desc.Format,
        ViewDimension: dimension,
        Anonymous: shape,
    }
}

fn zero_buffer(host: &Host) -> Option<&'static ID3D12Resource> {
    static ZEROS: OnceLock<Option<ID3D12Resource>> = OnceLock::new();
    ZEROS
        .get_or_init(|| {
            let zeros = host.uav_buffer(crate::hostmem::Pool::Copies, ZERO_BUFFER_BYTES)?;
            crate::host::name(&zeros, || "zeros for the alias pool's textures".to_owned());
            Some(zeros)
        })
        .as_ref()
}

fn zero_boxes(height: u32, depth: u32, row_pitch: u32) -> Vec<TexelBox> {
    let rows_held = (ZERO_BUFFER_BYTES / u64::from(row_pitch)) as u32;
    let (rows, slices) = if rows_held < height {
        (rows_held, 1)
    } else {
        (height, rows_held / height)
    };
    let mut boxes = Vec::new();
    for front in (0..depth).step_by(slices as usize) {
        for top in (0..height).step_by(rows as usize) {
            let height = rows.min(height - top);
            let depth = slices.min(depth - front);
            boxes.push(TexelBox {
                top,
                front,
                height,
                depth,
            });
        }
    }
    boxes
}

fn copy_zeros(host: &Host, list: &HostList, texture: &ID3D12Resource, sub: [u32; 6]) {
    let Some(zeros) = zero_buffer(host) else {
        return;
    };
    let desc = unsafe { texture.GetDesc() };
    let (mips, slices) = mips_and_slices(&desc, sub);
    for slice in slices {
        for mip in mips.clone() {
            copy_zeros_to(
                host,
                list,
                texture,
                &desc,
                mip + slice * u32::from(desc.MipLevels),
                zeros,
            );
        }
    }
}

fn copy_zeros_to(
    host: &Host,
    list: &HostList,
    texture: &ID3D12Resource,
    desc: &D3D12_RESOURCE_DESC,
    subresource: u32,
    zeros: &ID3D12Resource,
) {
    let mut whole = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
    unsafe {
        host.device.GetCopyableFootprints(
            desc,
            subresource,
            1,
            0,
            Some(&mut whole),
            None,
            None,
            None,
        );
    }
    let to = D3D12_TEXTURE_COPY_LOCATION {
        pResource: unsafe { transmute_copy(texture) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: subresource,
        },
    };
    let shape = whole.Footprint;
    for part in zero_boxes(shape.Height, shape.Depth, shape.RowPitch) {
        let footprint = D3D12_SUBRESOURCE_FOOTPRINT {
            Height: part.height,
            Depth: part.depth,
            ..shape
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            pResource: unsafe { transmute_copy(zeros) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: footprint,
                },
            },
        };
        unsafe {
            list.list
                .CopyTextureRegion(&to, 0, part.top, part.front, &from, None)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        LAYOUT_COPY_SOURCE, LAYOUT_DEPTH_STENCIL_WRITE, LAYOUT_SHADER_RESOURCE, SYNC_NONE, WHOLE,
    };
    use super::*;

    const R16G16B16A16_TYPELESS: i32 = 9;
    const R16G16B16A16_FLOAT: i32 = 10;

    fn made(flags: D3D12_RESOURCE_FLAGS, format: i32, samples: u32) -> D3D12_RESOURCE_DESC {
        let mut desc = D3D12_RESOURCE_DESC {
            Flags: flags,
            Format: DXGI_FORMAT(format),
            ..Default::default()
        };
        desc.SampleDesc.Count = samples;
        desc
    }

    fn transition(resource: usize, sub: [u32; 6], layout: [u32; 2]) -> Texture {
        Texture {
            sync: [SYNC_NONE, SYNC_ALL],
            access: [ACCESS_COMMON; 2],
            layout,
            resource: std::ptr::without_provenance_mut(resource),
            sub,
            flags: BARRIER_FLAG_DISCARD,
        }
    }

    #[test]
    fn only_textures_discarded_for_shaders_are_zeroed() {
        let (target, unordered, depth) = (
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
        );
        let read = [LAYOUT_UNDEFINED, LAYOUT_SHADER_RESOURCE];
        let write = [LAYOUT_UNDEFINED, LAYOUT_UNORDERED_ACCESS];
        let float_target = made(target, R16G16B16A16_FLOAT, 1);
        let float_unordered = made(unordered, R16G16B16A16_FLOAT, 1);
        for (layout, flags, desc, expected) in [
            (
                read,
                BARRIER_FLAG_DISCARD,
                float_target,
                Some(Zeroing::Clear),
            ),
            (
                write,
                BARRIER_FLAG_DISCARD,
                float_unordered,
                Some(Zeroing::Copy),
            ),
            (
                write,
                BARRIER_FLAG_DISCARD,
                made(target | unordered, R16G16B16A16_FLOAT, 1),
                Some(Zeroing::Clear),
            ),
            (write, 0, float_unordered, None),
            (
                [LAYOUT_COPY_SOURCE, LAYOUT_SHADER_RESOURCE],
                BARRIER_FLAG_DISCARD,
                float_target,
                None,
            ),
            (
                [LAYOUT_UNDEFINED, LAYOUT_RENDER_TARGET],
                BARRIER_FLAG_DISCARD,
                float_target,
                None,
            ),
            (
                [LAYOUT_UNDEFINED, LAYOUT_DEPTH_STENCIL_WRITE],
                BARRIER_FLAG_DISCARD,
                made(depth, 55, 1),
                None,
            ),
            (read, BARRIER_FLAG_DISCARD, made(depth, 55, 1), None),
            (
                read,
                BARRIER_FLAG_DISCARD,
                made(target, R16G16B16A16_FLOAT, 4),
                None,
            ),
            (
                read,
                BARRIER_FLAG_DISCARD,
                made(target, R16G16B16A16_TYPELESS, 1),
                None,
            ),
        ] {
            assert_eq!(
                zeroing(layout, flags, &desc),
                expected,
                "{layout:?} {flags} {:?}",
                desc.Flags
            );
        }
    }

    #[test]
    fn unordered_textures_the_host_renders_to_are_made_clearable() {
        let (target, unordered, depth) = (1, 4, 2);
        let clearable =
            |flags, format, samples| clearable_where(flags, format, samples, |f| f != 67);
        assert!(clearable(unordered, 10, 1));
        assert!(!clearable(unordered | target, 10, 1));
        assert!(!clearable(unordered | depth, 10, 1));
        assert!(!clearable(unordered, 10, 4));
        assert!(!clearable(unordered, 9, 1));
        assert!(!clearable(unordered, 67, 1));
    }

    #[test]
    fn a_detour_starts_and_ends_in_the_last_layout_of_the_call() {
        let taken = transition(8, WHOLE, [LAYOUT_UNDEFINED, LAYOUT_UNORDERED_ACCESS]);
        let moved = transition(8, WHOLE, [LAYOUT_UNORDERED_ACCESS, LAYOUT_SHADER_RESOURCE]);
        let zeroed = [Zeroed {
            entry: 0,
            zeroing: Zeroing::Clear,
        }];
        let found = detours(&[taken, moved], &zeroed);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].there.layout,
            [LAYOUT_SHADER_RESOURCE, LAYOUT_RENDER_TARGET]
        );
        assert_eq!(
            found[0].back.layout,
            [LAYOUT_RENDER_TARGET, LAYOUT_SHADER_RESOURCE]
        );
        assert_eq!((found[0].there.flags, found[0].back.flags), (0, 0));
    }

    #[test]
    fn a_texture_let_go_or_named_in_part_by_the_same_call_is_left() {
        let zeroed = [Zeroed {
            entry: 0,
            zeroing: Zeroing::Copy,
        }];
        let taken = transition(8, WHOLE, [LAYOUT_UNDEFINED, LAYOUT_UNORDERED_ACCESS]);
        let gone = transition(8, WHOLE, [LAYOUT_UNORDERED_ACCESS, LAYOUT_UNDEFINED]);
        let part = transition(
            8,
            [1, 0, 0, 0, 0, 0],
            [LAYOUT_UNORDERED_ACCESS, LAYOUT_SHADER_RESOURCE],
        );
        let other = transition(16, WHOLE, [LAYOUT_UNORDERED_ACCESS, LAYOUT_UNDEFINED]);
        assert!(detours(&[taken, gone], &zeroed).is_empty());
        assert!(detours(&[taken, part], &zeroed).is_empty());
        assert_eq!(detours(&[taken, other], &zeroed).len(), 1);
    }

    #[test]
    fn zero_boxes_cover_every_row_and_slice_once() {
        for (height, depth, row_pitch) in [
            (1080, 1, 15360),
            (2160, 1, 30720),
            (256, 32, 2048),
            (1, 1, 256),
            (4096, 3, 65536),
        ] {
            let mut covered = vec![0u32; (height * depth) as usize];
            for part in zero_boxes(height, depth, row_pitch) {
                let bytes = u64::from(part.height) * u64::from(part.depth) * u64::from(row_pitch);
                assert!(bytes <= ZERO_BUFFER_BYTES);
                for slice in part.front..part.front + part.depth {
                    for row in part.top..part.top + part.height {
                        covered[(slice * height + row) as usize] += 1;
                    }
                }
            }
            assert!(
                covered.iter().all(|&count| count == 1),
                "{height}x{depth} pitch {row_pitch}"
            );
        }
    }

    #[test]
    fn barrier_ranges_name_mips_and_slices_the_texture_has() {
        let mut desc = made(
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            R16G16B16A16_FLOAT,
            1,
        );
        (desc.Dimension, desc.MipLevels, desc.DepthOrArraySize) =
            (D3D12_RESOURCE_DIMENSION_TEXTURE2D, 4, 3);
        assert_eq!(mips_and_slices(&desc, WHOLE), (0..4, 0..3));
        assert_eq!(mips_and_slices(&desc, [6, 0, 0, 0, 0, 0]), (2..3, 1..2));
        assert_eq!(
            mips_and_slices(&desc, [1, u32::MAX, 1, u32::MAX, 0, 1]),
            (1..4, 1..3)
        );
        desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE3D;
        assert_eq!(mips_and_slices(&desc, WHOLE), (0..4, 0..1));
    }
}
