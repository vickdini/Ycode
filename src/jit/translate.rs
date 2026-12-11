//! Guest ARM64 to Cranelift IR for the instructions the fast loop covers.
//!
//! Each function here mirrors a handler in `simulator_fastpath.rs` line by
//! line: the same register-31 conventions (zero, the stack pointer, or the
//! raw `x[31]` slot), the same 32-bit masking, the same flag formulas, and
//! the same conditions for leaving an instruction to the interpreter. The
//! differential tests in `tests.rs` run both on random instructions.

use super::super::{HOST_RETURN, SENTINEL_PC_MIN, decode_bitmask};
use super::{CACHE_MASK, CacheSlot, Ctx, LazyFlags, TLB_ENTRIES};
use crate::simulator_arm64::{Opcode, decode};
use cranelift_codegen::ir::condcodes::FloatCC;
use cranelift_codegen::ir::condcodes::{CondCode, IntCC};
use cranelift_codegen::ir::types::{F32, F64, I8, I16, I32, I64};
use cranelift_codegen::ir::{
    AbiParam, Block, Function, InstBuilder, InstructionData, MemFlagsData, Opcode as Op, SigRef,
    Signature, Type, UserFuncName, Value, ValueDef,
};
use cranelift_codegen::isa::{CallConv, OwnedTargetIsa, TargetFrontendConfig};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::{Context, control::ControlPlane};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use std::mem::offset_of;

/// The longest block, in instructions.
pub(super) const MAX_BLOCK: usize = 64;

#[derive(Clone, Copy, Debug)]
pub(super) struct Insn {
    pub pc: u64,
    pub word: u32,
    pub opcode: Opcode,
    /// For a load whose address is fixed and which the full loop answers
    /// with a fixed value (a callable pointer import or the stack guard),
    /// that value.
    pub fixed: Option<u64>,
}

/// Finds 64-bit loads whose address the block fixes, and records the value
/// `resolve` gives for that address, if any: the answer the dispatcher's
/// `special_load` gives for a callable pointer import, the stack guard
/// import, or the stack guard. Import stubs, calls through the GOT, and
/// stack protector checks load this way.
///
/// Register values are tracked through ADRP, ADD and SUB immediate, MOVZ,
/// MOVK, MOV, and resolved loads. Any other instruction forgets every
/// register it may write: Rd or Rt, Rt2, the base, and Rs, so a value is
/// only known while nothing else can have changed it.
pub(super) fn resolve_fixed_loads(block: &mut [Insn], resolve: impl Fn(u64) -> Option<u64>) {
    let mut known = [None::<u64>; 32];
    for insn in block.iter_mut() {
        let word = insn.word;
        let rd = (word & 31) as usize;
        let rn = ((word >> 5) & 31) as usize;
        let rm = ((word >> 16) & 31) as usize;
        let value = match insn.opcode {
            // ADRP.
            Opcode::Address if word >> 31 == 1 => {
                let immediate = ((word >> 5) & 0x7ffff) << 2 | ((word >> 29) & 3);
                let displacement = i64::from((immediate as i32) << 11 >> 11);
                Some((insn.pc & !0xfff).wrapping_add_signed(displacement << 12))
            }
            // 64-bit ADD or SUB immediate without flags, from a register.
            Opcode::AddSubImmediate if word & 0xa000_0000 == 0x8000_0000 && rn != 31 => {
                let immediate = u64::from((word >> 10) & 0xfff) << (((word >> 22) & 1) * 12);
                known[rn].map(|base| {
                    if word & (1 << 30) != 0 {
                        base.wrapping_sub(immediate)
                    } else {
                        base.wrapping_add(immediate)
                    }
                })
            }
            // 64-bit MOVZ and MOVK.
            Opcode::MoveWide if word >> 29 == 0b110 || word >> 29 == 0b111 => {
                let shift = ((word >> 21) & 3) * 16;
                let immediate = u64::from((word >> 5) & 0xffff) << shift;
                if word >> 29 == 0b110 {
                    Some(immediate)
                } else {
                    known[rd].map(|old| (old & !(0xffff << shift)) | immediate)
                }
            }
            // MOV Xd, Xm (ORR Xd, XZR, Xm).
            Opcode::LogicalShiftedRegister if word & 0xffe0_ffe0 == 0xaa00_03e0 => {
                if rm == 31 {
                    Some(0)
                } else {
                    known[rm]
                }
            }
            // LDR Xt, [Xn, #imm]: 64-bit, unsigned scaled offset.
            Opcode::LoadStore if word & 0xffc0_0000 == 0xf940_0000 && rn != 31 => {
                let offset = u64::from((word >> 10) & 0xfff) * 8;
                insn.fixed = known[rn].and_then(|base| resolve(base.wrapping_add(offset)));
                insn.fixed
            }
            _ => None,
        };
        for field in [rd, rn, ((word >> 10) & 31) as usize, rm] {
            known[field] = None;
        }
        if rd != 31 {
            known[rd] = value;
        }
    }
}

/// Collects the block starting at `pc`: instructions the translator covers,
/// up to and including the first branch, within one 4 KiB page, and stopping
/// before a sentinel or hook address.
pub(super) fn scan(
    pc: u64,
    stops: [u64; 4],
    mut fetch: impl FnMut(u64) -> Option<u32>,
) -> Vec<Insn> {
    let mut block = Vec::new();
    let mut address = pc;
    while block.len() < MAX_BLOCK {
        if !block.is_empty()
            && (address & 0xfff == 0 || address >= SENTINEL_PC_MIN || stops.contains(&address))
        {
            break;
        }
        if address >= SENTINEL_PC_MIN || stops.contains(&address) {
            break;
        }
        let Some(word) = fetch(address) else {
            break;
        };
        let opcode = decode(word);
        if !supported(opcode, word) {
            break;
        }
        block.push(Insn {
            pc: address,
            word,
            opcode,
            fixed: None,
        });
        if ends_block(opcode, word) {
            break;
        }
        address += 4;
    }
    block
}

/// Unconditional branches end a block. A conditional branch leaves the
/// block when taken and continues with the next instruction otherwise.
fn ends_block(opcode: Opcode, word: u32) -> bool {
    use Opcode::*;
    matches!(opcode, BranchImmediate | BranchRegister | Return)
        || (opcode == BranchConditional && word & 0xe == 0xe)
}

/// Whether a block may end at this instruction whatever follows it.
pub(super) fn ends_block_opcode(opcode: Opcode) -> bool {
    use Opcode::*;
    matches!(
        opcode,
        BranchImmediate | BranchRegister | Return | BranchConditional
    )
}

fn is_conditional_branch(opcode: Opcode) -> bool {
    use Opcode::*;
    matches!(opcode, BranchConditional | CompareBranch | TestBitBranch)
}

/// Whether the translator covers this instruction: the fast loop runs it
/// without an error and without a fixed reason to leave it to the full loop.
pub(super) fn supported(opcode: Opcode, insn: u32) -> bool {
    use Opcode::*;
    let wide = insn >> 31 == 1;
    match opcode {
        AddSubImmediate | BranchConditional | CompareBranch | BranchImmediate | HintOrBarrier
        | ConditionalCompare | BranchRegister | ConditionalSelect | TestBitBranch | Address
        | Return | StoreByte | LoadByte | LoadStoreHalfword | LoadSignedWord | LoadStoreRcpc
        | AtomicMemory | CompareAndSwap | AddSubCarry => true,
        SimdLoadStore | SimdLoadStorePair => vector_op(opcode, insn).is_some(),
        SimdMoveImmediate => move_immediate_masks(insn).is_some(),
        _ if super::super::vector::covers(opcode) => vector_supported(opcode, insn),
        LogicalImmediate => decode_bitmask(
            (insn >> 22) & 1,
            (insn >> 10) & 0x3f,
            (insn >> 16) & 0x3f,
            wide,
        )
        .is_some(),
        LogicalShiftedRegister => wide || (insn >> 10) & 63 < 32,
        DataProcessing1Source => matches!(
            ((insn >> 10) & 0x3f, wide),
            (0..=2, _) | (3, true) | (4 | 5, _)
        ),
        DataProcessing2Source => matches!((insn >> 10) & 0x3f, 2 | 3 | 8..=11),
        DataProcessing3Source => matches!(
            (wide, (insn >> 21) & 7, (insn >> 15) & 1),
            (true, 0 | 1 | 5, _) | (false, 0, _) | (true, 2 | 6, 0)
        ),
        ExtractRegister => {
            let n = (insn >> 22) & 1 != 0;
            n == wide && (wide || (insn >> 10) & 63 < 32)
        }
        MoveWide => {
            let shift = ((insn >> 21) & 3) * 16;
            !(!wide && shift >= 32) && (insn & 31 == 31 || (insn >> 29) & 3 != 1)
        }
        Bitfield => {
            let width = if wide { 64 } else { 32 };
            (insn >> 10) & 63 < width
                && (insn >> 16) & 63 < width
                && ((insn >> 22) & 1 != 0) == wide
        }
        AddSubExtendedRegister => (insn >> 10) & 7 <= 4,
        AddSubShiftedRegister => (wide || (insn >> 10) & 63 < 32) && (insn >> 22) & 3 != 3,
        LoadStore => {
            let op = MemOp::load_store(insn);
            !(op.writeback && op.base != 31 && op.base == op.rt)
        }
        LoadStorePair => {
            let op = MemOp::pair(insn);
            !((op.load && op.rt == op.rt2)
                || (op.mode != 2 && op.base != 31 && (op.rt == op.base || op.rt2 == op.base)))
        }
        _ => false,
    }
}

/// Whether the full loop's floating-point and SIMD handler runs `word`
/// without an error. Errors depend only on the instruction's fields, so two
/// sample states settle it.
fn vector_supported(opcode: Opcode, word: u32) -> bool {
    [0_u8, 0x5a].iter().all(|&fill| {
        let mut vectors = [[fill; 16]; 32];
        let mut x = [u64::from(fill) * 0x0101_0101_0101_0101; 32];
        let mut flags = crate::simulator_threads::Flags::default();
        matches!(
            super::super::vector::execute(opcode, word, 0, &mut vectors, &mut x, &mut flags),
            Ok(true)
        )
    })
}

/// The address, size, and direction of the memory access a covered load or
/// store makes from the given registers, for caching its page.
pub(super) fn access(
    opcode: Opcode,
    word: u32,
    x: &[u64; 32],
    sp: u64,
) -> Option<(u64, u32, bool)> {
    let op = match opcode {
        Opcode::LoadStore => MemOp::load_store(word),
        Opcode::LoadStorePair => MemOp::pair(word),
        Opcode::StoreByte => MemOp::byte(word, false),
        Opcode::LoadByte => MemOp::byte(word, true),
        Opcode::SimdLoadStore | Opcode::SimdLoadStorePair => {
            let (op, pair) = vector_op(opcode, word)?;
            let (address, _) = op.address(if op.base == 31 { sp } else { x[op.base] }, x);
            return Some((address, op.width * if pair { 2 } else { 1 }, !op.load));
        }
        Opcode::AtomicMemory | Opcode::CompareAndSwap => {
            let base = ((word >> 5) & 31) as usize;
            let address = if base == 31 { sp } else { x[base] };
            return Some((address, 1 << (word >> 30), true));
        }
        _ => extra(opcode, word)?.0,
    };
    let (address, _) = op.address(if op.base == 31 { sp } else { x[op.base] }, x);
    let size = if opcode == Opcode::LoadStorePair {
        op.width * 2
    } else {
        op.width
    };
    Some((address, size, !op.load))
}

/// The fields of a 32- or 64-bit LDR or STR, for the dispatcher.
pub(super) fn load_store_fields(word: u32) -> MemOp {
    MemOp::load_store(word)
}

/// A vector load or store: LDR and STR of B, H, S, D, and Q registers, or
/// LDP and STP of S, D, and Q registers, with whether it is a pair. `rt` and
/// `rt2` name vector registers.
fn vector_op(opcode: Opcode, insn: u32) -> Option<(MemOp, bool)> {
    let rt = (insn & 31) as usize;
    let base = ((insn >> 5) & 31) as usize;
    let load = insn & (1 << 22) != 0;
    match opcode {
        Opcode::SimdLoadStore => {
            let width = match ((insn >> 30) & 3, (insn >> 23) & 1) {
                (0, 0) => 1,
                (1, 0) => 2,
                (2, 0) => 4,
                (3, 0) => 8,
                (0, 1) => 16,
                _ => return None,
            };
            let register_offset = insn & (1 << 24) == 0 && insn & (1 << 21) != 0;
            let (offset, mode) = if register_offset {
                (
                    Offset::Register {
                        rm: ((insn >> 16) & 31) as usize,
                        option: (insn >> 13) & 7,
                        scale: if insn & (1 << 12) != 0 {
                            width as u64
                        } else {
                            1
                        },
                    },
                    0,
                )
            } else if insn & (1 << 24) != 0 {
                (
                    Offset::Immediate(i64::from((insn >> 10) & 0xfff) * i64::from(width)),
                    0,
                )
            } else {
                let immediate = ((insn >> 12) & 0x1ff) as i16;
                (
                    Offset::Immediate(i64::from(immediate << 7 >> 7)),
                    (insn >> 10) & 3,
                )
            };
            Some((
                MemOp {
                    rt,
                    rt2: 31,
                    base,
                    width,
                    load,
                    offset,
                    mode,
                    writeback: mode & 1 != 0,
                },
                false,
            ))
        }
        Opcode::SimdLoadStorePair => {
            let width = match (insn >> 30) & 3 {
                0 => 4,
                1 => 8,
                2 => 16,
                _ => return None,
            };
            let mode = (insn >> 23) & 3;
            let immediate = ((insn >> 15) & 0x7f) as i8;
            Some((
                MemOp {
                    rt,
                    rt2: ((insn >> 10) & 31) as usize,
                    base,
                    width,
                    load,
                    offset: Offset::Immediate(i64::from(immediate << 1 >> 1) * i64::from(width)),
                    mode,
                    writeback: mode & 1 != 0,
                },
                true,
            ))
        }
        _ => None,
    }
}

/// What MOVI, MVNI, ORR, or BIC (vector, immediate) does to each 64-bit
/// lane, found by running the interpreter's handler on all-zero and all-one
/// registers: `(previous & keep) | set`. `None` if a bit would invert.
fn move_immediate_masks(insn: u32) -> Option<[(u64, u64); 2]> {
    let mut zeros = [0; 16];
    let mut ones = [0xff; 16];
    super::super::simd_move_immediate(insn, &mut zeros);
    super::super::simd_move_immediate(insn, &mut ones);
    let mut lanes = [(0, 0); 2];
    for (lane, masks) in lanes.iter_mut().enumerate() {
        let zero = u64::from_le_bytes(zeros[lane * 8..lane * 8 + 8].try_into().unwrap());
        let one = u64::from_le_bytes(ones[lane * 8..lane * 8 + 8].try_into().unwrap());
        if zero & !one != 0 {
            return None;
        }
        *masks = (zero ^ one, zero & one);
    }
    Some(lanes)
}

/// Runs a vector load or store, an LSE atomic, CAS, or a vector move
/// immediate as the full loop does, or returns `None`, before changing any
/// state, where the full loop would report an error.
pub(super) fn interpret_vector(
    opcode: Opcode,
    word: u32,
    cpu: &mut super::Cpu,
    vectors: &mut [[u8; 16]; 32],
    memory: &mut super::Memory<'_, '_>,
) -> Option<()> {
    let rt = (word & 31) as usize;
    let base_register = ((word >> 5) & 31) as usize;
    match opcode {
        Opcode::SimdLoadStore | Opcode::SimdLoadStorePair => {
            let (op, pair) = vector_op(opcode, word)?;
            if op.base == 31 && !cpu.sp.is_multiple_of(16) {
                return None;
            }
            let base = if op.base == 31 {
                cpu.sp
            } else {
                cpu.x[op.base]
            };
            let (address, updated) = op.address(base, &cpu.x);
            let width = op.width as usize;
            let size = if pair { width * 2 } else { width };
            if memory.has_import(
                address.saturating_sub(7),
                address.saturating_add(size as u64 - 1),
            ) {
                return None;
            }
            if op.load {
                let bytes = super::super::fast_read_bytes(
                    address,
                    size,
                    memory.current_tid,
                    memory.read_hints,
                    memory.text,
                    memory.threads,
                    memory.heap,
                    memory.data,
                )?;
                vectors[op.rt] = [0; 16];
                vectors[op.rt][..width].copy_from_slice(&bytes[..width]);
                if pair {
                    vectors[op.rt2] = [0; 16];
                    vectors[op.rt2][..width].copy_from_slice(&bytes[width..size]);
                }
            } else {
                let bytes = super::super::fast_writable_slice(
                    address,
                    size,
                    memory.current_tid,
                    memory.write_hints,
                    memory.threads,
                    memory.heap,
                    memory.data,
                )?;
                bytes[..width].copy_from_slice(&vectors[op.rt][..width]);
                if pair {
                    bytes[width..size].copy_from_slice(&vectors[op.rt2][..width]);
                }
            }
            if op.writeback {
                if op.base == 31 {
                    cpu.sp = updated;
                } else {
                    cpu.x[op.base] = updated;
                }
            }
        }
        Opcode::AtomicMemory => {
            let width = 1_usize << (word >> 30);
            let address = if base_register == 31 {
                cpu.sp
            } else {
                cpu.x[base_register]
            };
            if !address.is_multiple_of(width as u64)
                || memory
                    .pointer_imports
                    .range(address.saturating_sub(7)..=address.saturating_add(width as u64 - 1))
                    .next()
                    .is_some()
            {
                return None;
            }
            let rs = ((word >> 16) & 31) as usize;
            let operand = if rs == 31 { 0 } else { cpu.x[rs] };
            let cell = super::super::writable_slice(
                address,
                width,
                memory.threads,
                memory.heap,
                memory.data,
            )?;
            let previous = super::super::load_word(cell, 0, width).ok()?;
            let updated = atomic_result(word, width, previous, operand);
            cell.copy_from_slice(&updated.to_le_bytes()[..width]);
            if rt != 31 {
                cpu.x[rt] = previous;
            }
        }
        Opcode::CompareAndSwap => {
            let width = 1_usize << (word >> 30);
            let address = if base_register == 31 {
                cpu.sp
            } else {
                cpu.x[base_register]
            };
            let rs = ((word >> 16) & 31) as usize;
            let expected = if rs == 31 { 0 } else { cpu.x[rs] };
            let replacement = if rt == 31 { 0 } else { cpu.x[rt] };
            let cell = super::super::writable_slice(
                address,
                width,
                memory.threads,
                memory.heap,
                memory.data,
            )?;
            let current = super::super::load_word(cell, 0, width).ok()?;
            let mask = if width == 8 {
                u64::MAX
            } else {
                (1_u64 << (width * 8)) - 1
            };
            if current == expected & mask {
                cell.copy_from_slice(&replacement.to_le_bytes()[..width]);
            }
            if rs != 31 {
                cpu.x[rs] = current;
            }
        }
        Opcode::SimdMoveImmediate => super::super::simd_move_immediate(word, &mut vectors[rt]),
        _ => return None,
    }
    Some(())
}

/// The value an LSE atomic stores, as the full loop computes it.
fn atomic_result(word: u32, width: usize, previous: u64, operand: u64) -> u64 {
    if word & (1 << 15) != 0 {
        return operand;
    }
    match (word >> 12) & 7 {
        0 => previous.wrapping_add(operand),
        1 => previous & !operand,
        2 => previous ^ operand,
        3 => previous | operand,
        4 if width == 8 => (previous as i64).max(operand as i64) as u64,
        4 => (previous as i32).max(operand as i32) as u64,
        5 if width == 8 => (previous as i64).min(operand as i64) as u64,
        5 => (previous as i32).min(operand as i32) as u64,
        6 => previous.max(operand),
        _ => previous.min(operand),
    }
}

/// How a load widens the bytes it reads.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Extend {
    Zero,
    /// Sign-extends to 64 bits.
    Sign64,
    /// Sign-extends to 32 bits, then zero-extends.
    Sign32,
}

/// The loads and stores the full loop runs and the translator mirrors: LDRH,
/// STRH, LDRSH, LDRSW, and the RCpc forms (LDAPUR, STLUR, and their sizes).
fn extra(opcode: Opcode, word: u32) -> Option<(MemOp, Extend)> {
    match opcode {
        Opcode::LoadStoreHalfword => Some(MemOp::halfword(word)),
        Opcode::LoadSignedWord => Some(MemOp::signed_word(word)),
        Opcode::LoadStoreRcpc => Some(MemOp::rcpc(word)),
        _ => None,
    }
}

/// Runs one of the [`extra`] loads and stores as the full loop does, or
/// returns `None`, before changing any state, where the full loop would
/// report an error, so the full loop runs it and reports that error.
pub(super) fn interpret_extra(
    opcode: Opcode,
    word: u32,
    cpu: &mut super::Cpu,
    memory: &mut super::Memory<'_, '_>,
) -> Option<()> {
    let (op, extend) = extra(opcode, word)?;
    if op.base == 31 && !cpu.sp.is_multiple_of(16) {
        return None;
    }
    let (address, updated) = op.address(
        if op.base == 31 {
            cpu.sp
        } else {
            cpu.x[op.base]
        },
        &cpu.x,
    );
    let width = op.width as usize;
    if op.load {
        let raw = memory.read(address, width)?;
        if op.rt != 31 {
            cpu.x[op.rt] = extend_value(raw, op.width, extend);
        }
    } else {
        if memory.has_import(
            address.saturating_sub(7),
            address.saturating_add(width as u64 - 1),
        ) {
            return None;
        }
        let value = if op.rt == 31 { 0 } else { cpu.x[op.rt] };
        super::super::store_word(memory.write(address, width)?, value);
    }
    if op.writeback {
        if op.base == 31 {
            cpu.sp = updated;
        } else {
            cpu.x[op.base] = updated;
        }
    }
    Some(())
}

fn extend_value(raw: u64, width: u32, extend: Extend) -> u64 {
    let bits = width * 8;
    let signed = ((raw << (64 - bits)) as i64) >> (64 - bits);
    match extend {
        Extend::Zero => raw,
        Extend::Sign64 => signed as u64,
        Extend::Sign32 => u64::from(signed as u32),
    }
}

/// How a load or store forms its address.
#[derive(Clone, Copy)]
enum Offset {
    Immediate(i64),
    /// An extended index register, multiplied by `scale`.
    Register {
        rm: usize,
        option: u32,
        scale: u64,
    },
}

#[derive(Clone, Copy)]
pub(super) struct MemOp {
    pub rt: usize,
    rt2: usize,
    pub base: usize,
    pub width: u32,
    pub load: bool,
    offset: Offset,
    mode: u32,
    pub writeback: bool,
}

impl MemOp {
    /// The access address and the written-back base, from register values.
    pub(super) fn address(&self, base: u64, x: &[u64; 32]) -> (u64, u64) {
        let displacement = match self.offset {
            Offset::Immediate(value) => value as u64,
            Offset::Register { rm, option, scale } => {
                let index = if rm == 31 { 0 } else { x[rm] };
                super::super::extend_register(index, option).wrapping_mul(scale)
            }
        };
        let updated = base.wrapping_add(displacement);
        (if self.mode == 1 { base } else { updated }, updated)
    }

    /// The fields `Cpu::load_store` reads.
    fn load_store(insn: u32) -> Self {
        let width = if insn & (1 << 30) != 0 { 8 } else { 4 };
        let acquire = insn & 0xbfff_fc00 == 0xb8bf_c000;
        let ordered = matches!(insn & 0xbfff_fc00, 0x889f_fc00 | 0x88df_fc00);
        let register_offset = !acquire && !ordered && insn & 0xbfa0_0c00 == 0xb820_0800;
        let offset = if acquire || ordered {
            Offset::Immediate(0)
        } else if register_offset {
            Offset::Register {
                rm: ((insn >> 16) & 31) as usize,
                option: (insn >> 13) & 7,
                scale: if insn & (1 << 12) == 0 {
                    1
                } else {
                    width as u64
                },
            }
        } else if insn & (1 << 24) != 0 {
            Offset::Immediate(i64::from((insn >> 10) & 0xfff) * i64::from(width))
        } else {
            let immediate = ((insn >> 12) & 0x1ff) as i16;
            Offset::Immediate(i64::from(immediate << 7 >> 7))
        };
        let scaled = insn & (1 << 24) != 0;
        let mode = if scaled || register_offset || acquire || ordered {
            0
        } else {
            (insn >> 10) & 3
        };
        Self {
            rt: (insn & 31) as usize,
            rt2: 31,
            base: ((insn >> 5) & 31) as usize,
            width,
            load: acquire || insn & (1 << 22) != 0,
            offset,
            mode,
            writeback: mode & 1 != 0,
        }
    }

    /// The fields `Cpu::load_store_pair` reads.
    fn pair(insn: u32) -> Self {
        let width = if insn >> 31 == 1 { 8 } else { 4 };
        let mode = (insn >> 23) & 3;
        let immediate = ((insn >> 15) & 0x7f) as i8;
        Self {
            rt: (insn & 31) as usize,
            rt2: ((insn >> 10) & 31) as usize,
            base: ((insn >> 5) & 31) as usize,
            width,
            load: insn & (1 << 22) != 0,
            offset: Offset::Immediate(i64::from(immediate << 1 >> 1) * i64::from(width)),
            mode,
            writeback: mode & 1 != 0,
        }
    }

    /// The fields the full loop's halfword handler reads.
    fn halfword(insn: u32) -> (Self, Extend) {
        let acquire = insn & 0xffff_fc00 == 0x78bf_c000;
        let ordered = matches!(insn & 0xffff_fc00, 0x489f_fc00 | 0x48df_fc00);
        let register_offset =
            !acquire && !ordered && insn & (1 << 24) == 0 && insn & (1 << 21) != 0;
        let (offset, mode) = if acquire || ordered {
            (Offset::Immediate(0), 0)
        } else if register_offset {
            (
                Offset::Register {
                    rm: ((insn >> 16) & 31) as usize,
                    option: (insn >> 13) & 7,
                    scale: if insn & (1 << 12) != 0 { 2 } else { 1 },
                },
                0,
            )
        } else if insn & (1 << 24) != 0 {
            (Offset::Immediate(i64::from((insn >> 10) & 0xfff) * 2), 0)
        } else {
            let immediate = ((insn >> 12) & 0x1ff) as i16;
            (
                Offset::Immediate(i64::from(immediate << 7 >> 7)),
                (insn >> 10) & 3,
            )
        };
        let opc = if acquire {
            1
        } else if ordered {
            u32::from(insn & (1 << 22) != 0)
        } else {
            (insn >> 22) & 3
        };
        let extend = match opc {
            2 => Extend::Sign64,
            3 => Extend::Sign32,
            _ => Extend::Zero,
        };
        (
            Self {
                rt: (insn & 31) as usize,
                rt2: 31,
                base: ((insn >> 5) & 31) as usize,
                width: 2,
                load: opc != 0,
                offset,
                mode,
                writeback: mode & 1 != 0,
            },
            extend,
        )
    }

    /// The fields the full loop's LDRSW handler reads.
    fn signed_word(insn: u32) -> (Self, Extend) {
        let register_offset = insn & (1 << 24) == 0 && insn & (1 << 21) != 0;
        let (offset, mode) = if register_offset {
            (
                Offset::Register {
                    rm: ((insn >> 16) & 31) as usize,
                    option: (insn >> 13) & 7,
                    scale: if insn & (1 << 12) != 0 { 4 } else { 1 },
                },
                0,
            )
        } else if insn & (1 << 24) != 0 {
            (Offset::Immediate(i64::from((insn >> 10) & 0xfff) * 4), 0)
        } else {
            let immediate = ((insn >> 12) & 0x1ff) as i16;
            (
                Offset::Immediate(i64::from(immediate << 7 >> 7)),
                (insn >> 10) & 3,
            )
        };
        (
            Self {
                rt: (insn & 31) as usize,
                rt2: 31,
                base: ((insn >> 5) & 31) as usize,
                width: 4,
                load: true,
                offset,
                mode,
                writeback: mode & 1 != 0,
            },
            Extend::Sign64,
        )
    }

    /// The fields the full loop's RCpc handler reads.
    fn rcpc(insn: u32) -> (Self, Extend) {
        let width = 1 << ((insn >> 30) & 3);
        let opc = (insn >> 22) & 3;
        let immediate = ((insn >> 12) & 0x1ff) as i16;
        let extend = match (opc, width) {
            (2, 1 | 2 | 4) => Extend::Sign64,
            (3, 1 | 2) => Extend::Sign32,
            _ => Extend::Zero,
        };
        (
            Self {
                rt: (insn & 31) as usize,
                rt2: 31,
                base: ((insn >> 5) & 31) as usize,
                width,
                load: opc != 0,
                offset: Offset::Immediate(i64::from(immediate << 7 >> 7)),
                mode: 0,
                writeback: false,
            },
            extend,
        )
    }

    /// The fields `Cpu::store_byte` and `Cpu::load_byte` read.
    fn byte(insn: u32, load: bool) -> Self {
        let special = if load {
            matches!(insn & 0xffff_fc00, 0x38bf_c000 | 0x08df_fc00)
        } else {
            insn & 0xffff_fc00 == 0x089f_fc00
        };
        let register_offset = !special && insn & (1 << 24) == 0 && insn & (1 << 21) != 0;
        let (offset, mode) = if special {
            (Offset::Immediate(0), 0)
        } else if register_offset {
            (
                Offset::Register {
                    rm: ((insn >> 16) & 31) as usize,
                    option: (insn >> 13) & 7,
                    scale: 1,
                },
                0,
            )
        } else if insn & (1 << 24) != 0 {
            (Offset::Immediate(i64::from((insn >> 10) & 0xfff)), 0)
        } else {
            let immediate = ((insn >> 12) & 0x1ff) as i16;
            (
                Offset::Immediate(i64::from(immediate << 7 >> 7)),
                (insn >> 10) & 3,
            )
        };
        Self {
            rt: (insn & 31) as usize,
            rt2: 31,
            base: ((insn >> 5) & 31) as usize,
            width: 1,
            load,
            offset,
            mode,
            writeback: mode & 1 != 0,
        }
    }
}

const SP: usize = 32;
const X_OFFSET: i32 = offset_of!(super::Cpu, x) as i32;
const SP_OFFSET: i32 = offset_of!(super::Cpu, sp) as i32;
const PC_OFFSET: i32 = offset_of!(super::Cpu, pc) as i32;
const FLAGS_OFFSET: i32 = offset_of!(super::Cpu, flags) as i32;
const LAZY_OFFSET: i32 = offset_of!(super::Cpu, lazy) as i32;
const LAZY_KIND_OFFSET: i32 = LAZY_OFFSET + offset_of!(LazyFlags, kind) as i32;
const LAZY_LEFT_OFFSET: i32 = LAZY_OFFSET + offset_of!(LazyFlags, left) as i32;
const LAZY_RIGHT_OFFSET: i32 = LAZY_OFFSET + offset_of!(LazyFlags, right) as i32;
const BUDGET_OFFSET: i32 = offset_of!(Ctx, budget) as i32;
const VECTORS_OFFSET: i32 = offset_of!(super::Cpu, vectors) as i32;

fn register_offset(index: usize) -> i32 {
    if index == SP {
        SP_OFFSET
    } else {
        X_OFFSET + index as i32 * 8
    }
}

/// Where an exit sets the guest program counter from.
#[derive(Clone, Copy)]
enum Target {
    Constant(u64),
    Dynamic(Value),
}

/// A way out of the block, with the guest registers and flags it must store
/// first: those the block changed before reaching it.
struct Exit {
    block: Block,
    pc: Target,
    count: u64,
    /// Whether the exit may continue straight into the next translated block.
    chain: bool,
    state: Vec<(i32, Value)>,
    /// The flags to store, if the block changed them.
    flags: Option<Nzcv>,
}

/// The guest's NZCV flags within a block. A flag-setting instruction only
/// records its operands; conditions test them directly, and the four flags
/// are computed only where the block leaves.
#[derive(Clone, Copy, PartialEq)]
enum Nzcv {
    /// Each flag as 0 or 1, or `None` while it is still only in memory.
    Bits([Option<Value>; 4]),
    /// The flags of `left + right` or `left - right`, with operands and
    /// result at the operation's width.
    Arith {
        left: Value,
        right: Value,
        result: Value,
        subtract: bool,
    },
    /// N and Z of a logical result at its width; C and V are clear.
    Logic { result: Value },
}

/// A page an access found in a host-pointer table, for later accesses at a
/// constant distance from the same base value.
#[derive(Clone, Copy)]
struct KnownPage {
    base: Value,
    write: bool,
    /// The checked bytes, relative to `base`, all in the page.
    start: i64,
    end: i64,
    /// The page number and the entry's addend.
    page: Value,
    addend: Value,
}

pub(super) struct Translator {
    isa: OwnedTargetIsa,
    context: Context,
    builder: FunctionBuilderContext,
    cache: i64,
    tables: [i64; 2],
    /// Whether blocks store a guest register as soon as they write it
    /// (`YCODE_JIT_WRITE_THROUGH`; on by default except on arm64), rather
    /// than where they leave.
    pub write_through: bool,
    /// Keeps the host disassembly of the last block, for tests.
    #[cfg(test)]
    pub disassemble: bool,
    #[cfg(test)]
    pub last_disassembly: String,
}

impl Translator {
    /// A translator for this host. Blocks find the dispatcher's lookup
    /// table at `cache`.
    pub(super) fn new(cache: u64, tables: [u64; 2]) -> Option<Self> {
        Self::with_isa(cranelift_native::builder().ok()?, cache, tables)
    }

    /// A translator for another host, to check its backend in tests.
    #[cfg(test)]
    pub(super) fn for_target(triple: &str) -> Option<Self> {
        let builder = cranelift_codegen::isa::lookup_by_name(triple).ok()?;
        Self::with_isa(builder, 0x3000_0000, [0x3100_0000, 0x3200_0000])
    }

    fn with_isa(builder: cranelift_codegen::isa::Builder, cache: u64, tables: [u64; 2]) -> Option<Self> {
        let mut flags = settings::builder();
        let opt = std::env::var("YCODE_JIT_OPT").unwrap_or_else(|_| "none".to_owned());
        flags.set("opt_level", &opt).ok()?;
        if let Ok(regalloc) = std::env::var("YCODE_JIT_REGALLOC") {
            flags.set("regalloc_algorithm", &regalloc).ok()?;
        }
        flags
            .set(
                "enable_verifier",
                if cfg!(debug_assertions) {
                    "true"
                } else {
                    "false"
                },
            )
            .ok()?;
        // The x86-64 backend's tail calls rely on frame pointers. Blocks on
        // arm64 leave them out, which saves about 1% of host instructions,
        // unless `YCODE_JIT_FRAMES=1` asks for them, as profilers that walk
        // frame pointers need.
        let frames = !builder.triple().to_string().starts_with("aarch64")
            || std::env::var_os("YCODE_JIT_FRAMES").is_some_and(|value| value == "1");
        flags
            .set(
                "preserve_frame_pointers",
                if frames { "true" } else { "false" },
            )
            .ok()?;
        // x86-64 has half as many registers, and keeping every changed guest
        // register in one until the block leaves makes most blocks save
        // callee-saved registers in their prologue; storing each register
        // as it is written frees them, and leaves exits with nothing to
        // store. On arm64 both ways run the same number of cycles.
        let write_through = match std::env::var("YCODE_JIT_WRITE_THROUGH") {
            Ok(value) => value == "1",
            Err(_) => !builder.triple().to_string().starts_with("aarch64"),
        };
        let isa = builder.finish(settings::Flags::new(flags)).ok()?;
        Some(Self {
            isa,
            context: Context::new(),
            builder: FunctionBuilderContext::new(),
            cache: cache as i64,
            tables: tables.map(|table| table as i64),
            write_through,
            #[cfg(test)]
            disassemble: false,
            #[cfg(test)]
            last_disassembly: String::new(),
        })
    }

    /// Compiles the entry from Rust: `(block, cpu, ctx)` calls the block,
    /// which uses the tail-call convention so blocks can jump to each other.
    pub(super) fn compile_trampoline(&mut self) -> Option<Vec<u8>> {
        let mut signature = Signature::new(self.isa.default_call_conv());
        signature.params.extend([AbiParam::new(I64); 3]);
        signature.returns.push(AbiParam::new(I64));
        self.context.clear();
        self.context.func = Function::with_name_signature(UserFuncName::user(0, 1), signature);
        let mut b = FunctionBuilder::new(&mut self.context.func, &mut self.builder);
        let block_signature = b.import_signature(block_signature());
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let [func, cpu, ctx] = b.block_params(entry).try_into().ok()?;
        let budget = b
            .ins()
            .load(I64, MemFlagsData::trusted(), ctx, BUDGET_OFFSET);
        let call = b
            .ins()
            .call_indirect(block_signature, func, &[cpu, budget]);
        let left = b.inst_results(call)[0];
        let ran = b.ins().isub(budget, left);
        b.ins().return_(&[ran]);
        b.seal_all_blocks();
        b.finalize(self.isa.frontend_config());
        let code = self
            .context
            .compile(&*self.isa, &mut ControlPlane::default())
            .ok()?;
        code.buffer
            .relocs()
            .is_empty()
            .then(|| code.code_buffer().to_vec())
    }

    /// Compiles a block to position-independent host code. A `guarded`
    /// block's instruction words must be checked before it runs, which only
    /// the dispatcher does, so it returns at once when another block
    /// continues into it.
    pub(super) fn compile(&mut self, block: &[Insn], guarded: bool) -> Option<Vec<u8>> {
        debug_assert_eq!(self.isa.pointer_type(), I64);
        self.context.clear();
        self.context.func =
            Function::with_name_signature(UserFuncName::user(0, 0), block_signature());
        let mut b = FunctionBuilder::new(&mut self.context.func, &mut self.builder);
        let block_sig = b.import_signature(block_signature());
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let [cpu, left] = b.block_params(entry).try_into().ok()?;
        let start = block.first()?.pc;
        if !guarded {
            // A block that continues into this one leaves the budget check
            // to it, since the length is a constant here. The dispatcher
            // enters a block only when it fits. Guarded blocks never match
            // a lookup from another block.
            let refuse = b
                .ins()
                .icmp_imm_u(IntCC::UnsignedLessThan, left, block.len() as i64);
            let (refused, body) = (b.create_block(), b.create_block());
            b.set_cold_block(refused);
            b.ins().brif(refuse, refused, &[], body, &[]);
            b.switch_to_block(refused);
            let pc = b.ins().iconst(I64, start as i64);
            b.ins().store(MemFlagsData::trusted(), pc, cpu, PC_OFFSET);
            b.ins().return_(&[left]);
            b.switch_to_block(body);
        }
        let mut emit = Emit {
            b,
            cpu,
            left,
            cache: self.cache,
            tables: self.tables,
            regs: [None; 33],
            flags: Nzcv::Bits([None; 4]),
            dirty: 0,
            exits: Vec::new(),
            start,
            exit_before: None,
            vectors: None,
            read_table: None,
            pages: Vec::new(),
            write_table: None,
            last: false,
            block_sig,
            vector_sig: None,
            settled: false,
            aligned_sp: None,
            native_call: self.isa.default_call_conv(),
            native_rounding: self.isa.name() == "aarch64",
            frontend: self.isa.frontend_config(),
            write_through: self.write_through,
        };
        let mut ended = false;
        for (index, insn) in block.iter().enumerate() {
            emit.exit_before = None;
            emit.last = index + 1 == block.len();
            emit.flush(insn.opcode);
            emit.settle_before(insn.opcode);
            if emit.instruction(index, insn).is_none() {
                // Start the next function from a clean builder.
                drop(emit);
                self.builder = FunctionBuilderContext::new();
                return None;
            }
            ended = ends_block(insn.opcode, insn.word)
                || (emit.last && is_conditional_branch(insn.opcode));
        }
        if !ended {
            let last = block.last()?;
            emit.leave(Target::Constant(last.pc + 4), block.len() as u64);
        }
        emit.finish();
        #[cfg(test)]
        let clif = self.context.func.display().to_string();
        #[cfg(test)]
        self.context.set_disasm(self.disassemble);
        let code = self
            .context
            .compile(&*self.isa, &mut ControlPlane::default())
            .ok()?;
        // Helpers are called through constant addresses, so the code has no
        // relocations and runs wherever it is copied.
        if !code.buffer.relocs().is_empty() {
            return None;
        }
        #[cfg(test)]
        if let Some(text) = &code.vcode {
            self.last_disassembly = format!("{clif}\n{text}");
        }
        Some(code.code_buffer().to_vec())
    }
}

/// Blocks take the guest state, the memory context, and how many more guest
/// instructions the blocks may run, and return how many remain; the
/// trampoline turns that into how many ran.
fn block_signature() -> Signature {
    let mut signature = Signature::new(CallConv::Tail);
    signature.params.extend([AbiParam::new(I64); 2]);
    signature.returns.push(AbiParam::new(I64));
    signature
}

struct Emit<'a> {
    b: FunctionBuilder<'a>,
    cpu: Value,
    /// How many more guest instructions the blocks may run.
    left: Value,
    /// The address of the dispatcher's block lookup table.
    cache: i64,
    /// The addresses of the read and write host-pointer tables.
    tables: [i64; 2],
    /// The current value of each guest register: x0 to x30, the raw `x[31]`
    /// slot, and the stack pointer.
    regs: [Option<Value>; 33],
    /// N, Z, C, and V.
    flags: Nzcv,
    /// Registers (bits 0 to 32) and flags (bits 33 to 36) the block changed
    /// and has not stored yet. Guest state stays in host registers within a
    /// block and is stored only on the way out.
    dirty: u64,
    exits: Vec<Exit>,
    /// The guest address of the block's first instruction.
    start: u64,
    /// The exit that leaves the current instruction to the interpreter.
    exit_before: Option<Block>,
    /// The address of the vector registers, once loaded.
    vectors: Option<Value>,
    /// The host-pointer tables, once loaded.
    read_table: Option<Value>,
    /// Pages earlier accesses in the block found in the tables.
    pages: Vec<KnownPage>,
    write_table: Option<Value>,
    /// Whether the current instruction is the block's last.
    last: bool,
    block_sig: SigRef,
    /// The signature of [`super::vector_instruction`], once imported.
    vector_sig: Option<SigRef>,
    /// Whether the flags in memory are known to be settled (not lazy) on
    /// the main path here.
    settled: bool,
    /// A stack pointer value the main path has checked for alignment.
    aligned_sp: Option<Value>,
    native_call: CallConv,
    /// Whether the host rounds to integral values and fuses multiply-adds
    /// in single instructions that Rust's `f64` methods also compile to
    /// (arm64); elsewhere those go through the full loop's handler.
    native_rounding: bool,
    frontend: TargetFrontendConfig,
    /// See [`Translator::write_through`].
    write_through: bool,
}

impl Emit<'_> {
    fn trusted() -> MemFlagsData {
        MemFlagsData::trusted()
    }

    fn reg(&mut self, index: usize) -> Value {
        if let Some(value) = self.regs[index] {
            return value;
        }
        let value = self
            .b
            .ins()
            .load(I64, Self::trusted(), self.cpu, register_offset(index));
        self.regs[index] = Some(value);
        value
    }

    /// `registers[index]`, including the raw slot 31.
    fn x(&mut self, index: usize) -> Value {
        self.reg(index)
    }

    /// Register `index`, or zero for register 31.
    fn xz(&mut self, index: usize) -> Value {
        if index == 31 {
            self.b.ins().iconst(I64, 0)
        } else {
            self.reg(index)
        }
    }

    fn sp(&mut self) -> Value {
        self.reg(SP)
    }

    /// Sets a register. Exits store it if the block leaves after this,
    /// unless [`Self::flush`] stores it first.
    fn set(&mut self, index: usize, value: Value) {
        self.regs[index] = Some(value);
        self.dirty |= 1 << index;
    }

    /// Before an instruction that reads the flags the block started with,
    /// settles flags an earlier block left lazily (see [`LazyFlags`]), on a
    /// cold path, once per block.
    fn settle_before(&mut self, opcode: Opcode) {
        use Opcode::*;
        if self.settled
            || self.dirty & (0xf << 33) != 0
            || !matches!(
                opcode,
                BranchConditional
                    | ConditionalCompare
                    | ConditionalSelect
                    | AddSubCarry
                    | FloatConditionalCompare
                    | FloatConditionalSelect
            )
        {
            return;
        }
        if let Nzcv::Bits(bits) = self.flags
            && bits.iter().all(Option::is_some)
        {
            return;
        }
        self.settled = true;
        let kind = self
            .b
            .ins()
            .load(I64, Self::trusted(), self.cpu, LAZY_KIND_OFFSET);
        let (lazy, next) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(lazy);
        self.b.ins().brif(kind, lazy, &[], next, &[]);
        self.b.switch_to_block(lazy);
        let mut signature = Signature::new(self.native_call);
        signature.params.push(AbiParam::new(I64));
        let sig = self.b.import_signature(signature);
        let callee = self
            .b
            .ins()
            .iconst(I64, super::settle_flags as *const () as usize as i64);
        self.b.ins().call_indirect(sig, callee, &[self.cpu]);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(next);
    }

    /// With write-through, stores the changed registers on the main path
    /// before an instruction that may leave the block, so exits have nothing
    /// to store and no register stays live across them. Registers changed
    /// again before that are stored once.
    fn flush(&mut self, opcode: Opcode) {
        use Opcode::*;
        if !self.write_through
            || matches!(
                opcode,
                AddSubImmediate
                    | LogicalImmediate
                    | LogicalShiftedRegister
                    | DataProcessing1Source
                    | DataProcessing2Source
                    | DataProcessing3Source
                    | ConditionalCompare
                    | ExtractRegister
                    | MoveWide
                    | ConditionalSelect
                    | Address
                    | Bitfield
                    | AddSubExtendedRegister
                    | AddSubShiftedRegister
                    | AddSubCarry
                    | HintOrBarrier
            )
        {
            return;
        }
        for (offset, value) in self.dirty_state() {
            self.b.ins().store(Self::trusted(), value, self.cpu, offset);
        }
        self.dirty &= !((1 << 33) - 1);
    }

    /// The changed registers and flags, with where each belongs in [`Cpu`].
    fn dirty_state(&self) -> Vec<(i32, Value)> {
        let mut state = Vec::new();
        for index in 0..33 {
            if self.dirty & (1 << index) != 0 {
                state.push((register_offset(index), self.regs[index].unwrap()));
            }
        }
        state
    }

    /// The flags an exit must store, if the block changed them.
    fn dirty_flags(&self) -> Option<Nzcv> {
        (self.dirty & (0xf << 33) != 0).then_some(self.flags)
    }

    /// Flag `index` (N, Z, C, or V) as 0 or 1, computed here from the
    /// recorded operation, or loaded and kept if it is only in memory.
    fn flag(&mut self, index: usize) -> Value {
        match self.flags {
            Nzcv::Bits(bits) => {
                if let Some(value) = bits[index] {
                    return value;
                }
                debug_assert!(self.settled, "flags read before they were settled");
                let value =
                    self.b
                        .ins()
                        .load(I8, Self::trusted(), self.cpu, FLAGS_OFFSET + index as i32);
                if let Nzcv::Bits(bits) = &mut self.flags {
                    bits[index] = Some(value);
                }
                value
            }
            Nzcv::Arith {
                left,
                right,
                result,
                subtract,
            } => match index {
                0 => self.b.ins().icmp_imm_s(IntCC::SignedLessThan, result, 0),
                1 => self.b.ins().icmp_imm_s(IntCC::Equal, result, 0),
                2 if subtract => self
                    .b
                    .ins()
                    .icmp(IntCC::UnsignedGreaterThanOrEqual, left, right),
                2 => self.b.ins().icmp(IntCC::UnsignedLessThan, result, left),
                _ => {
                    let operands = self.b.ins().bxor(left, right);
                    let operands = if subtract {
                        operands
                    } else {
                        self.b.ins().bnot(operands)
                    };
                    let changed = self.b.ins().bxor(left, result);
                    let overflow = self.b.ins().band(operands, changed);
                    self.b.ins().icmp_imm_s(IntCC::SignedLessThan, overflow, 0)
                }
            },
            Nzcv::Logic { result } => match index {
                0 => self.b.ins().icmp_imm_s(IntCC::SignedLessThan, result, 0),
                1 => self.b.ins().icmp_imm_s(IntCC::Equal, result, 0),
                _ => self.b.ins().iconst(I8, 0),
            },
        }
    }

    /// All four flags, computed at the current position.
    fn materialize(&mut self) -> [Value; 4] {
        std::array::from_fn(|index| self.flag(index))
    }

    fn set_flags(&mut self, flags: [Value; 4]) {
        self.set_nzcv(Nzcv::Bits(flags.map(Some)));
    }

    fn set_nzcv(&mut self, flags: Nzcv) {
        self.flags = flags;
        self.dirty |= 0xf << 33;
    }

    fn iconst(&mut self, value: u64) -> Value {
        self.b.ins().iconst(I64, value as i64)
    }

    /// The instruction that defines `value`, if any.
    fn definition(&self, value: Value) -> Option<&InstructionData> {
        match self.b.func.dfg.value_def(value) {
            ValueDef::Result(inst, 0) => Some(&self.b.func.dfg.insts[inst]),
            _ => None,
        }
    }

    /// The value of a constant, as Cranelift stores it.
    fn constant(&self, value: Value) -> Option<i64> {
        match self.definition(value)? {
            InstructionData::UnaryImm {
                opcode: Op::Iconst,
                imm,
            } => Some(imm.bits()),
            _ => None,
        }
    }

    /// Whether the upper 32 bits of a 64-bit value are known to be zero.
    /// The checks below emit code without optimization, so leaving out
    /// redundant masks here keeps them out of the host code.
    fn fits_32(&self, value: Value) -> bool {
        match self.definition(value) {
            Some(InstructionData::UnaryImm {
                opcode: Op::Iconst,
                imm,
            }) => imm.bits() as u64 <= u64::from(u32::MAX),
            Some(InstructionData::Unary {
                opcode: Op::Uextend,
                ..
            }) => true,
            Some(InstructionData::Load {
                opcode: Op::Uload8 | Op::Uload16 | Op::Uload32,
                ..
            }) => true,
            Some(&InstructionData::Binary {
                opcode: Op::Band,
                args,
            }) => args
                .iter()
                .any(|&arg| self.constant(arg).is_some_and(|c| c as u64 <= 0xffff_ffff)),
            _ => false,
        }
    }

    /// The negation of a condition (0 or 1): the opposite comparison when it
    /// is one, so the host tests the flags once.
    fn not(&mut self, condition: Value) -> Value {
        match self.definition(condition) {
            Some(&InstructionData::IntCompare { cond, args, .. }) => {
                self.b.ins().icmp(cond.complement(), args[0], args[1])
            }
            _ => self.b.ins().bxor_imm_u(condition, 1),
        }
    }

    fn low32(&mut self, value: Value) -> Value {
        match self.constant(value) {
            Some(constant) => self.b.ins().iconst(I32, i64::from(constant as u32)),
            None => self.b.ins().ireduce(I32, value),
        }
    }

    fn zext(&mut self, value: Value) -> Value {
        self.b.ins().uextend(I64, value)
    }

    /// `value` as a 64-bit result, keeping only the low 32 bits unless `wide`.
    fn sized(&mut self, value: Value, wide: bool) -> Value {
        if wide || self.fits_32(value) {
            value
        } else {
            self.b.ins().band_imm_u(value, 0xffff_ffff)
        }
    }

    /// Mirrors `Flags::arithmetic`, returning the zero-extended result and
    /// the flags it would set.
    fn arithmetic(
        &mut self,
        left: Value,
        right: Value,
        subtract: bool,
        wide: bool,
    ) -> (Value, Nzcv) {
        let (left, right) = if wide {
            (left, right)
        } else {
            (self.low32(left), self.low32(right))
        };
        let ins = self.b.ins();
        let result = if subtract {
            ins.isub(left, right)
        } else {
            ins.iadd(left, right)
        };
        let flags = Nzcv::Arith {
            left,
            right,
            result,
            subtract,
        };
        let result = if wide { result } else { self.zext(result) };
        (result, flags)
    }

    /// Mirrors `Flags::matches`; `None` means always.
    fn condition(&mut self, condition: u32) -> Option<Value> {
        if condition >> 1 == 7 {
            return None;
        }
        let satisfied = match (self.flags, condition >> 1) {
            // After a subtraction (CMP), test the operands directly.
            (
                Nzcv::Arith {
                    left,
                    right,
                    subtract: true,
                    ..
                },
                base @ (0 | 4 | 5 | 6),
            ) => {
                let cc = match base {
                    0 => IntCC::Equal,
                    4 => IntCC::UnsignedGreaterThan,
                    5 => IntCC::SignedGreaterThanOrEqual,
                    _ => IntCC::SignedGreaterThan,
                };
                self.b.ins().icmp(cc, left, right)
            }
            // After a logical operation (TST), V is clear and C too.
            (Nzcv::Logic { result }, base @ (1 | 3 | 4 | 5 | 6)) => match base {
                1 | 3 | 4 => self.b.ins().iconst(I8, 0),
                5 => self
                    .b
                    .ins()
                    .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, result, 0),
                _ => self.b.ins().icmp_imm_s(IntCC::SignedGreaterThan, result, 0),
            },
            _ => self.condition_from_flags(condition)?,
        };
        Some(if condition & 1 != 0 {
            self.not(satisfied)
        } else {
            satisfied
        })
    }

    /// The condition's base test (before inverting) from the flags.
    fn condition_from_flags(&mut self, condition: u32) -> Option<Value> {
        Some(match condition >> 1 {
            0 => self.flag(1),
            1 => self.flag(2),
            2 => self.flag(0),
            3 => self.flag(3),
            4 => {
                let carry = self.flag(2);
                let zero = self.flag(1);
                let not_zero = self.not(zero);
                self.b.ins().band(carry, not_zero)
            }
            5 => {
                let negative = self.flag(0);
                let overflow = self.flag(3);
                self.b.ins().icmp(IntCC::Equal, negative, overflow)
            }
            6 => {
                let negative = self.flag(0);
                let overflow = self.flag(3);
                let zero = self.flag(1);
                let same = self.b.ins().icmp(IntCC::Equal, negative, overflow);
                let not_zero = self.not(zero);
                self.b.ins().band(same, not_zero)
            }
            _ => return None,
        })
    }

    /// Mirrors `extend_register`.
    fn extend(&mut self, value: Value, option: u32) -> Value {
        let narrow = |emit: &mut Self, ty: Type| {
            let narrow = emit.b.ins().ireduce(ty, value);
            emit.b.ins().sextend(I64, narrow)
        };
        match option {
            0 => self.b.ins().band_imm_u(value, 0xff),
            1 => self.b.ins().band_imm_u(value, 0xffff),
            2 => self.b.ins().band_imm_u(value, 0xffff_ffff),
            4 => narrow(self, I8),
            5 => narrow(self, I16),
            6 => narrow(self, I32),
            _ => value,
        }
    }

    fn capture(&mut self, block: Block, pc: Target, count: u64, chain: bool) {
        let state = self.dirty_state();
        let flags = self.dirty_flags();
        self.exits.push(Exit {
            chain,
            block,
            pc,
            count,
            state,
            flags,
        });
    }

    /// The exit that leaves instruction `index` at `pc` to the interpreter,
    /// with the state from before it. Only valid before the instruction
    /// changes any register or flag.
    fn exit_before(&mut self, index: usize, pc: u64) -> Block {
        if let Some(block) = self.exit_before {
            return block;
        }
        // The shared exit tail derives the address from the count.
        debug_assert_eq!(pc, self.start + 4 * index as u64);
        let block = self.b.create_block();
        self.b.set_cold_block(block);
        self.capture(block, Target::Constant(pc), index as u64, false);
        self.exit_before = Some(block);
        block
    }

    /// Ends the main path: stores the state, sets the program counter, and
    /// returns how many instructions ran.
    fn leave(&mut self, pc: Target, count: u64) {
        let block = self.b.create_block();
        self.capture(block, pc, count, true);
        self.b.ins().jump(block, &[]);
    }

    /// Ends the main path at a conditional branch, with an exit per target so
    /// each can continue into its block.
    fn leave_if(&mut self, taken: Value, target: u64, next: u64, count: u64) {
        if !self.last {
            // Leave only when taken, and run the next instruction otherwise.
            let taken_block = self.b.create_block();
            let continued = self.b.create_block();
            self.capture(taken_block, Target::Constant(target), count, true);
            self.b.ins().brif(taken, taken_block, &[], continued, &[]);
            self.b.switch_to_block(continued);
            return;
        }
        let taken_block = self.b.create_block();
        let next_block = self.b.create_block();
        self.capture(taken_block, Target::Constant(target), count, true);
        self.capture(next_block, Target::Constant(next), count, true);
        self.b.ins().brif(taken, taken_block, &[], next_block, &[]);
    }

    /// Continues in the translated block at `pc` when it is installed; that
    /// block returns at once unless the dispatcher would run it next, that
    /// is, it needs no guard and fits in the `left` budget. Otherwise
    /// returns `left` to the dispatcher.
    fn chain(&mut self, pc: Target, left: Value) {
        const SLOT: i64 = std::mem::size_of::<CacheSlot>() as i64;
        const { assert!(SLOT == 24) };
        let slot = match pc {
            Target::Constant(pc) => self
                .b
                .ins()
                .iconst(I64, self.cache + ((pc >> 2) as i64 & CACHE_MASK) * SLOT),
            Target::Dynamic(pc) => {
                // index * 24 as (index + index * 2) * 8, which the host does
                // in shifted adds.
                let index = self.b.ins().ushr_imm_u(pc, 2);
                let index = self.b.ins().band_imm_u(index, CACHE_MASK);
                let double = self.b.ins().ishl_imm_u(index, 1);
                let triple = self.b.ins().iadd(index, double);
                let offset = self.b.ins().ishl_imm_u(triple, 3);
                let cache = self.b.ins().iconst(I64, self.cache);
                self.b.ins().iadd(cache, offset)
            }
        };
        let pc = match pc {
            Target::Constant(pc) => self.b.ins().iconst(I64, pc as i64),
            Target::Dynamic(pc) => pc,
        };
        let jump = self.b.create_block();
        let stop = self.b.create_block();
        let installed =
            self.b
                .ins()
                .load(I64, Self::trusted(), slot, offset_of!(CacheSlot, pc) as i32);
        let same = self.b.ins().icmp(IntCC::Equal, installed, pc);
        self.b.ins().brif(same, jump, &[], stop, &[]);

        self.b.switch_to_block(jump);
        let func = self.b.ins().load(
            I64,
            Self::trusted(),
            slot,
            offset_of!(CacheSlot, func) as i32,
        );
        self.b
            .ins()
            .return_call_indirect(self.block_sig, func, &[self.cpu, left]);

        // The next block sets the program counter wherever it leaves.
        self.b.switch_to_block(stop);
        self.b.ins().store(Self::trusted(), pc, self.cpu, PC_OFFSET);
        self.b.ins().return_(&[left]);
    }

    /// Stores the flags: an addition, subtraction, or logical result as its
    /// operands for [`LazyFlags`], or N, Z, C, and V with one store.
    fn store_flags(&mut self, flags: Nzcv) {
        self.flags = flags;
        let lazy = match flags {
            Nzcv::Arith { left, right, result: _, subtract } => {
                let wide = self.b.func.dfg.value_type(left) == I64;
                let kind = match (subtract, wide) {
                    (true, true) => LazyFlags::SUB64,
                    (true, false) => LazyFlags::SUB32,
                    (false, true) => LazyFlags::ADD64,
                    (false, false) => LazyFlags::ADD32,
                };
                Some((kind, left, Some(right)))
            }
            Nzcv::Logic { result } => {
                let wide = self.b.func.dfg.value_type(result) == I64;
                Some((if wide { LazyFlags::LOGIC64 } else { LazyFlags::LOGIC32 }, result, None))
            }
            Nzcv::Bits(_) => None,
        };
        if let Some((kind, left, right)) = lazy {
            let widen = |emit: &mut Self, value: Value| {
                if emit.b.func.dfg.value_type(value) == I64 {
                    value
                } else {
                    emit.b.ins().uextend(I64, value)
                }
            };
            let left = widen(self, left);
            self.b.ins().store(Self::trusted(), left, self.cpu, LAZY_LEFT_OFFSET);
            if let Some(right) = right {
                let right = widen(self, right);
                self.b.ins().store(Self::trusted(), right, self.cpu, LAZY_RIGHT_OFFSET);
            }
            let kind = self.b.ins().iconst(I64, kind as i64);
            self.b.ins().store(Self::trusted(), kind, self.cpu, LAZY_KIND_OFFSET);
            return;
        }
        // A flag as a 32-bit 0 or 1.
        let widen = |emit: &mut Self, flag: Value| emit.b.ins().uextend(I32, flag);
        // The sign bit of a result, as a 32-bit 0 or 1, in one shift.
        let sign = |emit: &mut Self, value: Value| {
            let ty = emit.b.func.dfg.value_type(value);
            let bit = emit.b.ins().ushr_imm_u(value, i64::from(ty.bits() - 1));
            if ty == I32 {
                bit
            } else {
                emit.b.ins().ireduce(I32, bit)
            }
        };
        let flags: [Option<Value>; 4] = match flags {
            Nzcv::Arith {
                left,
                right,
                result,
                subtract,
            } => {
                let n = sign(self, result);
                let z = self.flag(1);
                let z = widen(self, z);
                let c = self.flag(2);
                let c = widen(self, c);
                let operands = self.b.ins().bxor(left, right);
                let operands = if subtract {
                    operands
                } else {
                    self.b.ins().bnot(operands)
                };
                let changed = self.b.ins().bxor(left, result);
                let overflow = self.b.ins().band(operands, changed);
                let v = sign(self, overflow);
                [Some(n), Some(z), Some(c), Some(v)]
            }
            Nzcv::Logic { result } => {
                let n = sign(self, result);
                let z = self.flag(1);
                [Some(n), Some(widen(self, z)), None, None]
            }
            Nzcv::Bits(_) => {
                let bits = self.materialize();
                bits.map(|flag| Some(widen(self, flag)))
            }
        };
        let mut packed = flags[0].unwrap();
        for (index, flag) in flags.into_iter().enumerate().skip(1) {
            if let Some(flag) = flag {
                let flag = self.b.ins().ishl_imm_u(flag, 8 * index as i64);
                packed = self.b.ins().bor(packed, flag);
            }
        }
        // `Flags` is four `bool`s in order, and both hosts are little-endian.
        self.b
            .ins()
            .store(Self::trusted(), packed, self.cpu, FLAGS_OFFSET);
        let none = self.b.ins().iconst(I64, LazyFlags::NONE as i64);
        self.b.ins().store(Self::trusted(), none, self.cpu, LAZY_KIND_OFFSET);
    }

    /// Emits every exit block and finishes the function.
    ///
    /// An exit that leaves an instruction to the interpreter stores only the
    /// registers, then jumps with its instruction count to a tail it shares
    /// with every such exit that has the same flags. The tail stores the
    /// flags and the program counter, which follows from the count, so each
    /// of the many such exits in a block stays a few instructions long.
    fn finish(mut self) {
        let mut tails: Vec<(Option<Nzcv>, Block)> = Vec::new();
        for exit in std::mem::take(&mut self.exits) {
            self.b.switch_to_block(exit.block);
            for (offset, value) in exit.state {
                self.b.ins().store(Self::trusted(), value, self.cpu, offset);
            }
            if !exit.chain {
                let tail = match tails.iter().find(|(flags, _)| *flags == exit.flags) {
                    Some(&(_, tail)) => tail,
                    None => {
                        let tail = self.b.create_block();
                        self.b.set_cold_block(tail);
                        self.b.append_block_param(tail, I64);
                        tails.push((exit.flags, tail));
                        tail
                    }
                };
                let count = self.b.ins().iconst(I64, exit.count as i64);
                self.b.ins().jump(tail, &[count.into()]);
                continue;
            }
            if let Some(flags) = exit.flags {
                // Computed in the exit block, so only this path pays for it.
                self.store_flags(flags);
            }
            let left = self.b.ins().iadd_imm_s(self.left, -(exit.count as i64));
            self.chain(exit.pc, left);
        }
        for (flags, tail) in tails {
            self.b.switch_to_block(tail);
            let count = self.b.block_params(tail)[0];
            if let Some(flags) = flags {
                self.store_flags(flags);
            }
            let offset = self.b.ins().ishl_imm_u(count, 2);
            let pc = self.b.ins().iadd_imm_s(offset, self.start as i64);
            self.b.ins().store(Self::trusted(), pc, self.cpu, PC_OFFSET);
            let left = self.b.ins().isub(self.left, count);
            self.b.ins().return_(&[left]);
        }
        self.b.seal_all_blocks();
        self.b.finalize(self.frontend);
    }

    /// Continues in a new block when `fails` is non-zero, leaving the
    /// instruction to the interpreter otherwise... inverted: branches to the
    /// exit when `fails` is non-zero.
    fn bail_if(&mut self, fails: Value, index: usize, pc: u64) {
        let exit = self.exit_before(index, pc);
        let next = self.b.create_block();
        self.b.ins().brif(fails, exit, &[], next, &[]);
        self.b.switch_to_block(next);
    }

    /// The address of a host-pointer table, a constant since the tables
    /// never move, materialized once per block.
    fn table(&mut self, write: bool) -> Value {
        let (cached, address) = if write {
            (&mut self.write_table, self.tables[1])
        } else {
            (&mut self.read_table, self.tables[0])
        };
        if let Some(table) = *cached {
            return table;
        }
        let table = self.b.ins().iconst(I64, address);
        if write {
            self.write_table = Some(table);
        } else {
            self.read_table = Some(table);
        }
        table
    }

    fn access_type(width: u32) -> Type {
        match width {
            1 => I8,
            2 => I16,
            4 => I32,
            _ => I64,
        }
    }

    fn guest_flags() -> MemFlagsData {
        // Guest accesses may be unaligned; the table guarantees the page.
        MemFlagsData::new().with_notrap()
    }

    /// `address` as a base value plus a constant, looking through added
    /// constants, so accesses from one base register share a page check.
    /// `address + delta`, added to the base of a constant-offset address in
    /// one addition, which the host folds into its addressing.
    fn offset_by(&mut self, address: Value, delta: i64) -> Value {
        let (base, offset) = self.split_address(address);
        let total = offset.wrapping_add(delta);
        if total == 0 {
            return base;
        }
        let constant = self.b.ins().iconst(I64, total);
        self.b.ins().iadd(base, constant)
    }

    fn split_address(&self, address: Value) -> (Value, i64) {
        let (mut base, mut offset) = (address, 0_i64);
        for _ in 0..8 {
            let Some(&InstructionData::Binary {
                opcode: Op::Iadd,
                args,
            }) = self.definition(base)
            else {
                break;
            };
            let Some(constant) = self.constant(args[1]) else {
                break;
            };
            base = args[0];
            offset = offset.wrapping_add(constant);
        }
        (base, offset)
    }

    /// The host address of a `size`-byte access in a cached page. Any other
    /// access leaves the instruction to the interpreter, which also caches
    /// the page if it can, so the block runs the access inline next time.
    ///
    /// An access at a constant distance from an earlier one of the same kind
    /// reuses that access's table entry when it lies in the same page, which
    /// a comparison without loads shows, and when it lies inside the bytes
    /// already checked, without one. The table holds the same entry for the
    /// whole block, since pages change only between dispatcher runs.
    fn host(&mut self, index: usize, pc: u64, address: Value, size: u32, write: bool) -> Value {
        const NEAR: i64 = 1 << 20;
        let table = self.table(write);
        let (base, offset) = self.split_address(address);
        let (start, end) = (offset, offset.wrapping_add(i64::from(size)));
        let known = self.pages.iter().copied().find(|page| {
            page.base == base
                && page.write == write
                && (-NEAR..NEAR).contains(&offset)
                && (-NEAR..NEAR).contains(&page.start)
        });
        let Some(known) = known else {
            let (host, page, addend) = self.lookup(index, pc, table, address, size);
            if self.pages.len() == 8 {
                self.pages.remove(0);
            }
            self.pages.push(KnownPage {
                base,
                write,
                start,
                end,
                page,
                addend,
            });
            return host;
        };
        if start >= known.start && end <= known.end {
            return self.b.ins().iadd(address, known.addend);
        }
        // The access lies in the known page if its first byte does when it
        // starts below the checked bytes, and its last byte does when it ends
        // above them; the other end then lies between the two.
        let mut outside = None;
        for (edge, check) in [(0, start < known.start), (size - 1, end > known.end)] {
            if !check {
                continue;
            }
            let byte = if edge == 0 {
                address
            } else {
                self.offset_by(address, i64::from(edge))
            };
            let page = self.b.ins().ushr_imm_u(byte, 12);
            let other = self.b.ins().icmp(IntCC::NotEqual, page, known.page);
            outside = Some(match outside {
                Some(earlier) => self.b.ins().bor(earlier, other),
                None => other,
            });
        }
        let outside = outside.expect("an access outside the checked bytes");
        let (same, elsewhere, done) = (
            self.b.create_block(),
            self.b.create_block(),
            self.b.create_block(),
        );
        self.b.set_cold_block(elsewhere);
        let host = self.b.append_block_param(done, I64);
        self.b.ins().brif(outside, elsewhere, &[], same, &[]);
        self.b.switch_to_block(elsewhere);
        let (other_host, _, _) = self.lookup(index, pc, table, address, size);
        self.b.ins().jump(done, &[other_host.into()]);
        self.b.switch_to_block(same);
        let same_host = self.b.ins().iadd(address, known.addend);
        self.b.ins().jump(done, &[same_host.into()]);
        self.b.switch_to_block(done);
        host
    }

    /// Looks up the page of a `size`-byte access in `table`, leaving the
    /// instruction to the interpreter on a miss, and returns the host
    /// address, the page number (of both ends, on a hit), and the entry's
    /// addend.
    fn lookup(
        &mut self,
        index: usize,
        pc: u64,
        table: Value,
        address: Value,
        size: u32,
    ) -> (Value, Value, Value) {
        // The 16-byte entry of the access's page, in two instructions.
        const SLOTS: i64 = ((TLB_ENTRIES - 1) as i64) << 4;
        let shifted = self.b.ins().ushr_imm_u(address, 8);
        let offset = self.b.ins().band_imm_u(shifted, SLOTS);
        let entry = self.b.ins().iadd(table, offset);
        let tag = self.b.ins().load(I64, Self::trusted(), entry, 0);
        // Entries sit in the slot of their own page, so a hit on the page of
        // the access's last byte also means it starts in that page.
        let last = if size == 1 {
            address
        } else {
            self.offset_by(address, i64::from(size - 1))
        };
        let page = self.b.ins().ushr_imm_u(last, 12);
        let other = self.b.ins().icmp(IntCC::NotEqual, tag, page);
        self.bail_if(other, index, pc);
        let addend = self.b.ins().load(I64, Self::trusted(), entry, 8);
        (self.b.ins().iadd(address, addend), page, addend)
    }

    /// Loads `width` bytes, zero-extended.
    fn load(&mut self, index: usize, pc: u64, address: Value, width: u32) -> Value {
        let host = self.host(index, pc, address, width, false);
        self.load_at(host, 0, width)
    }

    /// Loads `width` bytes at `host + offset`, zero-extended.
    fn load_at(&mut self, host: Value, offset: u32, width: u32) -> Value {
        let (flags, offset) = (Self::guest_flags(), offset as i32);
        let ins = self.b.ins();
        match width {
            1 => ins.uload8(I64, flags, host, offset),
            2 => ins.uload16(I64, flags, host, offset),
            4 => ins.uload32(flags, host, offset),
            _ => ins.load(I64, flags, host, offset),
        }
    }

    fn store(&mut self, index: usize, pc: u64, address: Value, width: u32, value: Value) {
        let host = self.host(index, pc, address, width, true);
        self.store_at(host, 0, width, value);
    }

    fn store_at(&mut self, host: Value, offset: u32, width: u32, value: Value) {
        let ty = Self::access_type(width);
        let narrow = if ty == I64 {
            value
        } else {
            self.b.ins().ireduce(ty, value)
        };
        self.b
            .ins()
            .store(Self::guest_flags(), narrow, host, offset as i32);
    }

    fn load_pair(&mut self, index: usize, pc: u64, address: Value, width: u32) -> (Value, Value) {
        let host = self.host(index, pc, address, width * 2, false);
        (
            self.load_at(host, 0, width),
            self.load_at(host, width, width),
        )
    }

    fn store_pair(
        &mut self,
        index: usize,
        pc: u64,
        address: Value,
        width: u32,
        values: [Value; 2],
    ) {
        let host = self.host(index, pc, address, width * 2, true);
        for (half, value) in values.into_iter().enumerate() {
            self.store_at(host, half as u32 * width, width, value);
        }
    }

    /// Mirrors `Cpu::base`: the stack pointer must be 16-byte aligned.
    fn base(&mut self, index: usize, insn_index: usize, pc: u64) -> Value {
        if index == 31 {
            let sp = self.sp();
            // The main path continues only if this value was aligned.
            if self.aligned_sp != Some(sp) {
                let misaligned = self.b.ins().band_imm_u(sp, 15);
                self.bail_if(misaligned, insn_index, pc);
                self.aligned_sp = Some(sp);
            }
            sp
        } else {
            self.x(index)
        }
    }

    /// Computes a load or store address and the written-back base.
    fn address(&mut self, op: &MemOp, index: usize, pc: u64) -> (Value, Value) {
        let base = self.base(op.base, index, pc);
        let displacement = match op.offset {
            Offset::Immediate(value) => self.iconst(value as u64),
            Offset::Register { rm, option, scale } => {
                let value = self.xz(rm);
                let extended = self.extend(value, option);
                if scale == 1 {
                    extended
                } else {
                    self.b.ins().imul_imm_u(extended, scale as i64)
                }
            }
        };
        let updated = if self.constant(displacement) == Some(0) {
            base
        } else {
            self.b.ins().iadd(base, displacement)
        };
        (if op.mode == 1 { base } else { updated }, updated)
    }

    fn write_back(&mut self, op: &MemOp, updated: Value) {
        if op.writeback {
            self.set(if op.base == 31 { SP } else { op.base }, updated);
        }
    }

    /// Emits one instruction. Returns `None` for an instruction the
    /// translator does not cover, which `scan` already excludes.
    fn instruction(&mut self, index: usize, insn: &Insn) -> Option<()> {
        let word = insn.word;
        let pc = insn.pc;
        let rd = (word & 31) as usize;
        let rn = ((word >> 5) & 31) as usize;
        let rm = ((word >> 16) & 31) as usize;
        let wide = word >> 31 == 1;
        let next = pc + 4;
        match insn.opcode {
            Opcode::AddSubImmediate => {
                let shift = ((word >> 22) & 1) * 12;
                let immediate = u64::from((word >> 10) & 0xfff) << shift;
                let base = if rn == 31 { self.sp() } else { self.x(rn) };
                let set_flags = word & (1 << 29) != 0;
                let immediate = self.iconst(immediate);
                let (value, flags) = self.arithmetic(base, immediate, word & (1 << 30) != 0, wide);
                if set_flags {
                    self.set_nzcv(flags);
                }
                if rd != 31 {
                    self.set(rd, value);
                } else if !set_flags {
                    self.set(SP, value);
                }
            }
            Opcode::BranchConditional => {
                let target = pc.wrapping_add_signed(i64::from(
                    ((((word >> 5) & 0x7ffff) as i32) << 13 >> 13) * 4,
                ));
                match self.condition(word & 15) {
                    None => self.leave(Target::Constant(target), index as u64 + 1),
                    Some(taken) => self.leave_if(taken, target, next, index as u64 + 1),
                }
            }
            Opcode::CompareBranch => {
                let value = self.x(rd);
                let value = self.sized(value, wide);
                let zero = self.b.ins().icmp_imm_s(IntCC::Equal, value, 0);
                let taken = if word & (1 << 24) == 0 {
                    zero
                } else {
                    self.not(zero)
                };
                let target = pc.wrapping_add_signed(i64::from(
                    ((((word >> 5) & 0x7ffff) as i32) << 13 >> 13) * 4,
                ));
                self.leave_if(taken, target, next, index as u64 + 1);
            }
            Opcode::BranchImmediate => {
                let displacement = i64::from((word as i32) << 6 >> 4);
                if wide {
                    let link = self.iconst(next);
                    self.set(30, link);
                }
                self.leave(
                    Target::Constant(pc.wrapping_add_signed(displacement)),
                    index as u64 + 1,
                );
            }
            Opcode::HintOrBarrier => {}
            Opcode::LogicalImmediate => {
                let opc = (word >> 29) & 3;
                let immediate = decode_bitmask(
                    (word >> 22) & 1,
                    (word >> 10) & 0x3f,
                    (word >> 16) & 0x3f,
                    wide,
                )?;
                let lhs = self.xz(rn);
                let raw = match opc {
                    0 | 3 => self.b.ins().band_imm_u(lhs, immediate as i64),
                    1 => self.b.ins().bor_imm_u(lhs, immediate as i64),
                    _ => self.b.ins().bxor_imm_u(lhs, immediate as i64),
                };
                let value = self.sized(raw, wide);
                if opc == 3 {
                    self.logical_flags(value, wide);
                    if rd != 31 {
                        self.set(rd, value);
                    }
                } else if rd != 31 {
                    self.set(rd, value);
                } else {
                    self.set(SP, value);
                }
            }
            Opcode::LogicalShiftedRegister => {
                let opc = (word >> 29) & 3;
                let shift_type = (word >> 22) & 3;
                let invert = word & (1 << 21) != 0;
                let amount = i64::from((word >> 10) & 63);
                let rhs = self.xz(rm);
                let shifted = self.shift(rhs, shift_type, amount, wide);
                let rhs = if invert {
                    self.b.ins().bnot(shifted)
                } else {
                    shifted
                };
                let lhs = self.xz(rn);
                let raw = match opc {
                    // MOV and MVN are ORR and ORN with the zero register.
                    1 | 2 if rn == 31 => rhs,
                    0 | 3 => self.b.ins().band(lhs, rhs),
                    1 => self.b.ins().bor(lhs, rhs),
                    _ => self.b.ins().bxor(lhs, rhs),
                };
                let value = self.sized(raw, wide);
                if opc == 3 {
                    self.logical_flags(value, wide);
                }
                if rd != 31 {
                    self.set(rd, value);
                }
            }
            Opcode::DataProcessing1Source => {
                let src = self.xz(rn);
                let value = match ((word >> 10) & 0x3f, wide) {
                    (0, true) => self.b.ins().bitrev(src),
                    (0, false) => {
                        let low = self.low32(src);
                        let reversed = self.b.ins().bitrev(low);
                        self.zext(reversed)
                    }
                    (1, wide) => {
                        let mask = if wide {
                            0x00ff_00ff_00ff_00ff
                        } else {
                            0x00ff_00ff
                        };
                        let src = self.sized(src, wide);
                        let high = self.b.ins().ushr_imm_u(src, 8);
                        let high = self.b.ins().band_imm_u(high, mask);
                        let low = self.b.ins().band_imm_u(src, mask);
                        let low = self.b.ins().ishl_imm_u(low, 8);
                        self.b.ins().bor(high, low)
                    }
                    (2, true) => {
                        let swapped = self.b.ins().bswap(src);
                        self.b.ins().rotr_imm_u(swapped, 32)
                    }
                    (2, false) => {
                        let low = self.low32(src);
                        let swapped = self.b.ins().bswap(low);
                        self.zext(swapped)
                    }
                    (3, true) => self.b.ins().bswap(src),
                    (4, true) => self.b.ins().clz(src),
                    (4, false) => {
                        let low = self.low32(src);
                        let zeros = self.b.ins().clz(low);
                        self.zext(zeros)
                    }
                    (5, true) => {
                        let sign = self.b.ins().sshr_imm_u(src, 63);
                        let flipped = self.b.ins().bxor(src, sign);
                        let zeros = self.b.ins().clz(flipped);
                        self.b.ins().iadd_imm_s(zeros, -1)
                    }
                    (5, false) => {
                        let low = self.low32(src);
                        let sign = self.b.ins().sshr_imm_u(low, 31);
                        let flipped = self.b.ins().bxor(low, sign);
                        let zeros = self.b.ins().clz(flipped);
                        let count = self.b.ins().iadd_imm_s(zeros, -1);
                        self.zext(count)
                    }
                    _ => return None,
                };
                if rd != 31 {
                    self.set(rd, value);
                }
            }
            Opcode::DataProcessing2Source => {
                let lhs = self.xz(rn);
                let rhs = self.xz(rm);
                let opcode = (word >> 10) & 0x3f;
                let (lhs, rhs) = if wide {
                    (lhs, rhs)
                } else {
                    (self.low32(lhs), self.low32(rhs))
                };
                let ty = if wide { I64 } else { I32 };
                let value = match opcode {
                    2 | 3 => {
                        let zero = self.b.ins().icmp_imm_s(IntCC::Equal, rhs, 0);
                        let one = self.b.ins().iconst(ty, 1);
                        let nothing = self.b.ins().iconst(ty, 0);
                        if opcode == 2 {
                            let divisor = self.b.ins().select(zero, one, rhs);
                            let quotient = self.b.ins().udiv(lhs, divisor);
                            self.b.ins().select(zero, nothing, quotient)
                        } else {
                            let minus_one = self.b.ins().icmp_imm_s(IntCC::Equal, rhs, -1);
                            let unsafe_divisor = self.b.ins().bor(zero, minus_one);
                            let divisor = self.b.ins().select(unsafe_divisor, one, rhs);
                            let quotient = self.b.ins().sdiv(lhs, divisor);
                            let negated = self.b.ins().ineg(lhs);
                            let quotient = self.b.ins().select(minus_one, negated, quotient);
                            self.b.ins().select(zero, nothing, quotient)
                        }
                    }
                    8..=11 => {
                        let amount = self.b.ins().band_imm_u(rhs, if wide { 63 } else { 31 });
                        match opcode {
                            8 => self.b.ins().ishl(lhs, amount),
                            9 => self.b.ins().ushr(lhs, amount),
                            10 => self.b.ins().sshr(lhs, amount),
                            _ => self.b.ins().rotr(lhs, amount),
                        }
                    }
                    _ => return None,
                };
                let value = if wide { value } else { self.zext(value) };
                if rd != 31 {
                    self.set(rd, value);
                }
            }
            Opcode::DataProcessing3Source => {
                let op31 = (word >> 21) & 7;
                let o0 = (word >> 15) & 1;
                let ra = ((word >> 10) & 31) as usize;
                let a = self.xz(rn);
                let b = self.xz(rm);
                let value = match (wide, op31, o0) {
                    (_, 0, _) => {
                        let c = self.xz(ra);
                        let product = self.b.ins().imul(a, b);
                        let value = if o0 == 0 {
                            self.b.ins().iadd(c, product)
                        } else {
                            self.b.ins().isub(c, product)
                        };
                        self.sized(value, wide)
                    }
                    (true, 1 | 5, _) => {
                        let c = self.xz(ra);
                        let (a, b) = (self.low32(a), self.low32(b));
                        let (a, b) = if op31 == 1 {
                            (self.b.ins().sextend(I64, a), self.b.ins().sextend(I64, b))
                        } else {
                            (self.zext(a), self.zext(b))
                        };
                        let product = self.b.ins().imul(a, b);
                        if o0 == 0 {
                            self.b.ins().iadd(c, product)
                        } else {
                            self.b.ins().isub(c, product)
                        }
                    }
                    (true, 2, 0) => self.b.ins().smulhi(a, b),
                    (true, 6, 0) => self.b.ins().umulhi(a, b),
                    _ => return None,
                };
                if rd != 31 {
                    self.set(rd, value);
                }
            }
            Opcode::ConditionalCompare => {
                let condition = self.condition((word >> 12) & 15);
                let lhs = self.xz(rn);
                let rhs = if word & (1 << 11) != 0 {
                    self.iconst(u64::from((word >> 16) & 31))
                } else {
                    self.xz(rm)
                };
                let (_, computed) = self.arithmetic(lhs, rhs, word & (1 << 30) != 0, wide);
                match condition {
                    None => self.set_nzcv(computed),
                    Some(condition) => {
                        self.flags = computed;
                        let mut flags = self.materialize();
                        let nzcv = word & 15;
                        for (bit, flag) in flags.iter_mut().enumerate() {
                            let constant =
                                self.b.ins().iconst(I8, i64::from((nzcv >> (3 - bit)) & 1));
                            *flag = self.b.ins().select(condition, *flag, constant);
                        }
                        self.set_flags(flags);
                    }
                }
            }
            Opcode::ExtractRegister => {
                let lsb = i64::from((word >> 10) & 63);
                let high = self.xz(rn);
                let low = self.xz(rm);
                let value = if lsb == 0 {
                    self.sized(low, wide)
                } else if wide {
                    let low = self.b.ins().ushr_imm_u(low, lsb);
                    let high = self.b.ins().ishl_imm_u(high, 64 - lsb);
                    self.b.ins().bor(low, high)
                } else {
                    let (low, high) = (self.low32(low), self.low32(high));
                    let low = self.b.ins().ushr_imm_u(low, lsb);
                    let high = self.b.ins().ishl_imm_u(high, 32 - lsb);
                    let value = self.b.ins().bor(low, high);
                    self.zext(value)
                };
                if rd != 31 {
                    self.set(rd, value);
                }
            }
            Opcode::MoveWide => {
                let shift = ((word >> 21) & 3) * 16;
                if rd != 31 {
                    let immediate = u64::from((word >> 5) & 0xffff) << shift;
                    let value = match (word >> 29) & 3 {
                        0 => self.iconst(!immediate),
                        2 => self.iconst(immediate),
                        3 => {
                            let old = self.x(rd);
                            let kept = self.b.ins().band_imm_u(old, !(0xffff_i64 << shift));
                            self.b.ins().bor_imm_u(kept, immediate as i64)
                        }
                        _ => return None,
                    };
                    let value = self.sized(value, wide);
                    self.set(rd, value);
                }
            }
            Opcode::BranchRegister => {
                let target = self.x(rn);
                if word & (1 << 21) != 0 {
                    let link = self.iconst(next);
                    self.set(30, link);
                }
                self.leave(Target::Dynamic(target), index as u64 + 1);
            }
            Opcode::ConditionalSelect => {
                if rd != 31 {
                    let condition = self.condition((word >> 12) & 15);
                    let chosen = self.x(rn);
                    let other = self.x(rm);
                    let other = match ((word >> 29) & 2) | ((word >> 10) & 1) {
                        0 => other,
                        1 => self.b.ins().iadd_imm_s(other, 1),
                        2 => self.b.ins().bnot(other),
                        _ => self.b.ins().ineg(other),
                    };
                    let value = match condition {
                        None => chosen,
                        Some(condition) => self.b.ins().select(condition, chosen, other),
                    };
                    let value = self.sized(value, wide);
                    self.set(rd, value);
                }
            }
            Opcode::TestBitBranch => {
                let bit = ((word >> 19) & 31) | ((word >> 26) & 32);
                let value = self.x(rd);
                let tested = self.b.ins().band_imm_u(value, (1_u64 << bit) as i64);
                let zero = self.b.ins().icmp_imm_s(IntCC::Equal, tested, 0);
                let taken = if word & (1 << 24) == 0 {
                    zero
                } else {
                    self.not(zero)
                };
                let target = pc.wrapping_add_signed(i64::from(
                    ((((word >> 5) & 0x3fff) as i32) << 18 >> 18) * 4,
                ));
                self.leave_if(taken, target, next, index as u64 + 1);
            }
            Opcode::Address => {
                let immediate = ((word >> 5) & 0x7ffff) << 2 | ((word >> 29) & 3);
                let displacement = i64::from((immediate as i32) << 11 >> 11);
                if rd != 31 {
                    let value = if wide {
                        (pc & !0xfff).wrapping_add_signed(displacement << 12)
                    } else {
                        pc.wrapping_add_signed(displacement)
                    };
                    let value = self.iconst(value);
                    self.set(rd, value);
                }
            }
            Opcode::Bitfield => self.bitfield(word, wide),
            // ADC, ADCS, SBC, and SBCS, as the fast loop computes them from
            // the raw register slots.
            Opcode::AddSubCarry => {
                let left = self.x(rn);
                let right = self.x(rm);
                let right = if word & (1 << 30) != 0 {
                    self.b.ins().bnot(right)
                } else {
                    right
                };
                let carry = self.flag(2);
                let carry = self.b.ins().uextend(I64, carry);
                let (left, right) = if wide {
                    (left, right)
                } else {
                    (
                        self.b.ins().band_imm_u(left, 0xffff_ffff),
                        self.b.ins().band_imm_u(right, 0xffff_ffff),
                    )
                };
                let partial = self.b.ins().iadd(left, right);
                let sum = self.b.ins().iadd(partial, carry);
                let result = self.sized(sum, wide);
                if word & (1 << 29) != 0 {
                    let carry_out = if wide {
                        let first = self.b.ins().icmp(IntCC::UnsignedLessThan, partial, left);
                        let second = self.b.ins().icmp(IntCC::UnsignedLessThan, sum, partial);
                        self.b.ins().bor(first, second)
                    } else {
                        let high = self.b.ins().ushr_imm_u(sum, 32);
                        self.b.ins().icmp_imm_s(IntCC::NotEqual, high, 0)
                    };
                    let narrow = |emit: &mut Self, value: Value| {
                        if wide { value } else { emit.low32(value) }
                    };
                    let (l, r, res) = (
                        narrow(self, left),
                        narrow(self, right),
                        narrow(self, result),
                    );
                    let negative = self.b.ins().icmp_imm_s(IntCC::SignedLessThan, res, 0);
                    let zero = self.b.ins().icmp_imm_s(IntCC::Equal, res, 0);
                    let operands = self.b.ins().bxor(l, r);
                    let operands = self.b.ins().bnot(operands);
                    let changed = self.b.ins().bxor(l, res);
                    let overflow = self.b.ins().band(operands, changed);
                    let overflow = self.b.ins().icmp_imm_s(IntCC::SignedLessThan, overflow, 0);
                    self.set_flags([negative, zero, carry_out, overflow]);
                }
                if rd != 31 {
                    self.set(rd, result);
                }
            }
            Opcode::AddSubExtendedRegister => {
                let set_flags = word & (1 << 29) != 0;
                let option = (word >> 13) & 7;
                let shift = i64::from((word >> 10) & 7);
                let lhs = if rn == 31 { self.sp() } else { self.x(rn) };
                let rhs = self.xz(rm);
                let rhs = self.extend(rhs, option);
                let rhs = self.b.ins().ishl_imm_u(rhs, shift);
                let (value, flags) = self.arithmetic(lhs, rhs, word & (1 << 30) != 0, wide);
                if set_flags {
                    self.set_nzcv(flags);
                }
                if rd != 31 {
                    self.set(rd, value);
                } else if !set_flags {
                    self.set(SP, value);
                }
            }
            Opcode::AddSubShiftedRegister => {
                let amount = i64::from((word >> 10) & 63);
                let value = self.x(rm);
                let shifted = self.shift(value, (word >> 22) & 3, amount, wide);
                let lhs = self.x(rn);
                let (value, flags) = self.arithmetic(lhs, shifted, word & (1 << 30) != 0, wide);
                if word & (1 << 29) != 0 {
                    self.set_nzcv(flags);
                }
                if rd != 31 {
                    self.set(rd, value);
                }
            }
            Opcode::Return => {
                let target = self.x(rn);
                let host = self
                    .b
                    .ins()
                    .icmp_imm_s(IntCC::Equal, target, HOST_RETURN as i64);
                self.bail_if(host, index, pc);
                self.leave(Target::Dynamic(target), index as u64 + 1);
            }
            Opcode::LoadStore if insn.fixed.is_some() => {
                let op = MemOp::load_store(word);
                if op.rt != 31 {
                    let value = self.iconst(insn.fixed.unwrap());
                    self.set(op.rt, value);
                }
            }
            Opcode::LoadStore => {
                let op = MemOp::load_store(word);
                let (address, updated) = self.address(&op, index, pc);
                if op.load {
                    let value = self.load(index, pc, address, op.width);
                    if op.rt != 31 {
                        self.set(op.rt, value);
                    }
                } else {
                    let value = self.x(op.rt);
                    self.store(index, pc, address, op.width, value);
                }
                self.write_back(&op, updated);
            }
            Opcode::LoadStorePair => {
                let op = MemOp::pair(word);
                let (address, updated) = self.address(&op, index, pc);
                if op.load {
                    let (first, second) = self.load_pair(index, pc, address, op.width);
                    if op.rt != 31 {
                        self.set(op.rt, first);
                    }
                    if op.rt2 != 31 {
                        self.set(op.rt2, second);
                    }
                } else {
                    let values = [self.x(op.rt), self.x(op.rt2)];
                    self.store_pair(index, pc, address, op.width, values);
                }
                self.write_back(&op, updated);
            }
            Opcode::StoreByte => {
                let op = MemOp::byte(word, false);
                let (address, updated) = self.address(&op, index, pc);
                let value = self.xz(op.rt);
                self.store(index, pc, address, 1, value);
                self.write_back(&op, updated);
            }
            Opcode::LoadByte => {
                let op = MemOp::byte(word, true);
                let acquire = matches!(word & 0xffff_fc00, 0x38bf_c000 | 0x08df_fc00);
                let (address, updated) = self.address(&op, index, pc);
                let value = self.load(index, pc, address, 1);
                if op.rt != 31 {
                    let value = match if acquire { 1 } else { (word >> 22) & 3 } {
                        1 => value,
                        2 => {
                            let byte = self.b.ins().ireduce(I8, value);
                            self.b.ins().sextend(I64, byte)
                        }
                        _ => {
                            let byte = self.b.ins().ireduce(I8, value);
                            let word = self.b.ins().sextend(I32, byte);
                            self.zext(word)
                        }
                    };
                    self.set(op.rt, value);
                }
                self.write_back(&op, updated);
            }
            Opcode::SimdLoadStore | Opcode::SimdLoadStorePair => {
                let (op, pair) = vector_op(insn.opcode, word)?;
                let (address, updated) = self.address(&op, index, pc);
                let size = op.width * if pair { 2 } else { 1 };
                let registers = if pair {
                    vec![op.rt, op.rt2]
                } else {
                    vec![op.rt]
                };
                let host = self.host(index, pc, address, size, !op.load);
                if op.load {
                    let mut halves = Vec::new();
                    for (slot, _) in registers.iter().enumerate() {
                        halves.push(self.load_vector_bytes(host, slot as u32 * op.width, op.width));
                    }
                    for (&register, (low, high)) in registers.iter().zip(halves) {
                        let vector = self.vector(register);
                        self.b.ins().store(Self::guest_flags(), low, vector, 0);
                        self.b.ins().store(Self::guest_flags(), high, vector, 8);
                    }
                } else {
                    for (slot, &register) in registers.iter().enumerate() {
                        let vector = self.vector(register);
                        let offset = slot as u32 * op.width;
                        if op.width == 16 {
                            for half in 0..2 {
                                let value =
                                    self.b
                                        .ins()
                                        .load(I64, Self::guest_flags(), vector, half * 8);
                                self.store_at(host, offset + half as u32 * 8, 8, value);
                            }
                        } else {
                            let ty = Self::access_type(op.width);
                            let value = self.b.ins().load(ty, Self::guest_flags(), vector, 0);
                            self.b
                                .ins()
                                .store(Self::guest_flags(), value, host, offset as i32);
                        }
                    }
                }
                self.write_back(&op, updated);
            }
            Opcode::AtomicMemory | Opcode::CompareAndSwap => {
                let width = 1_u32 << (word >> 30);
                let address = if rn == 31 { self.sp() } else { self.x(rn) };
                let rs = rm;
                let operand = self.xz(rs);
                let host = if insn.opcode == Opcode::AtomicMemory {
                    let misaligned = self.b.ins().band_imm_u(address, i64::from(width - 1));
                    self.bail_if(misaligned, index, pc);
                    self.host(index, pc, address, width, true)
                } else {
                    self.host(index, pc, address, width, true)
                };
                let ty = Self::access_type(width);
                let previous = self.b.ins().load(ty, Self::guest_flags(), host, 0);
                let previous = if ty == I64 {
                    previous
                } else {
                    self.zext(previous)
                };
                let stored = if insn.opcode == Opcode::AtomicMemory {
                    self.atomic(word, width, previous, operand)
                } else {
                    let replacement = self.xz(rd);
                    let mask = if width == 8 {
                        u64::MAX
                    } else {
                        (1_u64 << (width * 8)) - 1
                    };
                    let expected = self.b.ins().band_imm_u(operand, mask as i64);
                    let same = self.b.ins().icmp(IntCC::Equal, previous, expected);
                    self.b.ins().select(same, replacement, previous)
                };
                self.store_at(host, 0, width, stored);
                let target = if insn.opcode == Opcode::AtomicMemory {
                    rd
                } else {
                    rs
                };
                if target != 31 {
                    self.set(target, previous);
                }
            }
            Opcode::SimdMoveImmediate => {
                let lanes = move_immediate_masks(word)?;
                let vector = self.vector(rd);
                for (lane, (keep, set)) in lanes.into_iter().enumerate() {
                    let offset = lane as i32 * 8;
                    let value = if keep == 0 {
                        self.iconst(set)
                    } else {
                        let previous = self.b.ins().load(I64, Self::guest_flags(), vector, offset);
                        let kept = self.b.ins().band_imm_u(previous, keep as i64);
                        self.b.ins().bor_imm_u(kept, set as i64)
                    };
                    self.b
                        .ins()
                        .store(Self::guest_flags(), value, vector, offset);
                }
            }
            opcode if super::super::vector::covers(opcode) => {
                if !self.native_float(insn) {
                    self.vector_call(index, insn);
                }
            }
            Opcode::LoadStoreHalfword | Opcode::LoadSignedWord | Opcode::LoadStoreRcpc => {
                let (op, extend) = extra(insn.opcode, word)?;
                let (address, updated) = self.address(&op, index, pc);
                if op.load {
                    let raw = self.load(index, pc, address, op.width);
                    if op.rt != 31 {
                        let value = self.extend_loaded(raw, op.width, extend);
                        self.set(op.rt, value);
                    }
                } else {
                    let value = self.xz(op.rt);
                    self.store(index, pc, address, op.width, value);
                }
                self.write_back(&op, updated);
            }
            _ => return None,
        }
        Some(())
    }

    /// A scalar floating-point register: the low `width` bytes of vector
    /// register `index` as `F32` or `F64`.
    fn float(&mut self, index: usize, double: bool) -> Value {
        let vector = self.vector(index);
        let ty = if double { F64 } else { F32 };
        self.b.ins().load(ty, Self::guest_flags(), vector, 0)
    }

    /// `value` (4 or 8 bytes) in the low bytes of vector register `index`,
    /// with the rest cleared, as the full loop writes scalar results.
    fn set_scalar(&mut self, index: usize, value: Value) {
        let vector = self.vector(index);
        let narrow = self.b.func.dfg.value_type(value).bytes() == 4;
        self.b.ins().store(Self::guest_flags(), value, vector, 0);
        if narrow {
            let zero = self.b.ins().iconst(I32, 0);
            self.b.ins().store(Self::guest_flags(), zero, vector, 4);
        }
        let zero = self.iconst(0);
        self.b.ins().store(Self::guest_flags(), zero, vector, 8);
    }

    /// A scalar floating-point operand widened to `f64`, as the full loop
    /// reads single-precision operands.
    fn float_f64(&mut self, index: usize, double: bool) -> Value {
        let value = self.float(index, double);
        if double {
            value
        } else {
            self.b.ins().fpromote(F64, value)
        }
    }

    /// Stores an `f64` result as the full loop does: as is, or narrowed to
    /// single precision.
    fn set_float_f64(&mut self, index: usize, value: Value, double: bool) {
        let value = if double {
            value
        } else {
            self.b.ins().fdemote(F32, value)
        };
        self.set_scalar(index, value);
    }

    /// NZCV after the full loop's FCMP of two `f64` values: unordered
    /// 0011, equal 0110, less 1000, greater 0010.
    fn float_compare_flags(&mut self, a: Value, b: Value) -> [Value; 4] {
        let less = self.b.ins().fcmp(FloatCC::LessThan, a, b);
        let equal = self.b.ins().fcmp(FloatCC::Equal, a, b);
        let unordered = self.b.ins().fcmp(FloatCC::Unordered, a, b);
        let carry = self.b.ins().bxor_imm_u(less, 1);
        [less, equal, carry, unordered]
    }

    /// Translates the common scalar floating-point instructions to host
    /// floating-point code that computes what the full loop's handler does,
    /// operation for operation. Returns `false`, having emitted nothing, for
    /// any other form, which then calls the handler.
    fn native_float(&mut self, insn: &Insn) -> bool {
        let word = insn.word;
        let rd = (word & 31) as usize;
        let rn = ((word >> 5) & 31) as usize;
        let rm = ((word >> 16) & 31) as usize;
        let ftype = (word >> 22) & 3;
        let double = ftype == 1;
        match insn.opcode {
            // The result does not depend on any register: take it from the
            // handler now.
            Opcode::FloatMoveImmediate => {
                let mut vectors = [[0_u8; 16]; 32];
                let mut x = [0; 32];
                let mut flags = crate::simulator_threads::Flags::default();
                if !matches!(
                    super::super::vector::execute(
                        insn.opcode,
                        word,
                        insn.pc,
                        &mut vectors,
                        &mut x,
                        &mut flags
                    ),
                    Ok(true)
                ) {
                    return false;
                }
                let vector = self.vector(rd);
                for half in 0..2 {
                    let bytes = vectors[rd][half * 8..half * 8 + 8].try_into().unwrap();
                    let value = self.iconst(u64::from_le_bytes(bytes));
                    self.b
                        .ins()
                        .store(Self::guest_flags(), value, vector, half as i32 * 8);
                }
            }
            Opcode::FloatIntegerConvert if ftype <= 1 => {
                let sf = word >> 31 == 1;
                let rmode = (word >> 19) & 3;
                let opcode = (word >> 16) & 7;
                match (rmode, opcode) {
                    // SCVTF and UCVTF, through f64 as the full loop does.
                    (0, 2 | 3) => {
                        let raw = self.xz(rn);
                        let raw = if sf { raw } else { self.low32(raw) };
                        let value = if opcode == 2 {
                            self.b.ins().fcvt_from_sint(F64, raw)
                        } else {
                            self.b.ins().fcvt_from_uint(F64, raw)
                        };
                        self.set_float_f64(rd, value, double);
                    }
                    // FMOV general from FP register.
                    (0, 6) => {
                        if rd != 31 {
                            let vector = self.vector(rn);
                            let value = if double {
                                self.b.ins().load(I64, Self::guest_flags(), vector, 0)
                            } else {
                                let low = self.b.ins().load(I32, Self::guest_flags(), vector, 0);
                                self.zext(low)
                            };
                            self.set(rd, value);
                        }
                    }
                    // FMOV FP register from general.
                    (0, 7) => {
                        let raw = self.xz(rn);
                        let raw = if double { raw } else { self.low32(raw) };
                        self.set_scalar(rd, raw);
                    }
                    // FCVTZS and FCVTZU: the saturating conversion truncates,
                    // as the full loop's `trunc` then `as` do. The other
                    // rounding modes round first, where the host has the
                    // same single instructions; FCVTAS and FCVTAU (ties
                    // away) go through the handler.
                    (_, 0 | 1) => {
                        if rmode != 3 && !self.native_rounding {
                            return false;
                        }
                        let value = self.float_f64(rn, double);
                        let rounded = match rmode {
                            0 => self.b.ins().nearest(value),
                            1 => self.b.ins().ceil(value),
                            2 => self.b.ins().floor(value),
                            _ => value,
                        };
                        let ty = if sf { I64 } else { I32 };
                        let converted = if opcode == 0 {
                            self.b.ins().fcvt_to_sint_sat(ty, rounded)
                        } else {
                            self.b.ins().fcvt_to_uint_sat(ty, rounded)
                        };
                        if rd != 31 {
                            let value = if sf { converted } else { self.zext(converted) };
                            self.set(rd, value);
                        }
                    }
                    _ => return false,
                }
            }
            Opcode::Float1Source if ftype <= 1 => {
                let opcode = (word >> 15) & 0x3f;
                let rounding = matches!(opcode, 8..=11);
                if !matches!(opcode, 0..=5) && !(rounding && self.native_rounding) {
                    return false;
                }
                let value = self.float_f64(rn, double);
                // One double-precision operand passes through these
                // unchanged or quieted; single precision may not go
                // through double precision in the handler.
                let inputs: &[Value] = if double || opcode == 5 { &[] } else { &[value] };
                self.unless_nan(insn, inputs, |emit| match opcode {
                    4 => {
                        let narrow = emit.b.ins().fdemote(F32, value);
                        emit.set_scalar(rd, narrow);
                    }
                    5 => emit.set_scalar(rd, value),
                    _ => {
                        let result = match opcode {
                            0 => value,
                            1 => emit.b.ins().fabs(value),
                            2 => emit.b.ins().fneg(value),
                            3 => emit.b.ins().sqrt(value),
                            8 => emit.b.ins().nearest(value),
                            9 => emit.b.ins().ceil(value),
                            10 => emit.b.ins().floor(value),
                            _ => emit.b.ins().trunc(value),
                        };
                        emit.set_float_f64(rd, result, double);
                    }
                });
            }
            Opcode::Float2Source if ftype <= 1 => {
                let opcode = (word >> 12) & 15;
                if !matches!(opcode, 0..=3 | 8) {
                    return false;
                }
                let a = self.float_f64(rn, double);
                let b = self.float_f64(rm, double);
                self.unless_nan(insn, &[a, b], |emit| {
                    let raw = match opcode {
                        0 | 8 => emit.b.ins().fmul(a, b),
                        1 => emit.b.ins().fdiv(a, b),
                        2 => emit.b.ins().fadd(a, b),
                        _ => emit.b.ins().fsub(a, b),
                    };
                    // The inputs are numbers here, so a NaN is an invalid
                    // operation's: ARM's default NaN is positive, x86's
                    // negative. FNMUL then flips the sign, as FPNeg does.
                    let nan = emit.b.ins().fcmp(FloatCC::Unordered, raw, raw);
                    let default = emit.b.ins().f64const(f64::from_bits(0x7ff8_0000_0000_0000));
                    let arm = emit.b.ins().select(nan, default, raw);
                    let result = if opcode == 8 { emit.b.ins().fneg(arm) } else { arm };
                    emit.set_float_f64(rd, result, double);
                });
            }
            Opcode::FloatCompare if ftype <= 1 => {
                let a = self.float_f64(rn, double);
                let b = if word & 8 != 0 {
                    self.b.ins().f64const(0.0)
                } else {
                    self.float_f64(rm, double)
                };
                let flags = self.float_compare_flags(a, b);
                self.set_flags(flags);
            }
            Opcode::FloatConditionalCompare if ftype <= 1 => {
                let condition = self.condition((word >> 12) & 15);
                let a = self.float_f64(rn, double);
                let b = self.float_f64(rm, double);
                let mut flags = self.float_compare_flags(a, b);
                if let Some(condition) = condition {
                    let nzcv = word & 15;
                    for (bit, flag) in flags.iter_mut().enumerate() {
                        let constant = self.b.ins().iconst(I8, i64::from((nzcv >> (3 - bit)) & 1));
                        *flag = self.b.ins().select(condition, *flag, constant);
                    }
                }
                self.set_flags(flags);
            }
            Opcode::FloatConditionalSelect => {
                let condition = self.condition((word >> 12) & 15);
                let ty = if double { I64 } else { I32 };
                let chosen = self.vector(rn);
                let chosen = self.b.ins().load(ty, Self::guest_flags(), chosen, 0);
                let value = match condition {
                    None => chosen,
                    Some(condition) => {
                        let other = self.vector(rm);
                        let other = self.b.ins().load(ty, Self::guest_flags(), other, 0);
                        self.b.ins().select(condition, chosen, other)
                    }
                };
                self.set_scalar(rd, value);
            }
            Opcode::FloatFusedMultiplyAdd if ftype <= 1 && self.native_rounding => {
                let ra = ((word >> 10) & 31) as usize;
                let a = self.float(rn, double);
                let b = self.float(rm, double);
                let c = self.float(ra, double);
                self.unless_nan(insn, &[a, b, c], |emit| {
                    let (a, c) = match ((word >> 21) & 1, (word >> 15) & 1) {
                        (0, 0) => (a, c),
                        (0, 1) => (emit.b.ins().fneg(a), c),
                        (1, 0) => (emit.b.ins().fneg(a), emit.b.ins().fneg(c)),
                        _ => (a, emit.b.ins().fneg(c)),
                    };
                    let result = emit.b.ins().fma(a, b, c);
                    emit.set_scalar(rd, result);
                });
            }
            _ => return false,
        }
        true
    }

    /// Emits `native` for an instruction that writes only vector registers,
    /// unless one of `inputs` is a NaN, in which case the full loop's
    /// handler runs it instead. Which NaN an operation passes on, and
    /// whether it is quieted, depends on how Rust compiled the handler (it
    /// may swap the operands of a commutative operation or skip a round trip
    /// through double precision), so only the handler reproduces it. Every
    /// other result is fixed by IEEE 754 and the host's default NaN.
    fn unless_nan(&mut self, insn: &Insn, inputs: &[Value], native: impl FnOnce(&mut Self)) {
        if inputs.is_empty() {
            native(self);
            return;
        }
        let mut nan = None;
        for &value in inputs {
            let unordered = self.b.ins().fcmp(FloatCC::Unordered, value, value);
            nan = Some(match nan {
                None => unordered,
                Some(any) => self.b.ins().bor(any, unordered),
            });
        }
        // Both paths below use the vector registers' address.
        self.vector(0);
        let handler = self.b.create_block();
        let inline = self.b.create_block();
        let done = self.b.create_block();
        self.b.set_cold_block(handler);
        self.b.ins().brif(nan.unwrap(), handler, &[], inline, &[]);
        self.b.switch_to_block(inline);
        native(self);
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(handler);
        // The handler reads no general register or flag for these.
        self.call_handler(insn);
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(done);
    }

    /// Calls the full loop's floating-point and SIMD handler for `insn` and
    /// returns whether it ran.
    fn call_handler(&mut self, insn: &Insn) -> Value {
        let sig = match self.vector_sig {
            Some(sig) => sig,
            None => {
                let mut signature = Signature::new(self.native_call);
                signature.params.extend([AbiParam::new(I64); 4]);
                signature.returns.push(AbiParam::new(I64));
                let sig = self.b.import_signature(signature);
                self.vector_sig = Some(sig);
                sig
            }
        };
        let vectors = self.vector(0);
        let callee = self
            .b
            .ins()
            .iconst(I64, super::vector_instruction as *const () as usize as i64);
        let word = self.b.ins().iconst(I64, i64::from(insn.word));
        let pc = self.b.ins().iconst(I64, insn.pc as i64);
        let call = self
            .b
            .ins()
            .call_indirect(sig, callee, &[self.cpu, vectors, word, pc]);
        self.b.inst_results(call)[0]
    }

    /// Runs a floating-point or SIMD instruction through the full loop's
    /// handler: stores the changed registers and flags, calls it, and reads
    /// registers and flags from memory again afterwards.
    fn vector_call(&mut self, index: usize, insn: &Insn) {
        for (offset, value) in self.dirty_state() {
            self.b.ins().store(Self::trusted(), value, self.cpu, offset);
        }
        if self.dirty_flags().is_some() {
            for (flag, value) in self.materialize().into_iter().enumerate() {
                self.b
                    .ins()
                    .store(Self::trusted(), value, self.cpu, FLAGS_OFFSET + flag as i32);
            }
            let none = self.b.ins().iconst(I64, LazyFlags::NONE as i64);
            self.b.ins().store(Self::trusted(), none, self.cpu, LAZY_KIND_OFFSET);
        }
        self.dirty = 0;
        let done = self.call_handler(insn);
        // The handler settles lazy flags before it runs.
        self.settled = true;
        self.regs = [None; 33];
        self.flags = Nzcv::Bits([None; 4]);
        // The state is in memory already; the full loop reports the error.
        let failed = self.b.create_block();
        let next = self.b.create_block();
        self.b.set_cold_block(failed);
        self.b.ins().brif(done, next, &[], failed, &[]);
        self.b.switch_to_block(failed);
        let left = self.b.ins().iadd_imm_s(self.left, -(index as i64));
        let pc = self.b.ins().iconst(I64, insn.pc as i64);
        self.b.ins().store(Self::trusted(), pc, self.cpu, PC_OFFSET);
        self.b.ins().return_(&[left]);
        self.b.switch_to_block(next);
    }

    /// The address of vector register `index`.
    fn vector(&mut self, index: usize) -> Value {
        let vectors = match self.vectors {
            Some(vectors) => vectors,
            None => {
                let vectors = self
                    .b
                    .ins()
                    .load(I64, Self::trusted(), self.cpu, VECTORS_OFFSET);
                self.vectors = Some(vectors);
                vectors
            }
        };
        self.b.ins().iadd_imm_s(vectors, index as i64 * 16)
    }

    /// Reads `width` bytes at `host + offset` as the low and high halves of a
    /// zero-extended vector register.
    fn load_vector_bytes(&mut self, host: Value, offset: u32, width: u32) -> (Value, Value) {
        if width == 16 {
            let low = self
                .b
                .ins()
                .load(I64, Self::guest_flags(), host, offset as i32);
            let high = self
                .b
                .ins()
                .load(I64, Self::guest_flags(), host, offset as i32 + 8);
            return (low, high);
        }
        let ty = Self::access_type(width);
        let value = self
            .b
            .ins()
            .load(ty, Self::guest_flags(), host, offset as i32);
        let low = if ty == I64 { value } else { self.zext(value) };
        (low, self.iconst(0))
    }

    /// Mirrors `atomic_result`.
    fn atomic(&mut self, word: u32, width: u32, previous: Value, operand: Value) -> Value {
        if word & (1 << 15) != 0 {
            return operand;
        }
        let op = (word >> 12) & 7;
        match op {
            0 => self.b.ins().iadd(previous, operand),
            1 => {
                let inverted = self.b.ins().bnot(operand);
                self.b.ins().band(previous, inverted)
            }
            2 => self.b.ins().bxor(previous, operand),
            3 => self.b.ins().bor(previous, operand),
            4 | 5 if width == 8 => {
                if op == 4 {
                    self.b.ins().smax(previous, operand)
                } else {
                    self.b.ins().smin(previous, operand)
                }
            }
            4 | 5 => {
                // The full loop compares the low 32 bits as signed values.
                let (a, b) = (self.low32(previous), self.low32(operand));
                let chosen = if op == 4 {
                    self.b.ins().smax(a, b)
                } else {
                    self.b.ins().smin(a, b)
                };
                self.b.ins().sextend(I64, chosen)
            }
            6 => self.b.ins().umax(previous, operand),
            _ => self.b.ins().umin(previous, operand),
        }
    }

    /// Mirrors `extend_value` on a zero-extended loaded value.
    fn extend_loaded(&mut self, raw: Value, width: u32, extend: Extend) -> Value {
        if extend == Extend::Zero || width == 8 {
            return raw;
        }
        let narrow = self.b.ins().ireduce(Self::access_type(width), raw);
        match extend {
            Extend::Sign64 => self.b.ins().sextend(I64, narrow),
            _ if width == 4 => self.zext(narrow),
            _ => {
                let word = self.b.ins().sextend(I32, narrow);
                self.zext(word)
            }
        }
    }

    fn logical_flags(&mut self, value: Value, wide: bool) {
        let result = if wide { value } else { self.low32(value) };
        self.set_nzcv(Nzcv::Logic { result });
    }

    /// The shifted operand of the logical and arithmetic shifted-register
    /// forms; type 3 rotates.
    fn shift(&mut self, value: Value, shift_type: u32, amount: i64, wide: bool) -> Value {
        if amount == 0 {
            // Callers keep only the low 32 bits of a 32-bit result.
            return value;
        }
        match (shift_type, wide) {
            (0, _) => self.b.ins().ishl_imm_u(value, amount),
            (1, true) => self.b.ins().ushr_imm_u(value, amount),
            (2, true) => self.b.ins().sshr_imm_u(value, amount),
            (3, true) => self.b.ins().rotr_imm_u(value, amount),
            (_, false) => {
                let low = self.low32(value);
                let shifted = match shift_type {
                    1 => self.b.ins().ushr_imm_u(low, amount),
                    2 => self.b.ins().sshr_imm_u(low, amount),
                    _ => self.b.ins().rotr_imm_u(low, amount),
                };
                self.zext(shifted)
            }
            _ => unreachable!(),
        }
    }

    /// Mirrors the BFM, SBFM, and UBFM handler.
    fn bitfield(&mut self, word: u32, wide: bool) {
        let rd = (word & 31) as usize;
        let rn = ((word >> 5) & 31) as usize;
        let opc = (word >> 29) & 3;
        let rotate = (word >> 16) & 63;
        let end = (word >> 10) & 63;
        let width = if wide { 64 } else { 32 };
        let src = self.xz(rn);
        let value = if opc == 1 {
            let dst = self.xz(rd);
            let (field, mask) = if end >= rotate {
                let bits = end - rotate + 1;
                let mask = if bits == 64 {
                    u64::MAX
                } else {
                    (1_u64 << bits) - 1
                };
                (self.b.ins().ushr_imm_u(src, i64::from(rotate)), mask)
            } else {
                let left_shift = width - rotate;
                (
                    self.b.ins().ishl_imm_u(src, i64::from(left_shift)),
                    ((1_u64 << (end + 1)) - 1) << left_shift,
                )
            };
            let kept = self.b.ins().band_imm_u(dst, !mask as i64);
            let field = self.b.ins().band_imm_u(field, mask as i64);
            self.b.ins().bor(kept, field)
        } else {
            let (field, bits, left_shift) = if end >= rotate {
                (
                    self.b.ins().ushr_imm_u(src, i64::from(rotate)),
                    end - rotate + 1,
                    0,
                )
            } else {
                (src, end + 1, width - rotate)
            };
            let trim = i64::from(64 - bits);
            let field = self.b.ins().ishl_imm_u(field, trim);
            let field = if opc == 0 {
                self.b.ins().sshr_imm_u(field, trim)
            } else {
                self.b.ins().ushr_imm_u(field, trim)
            };
            self.b.ins().ishl_imm_u(field, i64::from(left_shift))
        };
        if rd != 31 {
            let value = self.sized(value, wide);
            self.set(rd, value);
        }
    }
}
