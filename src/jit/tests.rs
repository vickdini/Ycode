//! Differential tests: random blocks of covered instructions run in the fast
//! loop and as translated code from the same state, which must agree on
//! every register, flag, the program counter, the instruction count, and
//! every byte of guest memory.

use super::super::fastpath::{self, Cpu, LazyFlags, Memory};
use super::super::{GuestHeap, GuestThread, HOST_RETURN, MappedData, PageBloom, SegmentHints};
use super::translate::{self, Insn};
use super::{Ctx, Jit};
use crate::simulator_arm64::{Opcode, OpcodeCache, decode};
use crate::simulator_threads::Flags;
use std::borrow::Cow;
use std::collections::BTreeMap;

const TEXT: u64 = 0x1_0000_0000;
const STACK_TOP: u64 = 0x7000_0000_0000;
const STACK_SIZE: usize = 256 * 1024;
const HEAP: u64 = 0x6000_0000;
const DATA: u64 = 0x2000_0000_0000;
const DATA_SIZE: usize = 64 * 1024;
/// A pointer import slot in the data segment, which loads and stores leave to
/// the full loop.
const IMPORT: u64 = DATA + 0x2000;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

/// Guest memory for one test: a stack, a heap, a writable data segment with
/// one pointer import, and image text.
#[derive(Clone)]
struct World {
    text: Vec<u8>,
    stack: Vec<u8>,
    heap: Vec<u8>,
    data: Vec<u8>,
}

struct Parts {
    text: Vec<(u64, Cow<'static, [u8]>)>,
    threads: Vec<GuestThread>,
    heap: GuestHeap,
    data: Vec<MappedData>,
    bloom: PageBloom,
    imports: BTreeMap<u64, String>,
    read_hints: SegmentHints,
    write_hints: SegmentHints,
}

impl World {
    fn new(rng: &mut Rng, code: &[u32]) -> Self {
        let mut fill = |len: usize| (0..len).map(|_| rng.next() as u8).collect::<Vec<u8>>();
        let stack = fill(STACK_SIZE);
        let heap = fill(64 * 1024);
        let data = fill(DATA_SIZE);
        Self {
            text: code.iter().flat_map(|word| word.to_le_bytes()).collect(),
            stack,
            heap,
            data,
        }
    }

    /// The memory `parts` holds now, with the same text.
    fn from_parts(world: &Self, parts: &Parts) -> Self {
        let (stack, heap, data) = parts.snapshot();
        Self {
            text: world.text.clone(),
            stack,
            heap,
            data,
        }
    }

    fn parts(&self) -> Parts {
        let mut thread = GuestThread::new(0, 0, STACK_TOP, STACK_SIZE, TEXT, HOST_RETURN, &[]);
        thread.stack.copy_from_slice(&self.stack);
        let mut heap = GuestHeap::new(HEAP, 1 << 20);
        let block = heap.alloc(self.heap.len(), 16, true).unwrap();
        assert_eq!(block, HEAP);
        heap.bytes_mut()[..self.heap.len()].copy_from_slice(&self.heap);
        let mut bloom = PageBloom::default();
        bloom.mark(IMPORT);
        Parts {
            text: vec![(TEXT, Cow::Owned(self.text.clone()))],
            threads: vec![thread],
            heap,
            data: vec![MappedData {
                address: DATA,
                writable: true,
                executable: false,
                bytes: self.data.clone().into(),
                pages: None,
            }],
            bloom,
            imports: BTreeMap::from([(IMPORT, "_import".to_owned())]),
            read_hints: SegmentHints::new(),
            write_hints: SegmentHints::new(),
        }
    }
}

impl Parts {
    fn memory(&mut self) -> Memory<'_, 'static> {
        Memory {
            current_tid: 0,
            read_hints: &mut self.read_hints,
            write_hints: &mut self.write_hints,
            text: &self.text,
            threads: &mut self.threads,
            heap: &mut self.heap,
            data: &mut self.data,
            pointer_import_bloom: &self.bloom,
            pointer_imports: &self.imports,
        }
    }

    fn snapshot(&self) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        (
            self.threads[0].stack.clone(),
            self.heap.bytes().to_vec(),
            self.data[0].bytes.to_vec(),
        )
    }
}

#[derive(Clone, PartialEq, Debug)]
struct State {
    x: [u64; 32],
    sp: u64,
    pc: u64,
    flags: [bool; 4],
    v: [[u8; 16]; 32],
}

impl State {
    fn random(rng: &mut Rng) -> Self {
        let mut x = [0; 32];
        for value in &mut x {
            *value = random_value(rng);
        }
        let stack_middle = STACK_TOP - STACK_SIZE as u64 / 2;
        let sp = if rng.chance(90) {
            stack_middle + (rng.below(0x400) * 16)
        } else {
            stack_middle + rng.below(0x4000)
        };
        let mut v = [[0; 16]; 32];
        for byte in v.as_flattened_mut() {
            *byte = rng.next() as u8;
        }
        for vector in &mut v {
            if rng.chance(60) {
                *vector = special_vector(rng);
            }
        }
        Self {
            x,
            sp,
            pc: TEXT,
            v,
            flags: [
                rng.chance(50),
                rng.chance(50),
                rng.chance(50),
                rng.chance(50),
            ],
        }
    }

    fn cpu(&self) -> Cpu {
        Cpu {
            x: self.x,
            sp: self.sp,
            pc: self.pc,
            lazy: Default::default(),
            vectors: std::ptr::null_mut(),
            flags: Flags {
                negative: self.flags[0],
                zero: self.flags[1],
                carry: self.flags[2],
                overflow: self.flags[3],
            },
        }
    }

    fn from_cpu(cpu: &Cpu, v: [[u8; 16]; 32]) -> Self {
        Self {
            v,
            x: cpu.x,
            sp: cpu.sp,
            pc: cpu.pc,
            flags: [
                cpu.flags.negative,
                cpu.flags.zero,
                cpu.flags.carry,
                cpu.flags.overflow,
            ],
        }
    }
}

/// Single- and double-precision values where floating-point results differ
/// most easily: NaNs (quiet and signaling, either sign, with payloads),
/// infinities, signed zeros, subnormals, the extremes, and halfway values.
#[rustfmt::skip]
const SPECIAL_F32: &[u32] = &[
    0x7fc0_0000, 0xffc0_0000, 0x7fa0_0001, 0xff80_0001, 0x7fc1_2345, 0x7f80_0000, 0xff80_0000,
    0x0000_0000, 0x8000_0000, 0x0000_0001, 0x8000_0001, 0x007f_ffff, 0x0080_0000, 0x7f7f_ffff,
    0xff7f_ffff, 0x3f80_0000, 0xbf80_0000, 0x3f00_0000, 0x3fc0_0000, 0x4040_0000, 0x4f00_0000,
    0x5f00_0000, 0xcf00_0001, 0x4b80_0000,
];
#[rustfmt::skip]
const SPECIAL_F64: &[u64] = &[
    0x7ff8_0000_0000_0000, 0xfff8_0000_0000_0000, 0x7ff4_0000_0000_0001, 0xfff0_0000_0000_0001,
    0x7ff8_0000_1234_5678, 0x7ff0_0000_0000_0000, 0xfff0_0000_0000_0000, 0, 0x8000_0000_0000_0000,
    1, 0x8000_0000_0000_0001, 0x000f_ffff_ffff_ffff, 0x0010_0000_0000_0000, 0x7fef_ffff_ffff_ffff,
    0x3ff0_0000_0000_0000, 0xbff0_0000_0000_0000, 0x3fe0_0000_0000_0000, 0x3ff8_0000_0000_0000,
    0x4004_0000_0000_0000, 0x43e0_0000_0000_0000, 0xc3e0_0000_0000_0001, 0x41e0_0000_0000_0000,
    0x4330_0000_0000_0000, 0x3810_0000_0000_0000, 0x47ef_ffff_e000_0000, 0x36a0_0000_0000_0000,
];

/// A vector register of special values, as four singles or two doubles.
fn special_vector(rng: &mut Rng) -> [u8; 16] {
    let mut vector = [0; 16];
    if rng.chance(50) {
        for lane in vector.as_chunks_mut::<4>().0 {
            let value = SPECIAL_F32[rng.below(SPECIAL_F32.len() as u64) as usize];
            *lane = value.to_le_bytes();
        }
    } else {
        for lane in vector.as_chunks_mut::<8>().0 {
            let value = SPECIAL_F64[rng.below(SPECIAL_F64.len() as u64) as usize];
            *lane = value.to_le_bytes();
        }
    }
    vector
}

/// The scalar floating-point classes the translator compiles to host
/// floating-point code, any precision.
const FLOATS: &[(Opcode, u32, u32)] = &[
    (Opcode::Float2Source, 0x5f20_0c00, 0x1e20_0800),
    (Opcode::Float1Source, 0x5f20_7c00, 0x1e20_4000),
    (Opcode::FloatCompare, 0x5f20_fc07, 0x1e20_2000),
    (Opcode::FloatConditionalCompare, 0x5f20_0c00, 0x1e20_0400),
    (Opcode::FloatConditionalSelect, 0x5f20_0c00, 0x1e20_0c00),
    (Opcode::FloatIntegerConvert, 0x5f20_fc00, 0x1e20_0000),
    (Opcode::FloatFusedMultiplyAdd, 0x5f00_0000, 0x1f00_0000),
    (Opcode::FloatMoveImmediate, 0x5f20_1fe0, 0x1e20_1000),
];

/// A floating-point or SIMD register instruction the translator covers:
/// half the time a scalar FP class it compiles itself, otherwise anything
/// from the scalar FP and Advanced SIMD encoding space.
fn vector_instruction(rng: &mut Rng) -> u32 {
    if rng.chance(50) {
        return random_instruction(rng, FLOATS);
    }
    loop {
        let word = (rng.next() as u32 & !(0b111 << 25)) | (0b111 << 25);
        let opcode = decode(word);
        if super::super::vector::covers(opcode)
            && opcode != Opcode::SimdMoveImmediate
            && translate::supported(opcode, word)
        {
            return word;
        }
    }
}

/// Register values that make memory accesses land in mapped memory most of
/// the time, with small and arbitrary integers for arithmetic.
fn random_value(rng: &mut Rng) -> u64 {
    match rng.below(10) {
        0..=2 => STACK_TOP - STACK_SIZE as u64 / 2 + rng.below(0x8000) * 8 - 0x2_0000,
        3 => HEAP + 0x8000 + rng.below(0x800) * 8,
        4 => DATA + rng.below(DATA_SIZE as u64 / 8) * 8,
        5 => IMPORT - 64 + rng.below(16) * 8,
        6 => rng.below(64),
        7 => (rng.below(2048) as i64 - 1024) as u64,
        _ => {
            let value = rng.next();
            match rng.below(4) {
                0 => value & 0xffff_ffff,
                1 => value | 0x8000_0000_0000_0000,
                2 => value & 0x8000_0000_ffff_ffff,
                _ => value,
            }
        }
    }
}

/// Encoding patterns per instruction class: fixed bits and their values.
const PATTERNS: &[(Opcode, u32, u32)] = &[
    (Opcode::AddSubImmediate, 0x1f80_0000, 0x1100_0000),
    (Opcode::LogicalImmediate, 0x1f80_0000, 0x1200_0000),
    (Opcode::LogicalShiftedRegister, 0x1f00_0000, 0x0a00_0000),
    (Opcode::DataProcessing1Source, 0x5fff_e000, 0x5ac0_0000),
    (Opcode::DataProcessing2Source, 0x5fe0_0000, 0x1ac0_0000),
    (Opcode::DataProcessing3Source, 0x1f00_0000, 0x1b00_0000),
    (Opcode::ConditionalCompare, 0x3fe0_0410, 0x3a40_0000),
    (Opcode::ExtractRegister, 0x7fa0_0000, 0x1380_0000),
    (Opcode::MoveWide, 0x1f80_0000, 0x1280_0000),
    (Opcode::ConditionalSelect, 0x3fe0_0800, 0x1a80_0000),
    (Opcode::Address, 0x1f00_0000, 0x1000_0000),
    (Opcode::Bitfield, 0x7f80_0000, 0x1300_0000),
    (Opcode::Bitfield, 0x7f80_0000, 0x3300_0000),
    (Opcode::Bitfield, 0x7f80_0000, 0x5300_0000),
    (Opcode::AddSubExtendedRegister, 0x1fe0_0000, 0x0b20_0000),
    (Opcode::AddSubShiftedRegister, 0x1f20_0000, 0x0b00_0000),
    (Opcode::AddSubCarry, 0x1fe0_fc00, 0x1a00_0000),
    (Opcode::HintOrBarrier, 0xffff_ffff, 0xd503_201f),
    (Opcode::LoadStore, 0xbf80_0000, 0xb900_0000),
    (Opcode::LoadStore, 0xbfa0_0c00, 0xb800_0000),
    (Opcode::LoadStore, 0xbfa0_0400, 0xb800_0400),
    (Opcode::LoadStore, 0xbfa0_0c00, 0xb820_0800),
    (Opcode::LoadStore, 0xbfff_fc00, 0xb8bf_c000),
    (Opcode::LoadStore, 0xbfff_fc00, 0x889f_fc00),
    (Opcode::LoadStore, 0xbfff_fc00, 0x88df_fc00),
    (Opcode::LoadStorePair, 0x7e00_0000, 0x2800_0000),
    (Opcode::LoadStorePair, 0x7e00_0000, 0x2800_0000),
    (Opcode::StoreByte, 0xffc0_0000, 0x3900_0000),
    (Opcode::StoreByte, 0xffe0_0c00, 0x3800_0000),
    (Opcode::StoreByte, 0xffe0_0400, 0x3800_0400),
    (Opcode::StoreByte, 0xffe0_0c00, 0x3820_0800),
    (Opcode::StoreByte, 0xffff_fc00, 0x089f_fc00),
    (Opcode::LoadByte, 0xffff_fc00, 0x38bf_c000),
    (Opcode::LoadByte, 0xffff_fc00, 0x08df_fc00),
    (Opcode::LoadByte, 0xff00_0000, 0x3900_0000),
    (Opcode::LoadByte, 0xff20_0000, 0x3800_0000),
    (Opcode::LoadByte, 0xffe0_0c00, 0x3860_0800),
];

/// Loads and stores the full loop runs, which the dispatcher and translator
/// also cover.
const EXTRAS: &[(Opcode, u32, u32)] = &[
    (Opcode::LoadStoreHalfword, 0xff00_0000, 0x7900_0000),
    (Opcode::LoadStoreHalfword, 0xff20_0000, 0x7800_0000),
    (Opcode::LoadStoreHalfword, 0xff20_0000, 0x7820_0000),
    (
        Opcode::LoadStoreHalfword,
        0xbfff_fc00,
        0x089f_fc00 | 0x4000_0000,
    ),
    (Opcode::LoadStoreHalfword, 0xffff_fc00, 0x78bf_c000),
    (Opcode::LoadSignedWord, 0xffc0_0000, 0xb980_0000),
    (Opcode::LoadSignedWord, 0xffe0_0000, 0xb880_0000),
    (Opcode::LoadSignedWord, 0xffe0_0c00, 0xb8a0_0800),
    (Opcode::LoadStoreRcpc, 0x3f20_0c00, 0x1900_0000),
    (Opcode::SimdLoadStore, 0x3f00_0000, 0x3d00_0000),
    (Opcode::SimdLoadStore, 0x3f20_0000, 0x3c00_0000),
    (Opcode::SimdLoadStore, 0x3f20_0c00, 0x3c20_0800),
    (Opcode::SimdLoadStorePair, 0x3e00_0000, 0x2c00_0000),
    (Opcode::AtomicMemory, 0x3f20_0c00, 0x3820_0000),
    (Opcode::CompareAndSwap, 0x3fa0_7c00, 0x08a0_7c00),
    (Opcode::SimdMoveImmediate, 0x9ff8_0c00, 0x0f00_0400),
];

const BRANCHES: &[(Opcode, u32, u32)] = &[
    (Opcode::BranchConditional, 0xff00_0010, 0x5400_0000),
    (Opcode::CompareBranch, 0x7e00_0000, 0x3400_0000),
    (Opcode::TestBitBranch, 0x7e00_0000, 0x3600_0000),
    (Opcode::BranchImmediate, 0x7c00_0000, 0x1400_0000),
    (Opcode::BranchRegister, 0xffdf_fc1f, 0xd61f_0000),
    (Opcode::Return, 0xffff_fc1f, 0xd65f_0000),
];

fn random_instruction(rng: &mut Rng, patterns: &[(Opcode, u32, u32)]) -> u32 {
    loop {
        let (opcode, mask, value) = patterns[rng.below(patterns.len() as u64) as usize];
        let mut word = (rng.next() as u32 & !mask) | value;
        // Favor small immediates in memory instructions so addresses stay
        // in mapped memory, and registers that hold pointers.
        if matches!(
            opcode,
            Opcode::LoadStore
                | Opcode::LoadStorePair
                | Opcode::StoreByte
                | Opcode::LoadByte
                | Opcode::SimdLoadStore
                | Opcode::SimdLoadStorePair
                | Opcode::LoadStoreHalfword
        ) && rng.chance(70)
        {
            word &= !(0x7f << 15) | (0x7 << 15);
        }
        if decode(word) == opcode && translate::supported(opcode, word) {
            return word;
        }
    }
}

/// A conditional branch, which a block continues past when not taken.
fn conditional_branch(rng: &mut Rng) -> u32 {
    loop {
        let word = random_instruction(rng, &BRANCHES[..3]);
        if !(decode(word) == Opcode::BranchConditional && word & 0xe == 0xe) {
            return word;
        }
    }
}

/// Runs the block at `TEXT` with a budget of `budget` in the fast loop, or,
/// with `extras`, in the dispatcher without translation, which adds the
/// loads and stores it runs itself.
fn run_reference(parts: &mut Parts, state: &State, budget: u64, extras: bool) -> (u64, State) {
    let mut pc = state.pc;
    let mut sp = state.sp;
    let mut x = state.x;
    let mut cpu_flags = state.cpu().flags;
    let mut v = state.v;
    let mut opcode_cache = OpcodeCache::new();
    let mut last_fetch = (true, 0);
    let import_bloom = PageBloom::default();
    if extras {
        let mut interpreter = Jit::new(u32::MAX).unwrap();
        let executed = super::run(
            &mut interpreter,
            budget,
            [u64::MAX; 4],
            &mut pc,
            &mut sp,
            &mut x,
            &mut cpu_flags,
            &mut v,
            &mut opcode_cache,
            &mut last_fetch,
            &import_bloom,
            &BTreeMap::new(),
            &mut parts.memory(),
        )
        .unwrap();
        let cpu = Cpu::new(x, sp, pc, cpu_flags);
        return (executed, State::from_cpu(&cpu, v));
    }
    let executed = fastpath::run(
        budget,
        [u64::MAX; 4],
        &mut pc,
        &mut sp,
        &mut x,
        &mut cpu_flags,
        &mut opcode_cache,
        &mut last_fetch,
        &import_bloom,
        &mut parts.memory(),
    )
    .unwrap();
    let cpu = Cpu::new(x, sp, pc, cpu_flags);
    (executed, State::from_cpu(&cpu, v))
}

/// Runs a translated block once. With `cached`, every page of guest memory
/// that can be is in the host-pointer tables first.
fn run_translated(
    jit: &mut Jit,
    block: &[Insn],
    parts: &mut Parts,
    state: &State,
    cached: bool,
) -> (u64, State) {
    let mut pages = Vec::new();
    if cached {
        let regions = [
            (STACK_TOP - STACK_SIZE as u64, STACK_SIZE),
            (HEAP, 64 * 1024),
            (DATA, DATA_SIZE),
            (TEXT, 4096),
        ];
        for (base, len) in regions {
            pages.extend((base..base + len as u64).step_by(4096));
        }
    }
    run_translated_with_pages(jit, block, parts, state, &pages)
}

/// Runs a translated block once with `pages` cached in both host-pointer
/// tables first, where they can be.
fn run_translated_with_pages(
    jit: &mut Jit,
    block: &[Insn],
    parts: &mut Parts,
    state: &State,
    pages: &[u64],
) -> (u64, State) {
    let code = jit
        .translator
        .compile(block, false)
        .expect("block compiles");
    let func = jit.code.append(&code).expect("code buffer space");
    let mut cpu = state.cpu();
    // Half the runs start with the flags as an earlier block leaves them:
    // lazily, with the settled bytes wrong, so a block that reads them
    // without settling them first gets different flags.
    if let Some(lazy) = lazy_equivalent(&cpu.flags, state.x[1] ^ state.pc) {
        cpu.lazy = lazy;
        cpu.flags = Flags {
            negative: !cpu.flags.negative,
            zero: !cpu.flags.zero,
            carry: !cpu.flags.carry,
            overflow: !cpu.flags.overflow,
        };
    }
    let memory = parts.memory();
    jit.mem.validate(&memory);
    for &page in pages {
        jit.mem.fill(&memory, page, false);
        jit.mem.fill(&memory, page, true);
    }
    let mut v = state.v;
    let mut ctx = Ctx {
        budget: block.len() as u64,
    };
    cpu.vectors = &raw mut v;
    let ran = unsafe { (jit.trampoline)(func as usize, &mut cpu, &mut ctx) };
    cpu.settle_flags();
    (ran, State::from_cpu(&cpu, v))
}

fn scan(world: &World) -> Vec<Insn> {
    translate::scan(TEXT, [u64::MAX; 4], |address| {
        let offset = usize::try_from(address - TEXT).ok()?;
        let bytes = world.text.get(offset..offset + 4)?;
        Some(u32::from_le_bytes(bytes.try_into().unwrap()))
    })
}

fn disassemble(block: &[Insn]) -> String {
    block
        .iter()
        .map(|insn| format!("{:#x}: {:08x} {:?}", insn.pc, insn.word, insn.opcode))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Runs `cases` random blocks of up to `length` instructions twice each, so
/// the second run takes the inline memory paths the first one cached.
fn differential(seed: u64, cases: usize, length: u64, with_branch: bool, extras: bool) {
    differential_with(seed, cases, length, with_branch, extras, 0, None);
}

/// [`differential`], with `vectors` percent of the instructions floating-
/// point and SIMD register instructions, which need the dispatcher as the
/// reference, and blocks that store registers as they write them or where
/// they leave, if `write_through` says, instead of as on this host.
fn differential_with(
    seed: u64,
    cases: usize,
    length: u64,
    with_branch: bool,
    extras: bool,
    vectors: u64,
    write_through: Option<bool>,
) {
    let mut rng = Rng(seed);
    let mut jit = Jit::new(1).expect("translator starts");
    if let Some(write_through) = write_through {
        jit.translator.write_through = write_through;
    }
    let mut complete = 0;
    for case in 0..cases {
        let count = 1 + rng.below(length);
        let mut code: Vec<u32> = (0..count)
            .map(|_| {
                if rng.chance(8) {
                    conditional_branch(&mut rng)
                } else if rng.chance(vectors) {
                    vector_instruction(&mut rng)
                } else if extras && rng.chance(25) {
                    random_instruction(&mut rng, EXTRAS)
                } else {
                    random_instruction(&mut rng, PATTERNS)
                }
            })
            .collect();
        if with_branch {
            code.push(random_instruction(&mut rng, BRANCHES));
        }
        let world = World::new(&mut rng, &code);
        let block = scan(&world);
        assert_eq!(
            block.len(),
            code.len(),
            "every generated instruction is covered"
        );
        let mut state = State::random(&mut rng);
        if rng.chance(30) {
            // Return to the host now and then.
            let target = (code.last().unwrap() >> 5) & 31;
            state.x[target as usize] = HOST_RETURN;
        }
        let mut reference = world.parts();
        let mut translated = world.parts();
        if std::env::var_os("YCODE_JIT_TEST_TRACE").is_some() {
            eprintln!("case {case}\n{}\n{state:x?}", disassemble(&block));
        }
        for round in 0..2 {
            // How far the interpreter gets from here, on a copy of memory.
            let start = World::from_parts(&world, &translated);
            let (full_count, _) =
                run_reference(&mut start.parts(), &state, block.len() as u64, extras);
            let (actual_count, actual) =
                run_translated(&mut jit, &block, &mut translated, &state, round == 1);
            // The block must run exactly the interpreter's first instructions.
            let (expected_count, expected) =
                run_reference(&mut reference, &state, actual_count, extras);
            let context = || {
                format!(
                    "case {case} round {round}\n{}\nstart {state:x?}",
                    disassemble(&block)
                )
            };
            assert!(actual_count <= full_count, "ran too far\n{}", context());
            assert_eq!(
                actual_count,
                expected_count,
                "instruction count\n{}",
                context()
            );
            assert_eq!(actual, expected, "registers\n{}", context());
            assert!(
                reference.snapshot() == translated.snapshot(),
                "memory\n{}",
                context()
            );
            if round == 1 && actual_count == full_count {
                complete += 1;
            }
            // Run the same block again from the state where it ended, now
            // with the memory pages cached.
            state = State { pc: TEXT, ..actual };
        }
        if jit.code.used() > 32 * 1024 * 1024 {
            jit.flush();
        }
    }
    // With every page cached, blocks run as far as the interpreter except
    // where they reach the import page or a misaligned stack pointer.
    assert!(
        complete * 10 >= cases * 7,
        "only {complete} of {cases} cached blocks ran as far as the interpreter"
    );
}

#[test]
fn random_register_blocks_match_the_fast_loop() {
    differential(0x9e37_79b9_7f4a_7c15, 3000, 12, true, false);
}

#[test]
fn random_long_blocks_match_the_fast_loop() {
    differential(0x2545_f491_4f6c_dd1d, 600, 60, false, false);
}

#[test]
fn random_blocks_with_halfword_and_rcpc_accesses_match_the_interpreter() {
    differential(0x5851_f42d_4c95_7f2d, 2000, 16, true, true);
}

#[test]
fn random_floating_point_and_simd_blocks_match_the_interpreter() {
    differential_with(0x3c6e_f372_fe94_f82b, 3000, 10, true, true, 60, None);
}

/// The other register policy than this host's default: x86-64 stores each
/// register as it is written, arm64 where the block leaves.
#[test]
fn random_blocks_match_the_interpreter_with_the_other_register_policy() {
    let other = !Jit::new(1).unwrap().translator.write_through;
    differential_with(0x6a09_e667_f3bc_c908, 2000, 16, true, true, 0, Some(other));
    differential_with(0xbb67_ae85_84ca_a73b, 1500, 10, true, true, 60, Some(other));
}

#[test]
fn every_covered_class_translates() {
    let mut rng = Rng(7);
    let mut jit = Jit::new(1).unwrap();
    for &(opcode, mask, value) in PATTERNS.iter().chain(BRANCHES).chain(EXTRAS) {
        for _ in 0..200 {
            let word = (rng.next() as u32 & !mask) | value;
            if decode(word) != opcode || !translate::supported(opcode, word) {
                continue;
            }
            let block = [Insn {
                pc: TEXT,
                word,
                opcode,
                fixed: None,
            }];
            assert!(
                jit.translator.compile(&block, false).is_some(),
                "{word:08x} {opcode:?} compiles"
            );
        }
    }
}

/// A small program of random blocks that branch to each other, run with the
/// dispatcher and with the fast loop for many budgets.
#[test]
fn dispatcher_matches_the_fast_loop_across_budgets() {
    let mut rng = Rng(0xdead_beef_1234_5678);
    for program in 0..40 {
        let blocks = 8;
        let mut starts = Vec::new();
        let mut code = Vec::new();
        for _ in 0..blocks {
            starts.push(code.len());
            let count = 1 + rng.below(10);
            for _ in 0..count {
                code.push(random_instruction(&mut rng, PATTERNS));
            }
            code.push(0); // patched below
        }
        // Each block ends in a conditional branch or CBZ to a random block,
        // falling through to the next one.
        for block in 0..blocks {
            let end = if block + 1 < blocks {
                starts[block + 1] - 1
            } else {
                code.len() - 1
            };
            let target = starts[rng.below(blocks as u64) as usize];
            let displacement = ((target as i64 - end as i64) & 0x7ffff) as u32;
            code[end] = if rng.chance(50) {
                0x5400_0000 | displacement << 5 | rng.below(15) as u32
            } else {
                0xb400_0000 | displacement << 5 | rng.below(31) as u32 | (rng.below(2) as u32) << 24
            };
        }
        // Wrap around from the last block.
        let last = code.len() - 1;
        if decode(code[last]) == Opcode::BranchConditional {
            code[last] = (code[last] & !0xf) | 14;
        } else {
            code[last] = 0x1400_0000 | ((0_i64 - last as i64) as u32 & 0x03ff_ffff);
        }
        let world = World::new(&mut rng, &code);
        let state = State::random(&mut rng);
        for &budget in &[1, 2, 3, 7, 50, 400, 4096] {
            let mut reference = world.parts();
            let (expected_count, expected) = run_reference(&mut reference, &state, budget, false);
            let mut translated = world.parts();
            let mut jit = Jit::new(1 + rng.below(3) as u32).unwrap();
            // Several calls, as the main loop makes after each stop.
            let mut actual = state.clone();
            let mut total = 0;
            let mut calls = 0;
            while total < expected_count && calls < 64 {
                let mut cpu = actual.cpu();
                let mut v = actual.v;
                let mut opcode_cache = OpcodeCache::new();
                let mut last_fetch = (true, 0);
                let import_bloom = PageBloom::default();
                let ran = super::run(
                    &mut jit,
                    expected_count - total,
                    [u64::MAX; 4],
                    &mut cpu.pc,
                    &mut cpu.sp,
                    &mut cpu.x,
                    &mut cpu.flags,
                    &mut v,
                    &mut opcode_cache,
                    &mut last_fetch,
                    &import_bloom,
                    &BTreeMap::new(),
                    &mut translated.memory(),
                )
                .unwrap();
                actual = State::from_cpu(&cpu, v);
                total += ran;
                calls += 1;
                if ran == 0 {
                    break;
                }
            }
            if calls == 1 {
                assert_eq!(total, expected_count, "program {program} budget {budget}");
                assert_eq!(actual, expected, "program {program} budget {budget}");
                assert!(reference.snapshot() == translated.snapshot());
            } else {
                // The fast loop stopped early in one call; compare the state
                // where both stopped with the reference run to that count.
                let mut again = world.parts();
                let (count, state_then) = run_reference(&mut again, &state, total, false);
                assert_eq!(count, total, "program {program} budget {budget}");
                assert_eq!(actual, state_then, "program {program} budget {budget}");
                assert!(again.snapshot() == translated.snapshot());
            }
        }
    }
}

/// Prints the host code for a typical block; run with `--ignored --nocapture`.
/// Accesses at constant distances from one base register share a page
/// check; each must still leave the block, or look its page up itself, where
/// it reaches outside the page the first access found, whichever pages
/// around a page boundary are cached.
#[test]
fn accesses_from_one_base_check_their_own_page() {
    // ldr x2, [x1, #8]; ldr x3, [x1, #16]; ldr x4, [x1]; str x2, [x1, #24];
    // ldr x5, [x1, #0x7f8]; ldp x6, x7, [x1, #-16]; ldrb w8, [x1, #4095];
    // str x3, [x1, #-8]; ldr x9, [x1, #8]
    let code = [
        0xf940_0422_u32,
        0xf940_0823,
        0xf940_0024,
        0xf900_0c22,
        0xf943_fc25,
        0xa97f_1c26,
        0x397f_fc28,
        0xf81f_8023,
        0xf940_0429,
    ];
    let mut rng = Rng(0xba5e);
    let mut jit = Jit::new(1).unwrap();
    let world = World::new(&mut rng, &code);
    let block = scan(&world);
    assert_eq!(block.len(), code.len());
    let mut checked = 0;
    // Inside the data segment, and at its end, above which nothing is mapped.
    for boundary in [DATA + 0x4000, DATA + DATA_SIZE as u64] {
        let pages = [
            boundary - 0x2000,
            boundary - 0x1000,
            boundary,
            boundary + 0x1000,
        ];
        let distances = [-0x1000_i64, -0x800, -0x7f8, -0x20, -0x18, -0x10, -8, 0, 8];
        for distance in distances.into_iter().chain([0x10, 0x18, 0x20, 0x800]) {
            for cached in 0..1_u32 << pages.len() {
                let cached: Vec<u64> = (0..pages.len())
                    .filter(|bit| cached & (1 << bit) != 0)
                    .map(|bit| pages[bit])
                    .collect();
                let mut state = State::random(&mut rng);
                state.x[1] = boundary.wrapping_add_signed(distance);
                let mut reference = world.parts();
                let mut translated = world.parts();
                jit.mem.clear();
                let (count, actual) =
                    run_translated_with_pages(&mut jit, &block, &mut translated, &state, &cached);
                let (expected_count, expected) =
                    run_reference(&mut reference, &state, count, false);
                let context = format!("x1 = {boundary:#x} {distance:+#x}, cached {cached:x?}");
                assert_eq!(count, expected_count, "{context}");
                assert_eq!(actual, expected, "{context}");
                assert!(
                    reference.snapshot() == translated.snapshot(),
                    "memory, {context}"
                );
                // From these bases no access crosses a page, and the cached
                // pages hold every one; from 0x20, the byte load is in the
                // next.
                if boundary == pages[2]
                    && boundary < DATA + DATA_SIZE as u64
                    && cached.len() == pages.len()
                    && [-0x800, 0x20, 0x800].contains(&distance)
                {
                    assert_eq!(count, code.len() as u64, "{context}");
                }
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 2 * 13 * 16);
}

#[test]
#[ignore]
fn show_typical_block() {
    let mut jit = Jit::new(1).unwrap();
    // ldr x0, [x1, #8]; add x0, x0, #1; str x0, [x1, #8]; cmp x0, #5; b.ne -16
    let words = [
        0xf940_0420_u32,
        0x9100_0400,
        0xf900_0420,
        0xf100_141f,
        0x54ff_ff81,
    ];
    let block: Vec<Insn> = words
        .iter()
        .enumerate()
        .map(|(index, &word)| Insn {
            pc: TEXT + index as u64 * 4,
            word,
            opcode: decode(word),
            fixed: None,
        })
        .collect();
    jit.translator.disassemble = true;
    let code = jit.translator.compile(&block, false).unwrap();
    println!("{} bytes\n{}", code.len(), jit.translator.last_disassembly);
}

/// Lazy flags that settle to `flags`, for about half of the seeds that
/// allow one (no operation sets both N and Z, for example).
fn lazy_equivalent(flags: &Flags, seed: u64) -> Option<LazyFlags> {
    if seed & 1 == 0 {
        return None;
    }
    let want = [flags.negative, flags.zero, flags.carry, flags.overflow];
    let values = [0, 1, 2, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff, 0x7fff_ffff_ffff_ffff, 1 << 63, u64::MAX, seed];
    let start = (seed >> 1) as usize;
    for step in 0..6 * values.len() * values.len() {
        let index = (start + step) % (6 * values.len() * values.len());
        let kind = 1 + (index / (values.len() * values.len())) as u64;
        let left = values[index / values.len() % values.len()];
        let right = values[index % values.len()];
        let mut cpu = Cpu::new([0; 32], 0, 0, Flags::default());
        let narrow = |value: u64| if matches!(kind, LazyFlags::SUB32 | LazyFlags::ADD32 | LazyFlags::LOGIC32) { value & 0xffff_ffff } else { value };
        cpu.lazy = LazyFlags { kind, left: narrow(left), right: narrow(right) };
        let lazy = cpu.lazy;
        cpu.settle_flags();
        let got = [cpu.flags.negative, cpu.flags.zero, cpu.flags.carry, cpu.flags.overflow];
        if got == want {
            return Some(lazy);
        }
    }
    None
}

#[test]
fn lazy_flags_settle_like_the_interpreter() {
    let values = [0, 1, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff, 1 << 63, u64::MAX, 0x1234_5678_9abc_def0];
    for &left in &values {
        for &right in &values {
            for (kind, subtract, wide) in [
                (LazyFlags::SUB64, true, true),
                (LazyFlags::SUB32, true, false),
                (LazyFlags::ADD64, false, true),
                (LazyFlags::ADD32, false, false),
            ] {
                let mut expected = Flags::default();
                expected.arithmetic(left, right, subtract, wide);
                let mask = if wide { u64::MAX } else { 0xffff_ffff };
                let mut cpu = Cpu::new([0; 32], 0, 0, Flags::default());
                cpu.lazy = LazyFlags { kind, left: left & mask, right: right & mask };
                cpu.settle_flags();
                let flags = |f: &Flags| [f.negative, f.zero, f.carry, f.overflow];
                assert_eq!(flags(&cpu.flags), flags(&expected), "{kind} {left:#x} {right:#x}");
                assert_eq!(cpu.lazy.kind, LazyFlags::NONE);
            }
        }
    }
}

/// Compiles the blocks in the `YCODE_JIT_CORPUS` file (see
/// `record_corpus`) for Windows x86-64 and reports their total size.
#[test]
#[ignore]
fn x86_64_corpus_size() {
    let path = std::env::var("YCODE_JIT_CORPUS").expect("YCODE_JIT_CORPUS");
    let text = std::fs::read_to_string(path).unwrap();
    let mut translator = translate::Translator::for_target("x86_64-pc-windows-msvc").unwrap();
    let (mut blocks, mut bytes, mut instructions, mut failed) = (0_u64, 0_u64, 0_u64, 0_u64);
    let mut seen = std::collections::HashSet::new();
    for line in text.lines() {
        if !seen.insert(line) {
            continue;
        }
        let mut fields = line.split(' ');
        let guarded = fields.next() == Some("1");
        let pc = u64::from_str_radix(fields.next().unwrap(), 16).unwrap();
        let block: Vec<Insn> = fields
            .enumerate()
            .map(|(index, field)| {
                let (word, fixed) = match field.split_once('=') {
                    Some((word, fixed)) => (word, Some(u64::from_str_radix(fixed, 16).unwrap())),
                    None => (field, None),
                };
                let word = u32::from_str_radix(word, 16).unwrap();
                Insn { pc: pc + 4 * index as u64, word, opcode: decode(word), fixed }
            })
            .collect();
        match translator.compile(&block, guarded) {
            Some(code) => {
                blocks += 1;
                bytes += code.len() as u64;
                instructions += block.len() as u64;
            }
            None => failed += 1,
        }
    }
    println!(
        "{blocks} blocks ({failed} failed), {instructions} instructions, {bytes} bytes, {:.1} bytes per block, {:.2} per instruction",
        bytes as f64 / blocks as f64,
        bytes as f64 / instructions as f64
    );
}

/// Prints the Windows x86-64 code for the instruction words (hex, comma
/// separated) in `YCODE_SHOW_WORDS`, or for the block above.
#[test]
#[ignore]
fn show_typical_block_x86_64() {
    let mut translator = translate::Translator::for_target("x86_64-pc-windows-msvc").unwrap();
    let words: Vec<u32> = std::env::var("YCODE_SHOW_WORDS")
        .map(|text| text.split(',').map(|word| u32::from_str_radix(word.trim().trim_start_matches("0x"), 16).unwrap()).collect())
        .unwrap_or_else(|_| vec![0xf940_0420, 0x9100_0400, 0xf900_0420, 0xf100_141f, 0x54ff_ff81]);
    let block: Vec<Insn> = words
        .iter()
        .enumerate()
        .map(|(index, &word)| Insn { pc: TEXT + index as u64 * 4, word, opcode: decode(word), fixed: None })
        .collect();
    translator.disassemble = true;
    let code = translator.compile(&block, false).unwrap();
    println!("{} bytes\n{}", code.len(), translator.last_disassembly);
}

/// The x86-64 backends (System V and Windows) lower every block the
/// generator makes, so Windows and Linux hosts can translate them too.
#[test]
fn x86_64_backends_compile_random_blocks() {
    for triple in ["x86_64-unknown-linux-gnu", "x86_64-pc-windows-msvc"] {
        let mut translator = translate::Translator::for_target(triple).expect(triple);
        assert!(
            translator.compile_trampoline().is_some(),
            "{triple} trampoline"
        );
        let mut rng = Rng(0x1234_5678 ^ triple.len() as u64);
        for _ in 0..400 {
            let count = 1 + rng.below(12);
            let mut code: Vec<u32> = (0..count)
                .map(|_| {
                    if rng.chance(20) {
                        vector_instruction(&mut rng)
                    } else if rng.chance(30) {
                        random_instruction(&mut rng, EXTRAS)
                    } else {
                        random_instruction(&mut rng, PATTERNS)
                    }
                })
                .collect();
            code.push(random_instruction(&mut rng, BRANCHES));
            let world = World::new(&mut rng, &code);
            let block = scan(&world);
            assert!(
                translator.compile(&block, false).is_some(),
                "{triple}\n{}",
                disassemble(&block)
            );
        }
    }
}

/// Loads from a GOT slot or the stack guard whose address the block fixes
/// take the dispatcher's fixed answer; an instruction that may change the
/// base register in between keeps the load a real one.
#[test]
fn fixed_loads_resolve_only_from_known_addresses() {
    let page = TEXT + 0x4000;
    let slot = page + 0x18;
    // adrp x16, page; ldr x16, [x16, #0x18]; adrp x8, page; add x8, x8, #8;
    // ldr x9, [x8, #0x10]; adrp x10, page; add x10, x10, x1; ldr x11, [x10, #0x18]
    let adrp = |rd: u32| 0x9000_0000 | (1 << 5) | rd;
    let words = [
        adrp(16),
        0xf940_0e10,
        adrp(8),
        0x9100_2108,
        0xf940_0909,
        adrp(10),
        0x8b01_014a,
        0xf940_0d4b,
    ];
    let mut block: Vec<Insn> = words
        .iter()
        .enumerate()
        .map(|(index, &word)| Insn {
            pc: TEXT + index as u64 * 4,
            word,
            opcode: decode(word),
            fixed: None,
        })
        .collect();
    translate::resolve_fixed_loads(&mut block, |address| (address == slot).then_some(slot));
    let fixed: Vec<_> = block.iter().map(|insn| insn.fixed).collect();
    assert_eq!(
        fixed,
        [None, Some(slot), None, None, Some(slot), None, None, None]
    );
    // The translated block sets the registers the dispatcher would.
    let mut jit = Jit::new(1).unwrap();
    let mut world = World::new(&mut Rng(3), &words);
    world.text.resize(0x5000, 0);
    let mut parts = world.parts();
    let mut state = State::random(&mut Rng(4));
    state.x[1] = 0;
    let mut cut = block.clone();
    cut.truncate(5);
    let (ran, after) = run_translated(&mut jit, &cut, &mut parts, &state, false);
    assert_eq!(ran, 5);
    assert_eq!(after.x[16], slot);
    assert_eq!(after.x[9], slot);
    assert_eq!(after.x[8], page + 8);
}

/// The dispatcher answers `__tlv_bootstrap` through a descriptor whose
/// variable already has storage, as one instruction, and leaves a first
/// access to the full loop.
#[test]
fn dispatcher_answers_thread_local_lookups() {
    let descriptor = DATA + 0x3100;
    // nop; add x0, x0, #1
    let world = World::new(&mut Rng(5), &[0xd503_201f, 0x9100_0400]);
    for (stored, expected) in [(true, 2), (false, 0)] {
        let mut parts = world.parts();
        parts
            .imports
            .insert(descriptor, "__tlv_bootstrap".to_owned());
        parts.bloom.mark(descriptor);
        if stored {
            parts.threads[0].tlv_storage.insert(descriptor, HEAP + 0x40);
        }
        let mut import_bloom = PageBloom::default();
        import_bloom.mark(descriptor);
        let mut jit = Jit::new(u32::MAX).unwrap();
        let mut cpu = State::random(&mut Rng(6)).cpu();
        cpu.pc = descriptor;
        cpu.x[0] = descriptor;
        cpu.x[30] = TEXT + 4;
        let mut v = [[0; 16]; 32];
        let ran = super::run(
            &mut jit,
            2,
            [u64::MAX; 4],
            &mut cpu.pc,
            &mut cpu.sp,
            &mut cpu.x,
            &mut cpu.flags,
            &mut v,
            &mut OpcodeCache::new(),
            &mut (true, 0),
            &import_bloom,
            &BTreeMap::new(),
            &mut parts.memory(),
        )
        .unwrap();
        assert_eq!(ran, expected);
        if stored {
            assert_eq!(cpu.x[0], HEAP + 0x41);
            assert_eq!(cpu.pc, TEXT + 8);
        } else {
            assert_eq!((cpu.x[0], cpu.pc), (descriptor, descriptor));
        }
    }
}

/// Every pair (or, for fused multiply-adds, many triples) of special
/// floating-point values through each scalar form the translator compiles
/// itself, in both precisions, gives the full loop handler's bits.
#[test]
fn special_floating_point_values_match_the_handler() {
    // Rd = v0, Rn = v1, Rm = v2, Ra = v3; general registers x4 and x5.
    let mut words = Vec::new();
    for ftype in [0_u32, 1] {
        let scalar = 0x1e20_0000 | (ftype << 22);
        // FMUL, FDIV, FADD, FSUB, FMAX, FMIN, FMAXNM, FMINNM, FNMUL.
        for opcode in 0..=8 {
            words.push(scalar | 0x0800 | (2 << 16) | (opcode << 12) | (1 << 5));
        }
        // FMOV, FABS, FNEG, FSQRT, FCVT, FRINTN, FRINTP, FRINTM, FRINTZ, FRINTA.
        for opcode in [0, 1, 2, 3, 4, 5, 8, 9, 10, 11, 12] {
            words.push(scalar | 0x4000 | (opcode << 15) | (1 << 5));
        }
        // FCMP, FCMP with zero, FCCMP (eq), FCSEL (ne).
        words.push(scalar | 0x2000 | (2 << 16) | (1 << 5));
        words.push(scalar | 0x2008 | (1 << 5));
        words.push(scalar | 0x0400 | (2 << 16) | (1 << 5) | 0b0110);
        words.push(scalar | 0x0c00 | (2 << 16) | (1 << 12) | (1 << 5));
        // FCVT{N,P,M,Z}{S,U} and FCVTA{S,U} to W4 and X4, SCVTF and UCVTF from W5 and X5.
        for sf in [0_u32, 1 << 31] {
            for (rmode, opcode) in [
                (0, 0),
                (0, 1),
                (1, 0),
                (2, 1),
                (3, 0),
                (3, 1),
                (0, 4),
                (0, 5),
            ] {
                words.push(sf | scalar | (rmode << 19) | (opcode << 16) | (1 << 5) | 4);
            }
            for opcode in [2, 3] {
                words.push(sf | scalar | (opcode << 16) | (5 << 5));
            }
        }
        // FMADD, FMSUB, FNMADD, FNMSUB.
        for (o1, o0) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            words.push(
                0x1f00_0000
                    | (ftype << 22)
                    | (o1 << 21)
                    | (2 << 16)
                    | (o0 << 15)
                    | (3 << 10)
                    | (1 << 5),
            );
        }
    }
    let values = |double: bool| -> Vec<[u8; 16]> {
        let mut values: Vec<[u8; 16]> = Vec::new();
        if double {
            for &value in SPECIAL_F64 {
                let mut vector = [0xa5; 16];
                vector[..8].copy_from_slice(&value.to_le_bytes());
                values.push(vector);
            }
        } else {
            for &value in SPECIAL_F32 {
                let mut vector = [0xa5; 16];
                vector[..4].copy_from_slice(&value.to_le_bytes());
                values.push(vector);
            }
        }
        values
    };
    let mut rng = Rng(0x0dd_ba11);
    let mut jit = Jit::new(1).unwrap();
    let mut checked = 0;
    for &word in &words {
        let opcode = decode(word);
        if !translate::supported(opcode, word) {
            continue;
        }
        let double = (word >> 22) & 3 == 1;
        let world = World::new(&mut rng, &[word]);
        let block = scan(&world);
        assert_eq!(block.len(), 1, "{word:08x} is covered");
        let code = jit
            .translator
            .compile(&block, false)
            .expect("block compiles");
        let func = jit.code.append(&code).expect("code buffer space") as usize;
        let values = values(double);
        let fused = opcode == Opcode::FloatFusedMultiplyAdd;
        let cases = if fused {
            3000
        } else {
            values.len() * values.len()
        };
        for case in 0..cases {
            let mut state = State::random(&mut rng);
            let pick = |rng: &mut Rng| values[rng.below(values.len() as u64) as usize];
            if fused {
                state.v[1] = pick(&mut rng);
                state.v[2] = pick(&mut rng);
                state.v[3] = pick(&mut rng);
            } else {
                state.v[1] = values[case / values.len()];
                state.v[2] = values[case % values.len()];
            }
            state.x[5] = SPECIAL_F64[case % SPECIAL_F64.len()] ^ (rng.next() & 0xff);
            let mut parts = world.parts();
            let (count, expected) = run_reference(&mut parts, &state, 1, true);
            assert_eq!(count, 1, "{word:08x} runs in the dispatcher");
            let mut cpu = state.cpu();
            let mut v = state.v;
            let mut ctx = Ctx { budget: 1 };
            cpu.vectors = &raw mut v;
            let ran = unsafe { (jit.trampoline)(func, &mut cpu, &mut ctx) };
            cpu.settle_flags();
            let actual = State::from_cpu(&cpu, v);
            assert_eq!(ran, 1);
            assert_eq!(
                actual, expected,
                "{word:08x} {opcode:?} from v1={:02x?} v2={:02x?} v3={:02x?}",
                state.v[1], state.v[2], state.v[3]
            );
            checked += 1;
        }
    }
    assert!(checked > 40_000, "checked {checked} cases");
}
