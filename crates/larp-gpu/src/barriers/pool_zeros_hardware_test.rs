use std::ptr::{from_ref, null, without_provenance};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{IUnknown, Interface};

use super::{
    ACCESS_COPY_SOURCE, ACCESS_NO_ACCESS, ACCESS_RENDER_TARGET, ACCESS_SHADER_RESOURCE,
    ACCESS_UNORDERED_ACCESS, BARRIER_FLAG_DISCARD, GROUP_TEXTURE, Group, LAYOUT_COPY_SOURCE,
    LAYOUT_RENDER_TARGET, LAYOUT_SHADER_RESOURCE, LAYOUT_UNDEFINED, LAYOUT_UNORDERED_ACCESS,
    SYNC_ALL_SHADING, SYNC_COMPUTE_SHADING, SYNC_COPY, SYNC_NONE, SYNC_RENDER_TARGET,
    TextureRecord, WHOLE, title_groups,
};
use crate::host::{HostList, host};
use crate::object::{S_OK, This};
use crate::resource::{self, HostTexture};

const PAGE: usize = 64 << 10;
const PART: usize = 64 << 20;
const PARTS: usize = 4;
const FILLER_COLOUR: [f32; 4] = [0.75; 4];
const TINT_COLOUR: [f32; 4] = [0.5; 4];
const ANY_DEVICE: usize = 8;
const HALF_AS_FLOAT16: u16 = 0x3800;

static POOL_BASE: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy)]
struct Use {
    sync: u32,
    access: u32,
    layout: u32,
}

const NOTHING: Use = Use {
    sync: SYNC_NONE,
    access: ACCESS_NO_ACCESS,
    layout: LAYOUT_UNDEFINED,
};
const TARGET: Use = Use {
    sync: SYNC_RENDER_TARGET,
    access: ACCESS_RENDER_TARGET,
    layout: LAYOUT_RENDER_TARGET,
};
const UNORDERED: Use = Use {
    sync: SYNC_COMPUTE_SHADING,
    access: ACCESS_UNORDERED_ACCESS,
    layout: LAYOUT_UNORDERED_ACCESS,
};
const READ: Use = Use {
    sync: SYNC_ALL_SHADING,
    access: ACCESS_SHADER_RESOURCE,
    layout: LAYOUT_SHADER_RESOURCE,
};
const COPY_FROM: Use = Use {
    sync: SYNC_COPY,
    access: ACCESS_COPY_SOURCE,
    layout: LAYOUT_COPY_SOURCE,
};

struct PoolTexture {
    owner: IUnknown,
    copy: Arc<HostTexture>,
}

impl PoolTexture {
    fn moved(&self, from: Use, to: Use, flags: u32) -> TextureRecord {
        TextureRecord {
            sync: [from.sync, to.sync],
            access: [from.access, to.access],
            layout: [from.layout, to.layout],
            resource: self.owner.as_raw() as usize,
            sub: WHOLE,
            flags,
            _pad: 0,
        }
    }
}

fn every_part_shows_the_same_pages(
    from: usize,
    to: usize,
    out: &mut Vec<(usize, [usize; 2])>,
) -> bool {
    let base = POOL_BASE.load(Relaxed);
    out.extend(
        (from..to)
            .step_by(PAGE)
            .map(|at| (at, [1, (at - base) % PART])),
    );
    true
}

fn reserve_title_memory() -> usize {
    let layout = std::alloc::Layout::from_size_align(PARTS * PART, PAGE).unwrap();
    let base = unsafe { std::alloc::alloc_zeroed(layout) } as usize;
    assert_ne!(base, 0);
    POOL_BASE.store(base, Relaxed);
    crate::regions::mapped_pages_from(every_part_shows_the_same_pages);
    base
}

fn place_pool<const N: usize>(base: usize, descs: [D3D12_RESOURCE_DESC; N]) -> [PoolTexture; N] {
    let (kind, flags, protect) = crate::regions::POOL;
    crate::regions::reserved(base, PARTS * PART, kind, flags, protect, false);
    let mut address = base;
    descs
        .map(|desc| {
            let owner = title_texture(address, &desc);
            address += PART;
            owner
        })
        .map(|owner| {
            let this: This = owner.as_raw().cast();
            let copy = resource::host_copy(this).expect("host texture");
            PoolTexture { owner, copy }
        })
}

fn title_texture(address: usize, desc: &D3D12_RESOURCE_DESC) -> IUnknown {
    let mut made = null();
    let result = resource::create_at_address(
        without_provenance::<u8>(ANY_DEVICE).cast(),
        address as u64,
        from_ref(desc).cast(),
        LAYOUT_UNDEFINED,
        null(),
        &resource::PAGEABLE_IIDS[0],
        &mut made,
    );
    assert_eq!(result, S_OK);
    unsafe { IUnknown::from_raw(made.cast_mut().cast()) }
}

fn texture(
    format: DXGI_FORMAT,
    flags: D3D12_RESOURCE_FLAGS,
    width: u64,
    height: u32,
) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: width,
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Flags: flags,
        ..Default::default()
    }
}

fn filler() -> D3D12_RESOURCE_DESC {
    texture(
        DXGI_FORMAT_R16G16B16A16_FLOAT,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        2048,
        3072,
    )
}

fn title_barriers(list: &HostList, entries: &[TextureRecord]) {
    let group = Group {
        kind: GROUP_TEXTURE,
        count: entries.len() as u32,
        records: entries.as_ptr().cast(),
    };
    title_groups(list, 1, from_ref(&group).cast());
}

fn fill(list: &HostList, texture: &PoolTexture, colour: &[f32; 4]) {
    let host = host().unwrap();
    list.note_gpu_work();
    let target = host.rtv(0, Some(&texture.copy.texture), None);
    unsafe { list.list.ClearRenderTargetView(target, colour, None) };
}

fn bytes_of(list: &HostList, texture: &PoolTexture) -> Vec<u8> {
    let host = host().unwrap();
    list.note_gpu_work();
    let (buffer, placed) =
        crate::capture::read_back(&host.device, &list.list, &texture.copy.texture).unwrap();
    let pitch = placed.Footprint.RowPitch as usize;
    let rows = (placed.Footprint.Height * placed.Footprint.Depth) as usize;
    let mut bytes = vec![0xAAu8; pitch * rows];
    list.defer_read_back(buffer, bytes.as_mut_ptr(), [pitch, rows, pitch]);
    list.close();
    host.execute(&[list]);
    bytes
}

fn bytes_after_another_member(taken: D3D12_RESOURCE_DESC, to: Use, flags: u32) -> Vec<u8> {
    let [other, second] = place_pool(POOL_BASE.load(Relaxed), [filler(), taken]);
    assert!(other.copy.shares_memory() && second.copy.shares_memory());
    let list = host().unwrap().new_list().unwrap();
    title_barriers(&list, &[other.moved(NOTHING, TARGET, BARRIER_FLAG_DISCARD)]);
    fill(&list, &other, &FILLER_COLOUR);
    title_barriers(
        &list,
        &[
            other.moved(TARGET, NOTHING, 0),
            second.moved(NOTHING, to, flags),
        ],
    );
    title_barriers(&list, &[second.moved(to, COPY_FROM, 0)]);
    bytes_of(&list, &second)
}

fn stale_bytes(bytes: &[u8]) -> usize {
    bytes.iter().filter(|&&byte| byte != 0).count()
}

fn pool_shares_memory_here() -> bool {
    unsafe {
        std::env::set_var("LARP_ALIAS_SHARE", "1");
        std::env::set_var(super::pool_zeros::SWITCH, "1");
    };
    host().is_some()
}

#[test]
#[ignore = "requires a D3D12 card with enhanced barriers; run each hardware test in isolation"]
fn a_texture_taken_for_shaders_reads_zero_on_hardware() {
    assert!(pool_shares_memory_here());
    reserve_title_memory();
    let (target, unordered) = (
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    );
    let float = |flags| texture(DXGI_FORMAT_R16G16B16A16_FLOAT, flags, 2048, 1024);
    let typeless = texture(DXGI_FORMAT_R16G16B16A16_TYPELESS, unordered, 2048, 1024);

    let kept = stale_bytes(&bytes_after_another_member(typeless, UNORDERED, 0));
    println!("no discard: {kept} bytes of the other member");
    assert_ne!(kept, 0, "the two members do not share memory here");

    for (name, desc, to) in [
        ("target, read", float(target), READ),
        (
            "target and unordered, written",
            float(target | unordered),
            UNORDERED,
        ),
        ("unordered, written", float(unordered), UNORDERED),
        ("typeless unordered, written", typeless, UNORDERED),
    ] {
        let stale = stale_bytes(&bytes_after_another_member(desc, to, BARRIER_FLAG_DISCARD));
        println!("{name}: {stale} bytes of the other member");
        assert_eq!(stale, 0, "{name}");
    }
}

fn changed_texels_after_another_member(colour_format: DXGI_FORMAT) -> usize {
    let target = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
    let [other, tint, _depth] = place_pool(
        POOL_BASE.load(Relaxed),
        [
            filler(),
            texture(colour_format, target, 2048, 2048),
            texture(DXGI_FORMAT_R16_UNORM, target, 2048, 2048),
        ],
    );
    let list = host().unwrap().new_list().unwrap();
    title_barriers(&list, &[tint.moved(NOTHING, TARGET, BARRIER_FLAG_DISCARD)]);
    fill(&list, &tint, &TINT_COLOUR);
    title_barriers(
        &list,
        &[
            tint.moved(TARGET, NOTHING, 0),
            other.moved(NOTHING, TARGET, BARRIER_FLAG_DISCARD),
        ],
    );
    fill(&list, &other, &FILLER_COLOUR);
    title_barriers(
        &list,
        &[
            other.moved(TARGET, NOTHING, 0),
            tint.moved(NOTHING, READ, 0),
        ],
    );
    title_barriers(&list, &[tint.moved(READ, COPY_FROM, 0)]);
    let bytes = bytes_of(&list, &tint);
    let drawn = bytes[..4].to_vec();
    assert!(drawn.iter().all(|&channel| channel != 0xAA));
    let expected = [0x80u8; 4];
    bytes
        .chunks_exact(4)
        .filter(|texel| {
            texel
                .iter()
                .zip(expected)
                .any(|(&is, was)| is.abs_diff(was) > 1)
        })
        .count()
}

#[test]
#[ignore = "requires a D3D12 card with enhanced barriers; run each hardware test in isolation"]
fn the_tinted_shadow_colour_outlives_another_member_on_hardware() {
    assert!(pool_shares_memory_here());
    reserve_title_memory();
    let shared = changed_texels_after_another_member(DXGI_FORMAT_R8G8B8A8_UNORM);
    println!("ordinary colour target: {shared} texels overwritten by the other member");
    assert_ne!(shared, 0, "the two members do not share memory here");
    let tinted = changed_texels_after_another_member(DXGI_FORMAT_B5G5R5A1_UNORM);
    println!("tinted sun shadow target: {tinted} texels overwritten by the other member");
    assert_eq!(tinted, 0);
}

fn write_unordered(
    list: &HostList,
    texture: &PoolTexture,
    colour: &[f32; 4],
) -> [ID3D12DescriptorHeap; 2] {
    let host = host().unwrap();
    let heaps = [
        D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
        D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
    ]
    .map(|flags| {
        let desc = D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            NumDescriptors: 1,
            Flags: flags,
            NodeMask: 0,
        };
        unsafe {
            host.device
                .CreateDescriptorHeap::<ID3D12DescriptorHeap>(&desc)
        }
        .unwrap()
    });
    let resource = &texture.copy.texture;
    list.note_gpu_work();
    unsafe {
        for heap in &heaps {
            let slot = heap.GetCPUDescriptorHandleForHeapStart();
            host.device
                .CreateUnorderedAccessView(resource, None::<&ID3D12Resource>, None, slot);
        }
        list.list.SetDescriptorHeaps(&[Some(heaps[0].clone())]);
        list.list.ClearUnorderedAccessViewFloat(
            heaps[0].GetGPUDescriptorHandleForHeapStart(),
            heaps[1].GetCPUDescriptorHandleForHeapStart(),
            resource,
            colour,
            &[],
        );
    }
    heaps
}

#[test]
#[ignore = "requires a D3D12 card with enhanced barriers; run each hardware test in isolation"]
fn a_clearable_texture_keeps_what_shaders_write_on_hardware() {
    assert!(pool_shares_memory_here());
    reserve_title_memory();
    let unordered = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    let taken = texture(DXGI_FORMAT_R16G16B16A16_FLOAT, unordered, 2048, 1024);
    for (name, flags) in [("no discard", 0), ("discard", BARRIER_FLAG_DISCARD)] {
        let [other, second] = place_pool(POOL_BASE.load(Relaxed), [filler(), taken]);
        let made = unsafe { second.copy.texture.GetDesc() };
        assert!(made.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET));
        let list = host().unwrap().new_list().unwrap();
        title_barriers(&list, &[other.moved(NOTHING, TARGET, BARRIER_FLAG_DISCARD)]);
        fill(&list, &other, &FILLER_COLOUR);
        title_barriers(
            &list,
            &[
                other.moved(TARGET, NOTHING, 0),
                second.moved(NOTHING, UNORDERED, flags),
            ],
        );
        let _heaps = write_unordered(&list, &second, &TINT_COLOUR);
        title_barriers(&list, &[second.moved(UNORDERED, COPY_FROM, 0)]);
        let wrong = bytes_of(&list, &second)
            .chunks_exact(2)
            .filter(|channel| u16::from_le_bytes([channel[0], channel[1]]) != HALF_AS_FLOAT16)
            .count();
        println!("{name}: {wrong} channels differ from what was written");
        assert_eq!(wrong, 0, "{name}");
    }
}
