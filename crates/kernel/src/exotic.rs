//! Rare instructions that aren't translated inline.

use crate::cpu::cpu;

fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut r = 0;
    while b != 0 {
        if b & 1 != 0 {
            r ^= a;
        }
        a = a << 1 ^ if a & 0x80 != 0 { 0x1b } else { 0 };
        b >>= 1;
    }
    r
}

/// The AES S-box and its inverse.
fn boxes() -> &'static ([u8; 256], [u8; 256]) {
    static mut INIT: bool = false;
    static mut B: ([u8; 256], [u8; 256]) = ([0; 256], [0; 256]);
    unsafe {
        if !INIT {
            let (s, t) = &mut B;
            let (mut p, mut q) = (1u8, 1u8);
            loop {
                // p runs through all elements by times 3, q through their inverses.
                p ^= p << 1 ^ if p & 0x80 != 0 { 0x1b } else { 0 };
                q ^= q << 1;
                q ^= q << 2;
                q ^= q << 4;
                if q & 0x80 != 0 {
                    q ^= 9;
                }
                s[p as usize] = q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4) ^ 0x63;
                if p == 1 {
                    break;
                }
            }
            s[0] = 0x63;
            for i in 0..256 {
                t[s[i] as usize] = i as u8;
            }
            INIT = true;
        }
        &B
    }
}

fn mix(b: [u8; 16], m: [u8; 4]) -> [u8; 16] {
    let mut r = [0; 16];
    for c in 0..4 {
        for i in 0..4 {
            r[4 * c + i] = (0..4).fold(0, |x, j| x ^ gmul(b[4 * c + j], m[(j + 4 - i) % 4]));
        }
    }
    r
}

fn aes(op: u32, a: [u8; 16], key: [u8; 16]) -> [u8; 16] {
    let (s, t) = boxes();
    let mut r = [0; 16];
    for i in 0..16 {
        // Rows are shifted by their number of columns.
        r[i] = if op < 2 { s[a[(i + 4 * (i % 4)) % 16] as usize] } else { t[a[(i + 16 - 4 * (i % 4)) % 16] as usize] };
    }
    match op {
        0 => r = mix(r, [2, 3, 1, 1]),
        2 => r = mix(r, [14, 11, 13, 9]),
        _ => {}
    }
    std::array::from_fn(|i| r[i] ^ key[i])
}

/// `pcmpXstrX`: returns (index, mask, flags).
fn strings(a: [u8; 16], b: [u8; 16], imm: u32, lens: Option<(i64, i64)>) -> (u32, [u8; 16], u32) {
    let wide = imm & 1 != 0;
    let n = if wide { 8 } else { 16 };
    let get = |v: &[u8; 16], i: usize| -> i32 {
        match imm & 3 {
            0 => v[i] as i32,
            1 => u16::from_le_bytes([v[2 * i], v[2 * i + 1]]) as i32,
            2 => v[i] as i8 as i32,
            _ => i16::from_le_bytes([v[2 * i], v[2 * i + 1]]) as i32,
        }
    };
    let (la, lb) = match lens {
        Some((x, y)) => (x.unsigned_abs().min(n as u64) as usize, y.unsigned_abs().min(n as u64) as usize),
        None => {
            let len = |v| (0..n).find(|&i| get(v, i) == 0).unwrap_or(n);
            (len(&a), len(&b))
        }
    };
    let mut r = 0u32;
    for j in 0..n {
        let hit = match imm >> 2 & 3 {
            0 => j < lb && (0..la).any(|i| get(&a, i) == get(&b, j)),
            1 => j < lb && (0..la / 2).any(|i| get(&a, 2 * i) <= get(&b, j) && get(&b, j) <= get(&a, 2 * i + 1)),
            2 => match (j < la, j < lb) {
                (true, true) => get(&a, j) == get(&b, j),
                (x, y) => x == y,
            },
            _ => (0..n - j).all(|i| i >= la || i + j < lb && get(&a, i) == get(&b, i + j)),
        };
        r |= (hit as u32) << j;
    }
    let all = (1u32 << n) - 1;
    match imm >> 4 & 3 {
        1 => r ^= all,
        3 => r ^= (1u32 << lb) - 1,
        _ => {}
    }
    let index = if r == 0 {
        n as u32
    } else if imm & 0x40 != 0 {
        31 - r.leading_zeros()
    } else {
        r.trailing_zeros()
    };
    let mask = if imm & 0x40 == 0 {
        (r as u128).to_le_bytes()
    } else {
        std::array::from_fn(|i| if r >> (if wide { i / 2 } else { i }) & 1 != 0 { 255 } else { 0 })
    };
    // CF, ZF, SF, OF
    let flags = (r != 0) as u32 | ((lb < n) as u32) << 6 | ((la < n) as u32) << 7 | (r & 1) << 11;
    (index, mask, flags)
}

/// Operands and result are in `out`.
#[no_mangle]
pub extern "C" fn exotic(op: u32, imm: u32, x: i64, y: i64) -> i64 {
    let o = &mut cpu().out;
    let bytes = |lo: u64, hi: u64| (lo as u128 | (hi as u128) << 64).to_le_bytes();
    let (a, b) = (bytes(o[0], o[1]), bytes(o[2], o[3]));
    let w = |v: &[u8; 16], i: usize| i16::from_le_bytes([v[2 * i], v[2 * i + 1]]);
    let words = |f: &dyn Fn(usize) -> i16| -> [u8; 16] {
        let mut r = [0; 16];
        for i in 0..8 {
            r[2 * i..2 * i + 2].copy_from_slice(&f(i).to_le_bytes());
        }
        r
    };
    let mut ret = 0;
    let r = match op {
        0..=3 => aes(op, a, b),
        4 => mix(b, [14, 11, 13, 9]),
        5 => {
            let s = &boxes().0;
            let sub = |i: usize| -> u32 { u32::from_le_bytes(std::array::from_fn(|j| s[b[i + j] as usize])) };
            let (x1, x3) = (sub(4), sub(12));
            let v = [x1, x1.rotate_right(8) ^ imm, x3, x3.rotate_right(8) ^ imm];
            std::array::from_fn(|i| v[i / 4].to_le_bytes()[i % 4])
        }
        6 => {
            let (p, q) = (o[(imm & 1) as usize], o[2 + (imm >> 4 & 1) as usize]);
            (0..64).filter(|i| q >> i & 1 != 0).fold(0u128, |r, i| r ^ (p as u128) << i).to_le_bytes()
        }
        7 => {
            let (i, j) = ((imm >> 2 & 1) as usize * 4, (imm & 3) as usize * 4);
            words(&|k| (0..4).map(|l| a[i + k + l].abs_diff(b[j + l]) as i16).sum())
        }
        8 => {
            let i = (0..8).min_by_key(|&i| (w(&b, i) as u16, i)).unwrap();
            (w(&b, i) as u16 as u128 | (i as u128) << 16).to_le_bytes()
        }
        9 | 10 => words(&|i| {
            let v = if i < 4 { &a } else { &b };
            let (p, q) = (w(v, i % 4 * 2), w(v, i % 4 * 2 + 1));
            if op == 9 {
                p.saturating_add(q)
            } else {
                p.saturating_sub(q)
            }
        }),
        11 | 12 => crate::fp::dot(op == 12, a, b, imm),
        13 | 14 => {
            let (i, m, f) = strings(a, b, imm, if op == 14 { Some((x, y)) } else { None });
            ret = (f as i64) << 32 | i as i64;
            m
        }
        15 => {
            let (mut m, mut k) = (y as u64, 0);
            while m != 0 {
                ret |= (x >> k & 1) << m.trailing_zeros();
                m &= m - 1;
                k += 1;
            }
            return ret;
        }
        _ => {
            let (mut m, mut k) = (y as u64, 0);
            while m != 0 {
                ret |= (x >> m.trailing_zeros() & 1) << k;
                m &= m - 1;
                k += 1;
            }
            return ret;
        }
    };
    let r = u128::from_le_bytes(r);
    (o[0], o[1]) = (r as u64, (r >> 64) as u64);
    ret
}
