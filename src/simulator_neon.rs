//! Fallback decoder for less common ARM64 Advanced SIMD (NEON) and FP encodings.
//!
//! The main interpreter in `simulator.rs` handles the hot instruction forms; any
//! SIMD/FP encoding it does not recognise is offered to [`execute`] before the
//! guest is stopped with an "unsupported opcode" error. Everything here is pure,
//! portable Rust operating on the guest's 32 vector and 32 general registers.

type Vectors = [[u8; 16]; 32];

fn lane(v: &[u8; 16], index: usize, bytes: usize) -> u64 {
    let mut out = [0_u8; 8];
    out[..bytes].copy_from_slice(&v[index * bytes..index * bytes + bytes]);
    u64::from_le_bytes(out)
}

fn set_lane(v: &mut [u8; 16], index: usize, bytes: usize, value: u64) {
    v[index * bytes..index * bytes + bytes].copy_from_slice(&value.to_le_bytes()[..bytes]);
}

fn sign_extend(value: u64, bytes: usize) -> i64 {
    let shift = 64 - bytes * 8;
    ((value << shift) as i64) >> shift
}

fn extend(value: u64, bytes: usize, unsigned: bool) -> i128 {
    if unsigned {
        i128::from(value)
    } else {
        i128::from(sign_extend(value, bytes))
    }
}

fn mask(bytes: usize) -> u64 {
    if bytes >= 8 {
        u64::MAX
    } else {
        (1_u64 << (bytes * 8)) - 1
    }
}

fn saturate(value: i128, bytes: usize, unsigned: bool) -> u64 {
    let bits = bytes as u32 * 8;
    let (lo, hi) = if unsigned {
        (0_i128, (1_i128 << bits) - 1)
    } else {
        (-(1_i128 << (bits - 1)), (1_i128 << (bits - 1)) - 1)
    };
    (value.clamp(lo, hi) as u64) & mask(bytes)
}

fn read_fp(v: &[u8; 16], index: usize, double: bool) -> f64 {
    if double {
        f64::from_bits(lane(v, index, 8))
    } else {
        f64::from(f32::from_bits(lane(v, index, 4) as u32))
    }
}

fn write_fp(v: &mut [u8; 16], index: usize, double: bool, value: f64) {
    if double {
        set_lane(v, index, 8, value.to_bits());
    } else {
        set_lane(v, index, 4, u64::from((value as f32).to_bits()));
    }
}

#[derive(Clone, Copy)]
enum Rounding {
    TiesEven,
    Floor,
    Ceil,
    Zero,
    TiesAway,
}

fn fp_to_int(value: f64, rounding: Rounding, unsigned: bool, bytes: usize) -> u64 {
    if value.is_nan() {
        return 0;
    }
    let rounded = match rounding {
        Rounding::TiesEven => value.round_ties_even(),
        Rounding::Floor => value.floor(),
        Rounding::Ceil => value.ceil(),
        Rounding::Zero => value.trunc(),
        Rounding::TiesAway => value.round(),
    };
    let bits = bytes as i32 * 8;
    let (lo, hi) = if unsigned {
        (0.0, 2_f64.powi(bits) - 1.0)
    } else {
        (-(2_f64.powi(bits - 1)), 2_f64.powi(bits - 1) - 1.0)
    };
    let clamped = rounded.clamp(lo, hi);
    let int = if unsigned {
        if clamped >= 2_f64.powi(bits) - 1.0 {
            mask(bytes)
        } else {
            clamped as u64
        }
    } else if clamped >= 2_f64.powi(bits - 1) - 1.0 {
        (1_u64 << (bits - 1)) - 1
    } else {
        clamped as i64 as u64
    };
    int & mask(bytes)
}

pub fn f32_to_f16(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mantissa = bits & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if mantissa != 0 { 0x200 } else { 0 };
    }
    let unbiased = exp - 127 + 15;
    if unbiased >= 0x1f {
        return sign | 0x7c00;
    }
    if unbiased <= 0 {
        if unbiased < -10 {
            return sign;
        }
        let full = mantissa | 0x80_0000;
        let shift = (14 - unbiased) as u32;
        let half = full >> shift;
        let rem = full & ((1 << shift) - 1);
        let halfway = 1 << (shift - 1);
        let rounded = if rem > halfway || (rem == halfway && half & 1 == 1) {
            half + 1
        } else {
            half
        };
        return sign | rounded as u16;
    }
    let half = ((unbiased as u32) << 10) | (mantissa >> 13);
    let rem = mantissa & 0x1fff;
    let rounded = if rem > 0x1000 || (rem == 0x1000 && half & 1 == 1) {
        half + 1
    } else {
        half
    };
    sign | rounded as u16
}

pub fn f16_to_f32(half: u16) -> f32 {
    let sign = u32::from(half & 0x8000) << 16;
    let exp = u32::from((half >> 10) & 0x1f);
    let mantissa = u32::from(half & 0x3ff);
    let bits = if exp == 0 {
        if mantissa == 0 {
            sign
        } else {
            let value = mantissa as f32 / 1024.0 * 2_f32.powi(-14);
            return if sign != 0 { -value } else { value };
        }
    } else if exp == 0x1f {
        sign | 0x7f80_0000 | (mantissa << 13)
    } else {
        sign | ((exp + 127 - 15) << 23) | (mantissa << 13)
    };
    f32::from_bits(bits)
}

fn clmul(a: u64, b: u64) -> u128 {
    let mut out = 0_u128;
    for bit in 0..64 {
        if b & (1 << bit) != 0 {
            out ^= u128::from(a) << bit;
        }
    }
    out
}

/// Executes `instruction` if it is one of the fallback SIMD/FP forms. Returns
/// `true` when the instruction was handled.
pub fn execute(instruction: u32, v: &mut Vectors, x: &mut [u64; 32]) -> bool {
    let rd = (instruction & 31) as usize;
    let rn = ((instruction >> 5) & 31) as usize;
    let rm = ((instruction >> 16) & 31) as usize;
    let q = instruction & (1 << 30) != 0;
    let u = instruction & (1 << 29) != 0;
    let total = if q { 16 } else { 8 };

    if crate::simulator_crypto::execute(instruction, v) {
        return true;
    }
    // FMOV Vd.D[1], Xn and FMOV Xd, Vn.D[1].
    if instruction & 0xffff_fc00 == 0x9eaf_0000 {
        let value = if rn == 31 { 0 } else { x[rn] };
        v[rd][8..16].copy_from_slice(&value.to_le_bytes());
        return true;
    }
    if instruction & 0xffff_fc00 == 0x9eae_0000 {
        if rd != 31 {
            x[rd] = lane(&v[rn], 1, 8);
        }
        return true;
    }
    // Scalar FCVT between half, single, and double precision.
    if instruction & 0xff3e_7c00 == 0x1e22_4000 {
        let from = (instruction >> 22) & 3;
        let to = (instruction >> 15) & 3;
        let input = v[rn];
        let value = match from {
            0 => f64::from(f32::from_bits(lane(&input, 0, 4) as u32)),
            1 => f64::from_bits(lane(&input, 0, 8)),
            3 => f64::from(f16_to_f32(lane(&input, 0, 2) as u16)),
            _ => return false,
        };
        let mut out = [0_u8; 16];
        match to {
            0 => set_lane(&mut out, 0, 4, u64::from((value as f32).to_bits())),
            1 => set_lane(&mut out, 0, 8, value.to_bits()),
            3 => set_lane(&mut out, 0, 2, u64::from(f32_to_f16(value as f32))),
            _ => return false,
        }
        v[rd] = out;
        return true;
    }
    // TBL / TBX.
    if instruction & 0xbfe0_8c00 == 0x0e00_0000 {
        let regs = ((instruction >> 13) & 3) as usize + 1;
        let tbx = instruction & (1 << 12) != 0;
        let mut table = [0_u8; 64];
        for r in 0..regs {
            table[r * 16..r * 16 + 16].copy_from_slice(&v[(rn + r) & 31]);
        }
        let indices = v[rm];
        let previous = v[rd];
        let mut out = [0_u8; 16];
        for i in 0..total {
            let index = indices[i] as usize;
            out[i] = if index < regs * 16 {
                table[index]
            } else if tbx {
                previous[i]
            } else {
                0
            };
        }
        v[rd] = out;
        return true;
    }
    // Scalar pairwise FADDP / FMAXP / FMINP.
    if instruction & 0xffbf_fc00 == 0x7e30_d800 || instruction & 0xff3f_fc00 == 0x7e30_f800 {
        let double = instruction & (1 << 22) != 0;
        let a = read_fp(&v[rn], 0, double);
        let b = read_fp(&v[rn], 1, double);
        let result = match (instruction >> 12) & 0xf {
            0xd => a + b,
            _ if instruction & (1 << 23) != 0 => a.min(b),
            _ => a.max(b),
        };
        let mut out = [0_u8; 16];
        write_fp(&mut out, 0, double, result);
        v[rd] = out;
        return true;
    }
    // SDOT / UDOT (vector, and by element): each 32-bit lane adds the
    // products of four byte pairs.
    let dot_vector = instruction & 0x9fe0_fc00 == 0x0e80_9400;
    let dot_element = instruction & 0x9fc0_f400 == 0x0f80_e000;
    if dot_vector || dot_element {
        let (rm, index) = if dot_vector {
            (rm, None)
        } else {
            let index = ((instruction >> 10) & 2) | ((instruction >> 21) & 1);
            (((instruction >> 16) & 31) as usize, Some(index as usize))
        };
        let (a, b, mut out) = (v[rn], v[rm], v[rd]);
        for i in 0..total / 4 {
            let group = index.unwrap_or(i);
            let mut sum = lane(&out, i, 4) as u32;
            for j in 0..4 {
                let x = extend(u64::from(a[i * 4 + j]), 1, u) as i32;
                let y = extend(u64::from(b[group * 4 + j]), 1, u) as i32;
                sum = sum.wrapping_add(x.wrapping_mul(y) as u32);
            }
            set_lane(&mut out, i, 4, u64::from(sum));
        }
        if !q {
            out[8..].fill(0);
        }
        v[rd] = out;
        return true;
    }
    // Vector or scalar (bit 28) three registers of the same type.
    let vector_same = instruction & 0x9f20_0400 == 0x0e20_0400;
    let scalar_same = instruction & 0xdf20_0400 == 0x5e20_0400;
    if vector_same || scalar_same {
        let opcode = (instruction >> 11) & 31;
        if opcode >= 0b11000 {
            return fp_three_same(instruction, v, scalar_same);
        }
        return int_three_same(instruction, v, scalar_same, opcode);
    }
    // Vector three registers of different widths.
    if instruction & 0x9f20_0c00 == 0x0e20_0000 {
        return three_different(instruction, v);
    }
    // Vector and scalar two-register miscellaneous.
    if instruction & 0x9f3e_0c00 == 0x0e20_0800 {
        return two_reg_misc(instruction, v, false);
    }
    if instruction & 0xdf3e_0c00 == 0x5e20_0800 {
        return two_reg_misc(instruction, v, true);
    }
    // Vector shift by immediate.
    if instruction & 0x9f80_0400 == 0x0f00_0400 && (instruction >> 19) & 15 != 0 {
        return shift_immediate(instruction, v);
    }
    // Vector integer multiply by element (long, saturating doubling high).
    if instruction & 0x9f00_0400 == 0x0f00_0000 {
        return multiply_by_element(instruction, v);
    }
    let _ = (u, q);
    false
}

fn fp_three_same(instruction: u32, v: &mut Vectors, scalar: bool) -> bool {
    let rd = (instruction & 31) as usize;
    let rn = ((instruction >> 5) & 31) as usize;
    let rm = ((instruction >> 16) & 31) as usize;
    let q = instruction & (1 << 30) != 0;
    let u = instruction & (1 << 29) != 0;
    let a_bit = instruction & (1 << 23) != 0;
    let double = instruction & (1 << 22) != 0;
    let opcode = (instruction >> 11) & 31;
    if !scalar && double && !q {
        return false;
    }
    let fes = if double { 8 } else { 4 };
    let lanes = if scalar { 1 } else if q { 16 / fes } else { 8 / fes };
    let a = v[rn];
    let b = v[rm];
    let mut out = [0_u8; 16];
    let pairwise = !scalar && u && matches!((opcode, a_bit), (0b11010, false) | (0b11110, _));
    for i in 0..lanes {
        let (x, y) = if pairwise {
            let src = |k: usize| {
                if k < lanes {
                    read_fp(&a, k, double)
                } else {
                    read_fp(&b, k - lanes, double)
                }
            };
            (src(2 * i), src(2 * i + 1))
        } else {
            (read_fp(&a, i, double), read_fp(&b, i, double))
        };
        let mask_bits = if double { u64::MAX } else { u64::from(u32::MAX) };
        let compare = |c: bool| if c { mask_bits } else { 0 };
        match (u, opcode, a_bit) {
            (false, 0b11111, false) => write_fp(&mut out, i, double, 2.0 - x * y),
            (false, 0b11111, true) => write_fp(&mut out, i, double, (3.0 - x * y) / 2.0),
            (true, 0b11101, true) => set_lane(&mut out, i, fes, compare(x.abs() > y.abs())),
            (true, 0b11101, false) => set_lane(&mut out, i, fes, compare(x.abs() >= y.abs())),
            (true, 0b11010, true) => write_fp(&mut out, i, double, (x - y).abs()),
            (true, 0b11010, false) => write_fp(&mut out, i, double, x + y),
            (true, 0b11110, false) => write_fp(&mut out, i, double, x.max(y)),
            (true, 0b11110, true) => write_fp(&mut out, i, double, x.min(y)),
            (false, 0b11100, false) => set_lane(&mut out, i, fes, compare(x == y)),
            (true, 0b11100, false) => set_lane(&mut out, i, fes, compare(x >= y)),
            (true, 0b11100, true) => set_lane(&mut out, i, fes, compare(x > y)),
            _ => return false,
        }
    }
    v[rd] = out;
    true
}

fn int_three_same(instruction: u32, v: &mut Vectors, scalar: bool, opcode: u32) -> bool {
    let rd = (instruction & 31) as usize;
    let rn = ((instruction >> 5) & 31) as usize;
    let rm = ((instruction >> 16) & 31) as usize;
    let q = instruction & (1 << 30) != 0;
    let u = instruction & (1 << 29) != 0;
    let size = (instruction >> 22) & 3;
    let es = 1_usize << size;
    if !scalar && size == 3 && !q {
        return false;
    }
    let lanes = if scalar { 1 } else if q { 16 / es } else { 8 / es };
    let a = v[rn];
    let b = v[rm];
    let d = v[rd];
    let mut out = [0_u8; 16];
    let bits = es as u32 * 8;
    let pairwise = !scalar && matches!(opcode, 0b10100 | 0b10101) || (!scalar && !u && opcode == 0b10111);
    for i in 0..lanes {
        let (ra, rb) = if pairwise {
            let src = |k: usize| {
                if k < lanes {
                    lane(&a, k, es)
                } else {
                    lane(&b, k - lanes, es)
                }
            };
            (src(2 * i), src(2 * i + 1))
        } else {
            (lane(&a, i, es), lane(&b, i, es))
        };
        let ea = extend(ra, es, u);
        let eb = extend(rb, es, u);
        let all = mask(es);
        let result: u64 = match opcode {
            0b00000 => ((ea + eb) >> 1) as u64 & all,
            0b00001 => saturate(ea + eb, es, u),
            0b00010 => ((ea + eb + 1) >> 1) as u64 & all,
            0b00100 => ((ea - eb) >> 1) as u64 & all,
            0b00101 => saturate(ea - eb, es, u),
            0b00110 => {
                if ea > eb { all } else { 0 }
            }
            0b00111 => {
                if ea >= eb { all } else { 0 }
            }
            0b01110 => (ea - eb).unsigned_abs() as u64 & all,
            0b01111 => (lane(&d, i, es).wrapping_add((ea - eb).unsigned_abs() as u64)) & all,
            0b10000 => {
                if u {
                    ra.wrapping_sub(rb) & all
                } else {
                    ra.wrapping_add(rb) & all
                }
            }
            0b10001 => {
                let hit = if u { ra == rb } else { ra & rb != 0 };
                if hit { all } else { 0 }
            }
            0b10100 => {
                if ea >= eb { ra } else { rb }
            }
            0b10101 => {
                if ea <= eb { ra } else { rb }
            }
            0b10111 if !u => ra.wrapping_add(rb) & all,
            0b10110 if matches!(size, 1 | 2) => {
                let sa = extend(ra, es, false);
                let sb = extend(rb, es, false);
                let mut product = 2 * sa * sb;
                if u {
                    product += 1 << (bits - 1);
                }
                saturate(product >> bits, es, false)
            }
            _ => return false,
        };
        set_lane(&mut out, i, es, result);
    }
    v[rd] = out;
    true
}

fn three_different(instruction: u32, v: &mut Vectors) -> bool {
    let rd = (instruction & 31) as usize;
    let rn = ((instruction >> 5) & 31) as usize;
    let rm = ((instruction >> 16) & 31) as usize;
    let q = instruction & (1 << 30) != 0;
    let u = instruction & (1 << 29) != 0;
    let size = (instruction >> 22) & 3;
    let opcode = (instruction >> 12) & 15;
    let a = v[rn];
    let b = v[rm];
    let d = v[rd];
    // PMULL / PMULL2.
    if opcode == 0b1110 && !u {
        let mut out = [0_u8; 16];
        match size {
            0 => {
                for i in 0..8 {
                    let idx = i + if q { 8 } else { 0 };
                    let product = clmul(u64::from(a[idx]), u64::from(b[idx])) as u64;
                    set_lane(&mut out, i, 2, product & 0xffff);
                }
            }
            3 => {
                let idx = usize::from(q);
                let product = clmul(lane(&a, idx, 8), lane(&b, idx, 8));
                out.copy_from_slice(&product.to_le_bytes());
            }
            _ => return false,
        }
        v[rd] = out;
        return true;
    }
    if size == 3 {
        return false;
    }
    let es = 1_usize << size;
    let wide = es * 2;
    let n = 8 / es;
    let part = if q { n } else { 0 };
    match opcode {
        0b0100 | 0b0110 => {
            // ADDHN / RADDHN / SUBHN / RSUBHN.
            let mut out = if q { d } else { [0_u8; 16] };
            let bits = es as u32 * 8;
            for i in 0..n {
                let x = u128::from(lane(&a, i, wide));
                let y = u128::from(lane(&b, i, wide));
                let mut value = if opcode == 0b0100 {
                    x.wrapping_add(y)
                } else {
                    x.wrapping_sub(y)
                };
                if u {
                    value = value.wrapping_add(1 << (bits - 1));
                }
                set_lane(&mut out, part + i, es, (value >> bits) as u64 & mask(es));
            }
            v[rd] = out;
            true
        }
        _ => {
            let mut out = [0_u8; 16];
            for i in 0..n {
                let x = extend(lane(&a, part + i, es), es, u);
                let y = extend(lane(&b, part + i, es), es, u);
                let wide_a = extend(lane(&a, i, wide), wide, u);
                let acc = lane(&d, i, wide) as i128;
                let value: i128 = match opcode {
                    0b0000 => x + y,
                    0b0001 => wide_a + y,
                    0b0010 => x - y,
                    0b0011 => wide_a - y,
                    0b0101 => acc + (x - y).abs(),
                    0b0111 => (x - y).abs(),
                    0b1000 => acc + x * y,
                    0b1010 => acc - x * y,
                    0b1100 => x * y,
                    _ => return false,
                };
                set_lane(&mut out, i, wide, value as u64 & mask(wide));
            }
            v[rd] = out;
            true
        }
    }
}

fn two_reg_misc(instruction: u32, v: &mut Vectors, scalar: bool) -> bool {
    let rd = (instruction & 31) as usize;
    let rn = ((instruction >> 5) & 31) as usize;
    let q = instruction & (1 << 30) != 0;
    let u = instruction & (1 << 29) != 0;
    let size = (instruction >> 22) & 3;
    let opcode = (instruction >> 12) & 31;
    let a = v[rn];
    let d = v[rd];
    let total = if scalar { 0 } else if q { 16 } else { 8 };
    // Floating-point forms use bit 23 as an opcode extension and bit 22 as sz.
    let a_bit = size & 2 != 0;
    let double = size & 1 != 0;
    let fes = if double { 8 } else { 4 };
    let fp_lanes = if scalar { 1 } else { total / fes };
    let fp_mask = if double { u64::MAX } else { u64::from(u32::MAX) };
    let fp_op = |out: &mut [u8; 16], f: &dyn Fn(f64) -> FpResult| {
        for i in 0..fp_lanes {
            match f(read_fp(&a, i, double)) {
                FpResult::Float(value) => write_fp(out, i, double, value),
                FpResult::Bits(bits) => set_lane(out, i, fes, bits),
            }
        }
    };
    let cmp = |c: bool| FpResult::Bits(if c { fp_mask } else { 0 });
    let rounding = |op: u32, a_bit: bool| match (op, a_bit) {
        (0b11010, false) => Some(Rounding::TiesEven),
        (0b11011, false) => Some(Rounding::Floor),
        (0b11010, true) => Some(Rounding::Ceil),
        (0b11011, true) => Some(Rounding::Zero),
        (0b11100, false) => Some(Rounding::TiesAway),
        _ => None,
    };
    if !scalar && double && !q && opcode >= 0b01100 && opcode != 0b10100 && opcode != 0b10010 && opcode != 0b10011 && a_bit | (opcode >= 0b11010) {
        // .1d forms are reserved for these FP operations.
        if matches!(opcode, 0b01100..=0b01110 | 0b11010..=0b11101) {
            return false;
        }
    }
    let mut out = [0_u8; 16];
    match (u, opcode) {
        (_, 0b01100) if a_bit => fp_op(&mut out, &|x| cmp(if u { x >= 0.0 } else { x > 0.0 })),
        (_, 0b01101) if a_bit => fp_op(&mut out, &|x| cmp(if u { x <= 0.0 } else { x == 0.0 })),
        (false, 0b01110) if a_bit => fp_op(&mut out, &|x| cmp(x < 0.0)),
        (_, 0b11010..=0b11100) if rounding(opcode, a_bit).is_some() => {
            let mode = rounding(opcode, a_bit).unwrap_or(Rounding::Zero);
            fp_op(&mut out, &|x| FpResult::Bits(fp_to_int(x, mode, u, fes)));
        }
        (false, 0b11101) if a_bit => fp_op(&mut out, &|x| FpResult::Float(1.0 / x)),
        (true, 0b11101) if a_bit => fp_op(&mut out, &|x| FpResult::Float(1.0 / x.sqrt())),
        _ if scalar => return false,
        (_, 0b00010 | 0b00110) => {
            // SADDLP / UADDLP / SADALP / UADALP.
            if size == 3 {
                return false;
            }
            let es = 1_usize << size;
            let wide = es * 2;
            let accumulate = opcode == 0b00110;
            for i in 0..total / wide {
                let sum = extend(lane(&a, 2 * i, es), es, u) + extend(lane(&a, 2 * i + 1, es), es, u);
                let base = if accumulate { lane(&d, i, wide) as i128 } else { 0 };
                set_lane(&mut out, i, wide, (base + sum) as u64 & mask(wide));
            }
        }
        (_, 0b10010 | 0b10100) => {
            // SQXTUN (U=1, 10010), SQXTN / UQXTN (10100).
            if size == 3 || (opcode == 0b10010 && !u) {
                return false;
            }
            let es = 1_usize << size;
            let wide = es * 2;
            let n = 8 / es;
            out = if q { d } else { [0_u8; 16] };
            let part = if q { n } else { 0 };
            for i in 0..n {
                let (value, unsigned_out) = if opcode == 0b10010 {
                    (extend(lane(&a, i, wide), wide, false), true)
                } else {
                    (extend(lane(&a, i, wide), wide, u), u)
                };
                set_lane(&mut out, part + i, es, saturate(value, es, unsigned_out));
            }
        }
        (true, 0b10011) => {
            // SHLL / SHLL2.
            if size == 3 {
                return false;
            }
            let es = 1_usize << size;
            let wide = es * 2;
            let n = 8 / es;
            let part = if q { n } else { 0 };
            for i in 0..n {
                let value = lane(&a, part + i, es) << (es * 8);
                set_lane(&mut out, i, wide, value & mask(wide));
            }
        }
        _ => return false,
    }
    v[rd] = out;
    true
}

enum FpResult {
    Float(f64),
    Bits(u64),
}

fn shift_immediate(instruction: u32, v: &mut Vectors) -> bool {
    let rd = (instruction & 31) as usize;
    let rn = ((instruction >> 5) & 31) as usize;
    let q = instruction & (1 << 30) != 0;
    let u = instruction & (1 << 29) != 0;
    let immh = (instruction >> 19) & 15;
    let immhb = (instruction >> 16) & 0x7f;
    let opcode = (instruction >> 11) & 31;
    let es: usize = if immh & 8 != 0 {
        8
    } else if immh & 4 != 0 {
        4
    } else if immh & 2 != 0 {
        2
    } else {
        1
    };
    let bits = es as u32 * 8;
    let total = if q { 16 } else { 8 };
    let a = v[rn];
    let d = v[rd];
    let right = 2 * bits - immhb;
    let left = immhb.wrapping_sub(bits);
    let mut out = [0_u8; 16];
    match opcode {
        0b00000 | 0b00010 | 0b00100 | 0b00110 => {
            if es == 8 && !q {
                return false;
            }
            let round = opcode & 0b00100 != 0;
            let accumulate = opcode & 0b00010 != 0;
            for i in 0..total / es {
                let value = extend(lane(&a, i, es), es, u);
                let rounded = if round { value + (1_i128 << (right - 1)) } else { value };
                let shifted = (rounded >> right) as u64;
                let result = if accumulate {
                    lane(&d, i, es).wrapping_add(shifted)
                } else {
                    shifted
                };
                set_lane(&mut out, i, es, result & mask(es));
            }
        }
        0b01010 => {
            // SHL (U=0) / SLI (U=1).
            for i in 0..total / es {
                let shifted = (lane(&a, i, es) << left) & mask(es);
                let result = if u {
                    let keep = mask(es) >> (bits - left);
                    shifted | (lane(&d, i, es) & keep)
                } else {
                    shifted
                };
                set_lane(&mut out, i, es, result);
            }
        }
        0b01110 => {
            // SQSHL / UQSHL (immediate).
            for i in 0..total / es {
                let value = extend(lane(&a, i, es), es, u);
                set_lane(&mut out, i, es, saturate(value << left, es, u));
            }
        }
        0b10000..=0b10011 => {
            // SHRN, RSHRN, SQSHRUN, SQRSHRUN, SQSHRN, UQSHRN, SQRSHRN, UQRSHRN.
            if es == 8 {
                return false;
            }
            let wide = es * 2;
            let n = 8 / es;
            let part = if q { n } else { 0 };
            out = if q { d } else { [0_u8; 16] };
            let round = opcode & 1 != 0;
            for i in 0..n {
                let raw = lane(&a, i, wide);
                let (value, saturating, unsigned_out) = match (opcode, u) {
                    (0b10000 | 0b10001, false) => (i128::from(raw), false, true),
                    (0b10000 | 0b10001, true) => (extend(raw, wide, false), true, true),
                    (_, unsigned) => (extend(raw, wide, unsigned), true, unsigned),
                };
                let rounded = if round { value + (1_i128 << (right - 1)) } else { value };
                let shifted = rounded >> right;
                let result = if saturating {
                    saturate(shifted, es, unsigned_out)
                } else {
                    shifted as u64 & mask(es)
                };
                set_lane(&mut out, part + i, es, result);
            }
        }
        0b10100 => {
            // SSHLL / USHLL (and SXTL / UXTL).
            if es == 8 {
                return false;
            }
            let wide = es * 2;
            let n = 8 / es;
            let part = if q { n } else { 0 };
            for i in 0..n {
                let value = extend(lane(&a, part + i, es), es, u) << left;
                set_lane(&mut out, i, wide, value as u64 & mask(wide));
            }
        }
        0b11100 | 0b11111 => {
            // SCVTF / UCVTF / FCVTZS / FCVTZU with fixed-point fraction bits.
            if es < 4 || (es == 8 && !q) {
                return false;
            }
            let double = es == 8;
            let scale = 2_f64.powi(right as i32);
            for i in 0..total / es {
                if opcode == 0b11100 {
                    let value = extend(lane(&a, i, es), es, u) as f64 / scale;
                    write_fp(&mut out, i, double, value);
                } else {
                    let value = read_fp(&a, i, double) * scale;
                    set_lane(&mut out, i, es, fp_to_int(value, Rounding::Zero, u, es));
                }
            }
        }
        _ => return false,
    }
    v[rd] = out;
    true
}

fn multiply_by_element(instruction: u32, v: &mut Vectors) -> bool {
    let rd = (instruction & 31) as usize;
    let rn = ((instruction >> 5) & 31) as usize;
    let q = instruction & (1 << 30) != 0;
    let u = instruction & (1 << 29) != 0;
    let size = (instruction >> 22) & 3;
    let opcode = (instruction >> 12) & 15;
    let h = (instruction >> 11) & 1;
    let l = (instruction >> 21) & 1;
    let m = (instruction >> 20) & 1;
    let (es, index, rm) = match size {
        1 => (2_usize, ((h << 2) | (l << 1) | m) as usize, ((instruction >> 16) & 15) as usize),
        2 => (4_usize, ((h << 1) | l) as usize, ((instruction >> 16) & 31) as usize),
        _ => return false,
    };
    let a = v[rn];
    let d = v[rd];
    let elem = lane(&v[rm], index, es);
    let mut out = [0_u8; 16];
    match opcode {
        0b1010 | 0b0010 | 0b0110 => {
            let wide = es * 2;
            let n = 8 / es;
            let part = if q { n } else { 0 };
            let y = extend(elem, es, u);
            for i in 0..n {
                let x = extend(lane(&a, part + i, es), es, u);
                let acc = lane(&d, i, wide) as i128;
                let value = match opcode {
                    0b1010 => x * y,
                    0b0010 => acc + x * y,
                    _ => acc - x * y,
                };
                set_lane(&mut out, i, wide, value as u64 & mask(wide));
            }
        }
        0b1100 | 0b1101 if !u => {
            let bits = es as u32 * 8;
            let total = if q { 16 } else { 8 };
            let y = extend(elem, es, false);
            for i in 0..total / es {
                let x = extend(lane(&a, i, es), es, false);
                let mut product = 2 * x * y;
                if opcode == 0b1101 {
                    product += 1 << (bits - 1);
                }
                set_lane(&mut out, i, es, saturate(product >> bits, es, false));
            }
        }
        _ => return false,
    }
    v[rd] = out;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(instruction: u32, v: &mut Vectors) {
        let mut x = [0_u64; 32];
        assert!(execute(instruction, v, &mut x), "{instruction:#010x} not handled");
    }

    #[test]
    fn dot_products() {
        let mut v = [[0_u8; 16]; 32];
        v[1] = std::array::from_fn(|i| i as u8 + 1);
        v[2] = [0xff; 16];
        v[0] = [0; 16];
        set_lane(&mut v[0], 0, 4, 10);
        run(0x6e82_9420, &mut v); // udot v0.4s, v1.16b, v2.16b
        assert_eq!(lane(&v[0], 0, 4), 10 + 255 * (1 + 2 + 3 + 4));
        assert_eq!(lane(&v[0], 3, 4), 255 * (13 + 14 + 15 + 16));
        v[0] = [0; 16];
        run(0x4e82_9420, &mut v); // sdot v0.4s, v1.16b, v2.16b
        assert_eq!(lane(&v[0], 1, 4) as u32 as i32, -(5 + 6 + 7 + 8));
        v[0] = [0xaa; 16];
        run(0x2e82_9420, &mut v); // udot v0.2s, v1.8b, v2.8b
        assert_eq!(&v[0][8..], &[0; 8]);
        // udot v0.4s, v1.16b, v2.4b[1] with v2's second group 1, 2, 3, 4.
        v[0] = [0; 16];
        v[2] = [0, 0, 0, 0, 1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0];
        run(0x6fa2_e020, &mut v);
        assert_eq!(lane(&v[0], 0, 4), 1 + 4 + 9 + 16);
        assert_eq!(lane(&v[0], 1, 4), 5 + 12 + 21 + 32);
    }

    #[test]
    fn widening_saturating_and_halving_lane_ops() {
        let mut v = [[0_u8; 16]; 32];
        v[1] = [200; 16];
        v[2] = [100; 16];
        run(0x6e22_0c20, &mut v); // uqadd v0.16b, v1.16b, v2.16b
        assert_eq!(v[0], [255; 16]);
        run(0x2e22_0420, &mut v); // uhadd v0.8b, v1.8b, v2.8b
        assert_eq!(&v[0][..8], &[150; 8]);
        assert_eq!(&v[0][8..], &[0; 8]);
        run(0x2e22_c020, &mut v); // umull v0.8h, v1.8b, v2.8b
        assert_eq!(lane(&v[0], 0, 2), 20_000);
        run(0x2e22_0020, &mut v); // uaddl v0.8h, v1.8b, v2.8b
        assert_eq!(lane(&v[0], 7, 2), 300);
    }

    #[test]
    fn narrowing_shifts_compares_and_table_lookup() {
        let mut v = [[0_u8; 16]; 32];
        for i in 0..8 {
            set_lane(&mut v[1], i, 2, 0x1234);
        }
        run(0x0f08_8420, &mut v); // shrn v0.8b, v1.8h, #8
        assert_eq!(&v[0][..8], &[0x12; 8]);
        set_lane(&mut v[3], 0, 4, u64::from((-1.5_f32).to_bits()));
        set_lane(&mut v[3], 1, 4, u64::from(2.0_f32.to_bits()));
        run(0x0ea0_c864, &mut v); // fcmgt v4.2s, v3.2s, #0.0
        assert_eq!(lane(&v[4], 0, 4), 0);
        assert_eq!(lane(&v[4], 1, 4), 0xffff_ffff);
        v[5] = std::array::from_fn(|i| i as u8 * 3);
        v[6] = [2, 0, 40, 1, 0, 0, 0, 0, 15, 15, 15, 15, 15, 15, 15, 15];
        run(0x4e06_00a7, &mut v); // tbl v7.16b, {v5.16b}, v6.16b
        assert_eq!(&v[7][..4], &[6, 0, 0, 3]);
        assert_eq!(v[7][8], 45);
    }

    #[test]
    fn half_precision_round_trips_and_fixed_point_conversion() {
        assert_eq!(f32_to_f16(1.0), 0x3c00);
        assert_eq!(f16_to_f32(0xc000), -2.0);
        assert_eq!(f16_to_f32(f32_to_f16(0.333_25)), 0.333_251_95);
        let mut v = [[0_u8; 16]; 32];
        set_lane(&mut v[1], 0, 4, u64::from(1.5_f32.to_bits()));
        run(0x0f3a_fc20, &mut v); // fcvtzs v0.2s, v1.2s, #6
        assert_eq!(lane(&v[0], 0, 4), 96);
        run(0x1e23_c020, &mut v); // fcvt h0, s1
        assert_eq!(lane(&v[0], 0, 2), u64::from(f32_to_f16(1.5)));
    }
}
