use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use super::*;
use crate::host::Host;

const COPY_BYTES: u64 = 1 << 16;
const LEFTOVER: u8 = 0xAB;
const FIRST_START: u64 = 0x7000_0000;
const SECOND_START: u64 = 0x7100_0000;
const THIRD_START: u64 = 0x7200_0000;
const FINISHED: u64 = 1;

struct Transfer<'a> {
    to: &'a ID3D12Resource,
    from: &'a ID3D12Resource,
}

struct CpuBuffer {
    buffer: ID3D12Resource,
    bytes: *mut u8,
}

impl CpuBuffer {
    fn new(host: &Host) -> Self {
        let (buffer, bytes) = host
            .shared_buffer(crate::hostmem::Pool::Copies, COPY_BYTES)
            .unwrap();
        CpuBuffer { buffer, bytes }
    }

    fn bytes(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.bytes, COPY_BYTES as usize) }
    }
}

fn run(host: &Host, transfers: &[Transfer]) {
    unsafe {
        let desc = D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_COPY,
            ..Default::default()
        };
        let queue: ID3D12CommandQueue = host.device.CreateCommandQueue(&desc).unwrap();
        let allocator: ID3D12CommandAllocator = host
            .device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)
            .unwrap();
        let list: ID3D12GraphicsCommandList = host
            .device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None)
            .unwrap();
        for transfer in transfers {
            list.CopyBufferRegion(transfer.to, 0, transfer.from, 0, COPY_BYTES);
        }
        list.Close().unwrap();
        let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
        queue.Signal(&fence, FINISHED).unwrap();
        fence
            .SetEventOnCompletion(FINISHED, Default::default())
            .unwrap();
        host.device.GetDeviceRemovedReason().unwrap();
    }
}

#[test]
#[ignore = "requires an isolated process and a D3D12 card under 7 GB with enhanced barriers"]
fn a_copy_in_a_range_used_before_is_cleared_ahead_of_its_first_submission() {
    let host = crate::host::host().expect("a D3D12 device with enhanced barriers");
    assert!(
        crate::heaps::on_six_gb_card(),
        "ranges are used again on cards under 7 GB only"
    );
    let mut leftover = CpuBuffer::new(host);
    let mut seen = CpuBuffer::new(host);
    leftover.bytes().fill(LEFTOVER);

    let first = Shadow::owned_copy(FIRST_START, COPY_BYTES, false).unwrap();
    assert!(
        !owned_sends_waiting(),
        "a range never used is zeroed with its heap"
    );
    let place = first.gpu;
    run(
        host,
        &[Transfer {
            to: &first.buffer,
            from: &leftover.buffer,
        }],
    );

    let shown_by_a_slot = first.buffer.clone();
    drop(first);
    let beside = Shadow::owned_copy(SECOND_START, COPY_BYTES, false).unwrap();
    assert_ne!(beside.gpu, place, "the buffer is still held");
    assert!(!owned_sends_waiting());
    drop(shown_by_a_slot);

    let again = Shadow::owned_copy(THIRD_START, COPY_BYTES, false).unwrap();
    assert_eq!(again.gpu, place);
    assert!(owned_sends_waiting());
    run(
        host,
        &[Transfer {
            to: &seen.buffer,
            from: &again.buffer,
        }],
    );
    assert!(seen.bytes().iter().all(|&byte| byte == LEFTOVER));

    let sends = owned_sends(0);
    assert_eq!(sends.len(), 1);
    assert_eq!((sends[0].offset, sends[0].len), (0, COPY_BYTES));
    run(
        host,
        &[Transfer {
            to: &sends[0].copy.buffer,
            from: &sends[0].upload,
        }],
    );
    run(
        host,
        &[Transfer {
            to: &seen.buffer,
            from: &again.buffer,
        }],
    );
    assert!(seen.bytes().iter().all(|&byte| byte == 0));
}

#[test]
#[ignore = "requires an isolated process and a D3D12 card under 7 GB with enhanced barriers"]
fn heaps_hold_the_most_copies_alive_at_once_and_no_more() {
    const COPIES: u64 = 512;
    const KEPT_EACH: usize = 8;

    crate::host::host().expect("a D3D12 device with enhanced barriers");
    let make = |from: u64| -> Vec<Arc<Shadow>> {
        (0..COPIES)
            .map(|n| Shadow::owned_copy(from + n * COPY_BYTES, COPY_BYTES, false).unwrap())
            .collect()
    };
    let mut kept = Vec::new();
    let mut most_alive = 0;
    for round in 0..8 {
        let made = make(FIRST_START + round * COPIES * COPY_BYTES);
        drop(owned_sends(0));
        most_alive = most_alive.max(crate::ownedslab::card_use().alive);
        kept.extend(made.into_iter().step_by(KEPT_EACH));
    }
    let used = crate::ownedslab::card_use();
    eprintln!(
        "copies alive {} KB, at most {} KB, in heaps of {} KB",
        used.alive >> 10,
        most_alive >> 10,
        used.heaps >> 10
    );
    assert_eq!(used.alive, kept.len() as u64 * COPY_BYTES);
    assert_eq!(used.heaps, most_alive);
}
