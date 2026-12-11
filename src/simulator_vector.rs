//! The interpreter's scalar floating-point and Advanced SIMD instructions
//! that read and write only registers and flags. The full loop and the
//! translator (`jit`) both run them through [`execute`], so translated code
//! that calls it computes exactly the interpreter's bits, NaN payloads
//! included.

use super::{load_word, simd_move_immediate, u64_at};
use crate::simulator_arm64::Opcode;
use crate::simulator_threads::Flags;

/// Whether [`execute`] covers `opcode`.
pub(super) fn covers(opcode: Opcode) -> bool {
    matches!(
        opcode,
        Opcode::FloatMoveImmediate
            | Opcode::Float1Source
            | Opcode::Float2Source
            | Opcode::FloatCompare
            | Opcode::FloatConditionalCompare
            | Opcode::FloatConditionalSelect
            | Opcode::FloatIntegerConvert
            | Opcode::FloatFixedPointConvert
            | Opcode::SimdVariableShift
            | Opcode::FloatFusedMultiplyAdd
            | Opcode::SimdFloat2Source
            | Opcode::SimdFloat1Source
            | Opcode::SimdFloatResize
            | Opcode::SimdFloatIntegerConvert
            | Opcode::SimdFloatRound
            | Opcode::SimdFloatIndexedMultiply
            | Opcode::SimdIntegerIndexedMultiply
            | Opcode::SimdFloatAbsoluteDifference
            | Opcode::SimdScalarAddPair
            | Opcode::SimdPermute
            | Opcode::SimdReduceMinMax
            | Opcode::SimdReverse
            | Opcode::SimdExtract
            | Opcode::SimdNarrow
            | Opcode::SimdShiftImmediate
            | Opcode::SimdShiftWiden
            | Opcode::SimdScalarFloatConvert
            | Opcode::SimdMoveImmediate
            | Opcode::SimdFloatMoveImmediate
            | Opcode::SimdIntegerMinMax
            | Opcode::SimdIntegerMultiply
            | Opcode::SimdIntegerAbsNeg
            | Opcode::SimdIntegerAddSub
            | Opcode::SimdBitwiseNotReverse
            | Opcode::SimdCountBits
            | Opcode::SimdReduceSum
            | Opcode::SimdCompareZero
            | Opcode::SimdCompareRegister
            | Opcode::SimdTestBitsOrEqual
            | Opcode::SimdLogical
            | Opcode::SimdMoveToGeneral
            | Opcode::SimdDuplicateScalar
            | Opcode::SimdInsertElement
            | Opcode::SimdDuplicateElement
            | Opcode::SimdMoveFromGeneral
    )
}

/// Runs one instruction of the opcodes [`covers`] lists, as the full loop
/// does, and returns whether it covered it. The program counter is only
/// used in error messages.
pub(super) fn execute(
    opcode: Opcode,
    instruction: u32,
    current_pc: u64,
    vectors: &mut [[u8; 16]; 32],
    registers: &mut [u64; 32],
    flags: &mut Flags,
) -> Result<bool, String> {
    let destination = (instruction & 31) as usize;
    let source = ((instruction >> 5) & 31) as usize;
    match opcode {
        Opcode::FloatMoveImmediate => {
            let double = (instruction >> 22) & 3 == 1;
            let imm8 = (instruction >> 13) & 0xff;
            let sign = (imm8 >> 7) & 1;
            let exp3 = (imm8 >> 4) & 7;
            let frac4 = imm8 & 15;
            let b = (exp3 >> 2) & 1;
            let not_b = b ^ 1;
            vectors[destination] = [0; 16];
            if double {
                let exp = (not_b << 10) | (if b == 1 { 0x3fc } else { 0 }) | (exp3 & 3);
                let bits =
                    (u64::from(sign) << 63) | (u64::from(exp) << 52) | (u64::from(frac4) << 48);
                vectors[destination][..8].copy_from_slice(&bits.to_le_bytes());
            } else {
                let exp = (not_b << 7) | (if b == 1 { 0x7c } else { 0 }) | (exp3 & 3);
                let bits = (sign << 31) | (exp << 23) | (frac4 << 19);
                vectors[destination][..4].copy_from_slice(&bits.to_le_bytes());
            }
        }
        // Scalar FP 1-source: FMOV, FABS, FNEG, FSQRT, FCVT, FRINT*.
        Opcode::Float1Source => {
            let ftype = (instruction >> 22) & 3;
            let opcode = (instruction >> 15) & 0x3f;
            if ftype > 1 {
                return Err(format!(
                    "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                ));
            }
            let src_f64 = if ftype == 1 {
                f64::from_le_bytes(vectors[source][..8].try_into().unwrap())
            } else {
                f64::from(f32::from_le_bytes(vectors[source][..4].try_into().unwrap()))
            };
            vectors[destination] = [0; 16];
            match opcode {
                4 => {
                    // FCVT Sd, Dn
                    let out = src_f64 as f32;
                    vectors[destination][..4].copy_from_slice(&out.to_le_bytes());
                }
                5 => {
                    // FCVT Dd, Sn
                    vectors[destination][..8].copy_from_slice(&src_f64.to_le_bytes());
                }
                _ => {
                    let out = match opcode {
                        0 => src_f64,
                        1 => src_f64.abs(),
                        2 => -src_f64,
                        3 => src_f64.sqrt(),
                        8 => src_f64.round_ties_even(),
                        9 => src_f64.ceil(),
                        10 => src_f64.floor(),
                        11 => src_f64.trunc(),
                        12 => src_f64.round(),
                        _ => {
                            return Err(format!(
                                "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                            ));
                        }
                    };
                    if ftype == 1 {
                        vectors[destination][..8].copy_from_slice(&out.to_le_bytes());
                    } else {
                        vectors[destination][..4].copy_from_slice(&(out as f32).to_le_bytes());
                    }
                }
            }
        }
        // Scalar FP 2-source: FMUL, FDIV, FADD, FSUB, FMAX, FMIN, FMAXNM, FMINNM.
        Opcode::Float2Source => {
            let ftype = (instruction >> 22) & 3;
            let opcode = (instruction >> 12) & 15;
            let rm = ((instruction >> 16) & 31) as usize;
            if ftype > 1 {
                return Err(format!(
                    "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                ));
            }
            let a = if ftype == 1 {
                f64::from_le_bytes(vectors[source][..8].try_into().unwrap())
            } else {
                f64::from(f32::from_le_bytes(vectors[source][..4].try_into().unwrap()))
            };
            let b = if ftype == 1 {
                f64::from_le_bytes(vectors[rm][..8].try_into().unwrap())
            } else {
                f64::from(f32::from_le_bytes(vectors[rm][..4].try_into().unwrap()))
            };
            // An invalid operation on numbers gives ARM's default NaN, which
            // is positive (x86's is negative); FNMUL then flips its sign, as
            // FPNeg does. Sign flips use the bits so the compiler can't fold
            // them into the multiplication.
            let arm = |value: f64| {
                if value.is_nan() && !a.is_nan() && !b.is_nan() { f64::from_bits(0x7ff8_0000_0000_0000) } else { value }
            };
            let out = match opcode {
                0 => arm(a * b),
                1 => arm(a / b),
                2 => arm(a + b),
                3 => arm(a - b),
                4 | 6 => a.max(b),
                5 | 7 => a.min(b),
                8 => f64::from_bits(arm(a * b).to_bits() ^ (1 << 63)),
                _ => {
                    return Err(format!(
                        "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                    ));
                }
            };
            vectors[destination] = [0; 16];
            if ftype == 1 {
                vectors[destination][..8].copy_from_slice(&out.to_le_bytes());
            } else {
                vectors[destination][..4].copy_from_slice(&(out as f32).to_le_bytes());
            }
        }
        // Scalar FP compare (FCMP / FCMPE).
        Opcode::FloatCompare => {
            let ftype = (instruction >> 22) & 3;
            let rm = ((instruction >> 16) & 31) as usize;
            let with_zero = instruction & 8 != 0;
            if ftype > 1 {
                return Err(format!(
                    "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                ));
            }
            let a = if ftype == 1 {
                f64::from_le_bytes(vectors[source][..8].try_into().unwrap())
            } else {
                f64::from(f32::from_le_bytes(vectors[source][..4].try_into().unwrap()))
            };
            let b = if with_zero {
                0.0
            } else if ftype == 1 {
                f64::from_le_bytes(vectors[rm][..8].try_into().unwrap())
            } else {
                f64::from(f32::from_le_bytes(vectors[rm][..4].try_into().unwrap()))
            };
            if a.is_nan() || b.is_nan() {
                flags.negative = false;
                flags.zero = false;
                flags.carry = true;
                flags.overflow = true;
            } else if a == b {
                flags.negative = false;
                flags.zero = true;
                flags.carry = true;
                flags.overflow = false;
            } else if a < b {
                flags.negative = true;
                flags.zero = false;
                flags.carry = false;
                flags.overflow = false;
            } else {
                flags.negative = false;
                flags.zero = false;
                flags.carry = true;
                flags.overflow = false;
            }
        }
        // Scalar FP conditional compare (FCCMP / FCCMPE).
        Opcode::FloatConditionalCompare => {
            let ftype = (instruction >> 22) & 3;
            let rm = ((instruction >> 16) & 31) as usize;
            let cond = (instruction >> 12) & 15;
            let nzcv = instruction & 15;
            if ftype > 1 {
                return Err(format!(
                    "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                ));
            }
            if flags.matches(cond) {
                let (a, b) = if ftype == 1 {
                    (
                        f64::from_le_bytes(vectors[source][..8].try_into().unwrap()),
                        f64::from_le_bytes(vectors[rm][..8].try_into().unwrap()),
                    )
                } else {
                    (
                        f64::from(f32::from_le_bytes(vectors[source][..4].try_into().unwrap())),
                        f64::from(f32::from_le_bytes(vectors[rm][..4].try_into().unwrap())),
                    )
                };
                if a.is_nan() || b.is_nan() {
                    flags.negative = false;
                    flags.zero = false;
                    flags.carry = true;
                    flags.overflow = true;
                } else if a == b {
                    flags.negative = false;
                    flags.zero = true;
                    flags.carry = true;
                    flags.overflow = false;
                } else if a < b {
                    flags.negative = true;
                    flags.zero = false;
                    flags.carry = false;
                    flags.overflow = false;
                } else {
                    flags.negative = false;
                    flags.zero = false;
                    flags.carry = true;
                    flags.overflow = false;
                }
            } else {
                flags.negative = nzcv & 8 != 0;
                flags.zero = nzcv & 4 != 0;
                flags.carry = nzcv & 2 != 0;
                flags.overflow = nzcv & 1 != 0;
            }
        }
        // Scalar FP conditional select (FCSEL).
        Opcode::FloatConditionalSelect => {
            let ftype = (instruction >> 22) & 3;
            let cond = (instruction >> 12) & 15;
            let rm = ((instruction >> 16) & 31) as usize;
            let chosen = if flags.matches(cond) { source } else { rm };
            let width = if ftype == 1 { 8 } else { 4 };
            let mut out = [0_u8; 16];
            out[..width].copy_from_slice(&vectors[chosen][..width]);
            vectors[destination] = out;
        }
        // FMOV to and from the upper half of a vector (Vd.D[1]) and the
        // half-precision forms.
        Opcode::FloatIntegerConvert if (instruction >> 22) & 3 > 1 => {
            if !crate::simulator_neon::execute(instruction, vectors, registers) {
                return Err(format!(
                    "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                ));
            }
        }
        // Scalar FP <-> integer conversions and FMOV (general <-> FP).
        Opcode::FloatIntegerConvert => {
            let sf = instruction >> 31 == 1;
            let ftype = (instruction >> 22) & 3;
            let rmode = (instruction >> 19) & 3;
            let opcode = (instruction >> 16) & 7;
            if ftype > 1 {
                return Err(format!(
                    "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                ));
            }
            match (rmode, opcode) {
                (0, 2) | (0, 3) => {
                    // SCVTF / UCVTF (int -> float/double)
                    let raw = if source == 31 { 0 } else { registers[source] };
                    let val = match (opcode == 2, sf) {
                        (true, true) => (raw as i64) as f64,
                        (true, false) => f64::from(raw as i32),
                        (false, true) => raw as f64,
                        (false, false) => f64::from(raw as u32),
                    };
                    vectors[destination] = [0; 16];
                    if ftype == 1 {
                        vectors[destination][..8].copy_from_slice(&val.to_le_bytes());
                    } else {
                        vectors[destination][..4].copy_from_slice(&(val as f32).to_le_bytes());
                    }
                }
                (0, 6) => {
                    // FMOV GP <- FP
                    if destination != 31 {
                        registers[destination] = if ftype == 1 {
                            u64::from_le_bytes(vectors[source][..8].try_into().unwrap())
                        } else {
                            u64::from(u32::from_le_bytes(vectors[source][..4].try_into().unwrap()))
                        };
                    }
                }
                (0, 7) => {
                    // FMOV FP <- GP
                    let raw = if source == 31 { 0 } else { registers[source] };
                    vectors[destination] = [0; 16];
                    if ftype == 1 {
                        vectors[destination][..8].copy_from_slice(&raw.to_le_bytes());
                    } else {
                        vectors[destination][..4].copy_from_slice(&(raw as u32).to_le_bytes());
                    }
                }
                (_, 0 | 1) | (0, 4 | 5) => {
                    // FCVT{N,P,M,Z,A}{S,U} (float/double -> int)
                    let val = if ftype == 1 {
                        f64::from_le_bytes(vectors[source][..8].try_into().unwrap())
                    } else {
                        f64::from(f32::from_le_bytes(vectors[source][..4].try_into().unwrap()))
                    };
                    let rounded = if opcode >= 4 {
                        val.round()
                    } else {
                        match rmode {
                            0 => val.round_ties_even(),
                            1 => val.ceil(),
                            2 => val.floor(),
                            _ => val.trunc(),
                        }
                    };
                    let signed = opcode == 0 || opcode == 4;
                    if destination != 31 {
                        registers[destination] = match (signed, sf) {
                            (true, true) => (rounded as i64) as u64,
                            (true, false) => u64::from((rounded as i32) as u32),
                            (false, true) => rounded as u64,
                            (false, false) => u64::from(rounded as u32),
                        };
                    }
                }
                _ => {
                    return Err(format!(
                        "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                    ));
                }
            }
        }
        // Scalar FP <-> fixed-point conversions (SCVTF/UCVTF/FCVTZS/FCVTZU with fbits).
        Opcode::FloatFixedPointConvert => {
            let sf = instruction >> 31 == 1;
            let ftype = (instruction >> 22) & 3;
            let rmode = (instruction >> 19) & 3;
            let opcode = (instruction >> 16) & 7;
            let scale = (instruction >> 10) & 0x3f;
            let fbits = 64_i32 - scale as i32;
            if ftype > 1 || fbits <= 0 {
                return Err(format!(
                    "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                ));
            }
            let factor = (2.0_f64).powi(fbits);
            match (rmode, opcode) {
                (0, 2) | (0, 3) => {
                    let raw = if source == 31 { 0 } else { registers[source] };
                    let val = match (opcode == 2, sf) {
                        (true, true) => (raw as i64) as f64,
                        (true, false) => f64::from(raw as i32),
                        (false, true) => raw as f64,
                        (false, false) => f64::from(raw as u32),
                    } / factor;
                    vectors[destination] = [0; 16];
                    if ftype == 1 {
                        vectors[destination][..8].copy_from_slice(&val.to_le_bytes());
                    } else {
                        vectors[destination][..4].copy_from_slice(&(val as f32).to_le_bytes());
                    }
                }
                (3, 0) | (3, 1) => {
                    let val = if ftype == 1 {
                        f64::from_le_bytes(vectors[source][..8].try_into().unwrap())
                    } else {
                        f64::from(f32::from_le_bytes(vectors[source][..4].try_into().unwrap()))
                    };
                    let scaled = (val * factor).trunc();
                    if destination != 31 {
                        registers[destination] = match (opcode == 0, sf) {
                            (true, true) => (scaled as i64) as u64,
                            (true, false) => u64::from((scaled as i32) as u32),
                            (false, true) => scaled as u64,
                            (false, false) => u64::from(scaled as u32),
                        };
                    }
                }
                _ => {
                    return Err(format!(
                        "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                    ));
                }
            }
        }
        // SSHL/USHL use a signed 8-bit shift count from each corresponding lane.
        Opcode::SimdVariableShift => {
            let size = (instruction >> 22) & 3;
            let lane_bytes = 1_usize << size;
            let width = if instruction & (1 << 30) != 0 { 16 } else { 8 };
            if size == 3 && width == 8 {
                return Err(format!(
                    "Invalid ARM64 SIMD variable shift at {current_pc:#x}."
                ));
            }
            let unsigned = instruction & (1 << 29) != 0;
            let data = vectors[source];
            let shifts = vectors[((instruction >> 16) & 31) as usize];
            let mut result = [0; 16];
            for offset in (0..width).step_by(lane_bytes) {
                let value = load_word(&data, offset, lane_bytes)?;
                let shift = i16::from(shifts[offset] as i8);
                let shifted = if shift >= 0 {
                    value.checked_shl(shift as u32).unwrap_or(0)
                } else if unsigned {
                    value.checked_shr((-shift) as u32).unwrap_or(0)
                } else {
                    let extend = 64 - lane_bytes * 8;
                    let signed = ((value << extend) as i64) >> extend;
                    (signed >> (-shift).min(63)) as u64
                };
                result[offset..offset + lane_bytes]
                    .copy_from_slice(&shifted.to_le_bytes()[..lane_bytes]);
            }
            vectors[destination] = result;
        }
        // Scalar FP 3-source fused multiply-add: FMADD, FMSUB, FNMADD, FNMSUB.
        Opcode::FloatFusedMultiplyAdd => {
            let ftype = (instruction >> 22) & 3;
            let o1 = (instruction >> 21) & 1;
            let o0 = (instruction >> 15) & 1;
            let rm = ((instruction >> 16) & 31) as usize;
            let ra = ((instruction >> 10) & 31) as usize;
            match ftype {
                0 => {
                    let a = f32::from_le_bytes(vectors[source][..4].try_into().unwrap());
                    let b = f32::from_le_bytes(vectors[rm][..4].try_into().unwrap());
                    let c = f32::from_le_bytes(vectors[ra][..4].try_into().unwrap());
                    let res = match (o1, o0) {
                        (0, 0) => a.mul_add(b, c),
                        (0, 1) => (-a).mul_add(b, c),
                        (1, 0) => (-a).mul_add(b, -c),
                        _ => a.mul_add(b, -c),
                    };
                    vectors[destination] = [0; 16];
                    vectors[destination][..4].copy_from_slice(&res.to_le_bytes());
                }
                1 => {
                    let a = f64::from_le_bytes(vectors[source][..8].try_into().unwrap());
                    let b = f64::from_le_bytes(vectors[rm][..8].try_into().unwrap());
                    let c = f64::from_le_bytes(vectors[ra][..8].try_into().unwrap());
                    let res = match (o1, o0) {
                        (0, 0) => a.mul_add(b, c),
                        (0, 1) => (-a).mul_add(b, c),
                        (1, 0) => (-a).mul_add(b, -c),
                        _ => a.mul_add(b, -c),
                    };
                    vectors[destination] = [0; 16];
                    vectors[destination][..8].copy_from_slice(&res.to_le_bytes());
                }
                _ => {
                    return Err(format!(
                        "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                    ));
                }
            }
        }
        // Vector FP 2-source: FADD, FSUB, FMUL, FDIV, FMLA, FMLS, FMAX, FMIN, FMAXNM, FMINNM, FCMEQ, FCMGE, FCMGT.
        Opcode::SimdFloat2Source => {
            let wide = instruction & (1 << 30) != 0;
            let doubles = instruction & (1 << 22) != 0;
            let rm = ((instruction >> 16) & 31) as usize;
            let op = instruction & 0xbfa0_fc00;
            if doubles && !wide {
                return Err(format!("Invalid ARM64 vector FP op at {current_pc:#x}."));
            }
            let lhs = vectors[source];
            let rhs = vectors[rm];
            let acc = vectors[destination];
            let mut out = [0_u8; 16];
            if doubles {
                for lane in 0..2 {
                    let off = lane * 8;
                    let a = f64::from_le_bytes(lhs[off..off + 8].try_into().unwrap());
                    let b = f64::from_le_bytes(rhs[off..off + 8].try_into().unwrap());
                    let d = f64::from_le_bytes(acc[off..off + 8].try_into().unwrap());
                    match op {
                        0x0e20_e400 | 0x2e20_e400 | 0x2ea0_e400 => {
                            let matched = match op {
                                0x0e20_e400 => a == b,
                                0x2e20_e400 => a >= b,
                                _ => a > b,
                            };
                            if matched {
                                out[off..off + 8].fill(0xff);
                            }
                        }
                        _ => {
                            let res = match op {
                                0x0e20_d400 => a + b,
                                0x0ea0_d400 => a - b,
                                0x2e20_dc00 => a * b,
                                0x2e20_fc00 => a / b,
                                0x0e20_cc00 => a.mul_add(b, d),
                                0x0ea0_cc00 => (-a).mul_add(b, d),
                                0x0e20_f400 => {
                                    if a.is_nan() || b.is_nan() {
                                        f64::NAN
                                    } else {
                                        a.max(b)
                                    }
                                }
                                0x0ea0_f400 => {
                                    if a.is_nan() || b.is_nan() {
                                        f64::NAN
                                    } else {
                                        a.min(b)
                                    }
                                }
                                0x0e20_c400 => a.max(b),
                                _ => a.min(b),
                            };
                            out[off..off + 8].copy_from_slice(&res.to_le_bytes());
                        }
                    }
                }
            } else {
                let count = if wide { 4 } else { 2 };
                for lane in 0..count {
                    let off = lane * 4;
                    let a = f32::from_le_bytes(lhs[off..off + 4].try_into().unwrap());
                    let b = f32::from_le_bytes(rhs[off..off + 4].try_into().unwrap());
                    let d = f32::from_le_bytes(acc[off..off + 4].try_into().unwrap());
                    match op {
                        0x0e20_e400 | 0x2e20_e400 | 0x2ea0_e400 => {
                            let matched = match op {
                                0x0e20_e400 => a == b,
                                0x2e20_e400 => a >= b,
                                _ => a > b,
                            };
                            if matched {
                                out[off..off + 4].fill(0xff);
                            }
                        }
                        _ => {
                            let res = match op {
                                0x0e20_d400 => a + b,
                                0x0ea0_d400 => a - b,
                                0x2e20_dc00 => a * b,
                                0x2e20_fc00 => a / b,
                                0x0e20_cc00 => a.mul_add(b, d),
                                0x0ea0_cc00 => (-a).mul_add(b, d),
                                0x0e20_f400 => {
                                    if a.is_nan() || b.is_nan() {
                                        f32::NAN
                                    } else {
                                        a.max(b)
                                    }
                                }
                                0x0ea0_f400 => {
                                    if a.is_nan() || b.is_nan() {
                                        f32::NAN
                                    } else {
                                        a.min(b)
                                    }
                                }
                                0x0e20_c400 => a.max(b),
                                _ => a.min(b),
                            };
                            out[off..off + 4].copy_from_slice(&res.to_le_bytes());
                        }
                    }
                }
            }
            vectors[destination] = out;
        }
        // Vector FP 1-source: FABS, FNEG, FSQRT.
        Opcode::SimdFloat1Source => {
            let wide = instruction & (1 << 30) != 0;
            let doubles = instruction & (1 << 22) != 0;
            let op = instruction & 0xbfbf_fc00;
            if doubles && !wide {
                return Err(format!(
                    "Invalid ARM64 vector FP unary op at {current_pc:#x}."
                ));
            }
            let src = vectors[source];
            let mut out = [0_u8; 16];
            if doubles {
                for lane in 0..2 {
                    let off = lane * 8;
                    let a = f64::from_le_bytes(src[off..off + 8].try_into().unwrap());
                    let res = match op {
                        0x0ea0_f800 => a.abs(),
                        0x2ea0_f800 => -a,
                        _ => a.sqrt(),
                    };
                    out[off..off + 8].copy_from_slice(&res.to_le_bytes());
                }
            } else {
                let count = if wide { 4 } else { 2 };
                for lane in 0..count {
                    let off = lane * 4;
                    let a = f32::from_le_bytes(src[off..off + 4].try_into().unwrap());
                    let res = match op {
                        0x0ea0_f800 => a.abs(),
                        0x2ea0_f800 => -a,
                        _ => a.sqrt(),
                    };
                    out[off..off + 4].copy_from_slice(&res.to_le_bytes());
                }
            }
            vectors[destination] = out;
        }
        // Vector FP narrow/widen: FCVTN/FCVTN2 (2d -> 2s, 4s -> 4h), FCVTL/FCVTL2
        // (2s -> 2d, 4h -> 4s).
        Opcode::SimdFloatResize => {
            let wide = instruction & (1 << 30) != 0;
            let sz = instruction & (1 << 22) != 0;
            let widen = instruction & (1 << 12) != 0;
            let src = vectors[source];
            if !sz {
                // FCVTL/FCVTL2 (4h -> 4s) and FCVTN/FCVTN2 (4s -> 4h).
                let half = if wide { 8 } else { 0 };
                if widen {
                    let mut out = [0_u8; 16];
                    for lane in 0..4 {
                        let at = half + lane * 2;
                        let v = u16::from_le_bytes([src[at], src[at + 1]]);
                        out[lane * 4..lane * 4 + 4].copy_from_slice(
                            &crate::simulator_neon::f16_to_f32(v).to_le_bytes(),
                        );
                    }
                    vectors[destination] = out;
                } else {
                    let mut out = if wide { vectors[destination] } else { [0_u8; 16] };
                    for lane in 0..4 {
                        let v = f32::from_le_bytes(src[lane * 4..lane * 4 + 4].try_into().unwrap());
                        out[half + lane * 2..half + lane * 2 + 2].copy_from_slice(
                            &crate::simulator_neon::f32_to_f16(v).to_le_bytes(),
                        );
                    }
                    vectors[destination] = out;
                }
                return Ok(true);
            }
            if widen {
                let base = if wide { 8 } else { 0 };
                let mut out = [0_u8; 16];
                for lane in 0..2 {
                    let v = f32::from_le_bytes(
                        src[base + lane * 4..base + lane * 4 + 4]
                            .try_into()
                            .unwrap(),
                    );
                    out[lane * 8..lane * 8 + 8].copy_from_slice(&f64::from(v).to_le_bytes());
                }
                vectors[destination] = out;
            } else {
                let mut out = if wide {
                    vectors[destination]
                } else {
                    [0_u8; 16]
                };
                let dst_base = if wide { 8 } else { 0 };
                for lane in 0..2 {
                    let v = f64::from_le_bytes(src[lane * 8..lane * 8 + 8].try_into().unwrap());
                    out[dst_base + lane * 4..dst_base + lane * 4 + 4]
                        .copy_from_slice(&(v as f32).to_le_bytes());
                }
                vectors[destination] = out;
            }
        }
        // Vector SCVTF / UCVTF (int -> float) and FCVTZS / FCVTZU (float -> int).
        Opcode::SimdFloatIntegerConvert => {
            let wide = instruction & (1 << 30) != 0;
            let unsigned = instruction & (1 << 29) != 0;
            let doubles = instruction & (1 << 22) != 0;
            let to_int = instruction & (1 << 23) != 0;
            if doubles && !wide {
                return Err(format!(
                    "Invalid ARM64 vector FP convert at {current_pc:#x}."
                ));
            }
            let src = vectors[source];
            let mut out = [0_u8; 16];
            if doubles {
                for lane in 0..2 {
                    let off = lane * 8;
                    let bits = u64::from_le_bytes(src[off..off + 8].try_into().unwrap());
                    let res = if to_int {
                        let f = f64::from_bits(bits);
                        if unsigned {
                            if f.is_nan() || f <= 0.0 {
                                0_u64
                            } else if f >= u64::MAX as f64 {
                                u64::MAX
                            } else {
                                f as u64
                            }
                        } else if f.is_nan() {
                            0_u64
                        } else if f <= i64::MIN as f64 {
                            i64::MIN as u64
                        } else if f >= i64::MAX as f64 {
                            i64::MAX as u64
                        } else {
                            (f as i64) as u64
                        }
                    } else if unsigned {
                        (bits as f64).to_bits()
                    } else {
                        ((bits as i64) as f64).to_bits()
                    };
                    out[off..off + 8].copy_from_slice(&res.to_le_bytes());
                }
            } else {
                let count = if wide { 4 } else { 2 };
                for lane in 0..count {
                    let off = lane * 4;
                    let bits = u32::from_le_bytes(src[off..off + 4].try_into().unwrap());
                    let res = if to_int {
                        let f = f32::from_bits(bits);
                        if unsigned {
                            if f.is_nan() || f <= 0.0 {
                                0_u32
                            } else if f >= u32::MAX as f32 {
                                u32::MAX
                            } else {
                                f as u32
                            }
                        } else if f.is_nan() {
                            0_u32
                        } else if f <= i32::MIN as f32 {
                            i32::MIN as u32
                        } else if f >= i32::MAX as f32 {
                            i32::MAX as u32
                        } else {
                            (f as i32) as u32
                        }
                    } else if unsigned {
                        (bits as f32).to_bits()
                    } else {
                        ((bits as i32) as f32).to_bits()
                    };
                    out[off..off + 4].copy_from_slice(&res.to_le_bytes());
                }
            }
            vectors[destination] = out;
        }
        // Vector FRINT{N,A,M,P,Z,I,X}.
        Opcode::SimdFloatRound => {
            let wide = instruction & (1 << 30) != 0;
            let u_bit = (instruction >> 29) & 1;
            let o2_bit = (instruction >> 23) & 1;
            let doubles = instruction & (1 << 22) != 0;
            let op_bit = (instruction >> 12) & 1;
            if doubles && !wide {
                return Err(format!("Invalid ARM64 vector FRINT at {current_pc:#x}."));
            }
            let src = vectors[source];
            let mut out = [0_u8; 16];
            let round64 = |v: f64| match (u_bit, o2_bit, op_bit) {
                (0, 0, 0) => v.round_ties_even(), // FRINTN
                (0, 0, 1) => v.floor(),           // FRINTM
                (0, 1, 0) => v.ceil(),            // FRINTP
                (0, 1, 1) => v.trunc(),           // FRINTZ
                (1, 0, 0) => v.round(),           // FRINTA
                _ => v.round_ties_even(),         // FRINTX / FRINTI
            };
            if doubles {
                for lane in 0..2 {
                    let off = lane * 8;
                    let v = f64::from_le_bytes(src[off..off + 8].try_into().unwrap());
                    out[off..off + 8].copy_from_slice(&round64(v).to_le_bytes());
                }
            } else {
                let count = if wide { 4 } else { 2 };
                for lane in 0..count {
                    let off = lane * 4;
                    let v = f32::from_le_bytes(src[off..off + 4].try_into().unwrap());
                    let r = round64(f64::from(v)) as f32;
                    out[off..off + 4].copy_from_slice(&r.to_le_bytes());
                }
            }
            vectors[destination] = out;
        }
        // AdvSIMD vector/scalar FP multiply by indexed element: FMUL, FMULX, FMLA, FMLS.
        Opcode::SimdFloatIndexedMultiply => {
            let scalar = instruction & (1 << 28) != 0;
            let wide = instruction & (1 << 30) != 0;
            let u_bit = instruction & (1 << 29) != 0;
            let doubles = instruction & (1 << 22) != 0;
            let l_bit = (instruction >> 21) & 1;
            let m_bit = (instruction >> 20) & 1;
            let h_bit = (instruction >> 11) & 1;
            let rm = (((m_bit << 4) | ((instruction >> 16) & 15)) & 31) as usize;
            let opcode = (instruction >> 12) & 15;
            if !scalar && doubles && !wide {
                return Err(format!(
                    "Invalid ARM64 FP multiply-by-element at {current_pc:#x}."
                ));
            }
            let lhs = vectors[source];
            let rhs = vectors[rm];
            let acc = vectors[destination];
            let mut out = [0_u8; 16];
            if doubles {
                let elem_idx = h_bit as usize;
                let elem =
                    f64::from_le_bytes(rhs[elem_idx * 8..elem_idx * 8 + 8].try_into().unwrap());
                let count = if scalar { 1 } else { 2 };
                for lane in 0..count {
                    let off = lane * 8;
                    let a = f64::from_le_bytes(lhs[off..off + 8].try_into().unwrap());
                    let d = f64::from_le_bytes(acc[off..off + 8].try_into().unwrap());
                    let res = match (u_bit, opcode) {
                        (false, 0x1) => a.mul_add(elem, d),    // FMLA
                        (false, 0x5) => (-a).mul_add(elem, d), // FMLS
                        (true, 0x9) => {
                            // FMULX
                            if (a == 0.0 && elem.is_infinite()) || (elem == 0.0 && a.is_infinite())
                            {
                                2.0_f64.copysign(a * elem)
                            } else {
                                a * elem
                            }
                        }
                        _ => a * elem, // FMUL
                    };
                    out[off..off + 8].copy_from_slice(&res.to_le_bytes());
                }
            } else {
                let elem_idx = ((h_bit << 1) | l_bit) as usize;
                let elem =
                    f32::from_le_bytes(rhs[elem_idx * 4..elem_idx * 4 + 4].try_into().unwrap());
                let count = if scalar {
                    1
                } else if wide {
                    4
                } else {
                    2
                };
                for lane in 0..count {
                    let off = lane * 4;
                    let a = f32::from_le_bytes(lhs[off..off + 4].try_into().unwrap());
                    let d = f32::from_le_bytes(acc[off..off + 4].try_into().unwrap());
                    let res = match (u_bit, opcode) {
                        (false, 0x1) => a.mul_add(elem, d),    // FMLA
                        (false, 0x5) => (-a).mul_add(elem, d), // FMLS
                        (true, 0x9) => {
                            if (a == 0.0 && elem.is_infinite()) || (elem == 0.0 && a.is_infinite())
                            {
                                2.0_f32.copysign(a * elem)
                            } else {
                                a * elem
                            }
                        }
                        _ => a * elem, // FMUL
                    };
                    out[off..off + 4].copy_from_slice(&res.to_le_bytes());
                }
            }
            vectors[destination] = out;
        }
        // AdvSIMD vector integer multiply by indexed element: MUL, MLA, MLS (16/32-bit).
        Opcode::SimdIntegerIndexedMultiply => {
            let wide = instruction & (1 << 30) != 0;
            let size = (instruction >> 22) & 3;
            let l_bit = (instruction >> 21) & 1;
            let m_bit = (instruction >> 20) & 1;
            let h_bit = (instruction >> 11) & 1;
            let opcode = (instruction >> 12) & 15;
            let lhs = vectors[source];
            let acc = vectors[destination];
            let mut out = [0_u8; 16];
            if size == 1 {
                let rm = ((instruction >> 16) & 15) as usize;
                let elem_idx = ((h_bit << 2) | (l_bit << 1) | m_bit) as usize;
                let rhs = vectors[rm];
                let elem =
                    u16::from_le_bytes(rhs[elem_idx * 2..elem_idx * 2 + 2].try_into().unwrap());
                let count = if wide { 8 } else { 4 };
                for lane in 0..count {
                    let off = lane * 2;
                    let a = u16::from_le_bytes(lhs[off..off + 2].try_into().unwrap());
                    let d = u16::from_le_bytes(acc[off..off + 2].try_into().unwrap());
                    let prod = a.wrapping_mul(elem);
                    let res = match opcode {
                        0x0 => d.wrapping_add(prod),
                        0x4 => d.wrapping_sub(prod),
                        _ => prod,
                    };
                    out[off..off + 2].copy_from_slice(&res.to_le_bytes());
                }
            } else {
                let rm = (((m_bit << 4) | ((instruction >> 16) & 15)) & 31) as usize;
                let elem_idx = ((h_bit << 1) | l_bit) as usize;
                let rhs = vectors[rm];
                let elem =
                    u32::from_le_bytes(rhs[elem_idx * 4..elem_idx * 4 + 4].try_into().unwrap());
                let count = if wide { 4 } else { 2 };
                for lane in 0..count {
                    let off = lane * 4;
                    let a = u32::from_le_bytes(lhs[off..off + 4].try_into().unwrap());
                    let d = u32::from_le_bytes(acc[off..off + 4].try_into().unwrap());
                    let prod = a.wrapping_mul(elem);
                    let res = match opcode {
                        0x0 => d.wrapping_add(prod),
                        0x4 => d.wrapping_sub(prod),
                        _ => prod,
                    };
                    out[off..off + 4].copy_from_slice(&res.to_le_bytes());
                }
            }
            vectors[destination] = out;
        }
        // Scalar and vector FABD (floating-point absolute difference).
        Opcode::SimdFloatAbsoluteDifference => {
            let scalar = instruction & (1 << 28) != 0;
            let wide = instruction & (1 << 30) != 0;
            let doubles = instruction & (1 << 22) != 0;
            let rm = ((instruction >> 16) & 31) as usize;
            if !scalar && doubles && !wide {
                return Err(format!("Invalid ARM64 FABD at {current_pc:#x}."));
            }
            let lhs = vectors[source];
            let rhs = vectors[rm];
            let mut result = [0_u8; 16];
            if doubles {
                let count = if scalar { 1 } else { 2 };
                for lane in 0..count {
                    let off = lane * 8;
                    let a = f64::from_le_bytes(lhs[off..off + 8].try_into().unwrap());
                    let b = f64::from_le_bytes(rhs[off..off + 8].try_into().unwrap());
                    result[off..off + 8].copy_from_slice(&(a - b).abs().to_le_bytes());
                }
            } else {
                let count = if scalar {
                    1
                } else if wide {
                    4
                } else {
                    2
                };
                for lane in 0..count {
                    let off = lane * 4;
                    let a = f32::from_le_bytes(lhs[off..off + 4].try_into().unwrap());
                    let b = f32::from_le_bytes(rhs[off..off + 4].try_into().unwrap());
                    result[off..off + 4].copy_from_slice(&(a - b).abs().to_le_bytes());
                }
            }
            vectors[destination] = result;
        }
        // ADDP Dd, Vn.2D adds both input lanes into one scalar.
        Opcode::SimdScalarAddPair => {
            let low = u64_at(&vectors[source], 0)?;
            let high = u64_at(&vectors[source], 8)?;
            vectors[destination] = [0; 16];
            vectors[destination][..8].copy_from_slice(&low.wrapping_add(high).to_le_bytes());
        }
        // NEON permute: UZP1, TRN1, ZIP1, UZP2, TRN2, ZIP2.
        Opcode::SimdPermute => {
            let wide = instruction & (1 << 30) != 0;
            let size = (instruction >> 22) & 3;
            let lane_bytes = 1_usize << size;
            let width = if wide { 16 } else { 8 };
            if size == 3 && !wide {
                return Err(format!(
                    "Invalid ARM64 SIMD permute {instruction:#010x} at {current_pc:#x}."
                ));
            }
            let lanes = width / lane_bytes;
            let rm = ((instruction >> 16) & 31) as usize;
            let op = (instruction >> 12) & 7;
            let a = vectors[source];
            let b = vectors[rm];
            let mut out = [0_u8; 16];
            let mut concat = [0_u8; 32];
            concat[..width].copy_from_slice(&a[..width]);
            concat[width..width * 2].copy_from_slice(&b[..width]);
            for i in 0..lanes {
                let dst = &mut out[i * lane_bytes..(i + 1) * lane_bytes];
                match op {
                    1 => {
                        // UZP1: even lanes of concat(a, b)
                        let src_lane = i * 2;
                        dst.copy_from_slice(
                            &concat[src_lane * lane_bytes..(src_lane + 1) * lane_bytes],
                        );
                    }
                    5 => {
                        // UZP2: odd lanes of concat(a, b)
                        let src_lane = i * 2 + 1;
                        dst.copy_from_slice(
                            &concat[src_lane * lane_bytes..(src_lane + 1) * lane_bytes],
                        );
                    }
                    2 => {
                        // TRN1: even lanes interleaved
                        let pair = (i / 2) * 2;
                        let src = if i & 1 == 0 { &a } else { &b };
                        dst.copy_from_slice(&src[pair * lane_bytes..(pair + 1) * lane_bytes]);
                    }
                    6 => {
                        // TRN2: odd lanes interleaved
                        let pair = (i / 2) * 2 + 1;
                        let src = if i & 1 == 0 { &a } else { &b };
                        dst.copy_from_slice(&src[pair * lane_bytes..(pair + 1) * lane_bytes]);
                    }
                    3 => {
                        // ZIP1: lower half interleaved
                        let idx = i / 2;
                        let src = if i & 1 == 0 { &a } else { &b };
                        dst.copy_from_slice(&src[idx * lane_bytes..(idx + 1) * lane_bytes]);
                    }
                    _ => {
                        // ZIP2: upper half interleaved
                        let idx = lanes / 2 + i / 2;
                        let src = if i & 1 == 0 { &a } else { &b };
                        dst.copy_from_slice(&src[idx * lane_bytes..(idx + 1) * lane_bytes]);
                    }
                }
            }
            vectors[destination] = out;
        }
        // Vector across-lanes min/max: SMAXV, UMAXV, SMINV, UMINV.
        Opcode::SimdReduceMinMax => {
            let wide = instruction & (1 << 30) != 0;
            let unsigned = instruction & (1 << 29) != 0;
            let size = (instruction >> 22) & 3;
            let is_min = instruction & (1 << 16) != 0;
            if size == 3 || (size == 2 && !wide) {
                return Err(format!(
                    "Invalid ARM64 SIMD across-lanes min/max at {current_pc:#x}."
                ));
            }
            let lane_bytes = 1_usize << size;
            let total_bytes = if wide { 16 } else { 8 };
            let src = vectors[source];
            let mut best = load_word(&src, 0, lane_bytes)?;
            for off in (lane_bytes..total_bytes).step_by(lane_bytes) {
                let cur = load_word(&src, off, lane_bytes)?;
                let better = if unsigned {
                    if is_min { cur < best } else { cur > best }
                } else {
                    let ext = 64 - lane_bytes * 8;
                    let sc = ((cur << ext) as i64) >> ext;
                    let sb = ((best << ext) as i64) >> ext;
                    if is_min { sc < sb } else { sc > sb }
                };
                if better {
                    best = cur;
                }
            }
            vectors[destination] = [0; 16];
            vectors[destination][..lane_bytes].copy_from_slice(&best.to_le_bytes()[..lane_bytes]);
        }
        // REV16/REV32/REV64 reverse lane order within each fixed-width group.
        Opcode::SimdReverse => {
            let group_bytes = match instruction & 0xbf3f_fc00 {
                0x0e20_1800 => 2,
                0x2e20_0800 => 4,
                _ => 8,
            };
            let lane_bytes = 1_usize << ((instruction >> 22) & 3);
            if lane_bytes >= group_bytes {
                return Err(format!("Invalid ARM64 vector reversal at {current_pc:#x}."));
            }
            let width = if instruction & (1 << 30) != 0 { 16 } else { 8 };
            let input = vectors[source];
            let mut result = [0; 16];
            for (dst, src) in result[..width]
                .chunks_exact_mut(group_bytes)
                .zip(input[..width].chunks_exact(group_bytes))
            {
                for (lane, reversed) in dst
                    .chunks_exact_mut(lane_bytes)
                    .zip(src.chunks_exact(lane_bytes).rev())
                {
                    lane.copy_from_slice(reversed);
                }
            }
            vectors[destination] = result;
        }
        // EXT extracts bytes from the concatenated source vectors.
        Opcode::SimdExtract => {
            let width = if instruction & (1 << 30) != 0 { 16 } else { 8 };
            let offset = ((instruction >> 11) & 15) as usize;
            if offset >= width {
                return Err(format!(
                    "Invalid ARM64 SIMD extract offset at {current_pc:#x}."
                ));
            }
            let left = vectors[source];
            let right = vectors[((instruction >> 16) & 31) as usize];
            let mut result = [0; 16];
            let split = width - offset;
            result[..split].copy_from_slice(&left[offset..width]);
            result[split..width].copy_from_slice(&right[..offset]);
            vectors[destination] = result;
        }
        // XTN writes the low bits of each source lane into either half of the destination.
        Opcode::SimdNarrow => {
            let size = (instruction >> 22) & 3;
            if size == 3 {
                return Err(format!("Invalid ARM64 SIMD narrow at {current_pc:#x}."));
            }
            let lane_bytes = 1_usize << size;
            let input = vectors[source];
            let half = if instruction & (1 << 30) != 0 { 8 } else { 0 };
            if half == 0 {
                vectors[destination][8..].fill(0);
            }
            for offset in (0..8).step_by(lane_bytes) {
                vectors[destination][half + offset..half + offset + lane_bytes]
                    .copy_from_slice(&input[2 * offset..2 * offset + lane_bytes]);
            }
        }
        // Advanced SIMD shift by immediate (vector & scalar): SHL, SSHR, USHR, SSRA, USRA, SLI, SRI.
        Opcode::SimdShiftImmediate => {
            let scalar = instruction & (1 << 28) != 0;
            let u = instruction & (1 << 29) != 0;
            let q = instruction & (1 << 30) != 0;
            let opcode = (instruction >> 10) & 0x3f;
            let imm = (instruction >> 16) & 0x7f;
            let immh = imm >> 3;
            let esize: u32 = if immh & 8 != 0 {
                64
            } else if immh & 4 != 0 {
                32
            } else if immh & 2 != 0 {
                16
            } else {
                8
            };
            if (!scalar && esize == 64 && !q) || (opcode == 0x11 && !u) {
                return Err(format!(
                    "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                ));
            }
            let lane_bytes = (esize / 8) as usize;
            let total_bytes = if scalar {
                lane_bytes
            } else if q {
                16
            } else {
                8
            };
            let src = vectors[source];
            let dst_prev = vectors[destination];
            let mut result = [0_u8; 16];
            let lane_mask = if esize == 64 {
                u64::MAX
            } else {
                (1_u64 << esize) - 1
            };
            for offset in (0..total_bytes).step_by(lane_bytes) {
                let raw = load_word(&src, offset, lane_bytes)?;
                let prev = load_word(&dst_prev, offset, lane_bytes)?;
                let out_val = match (opcode, u) {
                    (0x15, false) => {
                        // SHL
                        let shift = imm - esize;
                        (raw << shift) & lane_mask
                    }
                    (0x15, true) => {
                        // SLI
                        let shift = imm - esize;
                        let low_mask = if shift == 0 { 0 } else { (1_u64 << shift) - 1 };
                        ((raw << shift) | (prev & low_mask)) & lane_mask
                    }
                    (0x01, false) => {
                        // SSHR
                        let shift = 2 * esize - imm;
                        let ext = 64 - esize;
                        let signed = ((raw << ext) as i64) >> ext;
                        let shifted = if shift >= 64 {
                            signed >> 63
                        } else {
                            signed >> shift
                        };
                        (shifted as u64) & lane_mask
                    }
                    (0x01, true) => {
                        // USHR
                        let shift = 2 * esize - imm;
                        if shift >= esize {
                            0
                        } else {
                            (raw >> shift) & lane_mask
                        }
                    }
                    (0x05, false) => {
                        // SSRA
                        let shift = 2 * esize - imm;
                        let ext = 64 - esize;
                        let signed = ((raw << ext) as i64) >> ext;
                        let shifted = if shift >= 64 {
                            signed >> 63
                        } else {
                            signed >> shift
                        };
                        prev.wrapping_add(shifted as u64) & lane_mask
                    }
                    (0x05, true) => {
                        // USRA
                        let shift = 2 * esize - imm;
                        let shifted = if shift >= esize { 0 } else { raw >> shift };
                        prev.wrapping_add(shifted) & lane_mask
                    }
                    (0x11, true) => {
                        // SRI
                        let shift = 2 * esize - imm;
                        let shifted = if shift >= esize { 0 } else { raw >> shift };
                        let keep_bits = esize - shift;
                        let high_mask = if keep_bits >= 64 {
                            0
                        } else {
                            lane_mask & !((1_u64 << keep_bits) - 1)
                        };
                        (shifted | (prev & high_mask)) & lane_mask
                    }
                    _ => unreachable!(),
                };
                result[offset..offset + lane_bytes]
                    .copy_from_slice(&out_val.to_le_bytes()[..lane_bytes]);
            }
            vectors[destination] = result;
        }
        // SSHLL/USHLL widen lanes from the lower or upper half of the source vector.
        Opcode::SimdShiftWiden => {
            let encoded = (instruction >> 16) & 0x7f;
            let bits = match encoded {
                8..=15 => 8,
                16..=31 => 16,
                32..=63 => 32,
                _ => {
                    return Err(format!(
                        "Invalid ARM64 SIMD widening shift at {current_pc:#x}."
                    ));
                }
            };
            let shift = encoded - bits;
            let lane_bytes = (bits / 8) as usize;
            let half = if instruction & (1 << 30) != 0 { 8 } else { 0 };
            let unsigned = instruction & (1 << 29) != 0;
            let input = vectors[source];
            for offset in (0..8).step_by(lane_bytes) {
                let raw = load_word(&input, half + offset, lane_bytes)?;
                let extended = if unsigned {
                    raw
                } else {
                    (((raw << (64 - bits)) as i64) >> (64 - bits)) as u64
                };
                let widened = (extended << shift).to_le_bytes();
                vectors[destination][2 * offset..2 * (offset + lane_bytes)]
                    .copy_from_slice(&widened[..2 * lane_bytes]);
            }
        }
        // SCVTF/UCVTF with an integer source in a SIMD register.
        Opcode::SimdScalarFloatConvert => {
            let scalar = instruction & (1 << 28) != 0;
            let wide = instruction & (1 << 30) != 0;
            let unsigned = instruction & (1 << 29) != 0;
            let doubles = instruction & (1 << 22) != 0;
            if !wide && (scalar || doubles) {
                return Err(format!(
                    "Invalid ARM64 SIMD integer conversion {instruction:#010x} at {current_pc:#x}."
                ));
            }
            let source_vector = vectors[source];
            let mut result = [0_u8; 16];
            if doubles {
                let width = if scalar { 8 } else { 16 };
                for (out, input) in result[..width]
                    .as_chunks_mut::<8>()
                    .0
                    .iter_mut()
                    .zip(source_vector.as_chunks::<8>().0)
                {
                    let bits = u64::from_le_bytes(*input);
                    let value = if unsigned {
                        bits as f64
                    } else {
                        (bits as i64) as f64
                    };
                    *out = value.to_le_bytes();
                }
            } else {
                let width = if scalar {
                    4
                } else if wide {
                    16
                } else {
                    8
                };
                for (out, input) in result[..width]
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(source_vector.as_chunks::<4>().0)
                {
                    let bits = u32::from_le_bytes(*input);
                    let value = if unsigned {
                        bits as f32
                    } else {
                        (bits as i32) as f32
                    };
                    *out = value.to_le_bytes();
                }
            }
            vectors[destination] = result;
        }
        // Advanced SIMD integer MOVI, MVNI, ORR, and BIC with modified immediates.
        Opcode::SimdMoveImmediate => {
            simd_move_immediate(instruction, &mut vectors[destination]);
        }
        // Advanced SIMD floating-point FMOV (modified immediate: 2S, 4S, 2D).
        Opcode::SimdFloatMoveImmediate => {
            let wide = instruction & (1 << 30) != 0;
            let double = instruction & (1 << 29) != 0;
            if double && !wide {
                return Err(format!(
                    "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                ));
            }
            let imm8 = (((instruction >> 16) & 7) << 5) | ((instruction >> 5) & 31);
            let sign = (imm8 >> 7) & 1;
            let exp3 = (imm8 >> 4) & 7;
            let frac4 = imm8 & 15;
            let b = (exp3 >> 2) & 1;
            let not_b = b ^ 1;
            let mut out = [0_u8; 16];
            if double {
                let exp = (not_b << 10) | (if b == 1 { 0x3fc } else { 0 }) | (exp3 & 3);
                let bits =
                    (u64::from(sign) << 63) | (u64::from(exp) << 52) | (u64::from(frac4) << 48);
                let bytes = bits.to_le_bytes();
                out[0..8].copy_from_slice(&bytes);
                out[8..16].copy_from_slice(&bytes);
            } else {
                let exp = (not_b << 7) | (if b == 1 { 0x7c } else { 0 }) | (exp3 & 3);
                let bits = (sign << 31) | (exp << 23) | (frac4 << 19);
                let bytes = bits.to_le_bytes();
                let lanes = if wide { 4 } else { 2 };
                for lane in 0..lanes {
                    out[lane * 4..lane * 4 + 4].copy_from_slice(&bytes);
                }
            }
            vectors[destination] = out;
        }
        // Vector integer SMAX, SMIN, UMAX, UMIN.
        Opcode::SimdIntegerMinMax => {
            let wide = instruction & (1 << 30) != 0;
            let unsigned = instruction & (1 << 29) != 0;
            let size = (instruction >> 22) & 3;
            let is_min = instruction & (1 << 11) != 0;
            if size == 3 {
                return Err(format!("Invalid ARM64 SIMD min/max at {current_pc:#x}."));
            }
            let lane_bytes = 1_usize << size;
            let total_bytes = if wide { 16 } else { 8 };
            let rm = ((instruction >> 16) & 31) as usize;
            let lhs = vectors[source];
            let rhs = vectors[rm];
            let mut out = [0_u8; 16];
            for off in (0..total_bytes).step_by(lane_bytes) {
                let a = load_word(&lhs, off, lane_bytes)?;
                let b = load_word(&rhs, off, lane_bytes)?;
                let pick_a = if unsigned {
                    if is_min { a < b } else { a > b }
                } else {
                    let ext = 64 - lane_bytes * 8;
                    let sa = ((a << ext) as i64) >> ext;
                    let sb = ((b << ext) as i64) >> ext;
                    if is_min { sa < sb } else { sa > sb }
                };
                let val = if pick_a { a } else { b };
                out[off..off + lane_bytes].copy_from_slice(&val.to_le_bytes()[..lane_bytes]);
            }
            vectors[destination] = out;
        }
        // Vector integer MUL, MLA, MLS.
        Opcode::SimdIntegerMultiply => {
            let wide = instruction & (1 << 30) != 0;
            let size = (instruction >> 22) & 3;
            if size == 3 {
                return Err(format!("Invalid ARM64 SIMD multiply at {current_pc:#x}."));
            }
            let lane_bytes = 1_usize << size;
            let total_bytes = if wide { 16 } else { 8 };
            let rm = ((instruction >> 16) & 31) as usize;
            let op = instruction & 0xbf20_fc00;
            let lhs = vectors[source];
            let rhs = vectors[rm];
            let acc = vectors[destination];
            let mut out = [0_u8; 16];
            for off in (0..total_bytes).step_by(lane_bytes) {
                let a = load_word(&lhs, off, lane_bytes)?;
                let b = load_word(&rhs, off, lane_bytes)?;
                let d = load_word(&acc, off, lane_bytes)?;
                let prod = a.wrapping_mul(b);
                let res = match op {
                    0x0e20_9c00 => prod,
                    0x0e20_9400 => d.wrapping_add(prod),
                    _ => d.wrapping_sub(prod),
                };
                out[off..off + lane_bytes].copy_from_slice(&res.to_le_bytes()[..lane_bytes]);
            }
            vectors[destination] = out;
        }
        // Vector integer ABS and NEG.
        Opcode::SimdIntegerAbsNeg => {
            let wide = instruction & (1 << 30) != 0;
            let is_neg = instruction & (1 << 29) != 0;
            let size = (instruction >> 22) & 3;
            if size == 3 && !wide {
                return Err(format!("Invalid ARM64 SIMD ABS/NEG at {current_pc:#x}."));
            }
            let lane_bytes = 1_usize << size;
            let total_bytes = if wide { 16 } else { 8 };
            let src = vectors[source];
            let mut out = [0_u8; 16];
            for off in (0..total_bytes).step_by(lane_bytes) {
                let raw = load_word(&src, off, lane_bytes)?;
                let ext = 64 - lane_bytes * 8;
                let signed = ((raw << ext) as i64) >> ext;
                let res = if is_neg {
                    signed.wrapping_neg() as u64
                } else {
                    signed.wrapping_abs() as u64
                };
                out[off..off + lane_bytes].copy_from_slice(&res.to_le_bytes()[..lane_bytes]);
            }
            vectors[destination] = out;
        }
        // Vector integer ADD / SUB (.8B/.16B/.4H/.8H/.2S/.4S/.2D).
        Opcode::SimdIntegerAddSub => {
            let q = (instruction >> 30) & 1;
            let sub = instruction & (1 << 29) != 0;
            let size = (instruction >> 22) & 3;
            let rm = ((instruction >> 16) & 31) as usize;
            let lane_bytes = 1_usize << size;
            let total_bytes = if q == 1 { 16 } else { 8 };
            let mut out = [0_u8; 16];
            for off in (0..total_bytes).step_by(lane_bytes) {
                let a = load_word(&vectors[source], off, lane_bytes)?;
                let b = load_word(&vectors[rm], off, lane_bytes)?;
                let res = if sub {
                    a.wrapping_sub(b)
                } else {
                    a.wrapping_add(b)
                };
                out[off..off + lane_bytes].copy_from_slice(&res.to_le_bytes()[..lane_bytes]);
            }
            vectors[destination] = out;
        }
        // Vector NOT/MVN (.8B / .16B) and RBIT (.8B / .16B).
        Opcode::SimdBitwiseNotReverse => {
            let width = if instruction & (1 << 30) != 0 { 16 } else { 8 };
            let rbit = instruction & (1 << 22) != 0;
            let input = vectors[source];
            let mut out = [0_u8; 16];
            for (o, i) in out[..width].iter_mut().zip(input.iter()) {
                *o = if rbit { i.reverse_bits() } else { !i };
            }
            vectors[destination] = out;
        }
        // Vector CNT (.8B / .16B).
        Opcode::SimdCountBits => {
            let lanes = if instruction & (1 << 30) != 0 { 16 } else { 8 };
            let mut out = [0_u8; 16];
            for i in 0..lanes {
                out[i] = vectors[source][i].count_ones() as u8;
            }
            vectors[destination] = out;
        }
        // Vector across-lanes sum: UADDLV, SADDLV, ADDV.
        Opcode::SimdReduceSum => {
            let is_addv = instruction & 0x10000 != 0;
            let unsigned = instruction & (1 << 29) != 0;
            let q = (instruction >> 30) & 1;
            let size = (instruction >> 22) & 3;
            let lane_bytes = 1_usize << size;
            let total_bytes = if q == 1 { 16 } else { 8 };
            let mut u_sum = 0_u64;
            let mut s_sum = 0_i64;
            for off in (0..total_bytes).step_by(lane_bytes) {
                let raw = load_word(&vectors[source], off, lane_bytes)?;
                u_sum = u_sum.wrapping_add(raw);
                let signed_val = match lane_bytes {
                    1 => i64::from(raw as u8 as i8),
                    2 => i64::from(raw as u16 as i16),
                    4 => i64::from(raw as u32 as i32),
                    _ => raw as i64,
                };
                s_sum = s_sum.wrapping_add(signed_val);
            }
            let out_bytes = if is_addv {
                lane_bytes
            } else {
                (lane_bytes * 2).min(8)
            };
            let result = if !is_addv && !unsigned {
                s_sum as u64
            } else {
                u_sum
            };
            vectors[destination] = [0; 16];
            vectors[destination][..out_bytes].copy_from_slice(&result.to_le_bytes()[..out_bytes]);
        }
        // Vector integer comparisons against zero: CMGT, CMGE, CMEQ, CMLE, CMLT (#0).
        Opcode::SimdCompareZero => {
            let size = (instruction >> 22) & 3;
            let lane_bytes = 1_usize << size;
            let width = if instruction & (1 << 30) != 0 { 16 } else { 8 };
            if size == 3 && width == 8 {
                return Err(format!("Invalid ARM64 SIMD comparison at {current_pc:#x}."));
            }
            let kind = instruction & 0xbf3f_fc00;
            let input = vectors[source];
            let mut result = [0; 16];
            for offset in (0..width).step_by(lane_bytes) {
                let raw = load_word(&input, offset, lane_bytes)?;
                let signed = match lane_bytes {
                    1 => i64::from(raw as u8 as i8),
                    2 => i64::from(raw as u16 as i16),
                    4 => i64::from(raw as u32 as i32),
                    _ => raw as i64,
                };
                let matched = match kind {
                    0x0e20_8800 => signed > 0,  // CMGT #0
                    0x2e20_8800 => signed >= 0, // CMGE #0
                    0x0e20_9800 => signed == 0, // CMEQ #0
                    0x2e20_9800 => signed <= 0, // CMLE #0
                    _ => signed < 0,            // CMLT #0
                };
                if matched {
                    result[offset..offset + lane_bytes].fill(0xff);
                }
            }
            vectors[destination] = result;
        }
        // Vector integer register comparisons: CMGT, CMGE, CMHI, CMHS.
        Opcode::SimdCompareRegister => {
            let q = (instruction >> 30) & 1;
            let unsigned = instruction & (1 << 29) != 0;
            let size = (instruction >> 22) & 3;
            let rm = ((instruction >> 16) & 31) as usize;
            let or_equal = instruction & (1 << 11) != 0;
            let lane_bytes = 1_usize << size;
            let total_bytes = if q == 1 { 16 } else { 8 };
            if size == 3 && q == 0 {
                return Err(format!("Invalid ARM64 SIMD comparison at {current_pc:#x}."));
            }
            let lhs_vec = vectors[source];
            let rhs_vec = vectors[rm];
            let mut out = [0_u8; 16];
            for off in (0..total_bytes).step_by(lane_bytes) {
                let a = load_word(&lhs_vec, off, lane_bytes)?;
                let b = load_word(&rhs_vec, off, lane_bytes)?;
                let matched = if unsigned {
                    if or_equal { a >= b } else { a > b }
                } else {
                    let sa = match lane_bytes {
                        1 => i64::from(a as u8 as i8),
                        2 => i64::from(a as u16 as i16),
                        4 => i64::from(a as u32 as i32),
                        _ => a as i64,
                    };
                    let sb = match lane_bytes {
                        1 => i64::from(b as u8 as i8),
                        2 => i64::from(b as u16 as i16),
                        4 => i64::from(b as u32 as i32),
                        _ => b as i64,
                    };
                    if or_equal { sa >= sb } else { sa > sb }
                };
                if matched {
                    out[off..off + lane_bytes].fill(0xff);
                }
            }
            vectors[destination] = out;
        }
        // Vector CMTST and CMEQ (8B/16B, 4H/8H, 2S/4S, 2D).
        Opcode::SimdTestBitsOrEqual => {
            let q = (instruction >> 30) & 1;
            let size = (instruction >> 22) & 3;
            let equals = instruction & (1 << 29) != 0;
            if q == 0 && size == 3 {
                return Err(format!("Invalid ARM64 SIMD comparison at {current_pc:#x}."));
            }
            let rm = ((instruction >> 16) & 31) as usize;
            let lane_bytes = 1_usize << size;
            let total_bytes = if q == 1 { 16 } else { 8 };
            let mut out = [0_u8; 16];
            for off in (0..total_bytes).step_by(lane_bytes) {
                let left = &vectors[source][off..off + lane_bytes];
                let right = &vectors[rm][off..off + lane_bytes];
                let matches = if equals {
                    left == right
                } else {
                    left.iter().zip(right).any(|(a, b)| a & b != 0)
                };
                if matches {
                    out[off..off + lane_bytes].fill(0xff);
                }
            }
            vectors[destination] = out;
        }
        // Vector bitwise logical (AND/BIC/ORR/ORN/EOR/BSL/BIT/BIF .8B/.16B, includes MOV Vd.16B, Vn.16B).
        Opcode::SimdLogical => {
            let q = (instruction >> 30) & 1;
            let u = (instruction >> 29) & 1;
            let size = (instruction >> 22) & 3;
            let rm = ((instruction >> 16) & 31) as usize;
            let total_bytes = if q == 1 { 16 } else { 8 };
            let a = vectors[source];
            let b = vectors[rm];
            let d = vectors[destination];
            let mut out = [0_u8; 16];
            for i in 0..total_bytes {
                out[i] = match (u, size) {
                    (0, 0) => a[i] & b[i],                    // AND
                    (0, 1) => a[i] & !b[i],                   // BIC
                    (0, 2) => a[i] | b[i],                    // ORR / MOV
                    (0, 3) => a[i] | !b[i],                   // ORN
                    (1, 0) => a[i] ^ b[i],                    // EOR
                    (1, 1) => (d[i] & a[i]) | (!d[i] & b[i]), // BSL
                    (1, 2) => (b[i] & a[i]) | (!b[i] & d[i]), // BIT
                    _ => (!b[i] & a[i]) | (b[i] & d[i]),      // BIF
                };
            }
            vectors[destination] = out;
        }
        // UMOV / SMOV (extract vector element to general-purpose register).
        Opcode::SimdMoveToGeneral => {
            let signed = instruction & 0x1000 == 0;
            let q = (instruction >> 30) & 1;
            let imm5 = (instruction >> 16) & 0x1f;
            let tz = imm5.trailing_zeros();
            if tz > 3 {
                return Err(format!("Invalid ARM64 UMOV/SMOV at {current_pc:#x}."));
            }
            let lane_bytes = 1_usize << tz;
            let index = (imm5 >> (tz + 1)) as usize;
            let offset = index * lane_bytes;
            if offset + lane_bytes > 16 {
                return Err(format!(
                    "ARM64 UMOV/SMOV lane out of bounds at {current_pc:#x}."
                ));
            }
            let raw = load_word(&vectors[source], offset, lane_bytes)?;
            if destination != 31 {
                registers[destination] = if !signed {
                    raw
                } else if q == 1 {
                    match lane_bytes {
                        1 => (raw as u8 as i8 as i64) as u64,
                        2 => (raw as u16 as i16 as i64) as u64,
                        4 => (raw as u32 as i32 as i64) as u64,
                        _ => raw,
                    }
                } else {
                    match lane_bytes {
                        1 => u64::from(raw as u8 as i8 as i32 as u32),
                        2 => u64::from(raw as u16 as i16 as i32 as u32),
                        _ => u64::from(raw as u32),
                    }
                };
            }
        }
        // DUP (scalar) copies a selected source vector element into the low scalar lane.
        Opcode::SimdDuplicateScalar => {
            let selector = (instruction >> 16) & 31;
            let size = selector.trailing_zeros();
            if size > 3 {
                return Err(format!("Invalid ARM64 scalar DUP at {current_pc:#x}."));
            }
            let lane_bytes = 1_usize << size;
            let offset = (selector >> (size + 1)) as usize * lane_bytes;
            if offset + lane_bytes > 16 {
                return Err(format!(
                    "ARM64 scalar DUP lane out of bounds at {current_pc:#x}."
                ));
            }
            let input = vectors[source];
            let mut result = [0; 16];
            result[..lane_bytes].copy_from_slice(&input[offset..offset + lane_bytes]);
            vectors[destination] = result;
        }
        // INS (element) copies one lane from source vector into a lane of destination vector.
        Opcode::SimdInsertElement => {
            let imm5 = (instruction >> 16) & 31;
            let imm4 = (instruction >> 11) & 15;
            let size = imm5.trailing_zeros();
            if size > 3 {
                return Err(format!("Invalid ARM64 element INS at {current_pc:#x}."));
            }
            let lane_bytes = 1_usize << size;
            let dst_off = (imm5 >> (size + 1)) as usize * lane_bytes;
            let src_off = (imm4 >> size) as usize * lane_bytes;
            if dst_off + lane_bytes > 16 || src_off + lane_bytes > 16 {
                return Err(format!(
                    "ARM64 element INS lane out of bounds at {current_pc:#x}."
                ));
            }
            let input = vectors[source];
            vectors[destination][dst_off..dst_off + lane_bytes]
                .copy_from_slice(&input[src_off..src_off + lane_bytes]);
        }
        // DUP broadcasts a selected source vector element.
        Opcode::SimdDuplicateElement => {
            let selector = (instruction >> 16) & 31;
            let size = selector.trailing_zeros();
            let width = if instruction & (1 << 30) != 0 { 16 } else { 8 };
            if size > 3 || (size == 3 && width == 8) {
                return Err(format!("Invalid ARM64 vector DUP at {current_pc:#x}."));
            }
            let lane_bytes = 1_usize << size;
            let offset = (selector >> (size + 1)) as usize * lane_bytes;
            let input = vectors[source];
            let mut result = [0; 16];
            for lane in result[..width].chunks_exact_mut(lane_bytes) {
                lane.copy_from_slice(&input[offset..offset + lane_bytes]);
            }
            vectors[destination] = result;
        }
        // DUP (general -> vector) and INS (general -> vector element).
        Opcode::SimdMoveFromGeneral => {
            let is_ins = instruction & 0x1000 != 0;
            let imm5 = (instruction >> 16) & 0x1f;
            let tz = imm5.trailing_zeros();
            if tz > 3 {
                return Err(format!("Invalid ARM64 DUP/INS at {current_pc:#x}."));
            }
            let lane_bytes = 1_usize << tz;
            let val = if source == 31 { 0 } else { registers[source] };
            let src_bytes = val.to_le_bytes();
            if is_ins {
                let index = (imm5 >> (tz + 1)) as usize;
                let offset = index * lane_bytes;
                if offset + lane_bytes > 16 {
                    return Err(format!("ARM64 INS lane out of bounds at {current_pc:#x}."));
                }
                vectors[destination][offset..offset + lane_bytes]
                    .copy_from_slice(&src_bytes[..lane_bytes]);
            } else {
                let total_bytes = if instruction & (1 << 30) != 0 { 16 } else { 8 };
                vectors[destination] = [0; 16];
                for off in (0..total_bytes).step_by(lane_bytes) {
                    vectors[destination][off..off + lane_bytes]
                        .copy_from_slice(&src_bytes[..lane_bytes]);
                }
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_single_lanes_to_and_from_half_precision() {
        let mut vectors = [[0_u8; 16]; 32];
        let mut registers = [0_u64; 32];
        let mut flags = Flags::default();
        for (lane, value) in [1.0_f32, -2.0, 0.5, 65504.0].iter().enumerate() {
            vectors[1][lane * 4..lane * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        let mut run = |word, vectors: &mut [[u8; 16]; 32]| {
            assert!(execute(Opcode::SimdFloatResize, word, 0, vectors, &mut registers, &mut flags).unwrap());
        };
        run(0x0e21_6820, &mut vectors); // fcvtn v0.4h, v1.4s
        assert_eq!(&vectors[0][..8], &[0x00, 0x3c, 0x00, 0xc0, 0x00, 0x38, 0xff, 0x7b]);
        assert_eq!(&vectors[0][8..], &[0; 8]);
        run(0x0e21_7802, &mut vectors); // fcvtl v2.4s, v0.4h
        assert_eq!(vectors[2], vectors[1]);
    }
}
