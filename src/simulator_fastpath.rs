//! A register-resident fast loop for the interpreter's most common ARM64
//! instructions, and the integer handlers it shares with the full interpreter.
//!
//! The full interpreter loop in `simulator.rs` keeps hundreds of locals live,
//! so each guest instruction pays for spills and reloads. Integer arithmetic,
//! branches, and plain loads and stores make up nearly all guest instructions,
//! so this module runs them in a small function. It leaves an instruction to
//! the full loop, before changing any state, whenever that instruction needs
//! anything else: an import or host hook address, a sentinel return address,
//! a pointer import, an unmapped address, or an instruction it does not cover.
//! Both loops count steps the same way, so threads switch at the same guest
//! instructions with or without this loop.

use super::{
    GuestHeap, GuestThread, HOST_RETURN, MappedData, PageBloom, SENTINEL_PC_MIN,
    STACK_GUARD_ADDRESS, SegmentHints, decode_bitmask, extend_register, fast_read_bytes,
    fast_writable_slice, guest_offset, load_word, store_word,
};
use crate::simulator_arm64::{Opcode, OpcodeCache};
use crate::simulator_threads::Flags;
use std::{borrow::Cow, collections::BTreeMap};

/// Whether [`execute_register_op`] handles `opcode`.
#[inline(always)]
pub(super) fn is_register_op(opcode: Opcode) -> bool {
    use Opcode::*;
    matches!(
        opcode,
        AddSubImmediate
            | BranchConditional
            | CompareBranch
            | BranchImmediate
            | HintOrBarrier
            | LogicalImmediate
            | LogicalShiftedRegister
            | DataProcessing1Source
            | DataProcessing2Source
            | DataProcessing3Source
            | ConditionalCompare
            | ExtractRegister
            | MoveWide
            | BranchRegister
            | ConditionalSelect
            | TestBitBranch
            | Address
            | Bitfield
            | AddSubExtendedRegister
            | AddSubShiftedRegister
            | AddSubCarry
    )
}

/// Executes an integer data-processing, hint, or branch instruction that reads
/// and writes only registers, NZCV flags, and the program counter. `pc` already
/// points past the instruction at `current_pc`. An error leaves the state
/// unchanged.
#[inline(always)]
pub(super) fn execute_register_op(
    opcode: Opcode,
    instruction: u32,
    current_pc: u64,
    registers: &mut [u64; 32],
    sp_slot: &mut u64,
    pc_slot: &mut u64,
    flags_slot: &mut Flags,
) -> Result<(), String> {
    let destination = (instruction & 31) as usize;
    let source = ((instruction >> 5) & 31) as usize;
    let mut sp = *sp_slot;
    let mut pc = *pc_slot;
    let mut flags = flags_slot.clone();
    match opcode {
        // ADD/SUB immediate. Rn=31 means SP, while flag-setting Rd=31 discards the result.
        Opcode::AddSubImmediate => {
            let shift = ((instruction >> 22) & 1) * 12;
            let immediate = u64::from((instruction >> 10) & 0xfff) << shift;
            let base = if source == 31 { sp } else { registers[source] };
            let set_flags = instruction & (1 << 29) != 0;
            // A by-value copy keeps the flags in host registers.
            let mut state = if set_flags {
                flags.clone()
            } else {
                Flags::default()
            };
            let value = state.arithmetic(
                base,
                immediate,
                instruction & (1 << 30) != 0,
                instruction >> 31 == 1,
            );
            if set_flags {
                flags = state;
            }
            if destination != 31 {
                registers[destination] = value;
            } else if !set_flags {
                sp = value;
            }
        }
        // B.cond branches according to the NZCV flags.
        Opcode::BranchConditional => {
            if flags.matches(instruction & 15) {
                let displacement = ((((instruction >> 5) & 0x7ffff) as i32) << 13 >> 13) * 4;
                pc = current_pc.wrapping_add_signed(i64::from(displacement));
            }
        }
        // CBZ and CBNZ test either the full register or its low 32 bits.
        Opcode::CompareBranch => {
            let value = registers[destination];
            let zero = if instruction >> 31 == 1 {
                value == 0
            } else {
                value as u32 == 0
            };
            if zero == (instruction & (1 << 24) == 0) {
                let displacement = ((((instruction >> 5) & 0x7ffff) as i32) << 13 >> 13) * 4;
                pc = current_pc.wrapping_add_signed(i64::from(displacement));
            }
        }
        // B and BL share the same signed PC-relative displacement.
        Opcode::BranchImmediate => {
            let displacement = i64::from((instruction as i32) << 6 >> 4);
            if instruction >> 31 == 1 {
                registers[30] = pc;
            }
            pc = current_pc.wrapping_add_signed(displacement);
        }
        // Architectural hints (NOP, YIELD, WFE, WFI, SEV, BTI) and memory barriers (DMB/DSB/ISB/CLREX).
        Opcode::HintOrBarrier => {}
        // Logical immediate: AND, ORR, EOR, ANDS.
        Opcode::LogicalImmediate => {
            let wide = instruction >> 31 == 1;
            let opc = (instruction >> 29) & 3;
            let imm = decode_bitmask(
                (instruction >> 22) & 1,
                (instruction >> 10) & 0x3f,
                (instruction >> 16) & 0x3f,
                wide,
            )
            .ok_or_else(|| format!("Invalid ARM64 logical immediate at {current_pc:#x}."))?;
            let lhs = if source == 31 { 0 } else { registers[source] };
            let raw = match opc {
                0 | 3 => lhs & imm,
                1 => lhs | imm,
                _ => lhs ^ imm,
            };
            let value = if wide { raw } else { u64::from(raw as u32) };
            if opc == 3 {
                let sign = if wide { 1_u64 << 63 } else { 1_u64 << 31 };
                flags.negative = value & sign != 0;
                flags.zero = value == 0;
                flags.carry = false;
                flags.overflow = false;
                if destination != 31 {
                    registers[destination] = value;
                }
            } else if destination != 31 {
                registers[destination] = value;
            } else {
                sp = value;
            }
        }
        // Logical shifted register: AND/BIC, ORR/ORN (includes MOV), EOR/EON, ANDS/BICS.
        Opcode::LogicalShiftedRegister => {
            let wide = instruction >> 31 == 1;
            let opc = (instruction >> 29) & 3;
            let shift_type = (instruction >> 22) & 3;
            let invert = instruction & (1 << 21) != 0;
            let other = ((instruction >> 16) & 31) as usize;
            let amount = (instruction >> 10) & 63;
            if !wide && amount >= 32 {
                return Err(format!(
                    "Invalid 32-bit ARM64 logical shift at {current_pc:#x}."
                ));
            }
            let rhs = if other == 31 { 0 } else { registers[other] };
            let shifted = match (shift_type, wide) {
                (0, _) => rhs << amount,
                (1, true) => rhs >> amount,
                (1, false) => u64::from((rhs as u32) >> amount),
                (2, true) => ((rhs as i64) >> amount) as u64,
                (2, false) => u64::from(((rhs as i32) >> amount) as u32),
                (3, true) => rhs.rotate_right(amount),
                _ => u64::from((rhs as u32).rotate_right(amount)),
            };
            let rhs = if invert { !shifted } else { shifted };
            let lhs = if source == 31 { 0 } else { registers[source] };
            let raw = match opc {
                0 | 3 => lhs & rhs,
                1 => lhs | rhs,
                _ => lhs ^ rhs,
            };
            let value = if wide { raw } else { u64::from(raw as u32) };
            if opc == 3 {
                let sign = if wide { 1_u64 << 63 } else { 1_u64 << 31 };
                flags.negative = value & sign != 0;
                flags.zero = value == 0;
                flags.carry = false;
                flags.overflow = false;
            }
            if destination != 31 {
                registers[destination] = value;
            }
        }
        // Data-processing (1 source): RBIT, REV16, REV32, REV, CLZ, CLS.
        Opcode::DataProcessing1Source => {
            let wide = instruction >> 31 == 1;
            let src = if source == 31 { 0 } else { registers[source] };
            let value = match ((instruction >> 10) & 0x3f, wide) {
                (0, true) => src.reverse_bits(),
                (0, false) => u64::from((src as u32).reverse_bits()),
                (1, true) => {
                    let mut b = src.to_le_bytes();
                    for chunk in b.as_chunks_mut::<2>().0 {
                        chunk.reverse();
                    }
                    u64::from_le_bytes(b)
                }
                (1, false) => {
                    let mut b = (src as u32).to_le_bytes();
                    for chunk in b.as_chunks_mut::<2>().0 {
                        chunk.reverse();
                    }
                    u64::from(u32::from_le_bytes(b))
                }
                (2, true) => {
                    let lo = (src as u32).swap_bytes();
                    let hi = ((src >> 32) as u32).swap_bytes();
                    u64::from(lo) | (u64::from(hi) << 32)
                }
                (2, false) => u64::from((src as u32).swap_bytes()),
                (3, true) => src.swap_bytes(),
                (4, true) => u64::from(src.leading_zeros()),
                (4, false) => u64::from((src as u32).leading_zeros()),
                (5, true) => {
                    let x = src as i64;
                    let flipped = if x < 0 { !src } else { src };
                    u64::from(flipped.leading_zeros().saturating_sub(1))
                }
                (5, false) => {
                    let x = src as i32;
                    let u = src as u32;
                    let flipped = if x < 0 { !u } else { u };
                    u64::from(flipped.leading_zeros().saturating_sub(1))
                }
                _ => {
                    return Err(format!(
                        "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                    ));
                }
            };
            if destination != 31 {
                registers[destination] = value;
            }
        }
        // Data-processing (2 source): UDIV, SDIV, LSLV, LSRV, ASRV, RORV.
        Opcode::DataProcessing2Source => {
            let wide = instruction >> 31 == 1;
            let other = ((instruction >> 16) & 31) as usize;
            let lhs = if source == 31 { 0 } else { registers[source] };
            let rhs = if other == 31 { 0 } else { registers[other] };
            let value = match ((instruction >> 10) & 0x3f, wide) {
                (2, true) => lhs.checked_div(rhs).unwrap_or(0),
                (2, false) => u64::from((lhs as u32).checked_div(rhs as u32).unwrap_or(0)),
                (3, true) => {
                    let (a, b) = (lhs as i64, rhs as i64);
                    if b == 0 { 0 } else { a.wrapping_div(b) as u64 }
                }
                (3, false) => {
                    let (a, b) = (lhs as i32, rhs as i32);
                    if b == 0 {
                        0
                    } else {
                        u64::from(a.wrapping_div(b) as u32)
                    }
                }
                (8, true) => lhs << (rhs & 63),
                (8, false) => u64::from((lhs as u32) << (rhs & 31)),
                (9, true) => lhs >> (rhs & 63),
                (9, false) => u64::from((lhs as u32) >> (rhs & 31)),
                (10, true) => ((lhs as i64) >> (rhs & 63)) as u64,
                (10, false) => u64::from(((lhs as i32) >> (rhs & 31)) as u32),
                (11, true) => lhs.rotate_right((rhs & 63) as u32),
                (11, false) => u64::from((lhs as u32).rotate_right((rhs & 31) as u32)),
                _ => {
                    return Err(format!(
                        "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                    ));
                }
            };
            if destination != 31 {
                registers[destination] = value;
            }
        }
        // Data-processing (3 source): MADD/MSUB/MUL, SMADDL/SMSUBL, UMADDL/UMSUBL, SMULH, UMULH.
        Opcode::DataProcessing3Source => {
            let wide = instruction >> 31 == 1;
            let op31 = (instruction >> 21) & 7;
            let o0 = (instruction >> 15) & 1;
            let rm = ((instruction >> 16) & 31) as usize;
            let ra = ((instruction >> 10) & 31) as usize;
            let a = if source == 31 { 0 } else { registers[source] };
            let b = if rm == 31 { 0 } else { registers[rm] };
            let c = if ra == 31 { 0 } else { registers[ra] };
            let value = match (wide, op31, o0) {
                (true, 0, 0) => c.wrapping_add(a.wrapping_mul(b)),
                (true, 0, 1) => c.wrapping_sub(a.wrapping_mul(b)),
                (false, 0, 0) => {
                    u64::from((c as u32).wrapping_add((a as u32).wrapping_mul(b as u32)))
                }
                (false, 0, 1) => {
                    u64::from((c as u32).wrapping_sub((a as u32).wrapping_mul(b as u32)))
                }
                (true, 1, 0) => c.wrapping_add(
                    (i64::from(a as i32).wrapping_mul(i64::from(b as i32))) as u64,
                ),
                (true, 1, 1) => c.wrapping_sub(
                    (i64::from(a as i32).wrapping_mul(i64::from(b as i32))) as u64,
                ),
                (true, 5, 0) => {
                    c.wrapping_add(u64::from(a as u32).wrapping_mul(u64::from(b as u32)))
                }
                (true, 5, 1) => {
                    c.wrapping_sub(u64::from(a as u32).wrapping_mul(u64::from(b as u32)))
                }
                (true, 2, 0) => ((i128::from(a as i64) * i128::from(b as i64)) >> 64) as u64,
                (true, 6, 0) => ((u128::from(a) * u128::from(b)) >> 64) as u64,
                _ => {
                    return Err(format!(
                        "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                    ));
                }
            };
            if destination != 31 {
                registers[destination] = value;
            }
        }
        // Conditional compare (CCMP/CCMN, immediate and register).
        Opcode::ConditionalCompare => {
            let cond = (instruction >> 12) & 15;
            if flags.matches(cond) {
                let wide = instruction >> 31 == 1;
                let sub = instruction & (1 << 30) != 0;
                let lhs = if source == 31 { 0 } else { registers[source] };
                let rhs = if instruction & (1 << 11) != 0 {
                    u64::from((instruction >> 16) & 31)
                } else {
                    let rm = ((instruction >> 16) & 31) as usize;
                    if rm == 31 { 0 } else { registers[rm] }
                };
                flags.arithmetic(lhs, rhs, sub, wide);
            } else {
                let nzcv = instruction & 15;
                flags.negative = nzcv & 8 != 0;
                flags.zero = nzcv & 4 != 0;
                flags.carry = nzcv & 2 != 0;
                flags.overflow = nzcv & 1 != 0;
            }
        }
        // EXTR (extract register / ROR immediate).
        Opcode::ExtractRegister => {
            let wide = instruction >> 31 == 1;
            let n = (instruction >> 22) & 1 != 0;
            let rm = ((instruction >> 16) & 31) as usize;
            let lsb = (instruction >> 10) & 63;
            if n != wide || (!wide && lsb >= 32) {
                return Err(format!("Invalid ARM64 EXTR at {current_pc:#x}."));
            }
            let hi = if source == 31 { 0 } else { registers[source] };
            let lo = if rm == 31 { 0 } else { registers[rm] };
            let value = if wide {
                if lsb == 0 {
                    lo
                } else {
                    (lo >> lsb) | (hi << (64 - lsb))
                }
            } else {
                let lo = lo as u32;
                let hi = hi as u32;
                u64::from(if lsb == 0 {
                    lo
                } else {
                    (lo >> lsb) | (hi << (32 - lsb))
                })
            };
            if destination != 31 {
                registers[destination] = value;
            }
        }
        // Move-wide encodings share the halfword immediate.
        Opcode::MoveWide => {
            let shift = ((instruction >> 21) & 3) * 16;
            if instruction >> 31 == 0 && shift >= 32 {
                return Err(format!(
                    "Invalid 32-bit move-wide instruction at guest address {current_pc:#x}."
                ));
            }
            if destination != 31 {
                let immediate = u64::from((instruction >> 5) & 0xffff) << shift;
                let value = match (instruction >> 29) & 3 {
                    0 => !immediate,                                              // MOVN
                    2 => immediate,                                               // MOVZ
                    3 => registers[destination] & !(0xffff << shift) | immediate, // MOVK
                    _ => {
                        return Err(format!(
                            "Invalid move-wide instruction at {current_pc:#x}."
                        ));
                    }
                };
                registers[destination] = if instruction >> 31 == 1 {
                    value
                } else {
                    u64::from(value as u32)
                };
            }
        }
        // BR and BLR branch through a register, optionally saving the return address.
        Opcode::BranchRegister => {
            let target = registers[source];
            if instruction & (1 << 21) != 0 {
                registers[30] = pc;
            }
            pc = target;
        }
        // Conditional select and its increment/invert/negate forms preserve flags.
        Opcode::ConditionalSelect => {
            if destination != 31 {
                let condition = (instruction >> 12) & 15;
                let other = ((instruction >> 16) & 31) as usize;
                let value = if flags.matches(condition) {
                    registers[source]
                } else {
                    let value = registers[other];
                    match ((instruction >> 29) & 2) | ((instruction >> 10) & 1) {
                        0 => value,
                        1 => value.wrapping_add(1),
                        2 => !value,
                        _ => value.wrapping_neg(),
                    }
                };
                registers[destination] = if instruction >> 31 == 1 {
                    value
                } else {
                    u64::from(value as u32)
                };
            }
        }
        // TBZ and TBNZ test the bit selected by the split bit-number field.
        Opcode::TestBitBranch => {
            let bit = ((instruction >> 19) & 31) | ((instruction >> 26) & 32);
            let zero = registers[destination] & (1 << bit) == 0;
            if zero == (instruction & (1 << 24) == 0) {
                let displacement = ((((instruction >> 5) & 0x3fff) as i32) << 18 >> 18) * 4;
                pc = current_pc.wrapping_add_signed(i64::from(displacement));
            }
        }
        // ADR and ADRP use a signed 21-bit immediate split across two fields.
        Opcode::Address => {
            let immediate = ((instruction >> 5) & 0x7ffff) << 2 | ((instruction >> 29) & 3);
            let displacement = i64::from((immediate as i32) << 11 >> 11);
            if destination != 31 {
                registers[destination] = if instruction >> 31 == 1 {
                    (current_pc & !0xfff).wrapping_add_signed(displacement << 12)
                } else {
                    current_pc.wrapping_add_signed(displacement)
                };
            }
        }
        // BFM / SBFM / UBFM cover shifts, extensions and bitfield extract/insert aliases.
        Opcode::Bitfield => {
            let wide = instruction >> 31 == 1;
            let opc = (instruction >> 29) & 3;
            let rotate = (instruction >> 16) & 63;
            let end = (instruction >> 10) & 63;
            let width = if wide { 64 } else { 32 };
            if end >= width || rotate >= width || ((instruction >> 22) & 1 != 0) != wide {
                return Err(format!("Invalid ARM64 bitfield form at {current_pc:#x}."));
            }
            let src = if source == 31 { 0 } else { registers[source] };
            let value = if opc == 1 {
                // BFM: insert bitfield into existing destination.
                let dst = if destination == 31 {
                    0
                } else {
                    registers[destination]
                };
                if end >= rotate {
                    let bits = end - rotate + 1;
                    let mask = if bits == 64 {
                        u64::MAX
                    } else {
                        (1_u64 << bits) - 1
                    };
                    (dst & !mask) | ((src >> rotate) & mask)
                } else {
                    let bits = end + 1;
                    let left_shift = width - rotate;
                    let mask = ((1_u64 << bits) - 1) << left_shift;
                    (dst & !mask) | ((src << left_shift) & mask)
                }
            } else {
                let (field, bits, left_shift) = if end >= rotate {
                    (src >> rotate, end - rotate + 1, 0)
                } else {
                    (src, end + 1, width - rotate)
                };
                let trim = 64 - bits;
                let field = if opc == 0 {
                    (((field << trim) as i64) >> trim) as u64
                } else {
                    (field << trim) >> trim
                };
                field << left_shift
            };
            if destination != 31 {
                registers[destination] = if wide { value } else { u64::from(value as u32) };
            }
        }
        // ADD/SUB extended register.
        Opcode::AddSubExtendedRegister => {
            let wide = instruction >> 31 == 1;
            let sub = instruction & (1 << 30) != 0;
            let set_flags = instruction & (1 << 29) != 0;
            let rm = ((instruction >> 16) & 31) as usize;
            let option = (instruction >> 13) & 7;
            let shift = (instruction >> 10) & 7;
            if shift > 4 {
                return Err(format!(
                    "Invalid ARM64 extended register shift at {current_pc:#x}."
                ));
            }
            let lhs = if source == 31 { sp } else { registers[source] };
            let rhs_raw = if rm == 31 { 0 } else { registers[rm] };
            let rhs = extend_register(rhs_raw, option).wrapping_shl(shift);
            // A by-value copy keeps the flags in host registers.
            let mut state = if set_flags {
                flags.clone()
            } else {
                Flags::default()
            };
            let value = state.arithmetic(lhs, rhs, sub, wide);
            if set_flags {
                flags = state;
            }
            if destination != 31 {
                registers[destination] = value;
            } else if !set_flags {
                sp = value;
            }
        }
        // ADD/SUB register with logical or arithmetic shift.
        // ADC, ADCS, SBC, and SBCS: SBC adds the inverted operand.
        Opcode::AddSubCarry => {
            let other = ((instruction >> 16) & 31) as usize;
            let mask = if instruction >> 31 == 1 {
                u64::MAX
            } else {
                u64::from(u32::MAX)
            };
            let sign = (mask >> 1) + 1;
            let left = registers[source] & mask;
            let right = if instruction & (1 << 30) != 0 {
                !registers[other] & mask
            } else {
                registers[other] & mask
            };
            let sum = u128::from(left) + u128::from(right) + u128::from(flags.carry);
            let result = sum as u64 & mask;
            if instruction & (1 << 29) != 0 {
                flags.negative = result & sign != 0;
                flags.zero = result == 0;
                flags.carry = sum > u128::from(mask);
                flags.overflow = !(left ^ right) & (left ^ result) & sign != 0;
            }
            if destination != 31 {
                registers[destination] = result;
            }
        }
        Opcode::AddSubShiftedRegister => {
            let other = ((instruction >> 16) & 31) as usize;
            let wide = instruction >> 31 == 1;
            let amount = (instruction >> 10) & 63;
            if !wide && amount >= 32 {
                return Err(format!("Invalid 32-bit ARM64 shift at {current_pc:#x}."));
            }
            let value = registers[other];
            let shifted = match ((instruction >> 22) & 3, wide) {
                (0, _) => value << amount,
                (1, true) => value >> amount,
                (1, false) => u64::from((value as u32) >> amount),
                (2, true) => ((value as i64) >> amount) as u64,
                (2, false) => u64::from(((value as i32) >> amount) as u32),
                _ => {
                    return Err(format!(
                        "Invalid ARM64 arithmetic shift at {current_pc:#x}."
                    ));
                }
            };
            let set_flags = instruction & (1 << 29) != 0;
            // A by-value copy keeps the flags in host registers.
            let mut state = if set_flags {
                flags.clone()
            } else {
                Flags::default()
            };
            let value = state.arithmetic(
                registers[source],
                shifted,
                instruction & (1 << 30) != 0,
                wide,
            );
            if set_flags {
                flags = state;
            }
            if destination != 31 {
                registers[destination] = value;
            }
        }
        _ => unreachable!("{opcode:?} is not a register-only opcode"),
    }
    *sp_slot = sp;
    *pc_slot = pc;
    *flags_slot = flags;
    Ok(())
}

/// Guest memory as the full loop's fast load and store paths see it.
pub(super) struct Memory<'a, 'b> {
    pub current_tid: usize,
    pub read_hints: &'a mut SegmentHints,
    pub write_hints: &'a mut SegmentHints,
    pub text: &'a [(u64, Cow<'b, [u8]>)],
    pub threads: &'a mut [GuestThread],
    pub heap: &'a mut GuestHeap,
    pub data: &'a mut [MappedData],
    pub pointer_import_bloom: &'a PageBloom,
    pub pointer_imports: &'a BTreeMap<u64, String>,
}

impl Memory<'_, '_> {
    #[inline(always)]
    pub(super) fn read(&mut self, address: u64, width: usize) -> Option<u64> {
        let bytes = fast_read_bytes(
            address,
            width,
            self.current_tid,
            self.read_hints,
            self.text,
            self.threads,
            self.heap,
            self.data,
        )?;
        load_word(bytes, 0, width).ok()
    }

    #[inline(always)]
    pub(super) fn write(&mut self, address: u64, width: usize) -> Option<&mut [u8]> {
        fast_writable_slice(
            address,
            width,
            self.current_tid,
            self.write_hints,
            self.threads,
            self.heap,
            self.data,
        )
    }

    /// Whether a pointer import slot starts in `lo..=hi`.
    #[inline(always)]
    pub(super) fn has_import(&self, lo: u64, hi: u64) -> bool {
        self.pointer_import_bloom.may_overlap(lo, hi)
            && self.pointer_imports.range(lo..=hi).next().is_some()
    }

    /// Whether a load from `address` reads a pointer import or the stack guard,
    /// which the full loop answers itself.
    #[inline(always)]
    pub(super) fn special_load(&self, address: u64) -> bool {
        (self.pointer_import_bloom.may_contain(address)
            && self.pointer_imports.contains_key(&address))
            || address == STACK_GUARD_ADDRESS
    }
}

/// Reads the instruction word at `pc` from the image text or an executable
/// mapping, as the full loop does, updating the same region hint.
#[inline(always)]
pub(super) fn fetch(
    pc: u64,
    last_fetch: &mut (bool, usize),
    text: &[(u64, Cow<'_, [u8]>)],
    data: &[MappedData],
) -> Option<u32> {
    let word = |base: u64, bytes: &[u8]| {
        let offset = guest_offset(pc, base, bytes.len(), 4)?;
        offset
            .is_multiple_of(4)
            .then(|| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()))
    };
    let hinted = if last_fetch.0 {
        text.get(last_fetch.1)
            .and_then(|(base, bytes)| word(*base, bytes))
    } else {
        data.get(last_fetch.1).and_then(|segment| {
            word(segment.address, &segment.bytes).filter(|_| segment.can_execute(pc))
        })
    };
    if hinted.is_some() {
        return hinted;
    }
    for (idx, (base, bytes)) in text.iter().enumerate() {
        if let Some(instruction) = word(*base, bytes) {
            *last_fetch = (true, idx);
            return Some(instruction);
        }
    }
    for (idx, segment) in data.iter().enumerate() {
        if let Some(instruction) = word(segment.address, &segment.bytes)
            && segment.can_execute(pc)
        {
            *last_fetch = (false, idx);
            return Some(instruction);
        }
    }
    None
}

/// The address and writeback of a load or store with an unsigned scaled, signed
/// unscaled, pre- or post-indexed, or register offset.
struct Access {
    address: u64,
    updated: u64,
    writeback: bool,
}

impl Access {
    #[inline(always)]
    fn new(base: u64, displacement: i64, mode: u32) -> Self {
        let updated = base.wrapping_add_signed(displacement);
        Self {
            address: if mode == 1 { base } else { updated },
            updated,
            writeback: mode & 1 != 0,
        }
    }
}

/// Registers and flags while the fast loop runs. Translated blocks address
/// the fields directly, so the layout is fixed.
#[repr(C)]
pub(super) struct Cpu {
    pub x: [u64; 32],
    pub sp: u64,
    pub pc: u64,
    pub flags: Flags,
    /// Flags a translated block left as the operation that set them; see
    /// [`LazyFlags`]. Only translated code and [`Cpu::settle_flags`] see it.
    pub lazy: LazyFlags,
    /// The guest's vector registers, for translated blocks.
    pub vectors: *mut [[u8; 16]; 32],
}

/// The flags of the last flag-setting instruction a translated block ran,
/// kept as its operands so blocks need not compute all four: `kind` is
/// [`LazyFlags::NONE`] when `Cpu::flags` holds them, else an operation, with
/// `left` and `right` its operands (zero-extended) or `left` a logical
/// result. Whatever runs after a block, other than another block, calls
/// [`Cpu::settle_flags`] first.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
#[repr(C)]
pub(super) struct LazyFlags {
    pub kind: u64,
    pub left: u64,
    pub right: u64,
}

impl LazyFlags {
    pub const NONE: u64 = 0;
    pub const SUB64: u64 = 1;
    pub const SUB32: u64 = 2;
    pub const ADD64: u64 = 3;
    pub const ADD32: u64 = 4;
    pub const LOGIC64: u64 = 5;
    pub const LOGIC32: u64 = 6;
}

impl Cpu {
    pub fn new(x: [u64; 32], sp: u64, pc: u64, flags: Flags) -> Self {
        Self { x, sp, pc, flags, lazy: LazyFlags::default(), vectors: std::ptr::null_mut() }
    }

    /// Computes the flags a translated block left lazily into `flags`.
    #[inline]
    pub fn settle_flags(&mut self) {
        let LazyFlags { kind, left, right } = self.lazy;
        if kind == LazyFlags::NONE {
            return;
        }
        self.lazy.kind = LazyFlags::NONE;
        match kind {
            LazyFlags::SUB64 | LazyFlags::SUB32 | LazyFlags::ADD64 | LazyFlags::ADD32 => {
                let subtract = kind <= LazyFlags::SUB32;
                let wide = kind == LazyFlags::SUB64 || kind == LazyFlags::ADD64;
                self.flags.arithmetic(left, right, subtract, wide);
            }
            _ => {
                let sign = if kind == LazyFlags::LOGIC64 { 1 << 63 } else { 1 << 31 };
                let mask = if kind == LazyFlags::LOGIC64 { u64::MAX } else { u64::from(u32::MAX) };
                self.flags = Flags {
                    negative: left & sign != 0,
                    zero: left & mask == 0,
                    carry: false,
                    overflow: false,
                };
            }
        }
    }

    #[inline(always)]
    fn base(&self, source: usize) -> Option<u64> {
        if source == 31 {
            // The full loop reports a misaligned stack pointer.
            self.sp.is_multiple_of(16).then_some(self.sp)
        } else {
            Some(self.x[source])
        }
    }

    #[inline(always)]
    fn write_back(&mut self, source: usize, access: &Access) {
        if access.writeback {
            if source == 31 {
                self.sp = access.updated;
            } else {
                self.x[source] = access.updated;
            }
        }
    }

    /// 32- and 64-bit LDR and STR, including LDAR, LDAPR, and STLR. Returns
    /// `None`, before changing any state, when the full loop must run it.
    #[inline(always)]
    pub(super) fn load_store(
        &mut self,
        instruction: u32,
        memory: &mut Memory<'_, '_>,
    ) -> Option<()> {
        let destination = (instruction & 31) as usize;
        let source = ((instruction >> 5) & 31) as usize;
        let base = self.base(source)?;
        let width = if instruction & (1 << 30) != 0 { 8 } else { 4 };
        let acquire = instruction & 0xbfff_fc00 == 0xb8bf_c000;
        let ordered = matches!(instruction & 0xbfff_fc00, 0x889f_fc00 | 0x88df_fc00);
        let register_offset = !acquire && !ordered && instruction & 0xbfa0_0c00 == 0xb820_0800;
        let displacement = if acquire || ordered {
            0
        } else if register_offset {
            let rm = ((instruction >> 16) & 31) as usize;
            let option = (instruction >> 13) & 7;
            let index = extend_register(if rm == 31 { 0 } else { self.x[rm] }, option);
            if instruction & (1 << 12) == 0 {
                index as i64
            } else {
                index.wrapping_mul(width as u64) as i64
            }
        } else if instruction & (1 << 24) != 0 {
            i64::from((instruction >> 10) & 0xfff) * width as i64
        } else {
            let immediate = ((instruction >> 12) & 0x1ff) as i16;
            i64::from(immediate << 7 >> 7)
        };
        let scaled = instruction & (1 << 24) != 0;
        let mode = if scaled || register_offset || acquire || ordered {
            0
        } else {
            (instruction >> 10) & 3
        };
        let access = Access::new(base, displacement, mode);
        if access.writeback && source != 31 && source == destination {
            return None;
        }
        let address = access.address;
        if acquire || instruction & (1 << 22) != 0 {
            if memory.special_load(address) {
                return None;
            }
            let value = memory.read(address, width)?;
            if destination != 31 {
                self.x[destination] = value;
            }
        } else {
            if memory.has_import(
                address.saturating_sub(7),
                address.saturating_add(width as u64 - 1),
            ) {
                return None;
            }
            store_word(memory.write(address, width)?, self.x[destination]);
        }
        self.write_back(source, &access);
        Some(())
    }

    /// 32- and 64-bit LDP, STP, LDNP, and STNP.
    #[inline(always)]
    pub(super) fn load_store_pair(
        &mut self,
        instruction: u32,
        memory: &mut Memory<'_, '_>,
    ) -> Option<()> {
        let destination = (instruction & 31) as usize;
        let source = ((instruction >> 5) & 31) as usize;
        let width = if instruction >> 31 == 1 { 8 } else { 4 };
        let mode = (instruction >> 23) & 3;
        let load = instruction & (1 << 22) != 0;
        let second = ((instruction >> 10) & 31) as usize;
        let immediate = ((instruction >> 15) & 0x7f) as i8;
        let displacement = i64::from(immediate << 1 >> 1) * width as i64;
        let base = self.base(source)?;
        // LDPSW sign-extends; the full loop handles it.
        if (load && destination == second)
            || instruction >> 30 == 1
            || (mode != 2 && source != 31 && [destination, second].contains(&source))
        {
            return None;
        }
        // Modes 1 and 3 write back, and mode 2 is the signed offset form.
        let access = Access::new(base, displacement, mode);
        let address = access.address;
        let second_address = address.wrapping_add(width as u64);
        if memory.has_import(
            address.saturating_sub(7),
            address.saturating_add(width as u64 * 2 - 1),
        ) {
            return None;
        }
        if load {
            let first = memory.read(address, width)?;
            let second_value = memory.read(second_address, width)?;
            if destination != 31 {
                self.x[destination] = first;
            }
            if second != 31 {
                self.x[second] = second_value;
            }
        } else {
            // A failed second store repeats the first in the full loop, which
            // then reports the fault.
            store_word(memory.write(address, width)?, self.x[destination]);
            store_word(memory.write(second_address, width)?, self.x[second]);
        }
        self.write_back(source, &access);
        Some(())
    }

    /// STRB and STLRB.
    #[inline(always)]
    pub(super) fn store_byte(
        &mut self,
        instruction: u32,
        memory: &mut Memory<'_, '_>,
    ) -> Option<()> {
        let destination = (instruction & 31) as usize;
        let source = ((instruction >> 5) & 31) as usize;
        let base = self.base(source)?;
        let ordered = instruction & 0xffff_fc00 == 0x089f_fc00;
        let reg_off = !ordered && instruction & (1 << 24) == 0 && instruction & (1 << 21) != 0;
        let (displacement, mode) = if ordered {
            (0_i64, 0_u32)
        } else if reg_off {
            let rm = ((instruction >> 16) & 31) as usize;
            let option = (instruction >> 13) & 7;
            let idx = extend_register(if rm == 31 { 0 } else { self.x[rm] }, option);
            (idx as i64, 0)
        } else if instruction & (1 << 24) != 0 {
            (i64::from((instruction >> 10) & 0xfff), 0)
        } else {
            let imm = ((instruction >> 12) & 0x1ff) as i16;
            (i64::from(imm << 7 >> 7), (instruction >> 10) & 3)
        };
        let access = Access::new(base, displacement, mode);
        let address = access.address;
        if memory.has_import(address.saturating_sub(7), address) {
            return None;
        }
        memory.write(address, 1)?[0] = if destination == 31 {
            0
        } else {
            self.x[destination] as u8
        };
        self.write_back(source, &access);
        Some(())
    }

    /// LDRB, LDRSB, and LDARB.
    #[inline(always)]
    pub(super) fn load_byte(
        &mut self,
        instruction: u32,
        memory: &mut Memory<'_, '_>,
    ) -> Option<()> {
        let destination = (instruction & 31) as usize;
        let source = ((instruction >> 5) & 31) as usize;
        let base = self.base(source)?;
        let acquire = matches!(instruction & 0xffff_fc00, 0x38bf_c000 | 0x08df_fc00);
        let reg_off = !acquire && instruction & (1 << 24) == 0 && instruction & (1 << 21) != 0;
        let (displacement, mode) = if acquire {
            (0_i64, 0_u32)
        } else if reg_off {
            let rm = ((instruction >> 16) & 31) as usize;
            let option = (instruction >> 13) & 7;
            let idx = extend_register(if rm == 31 { 0 } else { self.x[rm] }, option);
            (idx as i64, 0)
        } else if instruction & (1 << 24) != 0 {
            (i64::from((instruction >> 10) & 0xfff), 0)
        } else {
            let immediate = ((instruction >> 12) & 0x1ff) as i16;
            (i64::from(immediate << 7 >> 7), (instruction >> 10) & 3)
        };
        let access = Access::new(base, displacement, mode);
        let value = memory.read(access.address, 1)? as u8;
        if destination != 31 {
            self.x[destination] = match if acquire { 1 } else { (instruction >> 22) & 3 } {
                1 => u64::from(value),
                2 => (value as i8 as i64) as u64,
                _ => u64::from(value as i8 as i32 as u32),
            };
        }
        self.write_back(source, &access);
        Some(())
    }
}

/// Runs at most `budget` guest instructions from `pc` and returns how many ran.
/// It stops before an instruction at a sentinel return address, at one of
/// `stops`, on a page that may hold an import, or that the full loop must run.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
pub(super) fn run(
    budget: u64,
    stops: [u64; 3],
    pc: &mut u64,
    sp: &mut u64,
    registers: &mut [u64; 32],
    flags: &mut Flags,
    opcode_cache: &mut OpcodeCache,
    last_fetch: &mut (bool, usize),
    import_bloom: &PageBloom,
    memory: &mut Memory<'_, '_>,
) -> Result<u64, String> {
    let mut cpu = Cpu::new(*registers, *sp, *pc, flags.clone());
    let text = memory.text;
    // Image text never changes, so the region of the last fetch from it can be
    // read directly. Executable mappings go through `fetch` every time.
    let mut code: &[u8] = &[];
    let mut code_base = 0;
    // A page the import filter already cleared.
    let mut cleared_page = u64::MAX;
    let mut executed = 0;
    while executed < budget {
        let current_pc = cpu.pc;
        if current_pc >= SENTINEL_PC_MIN || stops.contains(&current_pc) {
            break;
        }
        if current_pc >> 12 != cleared_page {
            if import_bloom.may_contain(current_pc) {
                break;
            }
            cleared_page = current_pc >> 12;
        }
        let instruction = match guest_offset(current_pc, code_base, code.len(), 4) {
            Some(offset) if offset.is_multiple_of(4) => {
                u32::from_le_bytes(code[offset..offset + 4].try_into().unwrap())
            }
            _ => {
                let Some(word) = fetch(current_pc, last_fetch, text, memory.data) else {
                    break;
                };
                if last_fetch.0 {
                    let (base, bytes) = &text[last_fetch.1];
                    code_base = *base;
                    code = bytes;
                }
                word
            }
        };
        let opcode = opcode_cache.decode(current_pc, instruction);
        let next = if is_register_op(opcode) {
            let mut next = current_pc + 4;
            execute_register_op(
                opcode,
                instruction,
                current_pc,
                &mut cpu.x,
                &mut cpu.sp,
                &mut next,
                &mut cpu.flags,
            )?;
            Some(next)
        } else {
            match opcode {
                Opcode::Return => {
                    // The full loop returns to the host at HOST_RETURN.
                    let target = cpu.x[((instruction >> 5) & 31) as usize];
                    (target != HOST_RETURN).then_some(target)
                }
                Opcode::LoadStore => cpu.load_store(instruction, memory).map(|()| current_pc + 4),
                Opcode::LoadStorePair => cpu
                    .load_store_pair(instruction, memory)
                    .map(|()| current_pc + 4),
                Opcode::StoreByte => cpu.store_byte(instruction, memory).map(|()| current_pc + 4),
                Opcode::LoadByte => cpu.load_byte(instruction, memory).map(|()| current_pc + 4),
                _ => None,
            }
        };
        let Some(next) = next else {
            break;
        };
        cpu.pc = next;
        executed += 1;
    }
    *registers = cpu.x;
    *sp = cpu.sp;
    *pc = cpu.pc;
    *flags = cpu.flags;
    Ok(executed)
}
