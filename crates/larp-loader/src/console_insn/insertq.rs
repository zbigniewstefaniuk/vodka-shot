use iced_x86::{Decoder, DecoderOptions};
use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READ, VirtualProtect};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use super::{Field, Op, classify, fill_nops};
use crate::relocate::Layout;

const SWITCH: &str = "LARP_PATCH_INSERTQ";
const PREFIX: u8 = 0xF2;
const OPCODE: [u8; 2] = [0x0F, 0x78];
const REX_FAMILY: u8 = 0x40;
const REX_FAMILY_MASK: u8 = 0xF0;
const LONGEST_SITE: usize = 7;
const CALL: u8 = 0xE8;
const CALL_BYTES: usize = 5;
const RETURN: u8 = 0xC3;
const BREAKPOINT: u8 = 0xCC;
const BITS_PER_BYTE: u8 = 8;
const QUADWORD_BITS: u8 = 64;
const QUADWORD_BYTES: u8 = 8;
const REGISTER_BYTES: usize = 16;
const CLEARED_BYTE: u8 = 0x80;
const THUNK_BYTES: usize = 2 * REGISTER_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Insert {
    dst: u8,
    src: u8,
    picks: [u8; REGISTER_BYTES],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Site {
    at: usize,
    len: usize,
    insert: Insert,
}

fn picks(len: u8, index: u8) -> Option<[u8; REGISTER_BYTES]> {
    let bits = match len % QUADWORD_BITS {
        0 => QUADWORD_BITS,
        bits => bits,
    };
    let first = index % QUADWORD_BITS;
    if !bits.is_multiple_of(BITS_PER_BYTE) || !first.is_multiple_of(BITS_PER_BYTE) {
        return None;
    }
    let field = first / BITS_PER_BYTE..(first + bits) / BITS_PER_BYTE;
    Some(std::array::from_fn(|byte| match byte as u8 {
        byte if byte >= QUADWORD_BYTES => CLEARED_BYTE,
        byte if field.contains(&byte) => QUADWORD_BYTES + byte - field.start,
        byte => byte,
    }))
}

impl Site {
    fn decode(bytes: &[u8], at: usize) -> Option<Self> {
        let decoded = classify(bytes, at as u64);
        let Some(Op::Insertq { dst, src, field: Field::Immediate { len, index } }) = decoded.op else {
            return None;
        };
        let insert = Insert { dst: dst as u8, src: src as u8, picks: picks(len, index)? };
        Some(Self { at, len: decoded.next as usize - at, insert })
    }

    fn call(&self, thunk: usize) -> anyhow::Result<[u8; LONGEST_SITE]> {
        let displacement = i32::try_from(thunk as i64 - (self.at + CALL_BYTES) as i64)?;
        let mut bytes = [0; LONGEST_SITE];
        bytes[0] = CALL;
        bytes[1..CALL_BYTES].copy_from_slice(&displacement.to_le_bytes());
        fill_nops(&mut bytes[CALL_BYTES..self.len]);
        Ok(bytes)
    }
}

impl Insert {
    fn thunk(&self) -> [u8; THUNK_BYTES] {
        let rex = |reg: u8, rm: u8| REX_FAMILY | (reg >> 3) << 2 | rm >> 3;
        let punpcklqdq = [0x66, rex(self.dst, self.src), 0x0F, 0x6C, 0xC0 | (self.dst & 7) << 3 | self.src & 7];
        let pshufb_from_rip = [0x66, rex(self.dst, 0), 0x0F, 0x38, 0x00, (self.dst & 7) << 3 | 0x05];
        let mut code = Vec::with_capacity(THUNK_BYTES);
        code.extend(punpcklqdq);
        code.extend(pshufb_from_rip);
        let after_displacement = code.len() + size_of::<u32>();
        code.extend(((REGISTER_BYTES - after_displacement) as u32).to_le_bytes());
        code.push(RETURN);
        code.resize(REGISTER_BYTES, BREAKPOINT);
        code.extend(self.picks);
        code.try_into().expect("the code and the picks fill a thunk")
    }
}

fn candidates(code: &[u8], start: usize) -> Vec<Site> {
    let prefix_before = |opcode: usize| {
        let before = opcode.checked_sub(1)?;
        if code[before] == PREFIX {
            return Some(before);
        }
        let prefix = before.checked_sub(1)?;
        (code[before] & REX_FAMILY_MASK == REX_FAMILY && code[prefix] == PREFIX).then_some(prefix)
    };
    code.windows(OPCODE.len())
        .enumerate()
        .filter(|(_, bytes)| *bytes == OPCODE)
        .filter_map(|(opcode, _)| {
            let offset = prefix_before(opcode)?;
            let end = (offset + LONGEST_SITE).min(code.len());
            Site::decode(&code[offset..end], start + offset)
        })
        .collect()
}

unsafe fn is_instruction(base: usize, layout: &Layout, at: usize) -> bool {
    let Some(known) = layout.known_start(at - base) else { return false };
    let begin = base + known;
    let bytes = unsafe { std::slice::from_raw_parts(begin as *const u8, at + LONGEST_SITE - begin) };
    let mut decoder = Decoder::with_ip(64, bytes, begin as u64, DecoderOptions::NONE);
    while decoder.ip() < at as u64 {
        if decoder.decode().is_invalid() {
            return false;
        }
    }
    decoder.ip() == at as u64
}

unsafe fn rewrite(sites: &[Site], block: *mut u8) -> anyhow::Result<()> {
    for (i, site) in sites.iter().enumerate() {
        let thunk = site.insert.thunk();
        unsafe { block.add(i * THUNK_BYTES).copy_from_nonoverlapping(thunk.as_ptr(), THUNK_BYTES) };
    }
    let len = sites.len() * THUNK_BYTES;
    let mut old = 0;
    if unsafe { VirtualProtect(block.cast(), len, PAGE_EXECUTE_READ, &mut old) } == 0 {
        anyhow::bail!("thunks not executable: {}", std::io::Error::last_os_error());
    }
    unsafe { FlushInstructionCache(GetCurrentProcess(), block.cast(), len) };
    for (i, site) in sites.iter().enumerate() {
        let call = site.call(block as usize + i * THUNK_BYTES)?;
        let mut found = [0; LONGEST_SITE];
        unsafe { found.as_mut_ptr().copy_from_nonoverlapping(site.at as *const u8, site.len) };
        unsafe { crate::detour::patch(site.at, &found[..site.len], &call[..site.len]) }?;
    }
    Ok(())
}

fn wanted() -> bool {
    !std::arch::is_x86_feature_detected!("sse4a")
        && (std::env::var_os(SWITCH).is_none() || larp_core::switch::on(SWITCH))
}

pub(crate) unsafe fn patch_insertq(base: usize, info: &larp_pe::ImageInfo) -> anyhow::Result<()> {
    if !wanted() {
        return Ok(());
    }
    let mut sites: Vec<Site> = info
        .sections
        .iter()
        .filter(|section| section.characteristics & super::SCN_MEM_EXECUTE != 0)
        .flat_map(|section| {
            let start = base + section.rva as usize;
            let code = unsafe { std::slice::from_raw_parts(start as *const u8, section.virtual_size as usize) };
            candidates(code, start)
        })
        .collect();
    if sites.is_empty() {
        return Ok(());
    }
    let Some(layout) = (unsafe { crate::relocate::layout(base) }) else {
        anyhow::bail!("no function table");
    };
    let found = sites.len();
    sites.retain(|site| unsafe { is_instruction(base, &layout, site.at) });
    if sites.is_empty() {
        anyhow::bail!("none of {found} places begins an instruction");
    }
    let block = crate::tls::near_block(base, info.size_of_image as usize, sites.len() * THUNK_BYTES)?;
    unsafe { rewrite(&sites, block) }?;
    tracing::info!(patched = sites.len(), found, "insertq: done by native code");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced_x86::{Code, Register};
    use std::arch::asm;
    use std::time::Instant;
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, EXCEPTION_POINTERS, RemoveVectoredExceptionHandler,
    };
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};

    const PAGE_BYTES: usize = 4096;
    const INSERT_16_AT_16: [u8; 6] = [0xF2, 0x0F, 0x78, 0xC1, 16, 16];
    const INSERT_HIGH_REGISTERS: [u8; 7] = [0xF2, 0x45, 0x0F, 0x78, 0xF5, 16, 16];
    const BYTE_FIELDS: [u8; 8] = [0, 8, 16, 24, 32, 40, 48, 56];

    struct CodePage(*mut u8);

    impl CodePage {
        fn with(code: &[u8]) -> Self {
            let page = unsafe { VirtualAlloc(std::ptr::null(), PAGE_BYTES, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
            assert!(!page.is_null());
            unsafe { page.cast::<u8>().copy_from_nonoverlapping(code.as_ptr(), code.len()) };
            Self(page.cast())
        }

        fn executable(self) -> Self {
            let mut old = 0;
            assert_ne!(unsafe { VirtualProtect(self.0.cast(), PAGE_BYTES, PAGE_EXECUTE_READ, &mut old) }, 0);
            self
        }

        fn run(&self, offset: usize, dst: [u64; 2], src: [u64; 2]) -> ([u64; 2], [u64; 2]) {
            let mut registers = [dst, src];
            unsafe {
                asm!(
                    "movdqu xmm0, [{registers}]",
                    "movdqu xmm1, [{registers} + 16]",
                    "call {code}",
                    "movdqu [{registers}], xmm0",
                    "movdqu [{registers} + 16], xmm1",
                    registers = in(reg) registers.as_mut_ptr(),
                    code = in(reg) self.0.add(offset),
                    out("xmm0") _,
                    out("xmm1") _,
                );
            }
            (registers[0], registers[1])
        }
    }

    impl Drop for CodePage {
        fn drop(&mut self) {
            unsafe { VirtualFree(self.0.cast(), 0, MEM_RELEASE) };
        }
    }

    unsafe extern "system" fn pass(_: *mut EXCEPTION_POINTERS) -> i32 {
        0
    }

    #[test]
    fn thunks_leave_what_the_emulator_leaves() {
        let dst = [0x0123_4567_89AB_CDEF, 0x1111_2222_3333_4444];
        let src = [0xFEDC_BA98_7654_3210, 0x5555_6666_7777_8888];
        for len in BYTE_FIELDS {
            for index in BYTE_FIELDS {
                let insert = Insert { dst: 0, src: 1, picks: picks(len, index).unwrap() };
                let page = CodePage::with(&insert.thunk()).executable();
                let expected = [super::super::insertq(dst[0], src[0], len, index), 0];
                assert_eq!(page.run(0, dst, src), (expected, src), "{len} bits at {index}");
                let same = Insert { src: 0, ..insert };
                let page = CodePage::with(&same.thunk()).executable();
                let expected = [super::super::insertq(dst[0], dst[0], len, index), 0];
                assert_eq!(page.run(0, dst, src), (expected, src), "{len} bits at {index} of itself");
            }
        }
    }

    #[test]
    fn fields_off_whole_bytes_stay_emulated() {
        assert!(picks(8, 4).is_none());
        assert!(picks(5, 8).is_none());
        assert!(picks(63, 0).is_none());
    }

    #[test]
    fn thunks_name_every_pair_of_registers() {
        let xmm = |number: u8| Register::XMM0 + u32::from(number);
        for dst in 0..16 {
            for src in 0..16 {
                let thunk = Insert { dst, src, picks: picks(16, 16).unwrap() }.thunk();
                let mut decoder = Decoder::with_ip(64, &thunk, 0, DecoderOptions::NONE);
                let unpack = decoder.decode();
                assert_eq!(unpack.code(), Code::Punpcklqdq_xmm_xmmm128);
                assert_eq!((unpack.op0_register(), unpack.op1_register()), (xmm(dst), xmm(src)));
                let shuffle = decoder.decode();
                assert_eq!(shuffle.code(), Code::Pshufb_xmm_xmmm128);
                assert_eq!((shuffle.op0_register(), shuffle.ip_rel_memory_address()), (xmm(dst), REGISTER_BYTES as u64));
                assert_eq!(decoder.decode().code(), Code::Retnq);
            }
        }
    }

    #[test]
    fn only_whole_instructions_are_sites() {
        let inside_an_immediate = [&[0x48, 0xB8][..], &INSERT_16_AT_16, &[0, 0]].concat();
        let code = [&inside_an_immediate[..], &INSERT_HIGH_REGISTERS, &[RETURN, BREAKPOINT], &INSERT_16_AT_16].concat();
        let page = CodePage::with(&code);
        let base = page.0 as usize;
        let layout = Layout::of_functions(vec![(0, 18)]);
        let sites = candidates(&code, base);
        assert_eq!(sites.iter().map(|site| (site.at - base, site.len)).collect::<Vec<_>>(), [(2, 6), (10, 7), (19, 6)]);
        assert_eq!((sites[1].insert.dst, sites[1].insert.src), (14, 13));
        let whole: Vec<bool> = sites.iter().map(|site| unsafe { is_instruction(base, &layout, site.at) }).collect();
        assert_eq!(whole, [false, true, true]);
    }

    #[test]
    fn a_rewritten_site_runs_on_behind_its_call() {
        let code = [&INSERT_16_AT_16[..], &INSERT_16_AT_16, &[RETURN]].concat();
        let page = CodePage::with(&code);
        let sites = candidates(&code, page.0 as usize);
        assert_eq!(sites.len(), 2);
        let thunks = CodePage::with(&[]);
        unsafe { rewrite(&sites, thunks.0) }.unwrap();
        let page = page.executable();
        assert_eq!(page.run(0, [0xAAAA_BBBB_CCCC_DDDD, 7], [0x1234, 9]), ([0xAAAA_BBBB_1234_DDDD, 0], [0x1234, 9]));
    }

    #[test]
    #[ignore = "a benchmark, for a processor without SSE4a"]
    fn benchmark_insertq_emulated_and_native() {
        const HANDLERS_BEFORE_OURS: usize = 5;
        const EMULATED_RUNS: u32 = 100_000;
        const NATIVE_RUNS: u32 = 100_000_000;
        const THREADS: [usize; 3] = [1, 3, 6];
        assert!(!std::arch::is_x86_feature_detected!("sse4a"));
        let mut handlers: Vec<_> =
            (0..HANDLERS_BEFORE_OURS).map(|_| unsafe { AddVectoredExceptionHandler(1, Some(pass)) }).collect();
        handlers.push(unsafe { AddVectoredExceptionHandler(0, Some(crate::crash::handler)) });
        let code = [&INSERT_16_AT_16[..], &[RETURN]].concat();
        let emulated = CodePage::with(&code).executable();
        let native = CodePage::with(&code);
        let thunks = CodePage::with(&[]);
        unsafe { rewrite(&candidates(&code, native.0 as usize), thunks.0) }.unwrap();
        let native = native.executable();
        let nanoseconds = |entry: usize, runs: u32| {
            let start = Instant::now();
            for _ in 0..runs {
                unsafe { asm!("call {}", in(reg) entry, out("xmm0") _, out("xmm1") _) };
            }
            start.elapsed().as_nanos() as f64 / f64::from(runs)
        };
        for threads in THREADS {
            let mean = |entry: usize, runs: u32| {
                let total: f64 = std::thread::scope(|scope| {
                    let running: Vec<_> = (0..threads).map(|_| scope.spawn(|| nanoseconds(entry, runs))).collect();
                    running.into_iter().map(|thread| thread.join().unwrap()).sum()
                });
                total / threads as f64
            };
            println!(
                "{threads} threads: {:.0} ns emulated, {:.1} ns native",
                mean(emulated.0 as usize, EMULATED_RUNS),
                mean(native.0 as usize, NATIVE_RUNS),
            );
        }
        for handler in handlers {
            unsafe { RemoveVectoredExceptionHandler(handler) };
        }
    }
}
