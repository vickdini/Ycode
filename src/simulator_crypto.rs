//! ARMv8 Cryptographic Extension instructions: AES, SHA-1, SHA-256, and the
//! ARMv8.2 SHA-512 instructions.
//!
//! BoringSSL, which the Flutter engine bundles for `dart:io` TLS, assumes
//! these instructions on Apple arm64 hardware: the simulator build targets
//! Apple silicon, so it hashes SHA-384 and SHA-512 with the SHA-512
//! instructions without checking for them. The definitions follow the Arm
//! Architecture Reference Manual's pseudocode.

type Vectors = [[u8; 16]; 32];

const SBOX: [u8; 256] = {
    // Built from the multiplicative inverse in GF(2^8) and the affine map.
    let mut table = [0_u8; 256];
    let mut p: u8 = 1;
    let mut q: u8 = 1;
    loop {
        // p *= 3
        p = p ^ (p << 1) ^ if p & 0x80 != 0 { 0x1b } else { 0 };
        // q /= 3
        q ^= q << 1;
        q ^= q << 2;
        q ^= q << 4;
        if q & 0x80 != 0 {
            q ^= 0x09;
        }
        let x = q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4);
        table[p as usize] = x ^ 0x63;
        if p == 1 {
            break;
        }
    }
    table[0] = 0x63;
    table
};

const INV_SBOX: [u8; 256] = {
    let mut table = [0_u8; 256];
    let mut i = 0;
    while i < 256 {
        table[SBOX[i] as usize] = i as u8;
        i += 1;
    }
    table
};

fn xtime(x: u8) -> u8 {
    (x << 1) ^ if x & 0x80 != 0 { 0x1b } else { 0 }
}

fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut product = 0;
    while b != 0 {
        if b & 1 != 0 {
            product ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    product
}

fn words(v: &[u8; 16]) -> [u32; 4] {
    std::array::from_fn(|i| u32::from_le_bytes(v[i * 4..i * 4 + 4].try_into().unwrap()))
}

fn vector(words: [u32; 4]) -> [u8; 16] {
    let mut out = [0_u8; 16];
    for (i, word) in words.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

fn aes_round(state: [u8; 16], decrypt: bool) -> [u8; 16] {
    // Byte r + 4c holds row r of column c. ShiftRows moves row r left by r.
    std::array::from_fn(|index| {
        let (row, column) = (index % 4, index / 4);
        if decrypt {
            INV_SBOX[state[row + 4 * ((column + 4 - row) % 4)] as usize]
        } else {
            SBOX[state[row + 4 * ((column + row) % 4)] as usize]
        }
    })
}

fn mix_columns(state: [u8; 16], inverse: bool) -> [u8; 16] {
    let factors: [u8; 4] = if inverse {
        [14, 11, 13, 9]
    } else {
        [2, 3, 1, 1]
    };
    let mut out = [0_u8; 16];
    for column in 0..4 {
        let a = &state[column * 4..column * 4 + 4];
        for row in 0..4 {
            out[column * 4 + row] =
                (0..4).fold(0, |acc, k| acc ^ gmul(a[(row + k) % 4], factors[k]));
        }
    }
    out
}

fn choose(x: u32, y: u32, z: u32) -> u32 {
    (x & y) ^ (!x & z)
}

fn majority(x: u32, y: u32, z: u32) -> u32 {
    (x & y) ^ (x & z) ^ (y & z)
}

fn sha256_hash(mut x: [u32; 4], mut y: [u32; 4], w: [u32; 4], part1: bool) -> [u32; 4] {
    for &word in &w {
        let ch = choose(y[0], y[1], y[2]);
        let maj = majority(x[0], x[1], x[2]);
        let sigma1 = y[0].rotate_right(6) ^ y[0].rotate_right(11) ^ y[0].rotate_right(25);
        let sigma0 = x[0].rotate_right(2) ^ x[0].rotate_right(13) ^ x[0].rotate_right(22);
        let t = y[3]
            .wrapping_add(sigma1)
            .wrapping_add(ch)
            .wrapping_add(word);
        x[3] = t.wrapping_add(x[3]);
        y[3] = t.wrapping_add(sigma0).wrapping_add(maj);
        // <Y, X> = ROL(Y : X, 32)
        let (x3, y3) = (x[3], y[3]);
        x = [y3, x[0], x[1], x[2]];
        y = [x3, y[0], y[1], y[2]];
    }
    if part1 { x } else { y }
}

fn dwords(v: &[u8; 16]) -> [u64; 2] {
    std::array::from_fn(|i| u64::from_le_bytes(v[i * 8..i * 8 + 8].try_into().unwrap()))
}

fn dvector(words: [u64; 2]) -> [u8; 16] {
    let mut out = [0_u8; 16];
    out[..8].copy_from_slice(&words[0].to_le_bytes());
    out[8..].copy_from_slice(&words[1].to_le_bytes());
    out
}

/// SHA512H, SHA512H2, SHA512SU0, and SHA512SU1, following the Arm
/// Architecture Reference Manual. Element 0 is bits 63:0 and element 1 is
/// bits 127:64.
fn sha512(instruction: u32, v: &mut Vectors) -> bool {
    let rd = (instruction & 31) as usize;
    let rn = ((instruction >> 5) & 31) as usize;
    let rm = ((instruction >> 16) & 31) as usize;
    let sigma1 = |x: u64| x.rotate_right(14) ^ x.rotate_right(18) ^ x.rotate_right(41);
    let sigma0 = |x: u64| x.rotate_right(28) ^ x.rotate_right(34) ^ x.rotate_right(39);
    let w = dwords(&v[rd]);
    let x = dwords(&v[rn]);
    let result = if instruction & 0xffff_fc00 == 0xcec0_8000 {
        // SHA512SU0 Vd.2D, Vn.2D
        let s0 = |e: u64| e.rotate_right(1) ^ e.rotate_right(8) ^ (e >> 7);
        [w[0].wrapping_add(s0(w[1])), w[1].wrapping_add(s0(x[0]))]
    } else {
        let y = dwords(&v[rm]);
        match instruction & 0xffe0_fc00 {
            // SHA512H Qd, Qn, Vm.2D
            0xce60_8000 => {
                let hi = ((y[1] & x[0]) ^ (!y[1] & x[1]))
                    .wrapping_add(sigma1(y[1]))
                    .wrapping_add(w[1]);
                let tmp = hi.wrapping_add(y[0]);
                let lo = ((tmp & y[1]) ^ (!tmp & x[0]))
                    .wrapping_add(sigma1(tmp))
                    .wrapping_add(w[0]);
                [lo, hi]
            }
            // SHA512H2 Qd, Qn, Vm.2D
            0xce60_8400 => {
                let hi = ((x[0] & y[1]) ^ (x[0] & y[0]) ^ (y[1] & y[0]))
                    .wrapping_add(sigma0(y[0]))
                    .wrapping_add(w[1]);
                let lo = ((hi & y[0]) ^ (hi & y[1]) ^ (y[1] & y[0]))
                    .wrapping_add(sigma0(hi))
                    .wrapping_add(w[0]);
                [lo, hi]
            }
            // SHA512SU1 Vd.2D, Vn.2D, Vm.2D
            0xce60_8800 => {
                let s1 = |e: u64| e.rotate_right(19) ^ e.rotate_right(61) ^ (e >> 6);
                [
                    w[0].wrapping_add(s1(x[0])).wrapping_add(y[0]),
                    w[1].wrapping_add(s1(x[1])).wrapping_add(y[1]),
                ]
            }
            _ => return false,
        }
    };
    v[rd] = dvector(result);
    true
}

/// Executes a cryptographic extension instruction, or returns false.
pub fn execute(instruction: u32, v: &mut Vectors) -> bool {
    let rd = (instruction & 31) as usize;
    let rn = ((instruction >> 5) & 31) as usize;
    let rm = ((instruction >> 16) & 31) as usize;
    if instruction >> 24 == 0xce {
        return sha512(instruction, v);
    }
    match instruction & 0xffff_fc00 {
        // AESE, AESD, AESMC, AESIMC.
        0x4e28_4800 | 0x4e28_5800 => {
            let mut state = v[rd];
            for (byte, key) in state.iter_mut().zip(v[rn]) {
                *byte ^= key;
            }
            v[rd] = aes_round(state, instruction & 0x1000 != 0);
            return true;
        }
        0x4e28_6800 | 0x4e28_7800 => {
            v[rd] = mix_columns(v[rn], instruction & 0x1000 != 0);
            return true;
        }
        // SHA1H.
        0x5e28_0800 => {
            let value = words(&v[rn])[0].rotate_left(30);
            v[rd] = vector([value, 0, 0, 0]);
            return true;
        }
        // SHA1SU1.
        0x5e28_1800 => {
            let d = words(&v[rd]);
            let n = words(&v[rn]);
            let t = [d[0] ^ n[1], d[1] ^ n[2], d[2] ^ n[3], d[3]];
            v[rd] = vector([
                t[0].rotate_left(1),
                t[1].rotate_left(1),
                t[2].rotate_left(1),
                t[3].rotate_left(1) ^ t[0].rotate_left(2),
            ]);
            return true;
        }
        // SHA256SU0.
        0x5e28_2800 => {
            let d = words(&v[rd]);
            let n = words(&v[rn]);
            let t = [d[1], d[2], d[3], n[0]];
            v[rd] = vector(std::array::from_fn(|e| {
                let elt = t[e];
                (elt.rotate_right(7) ^ elt.rotate_right(18) ^ (elt >> 3)).wrapping_add(d[e])
            }));
            return true;
        }
        _ => {}
    }
    if instruction & 0xffe0_8c00 != 0x5e00_0000 {
        return false;
    }
    let d = words(&v[rd]);
    let n = words(&v[rn]);
    let m = words(&v[rm]);
    v[rd] = vector(match (instruction >> 12) & 7 {
        // SHA1C, SHA1P, SHA1M.
        op @ 0..=2 => {
            let mut x = d;
            let mut y = n[0];
            for &word in &m {
                let t = match op {
                    0 => choose(x[1], x[2], x[3]),
                    1 => x[1] ^ x[2] ^ x[3],
                    _ => majority(x[1], x[2], x[3]),
                };
                y = y
                    .wrapping_add(x[0].rotate_left(5))
                    .wrapping_add(t)
                    .wrapping_add(word);
                x[1] = x[1].rotate_left(30);
                let x3 = x[3];
                x = [y, x[0], x[1], x[2]];
                y = x3;
            }
            x
        }
        // SHA1SU0.
        3 => [
            d[2] ^ d[0] ^ m[0],
            d[3] ^ d[1] ^ m[1],
            n[0] ^ d[2] ^ m[2],
            n[1] ^ d[3] ^ m[3],
        ],
        // SHA256H, SHA256H2.
        4 => sha256_hash(d, n, m, true),
        5 => sha256_hash(n, d, m, false),
        // SHA256SU1.
        6 => {
            let t0 = [n[1], n[2], n[3], m[0]];
            let sigma = |elt: u32| elt.rotate_right(17) ^ elt.rotate_right(19) ^ (elt >> 10);
            let mut result = [0_u32; 4];
            for e in 0..2 {
                result[e] = sigma(m[2 + e]).wrapping_add(d[e]).wrapping_add(t0[e]);
            }
            for e in 2..4 {
                result[e] = sigma(result[e - 2]).wrapping_add(d[e]).wrapping_add(t0[e]);
            }
            result
        }
        _ => return false,
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(v: &mut Vectors, instruction: u32) {
        assert!(execute(instruction, v), "{instruction:#x}");
    }

    #[test]
    fn sbox_matches_fips_197() {
        assert_eq!(SBOX[0x00], 0x63);
        assert_eq!(SBOX[0x53], 0xed);
        assert_eq!(SBOX[0xff], 0x16);
        assert_eq!(INV_SBOX[0x63], 0x00);
    }

    #[test]
    fn aes_128_encrypts_and_decrypts_the_fips_197_vector() {
        let key: [u8; 16] = std::array::from_fn(|i| i as u8);
        let plain: [u8; 16] = std::array::from_fn(|i| (i as u8) * 0x11);
        let expected = [
            0x69, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b, 0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80, 0x70, 0xb4,
            0xc5, 0x5a,
        ];
        let mut keys = vec![key];
        let mut rcon = 1_u8;
        for _ in 0..10 {
            let last = *keys.last().unwrap();
            let mut next = [0_u8; 16];
            let mut t = [last[13], last[14], last[15], last[12]];
            for byte in &mut t {
                *byte = SBOX[*byte as usize];
            }
            t[0] ^= rcon;
            rcon = xtime(rcon);
            for i in 0..16 {
                next[i] = last[i] ^ if i < 4 { t[i] } else { next[i - 4] };
            }
            keys.push(next);
        }
        let mut v = [[0_u8; 16]; 32];
        v[0] = plain;
        for (round, key) in keys.iter().enumerate().take(10) {
            v[1] = *key;
            run(&mut v, 0x4e28_4820); // aese v0.16b, v1.16b
            if round < 9 {
                run(&mut v, 0x4e28_6800); // aesmc v0.16b, v0.16b
            }
        }
        for (byte, key) in v[0].iter_mut().zip(keys[10]) {
            *byte ^= key;
        }
        assert_eq!(v[0], expected);

        // The equivalent inverse cipher with AESD and AESIMC.
        for (byte, key) in v[0].iter_mut().zip(keys[10]) {
            *byte ^= key;
        }
        for round in (1..10).rev() {
            v[1] = [0; 16];
            run(&mut v, 0x4e28_5820); // aesd v0.16b, v1.16b (InvShiftRows, InvSubBytes)
            for (byte, key) in v[0].iter_mut().zip(keys[round]) {
                *byte ^= key;
            }
            run(&mut v, 0x4e28_7800); // aesimc v0.16b, v0.16b
        }
        run(&mut v, 0x4e28_5820);
        for (byte, key) in v[0].iter_mut().zip(keys[0]) {
            *byte ^= key;
        }
        assert_eq!(v[0], plain);
    }

    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    fn padded_abc() -> [u32; 16] {
        let mut block = [0_u8; 64];
        block[..3].copy_from_slice(b"abc");
        block[3] = 0x80;
        block[63] = 24;
        std::array::from_fn(|i| u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap()))
    }

    #[test]
    fn sha256_instructions_hash_abc() {
        let initial = [
            0x6a09e667_u32,
            0xbb67ae85,
            0x3c6ef372,
            0xa54ff53a,
            0x510e527f,
            0x9b05688c,
            0x1f83d9ab,
            0x5be0cd19,
        ];
        let w = padded_abc();
        // v0 = abcd, v1 = efgh, v4..v7 = message schedule, v2 = saved abcd, v3 = w + k.
        let mut v = [[0_u8; 16]; 32];
        v[0] = vector([initial[0], initial[1], initial[2], initial[3]]);
        v[1] = vector([initial[4], initial[5], initial[6], initial[7]]);
        for i in 0..4 {
            v[4 + i] = vector([w[4 * i], w[4 * i + 1], w[4 * i + 2], w[4 * i + 3]]);
        }
        for group in 0..16 {
            let msg = 4 + group % 4;
            let schedule = words(&v[msg]);
            v[3] = vector(std::array::from_fn(|e| {
                schedule[e].wrapping_add(K[group * 4 + e])
            }));
            v[2] = v[0];
            run(&mut v, 0x5e03_4020); // sha256h q0, q1, v3.4s
            run(&mut v, 0x5e03_5041); // sha256h2 q1, q2, v3.4s
            if group < 12 {
                let next = 4 + (group + 1) % 4;
                let third = 4 + (group + 2) % 4;
                let fourth = 4 + (group + 3) % 4;
                run(&mut v, 0x5e28_2800 | ((next as u32) << 5) | msg as u32); // sha256su0
                run(
                    &mut v,
                    0x5e00_6000 | ((fourth as u32) << 16) | ((third as u32) << 5) | msg as u32,
                ); // sha256su1
            }
        }
        let abcd = words(&v[0]);
        let efgh = words(&v[1]);
        let digest: Vec<u32> = abcd
            .iter()
            .chain(&efgh)
            .zip(initial)
            .map(|(value, start)| value.wrapping_add(start))
            .collect();
        assert_eq!(
            digest,
            [
                0xba7816bf, 0x8f01cfea, 0x414140de, 0x5dae2223, 0xb00361a3, 0x96177a9c, 0xb410ff61,
                0xf20015ad
            ]
        );
    }

    #[test]
    fn sha1_instructions_hash_abc() {
        let w = padded_abc();
        let initial = [
            0x67452301_u32,
            0xefcdab89,
            0x98badcfe,
            0x10325476,
            0xc3d2e1f0,
        ];
        let k = [0x5a827999_u32, 0x6ed9eba1, 0x8f1bbcdc, 0xca62c1d6];
        // v0 = abcd, v1 = e (lane 0), v4..v7 = schedule, v2 = w + k, v3 = next e.
        let mut v = [[0_u8; 16]; 32];
        v[0] = vector([initial[0], initial[1], initial[2], initial[3]]);
        v[1] = vector([initial[4], 0, 0, 0]);
        for i in 0..4 {
            v[4 + i] = vector([w[4 * i], w[4 * i + 1], w[4 * i + 2], w[4 * i + 3]]);
        }
        for group in 0..20 {
            let msg = 4 + group % 4;
            let schedule = words(&v[msg]);
            v[2] = vector(std::array::from_fn(|e| {
                schedule[e].wrapping_add(k[group / 5])
            }));
            run(&mut v, 0x5e28_0803); // sha1h s3, s0
            let op = match group / 5 {
                0 => 0x5e02_0020, // sha1c q0, s1, v2.4s
                2 => 0x5e02_2020, // sha1m
                _ => 0x5e02_1020, // sha1p
            };
            run(&mut v, op);
            v[1] = v[3];
            if group < 16 {
                let next = 4 + (group + 1) % 4;
                let third = 4 + (group + 2) % 4;
                let fourth = 4 + (group + 3) % 4;
                // W[i..i+4] for the group four ahead, from the current, next,
                // third, and fourth quarters of the schedule.
                run(
                    &mut v,
                    0x5e00_3000 | ((third as u32) << 16) | ((next as u32) << 5) | msg as u32,
                ); // sha1su0
                run(&mut v, 0x5e28_1800 | ((fourth as u32) << 5) | msg as u32); // sha1su1
            }
        }
        let abcd = words(&v[0]);
        let digest: Vec<u32> = abcd
            .iter()
            .chain(&[words(&v[1])[0]])
            .zip(initial)
            .map(|(value, start)| value.wrapping_add(start))
            .collect();
        assert_eq!(
            digest,
            [0xa9993e36, 0x4706816a, 0xba3e2571, 0x7850c26c, 0x9cd0d89d]
        );
    }
    /// Compares the SHA-512 instructions with this CPU's own on random
    /// inputs, where the host is an arm64 Mac that has them.
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    #[test]
    fn sha512_instructions_match_the_host_cpu() {
        use std::arch::aarch64::*;
        if !std::arch::is_aarch64_feature_detected!("sha3") {
            return;
        }
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..2000 {
            let (d, n, m) = ([next(), next()], [next(), next()], [next(), next()]);
            // SHA512H q0, q1, v2.2d; SHA512H2; SHA512SU1 v0, v1, v2; SHA512SU0 v0, v1.
            for (instruction, op) in [
                (0xce62_8020_u32, 0),
                (0xce62_8420, 1),
                (0xce62_8820, 2),
                (0xcec0_8020, 3),
            ] {
                let mut v: Vectors = [[0; 16]; 32];
                v[0] = dvector(d);
                v[1] = dvector(n);
                v[2] = dvector(m);
                assert!(execute(instruction, &mut v));
                // SAFETY: the sha3 feature was detected above.
                let expected = unsafe {
                    let (vd, vn, vm) = (
                        vld1q_u64(d.as_ptr()),
                        vld1q_u64(n.as_ptr()),
                        vld1q_u64(m.as_ptr()),
                    );
                    let r = match op {
                        0 => sha512_h(vd, vn, vm),
                        1 => sha512_h2(vd, vn, vm),
                        2 => sha512_su1(vd, vn, vm),
                        _ => sha512_su0(vd, vn),
                    };
                    [vgetq_lane_u64::<0>(r), vgetq_lane_u64::<1>(r)]
                };
                assert_eq!(
                    dwords(&v[0]),
                    expected,
                    "instruction {instruction:#x} with {d:x?} {n:x?} {m:x?}"
                );
            }
        }
    }

    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    #[target_feature(enable = "sha3")]
    unsafe fn sha512_h(
        d: std::arch::aarch64::uint64x2_t,
        n: std::arch::aarch64::uint64x2_t,
        m: std::arch::aarch64::uint64x2_t,
    ) -> std::arch::aarch64::uint64x2_t {
        std::arch::aarch64::vsha512hq_u64(d, n, m)
    }

    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    #[target_feature(enable = "sha3")]
    unsafe fn sha512_h2(
        d: std::arch::aarch64::uint64x2_t,
        n: std::arch::aarch64::uint64x2_t,
        m: std::arch::aarch64::uint64x2_t,
    ) -> std::arch::aarch64::uint64x2_t {
        std::arch::aarch64::vsha512h2q_u64(d, n, m)
    }

    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    #[target_feature(enable = "sha3")]
    unsafe fn sha512_su1(
        d: std::arch::aarch64::uint64x2_t,
        n: std::arch::aarch64::uint64x2_t,
        m: std::arch::aarch64::uint64x2_t,
    ) -> std::arch::aarch64::uint64x2_t {
        std::arch::aarch64::vsha512su1q_u64(d, n, m)
    }

    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    #[target_feature(enable = "sha3")]
    unsafe fn sha512_su0(
        d: std::arch::aarch64::uint64x2_t,
        n: std::arch::aarch64::uint64x2_t,
    ) -> std::arch::aarch64::uint64x2_t {
        std::arch::aarch64::vsha512su0q_u64(d, n)
    }
}
