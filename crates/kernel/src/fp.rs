//! Exact SSE arithmetic: rounding modes, exception flags and NaN payloads. Translated code uses wasm's
//! own instructions and only comes here for special results (infinite, NaN, tiny), or for all if the
//! program changed MXCSR (`Cpu::slow`, `Cpu::limit`). The inexact flag isn't tracked while rounding to
//! nearest.

use crate::cpu::cpu;
use core::arch::wasm32::*;

const INVALID: u32 = 1;
const DENORMAL: u32 = 2;
const ZERO: u32 = 4;
const OVERFLOW: u32 = 8;
const UNDERFLOW: u32 = 16;
const INEXACT: u32 = 32;

/// Operation numbers, shared with `lift/src/gen.rs`.
mod op {
    pub const ADD: u32 = 0;
    pub const SUB: u32 = 1;
    pub const MUL: u32 = 2;
    pub const DIV: u32 = 3;
    pub const SQRT: u32 = 4;
    /// Even elements subtract.
    pub const ADDSUB: u32 = 5;
    /// Comparisons: flags only. The first kind signals on any NaN, the other on signalling ones.
    pub const ORDER: u32 = 6;
    pub const QUIET: u32 = 7;
    /// To integers, rounding by the mode in the next byte, or 4 for the current one.
    pub const ROUND: u32 = 8;
}

#[derive(Clone, Copy)]
struct Format {
    frac: u32,
    bias: i32,
}
const DOUBLE: Format = Format { frac: 52, bias: 1023 };
const SINGLE: Format = Format { frac: 23, bias: 127 };

#[derive(Clone, Copy)]
enum Num {
    Nan(bool, u64, bool),
    Inf(bool),
    Zero(bool),
    /// m / 2^63 * 2^e, the top bit of m being set.
    Fin(bool, i32, u64),
}
use Num::*;

struct Unit {
    /// 0 nearest, 1 down, 2 up, 3 towards zero
    rc: u32,
    flags: u32,
    masks: u32,
}

impl Unit {
    fn new() -> Unit {
        let m = cpu().mxcsr;
        Unit { rc: m >> 13 & 3, flags: 0, masks: m >> 7 & 63 }
    }
    fn done(self) {
        if self.flags != 0 {
            let c = cpu();
            c.mxcsr |= self.flags;
            if self.flags & !self.masks != 0 {
                trap(self.flags & !self.masks);
            }
        }
    }

    fn open(&mut self, f: Format, x: u64) -> Num {
        let w = 63 - f.frac;
        let neg = x >> (if f.frac == 52 { 63 } else { 31 }) & 1 != 0;
        let e = (x >> f.frac) as i32 & (2 * f.bias + 1);
        let m = x << w << 1 >> 1;
        // m: the fraction, its top bit at 62
        if e == 2 * f.bias + 1 {
            return if m == 0 { Inf(neg) } else { Nan(neg, m | 1 << 62, m >> 62 == 0) };
        }
        if e == 0 {
            if m == 0 {
                return Zero(neg);
            }
            self.flags |= DENORMAL;
            let z = m.leading_zeros();
            return Fin(neg, 1 - f.bias - z as i32, m << z);
        }
        Fin(neg, e - f.bias, m | 1 << 63)
    }

    fn bits(f: Format, neg: bool, e: i32, frac: u64) -> u64 {
        (neg as u64) << (if f.frac == 52 { 63 } else { 31 }) | (e as u64) << f.frac | frac
    }
    fn nan(f: Format, neg: bool, m: u64) -> u64 {
        Self::bits(f, neg, 2 * f.bias + 1, m >> (63 - f.frac))
    }
    fn inf(f: Format, neg: bool) -> u64 {
        Self::bits(f, neg, 2 * f.bias + 1, 0)
    }
    fn invalid(&mut self, f: Format) -> u64 {
        self.flags = self.flags & !DENORMAL | INVALID;
        Self::nan(f, true, 1 << 62)
    }
    fn pass(&mut self, f: Format, l: &[Num]) -> Option<u64> {
        let mut r = None;
        for n in l {
            if let Nan(s, m, loud) = *n {
                if loud {
                    self.flags |= INVALID;
                }
                r = r.or(Some(Self::nan(f, s, m)));
            }
        }
        if r.is_some() {
            self.flags &= !DENORMAL;
        }
        r
    }

    fn up(&self, neg: bool, odd: bool, half: bool, rest: bool) -> bool {
        match self.rc {
            0 => half && (rest || odd),
            1 => neg && (half || rest),
            2 => !neg && (half || rest),
            _ => false,
        }
    }

    /// Rounds m / 2^127 * 2^e, plus a bit more if `more`.
    fn round(&mut self, f: Format, neg: bool, e: i32, m: u128, more: bool) -> u64 {
        let z = m.leading_zeros();
        let (m, e) = (m << z, e - z as i32);
        let cut = |s: &Self, n: i32| -> (u64, bool) {
            if n < 0 {
                return (s.up(neg, false, false, true) as u64, true);
            }
            let (q, r) = if n == 0 { (0, m) } else { ((m >> (128 - n)) as u64, m << n) };
            let (half, rest) = (r >> 127 != 0, r << 1 != 0 || more);
            (q + s.up(neg, q & 1 != 0, half, rest) as u64, half || rest)
        };
        let p = f.frac as i32 + 1;
        let be = e + f.bias;
        if be < 1 {
            let (q, inexact) = cut(self, p - 1 + be);
            // Whether it is tiny is decided after rounding with all bits.
            let tiny = be < 0 || cut(self, p).0 >> p == 0;
            if tiny && (inexact || self.masks & UNDERFLOW == 0) {
                self.flags |= UNDERFLOW;
            }
            if inexact {
                self.flags |= INEXACT;
            }
            return Self::bits(f, neg, 0, 0) | q;
        }
        let (mut q, inexact) = cut(self, p);
        let mut be = be;
        if q >> p != 0 {
            q >>= 1;
            be += 1;
        }
        if inexact {
            self.flags |= INEXACT;
        }
        if be > 2 * f.bias {
            self.flags |= OVERFLOW | INEXACT;
            let away = match self.rc {
                0 => true,
                1 => neg,
                2 => !neg,
                _ => false,
            };
            return Self::inf(f, neg) - !away as u64;
        }
        Self::bits(f, neg, be, q & ((1 << f.frac) - 1))
    }

    /// Sum of two numbers in the form that `round` takes; the top two bits of the mantissas must be
    /// free.
    fn sum(&mut self, f: Format, a: (bool, i32, u128), b: (bool, i32, u128)) -> u64 {
        let (a, b) = if (a.1, a.2) >= (b.1, b.2) { (a, b) } else { (b, a) };
        let d = (a.1 - b.1) as u32;
        let (bm, more) = if d > 127 { (0, true) } else { (b.2 >> d, b.2 & ((1 << d) - 1) != 0) };
        let m = if a.0 == b.0 { a.2 + bm } else { a.2 - bm - more as u128 };
        if m == 0 && !more {
            return Self::bits(f, self.rc == 1, 0, 0);
        }
        self.round(f, a.0, a.1, m, more)
    }

    fn add(&mut self, f: Format, x: u64, y: u64, minus: bool) -> u64 {
        let (a, b) = (self.open(f, x), self.open(f, y));
        if let Some(r) = self.pass(f, &[a, b]) {
            return r;
        }
        match (a, b) {
            (Inf(s), Inf(t)) if s != t ^ minus => self.invalid(f),
            (Inf(s), _) => Self::inf(f, s),
            (_, Inf(t)) => Self::inf(f, t ^ minus),
            (Zero(s), Zero(t)) => Self::bits(f, if s == t ^ minus { s } else { self.rc == 1 }, 0, 0),
            (Zero(_), _) => y ^ Self::bits(f, minus, 0, 0),
            (_, Zero(_)) => x,
            (Fin(s, e, m), Fin(t, g, n)) => self.sum(f, (s, e + 2, (m as u128) << 62), (t ^ minus, g + 2, (n as u128) << 62)),
            _ => 0,
        }
    }
    fn mul(&mut self, f: Format, x: u64, y: u64) -> u64 {
        let (a, b) = (self.open(f, x), self.open(f, y));
        if let Some(r) = self.pass(f, &[a, b]) {
            return r;
        }
        match (a, b) {
            (Inf(_), Zero(_)) | (Zero(_), Inf(_)) => self.invalid(f),
            (Inf(s), Inf(t) | Fin(t, ..)) | (Fin(s, ..), Inf(t)) => Self::inf(f, s ^ t),
            (Fin(s, e, m), Fin(t, g, n)) => self.round(f, s ^ t, e + g + 1, m as u128 * n as u128, false),
            (Zero(s), Zero(t) | Fin(t, ..)) | (Fin(s, ..), Zero(t)) => Self::bits(f, s ^ t, 0, 0),
            _ => 0,
        }
    }
    fn div(&mut self, f: Format, x: u64, y: u64) -> u64 {
        let (a, b) = (self.open(f, x), self.open(f, y));
        if let Some(r) = self.pass(f, &[a, b]) {
            return r;
        }
        match (a, b) {
            (Inf(_), Inf(_)) | (Zero(_), Zero(_)) => self.invalid(f),
            (Inf(s), Zero(t) | Fin(t, ..)) => Self::inf(f, s ^ t),
            (Zero(s), Inf(t) | Fin(t, ..)) | (Fin(s, ..), Inf(t)) => Self::bits(f, s ^ t, 0, 0),
            (Fin(s, ..), Zero(t)) => {
                self.flags = self.flags & !DENORMAL | ZERO;
                Self::inf(f, s ^ t)
            }
            (Fin(s, e, m), Fin(t, g, n)) => {
                let m = (m as u128) << 63;
                self.round(f, s ^ t, e - g + 64, m / n as u128, m % n as u128 != 0)
            }
            _ => 0,
        }
    }
    fn sqrt(&mut self, f: Format, x: u64) -> u64 {
        let a = self.open(f, x);
        if let Some(r) = self.pass(f, &[a]) {
            return r;
        }
        match a {
            Zero(_) | Inf(false) => x,
            Fin(false, e, m) => {
                let k = 63 + (e & 1);
                let m = (m as u128) << k;
                let r = m.isqrt();
                self.round(f, false, (e - 63 - k) / 2 + 127, r, r * r != m)
            }
            _ => self.invalid(f),
        }
    }
    /// a * b + c, or with minus signs.
    fn fma(&mut self, f: Format, x: [u64; 3], minus: bool, less: bool) -> u64 {
        let (a, b, c) = (self.open(f, x[0]), self.open(f, x[1]), self.open(f, x[2]));
        if let Some(r) = self.pass(f, &[a, b, c]) {
            return r;
        }
        let c = match c {
            Inf(s) => Inf(s ^ less),
            Zero(s) => Zero(s ^ less),
            Fin(s, e, m) => Fin(s ^ less, e, m),
            n => n,
        };
        let sign = |n| match n {
            Nan(s, ..) | Inf(s) | Zero(s) | Fin(s, ..) => s,
        };
        let s = sign(a) ^ sign(b) ^ minus;
        match (a, b, c) {
            (Inf(_), Zero(_), _) | (Zero(_), Inf(_), _) => self.invalid(f),
            (Inf(_), _, Inf(t)) | (_, Inf(_), Inf(t)) if s != t => self.invalid(f),
            (Inf(_), ..) | (_, Inf(_), _) => Self::inf(f, s),
            (_, _, Inf(t)) => Self::inf(f, t),
            (Zero(_), ..) | (_, Zero(_), _) => match c {
                Zero(t) => Self::bits(f, if s == t { s } else { self.rc == 1 }, 0, 0),
                _ => x[2] ^ Self::bits(f, less, 0, 0),
            },
            (Fin(_, e, m), Fin(_, g, n), _) => {
                let p = (s, e + g + 3, (m as u128 * n as u128) >> 2);
                match c {
                    Fin(t, h, o) => {
                        // Normalise so that the exponents tell which is larger.
                        let z = p.2.leading_zeros() - 2;
                        self.sum(f, (p.0, p.1 - z as i32, p.2 << z), (t, h + 2, (o as u128) << 62))
                    }
                    _ => self.round(f, s, p.1, p.2, false),
                }
            }
            _ => 0,
        }
    }

    fn convert(&mut self, from: Format, to: Format, x: u64) -> u64 {
        let a = self.open(from, x);
        if let Some(r) = self.pass(to, &[a]) {
            return r;
        }
        match a {
            Inf(s) => Self::inf(to, s),
            Zero(s) => Self::bits(to, s, 0, 0),
            Fin(s, e, m) => self.round(to, s, e, (m as u128) << 64, false),
            _ => 0,
        }
    }
    fn from_int(&mut self, to: Format, x: i64) -> u64 {
        if x == 0 {
            return 0;
        }
        self.round(to, x < 0, 63, (x.unsigned_abs() as u128) << 64, false)
    }
    /// As an integer, and whether that is exact.
    fn whole(&self, neg: bool, e: i32, m: u64) -> (u128, bool) {
        if e > 65 {
            return (1 << 66, false);
        }
        // The point is behind bit 127 - e.
        let v = (m as u128) << 64;
        let (q, r) = match e {
            0.. => (v >> (127 - e), v << (e + 1)),
            -1 => (0, v),
            _ => (0, 1),
        };
        let (half, rest) = (r >> 127 != 0, r << 1 != 0);
        (q + self.up(neg, q & 1 != 0, half, rest) as u128, !half && !rest)
    }
    fn to_int(&mut self, f: Format, x: u64, wide: bool) -> i64 {
        let min = if wide { i64::MIN } else { i32::MIN as i64 };
        let was = self.flags;
        let r = match self.open(f, x) {
            Zero(_) => return 0,
            Fin(s, e, m) => {
                let (q, exact) = self.whole(s, e, m);
                let top = min.unsigned_abs() as u128;
                if q < top || s && q == top {
                    self.flags = was | if exact { 0 } else { INEXACT };
                    return if s { (q as i64).wrapping_neg() } else { q as i64 };
                }
                min
            }
            _ => min,
        };
        self.flags = was | INVALID;
        r
    }
    fn round_int(&mut self, f: Format, x: u64, quiet: bool) -> u64 {
        let was = self.flags;
        let a = self.open(f, x);
        self.flags = was;
        if let Some(r) = self.pass(f, &[a]) {
            return r;
        }
        let Fin(s, e, m) = a else { return x };
        if e >= f.frac as i32 {
            return x;
        }
        let (q, exact) = self.whole(s, e, m);
        if !exact && !quiet {
            self.flags |= INEXACT;
        }
        if q == 0 {
            return Self::bits(f, s, 0, 0);
        }
        self.round(f, s, 127, q, false)
    }

    fn arith(&mut self, f: Format, op: u32, a: u64, b: u64, lane: usize) -> u64 {
        match op & 255 {
            op::ADD => self.add(f, a, b, false),
            op::SUB => self.add(f, a, b, true),
            op::ADDSUB => self.add(f, a, b, lane & 1 == 0),
            op::MUL => self.mul(f, a, b),
            op::DIV => self.div(f, a, b),
            op::SQRT => self.sqrt(f, b),
            o @ (op::ORDER | op::QUIET) => {
                let (x, y) = (self.open(f, a), self.open(f, b));
                if self.pass(f, &[x, y]).is_some() && o == op::ORDER {
                    self.flags |= INVALID;
                }
                a
            }
            op::ROUND => {
                let (rc, how) = (self.rc, op >> 8);
                if how & 4 == 0 {
                    self.rc = how & 3;
                }
                let r = self.round_int(f, b, how & 8 != 0);
                self.rc = rc;
                r
            }
            _ => unreachable!(),
        }
    }
}

/// Raises a trap that arrives as `SIGFPE`.
#[cold]
pub(crate) fn trap(flags: u32) -> ! {
    // FLTINV, FLTDIV, FLTOVF, FLTUND, FLTRES; only one is reported.
    let code = [(INVALID, 7), (ZERO, 3), (OVERFLOW, 4), (DENORMAL | UNDERFLOW, 5), (INEXACT, 6)];
    crate::cpu::arithmetic(code.iter().find(|c| c.0 & flags != 0).map_or(7, |c| c.1))
}

fn quiet64(x: f64) -> bool {
    x.is_nan() && x.to_bits() >> 51 & 1 != 0
}
fn quiet32(x: f32) -> bool {
    x.is_nan() && x.to_bits() >> 22 & 1 != 0
}

/// `r` is wasm's result for `a` and `b`.
#[no_mangle]
pub extern "C" fn fp64(op: u32, a: f64, b: f64, r: f64) -> f64 {
    let c = cpu();
    if c.slow == [0; 2] {
        match op {
            op::MUL if a == 0.0 && b.is_finite() || b == 0.0 && a.is_finite() => return r,
            op::DIV if a == 0.0 && b != 0.0 && !b.is_nan() => return r,
            op::ADD | op::SUB | op::MUL | op::DIV => {
                if quiet64(a) && (!b.is_nan() || quiet64(b)) {
                    return a;
                }
                if quiet64(b) && !a.is_nan() {
                    return b;
                }
                if !r.is_nan() && (a.is_infinite() || b.is_infinite()) {
                    return r;
                }
            }
            _ => {}
        }
    }
    let mut u = Unit::new();
    let r = u.arith(DOUBLE, op, a.to_bits(), b.to_bits(), 0);
    u.done();
    f64::from_bits(r)
}

#[no_mangle]
pub extern "C" fn fp32(op: u32, a: f32, b: f32, r: f32) -> f32 {
    let c = cpu();
    if c.slow == [0; 2] {
        match op {
            op::MUL if a == 0.0 && b.is_finite() || b == 0.0 && a.is_finite() => return r,
            op::DIV if a == 0.0 && b != 0.0 && !b.is_nan() => return r,
            op::ADD | op::SUB | op::MUL | op::DIV => {
                if quiet32(a) && (!b.is_nan() || quiet32(b)) {
                    return a;
                }
                if quiet32(b) && !a.is_nan() {
                    return b;
                }
                if !r.is_nan() && (a.is_infinite() || b.is_infinite()) {
                    return r;
                }
            }
            _ => {}
        }
    }
    let mut u = Unit::new();
    let r = u.arith(SINGLE, op, a.to_bits() as u64, b.to_bits() as u64, 0);
    u.done();
    f32::from_bits(r as u32)
}

#[no_mangle]
#[allow(improper_ctypes_definitions)]
pub extern "C" fn fpv64(op: u32, a: v128, b: v128, r: v128) -> v128 {
    if cpu().slow == [0; 2] && matches!(op, op::MUL | op::DIV) {
        let zero = f64x2_eq(a, f64x2_splat(0.0));
        let zero = if op == op::MUL { v128_or(zero, f64x2_eq(b, f64x2_splat(0.0))) } else { zero };
        let size = f64x2_abs(r);
        let good = v128_and(f64x2_lt(size, f64x2_splat(f64::INFINITY)), v128_or(f64x2_gt(size, f64x2_splat(f64::MIN_POSITIVE)), zero));
        if i64x2_all_true(good) {
            return r;
        }
    }
    let mut u = Unit::new();
    let l = |v: v128| [u64x2_extract_lane::<0>(v), u64x2_extract_lane::<1>(v)];
    let (x, y) = (l(a), l(b));
    let r = [0, 1].map(|i| u.arith(DOUBLE, op, x[i], y[i], i));
    u.done();
    u64x2(r[0], r[1])
}

#[no_mangle]
#[allow(improper_ctypes_definitions)]
pub extern "C" fn fpv32(op: u32, a: v128, b: v128, r: v128) -> v128 {
    if cpu().slow == [0; 2] && matches!(op, op::MUL | op::DIV) {
        let zero = f32x4_eq(a, f32x4_splat(0.0));
        let zero = if op == op::MUL { v128_or(zero, f32x4_eq(b, f32x4_splat(0.0))) } else { zero };
        let size = f32x4_abs(r);
        let good = v128_and(f32x4_lt(size, f32x4_splat(f32::INFINITY)), v128_or(f32x4_gt(size, f32x4_splat(f32::MIN_POSITIVE)), zero));
        if i32x4_all_true(good) {
            return r;
        }
    }
    let mut u = Unit::new();
    let l = |v: v128| [u32x4_extract_lane::<0>(v), u32x4_extract_lane::<1>(v), u32x4_extract_lane::<2>(v), u32x4_extract_lane::<3>(v)];
    let (x, y) = (l(a), l(b));
    let r = [0, 1, 2, 3].map(|i| u.arith(SINGLE, op, x[i] as u64, y[i] as u64, i) as u32);
    u.done();
    u32x4(r[0], r[1], r[2], r[3])
}

/// Conversions on raw bits. Bit 0: double (else single). Bits 1 to 3: 0 to the other format, 1 from an
/// integer, 2 to a 32-bit one, 3 to 64 bits; 4 and 5 the same in the current rounding mode.
#[no_mangle]
pub extern "C" fn fpcv(op: u32, x: i64) -> i64 {
    let mut u = Unit::new();
    let (f, g) = if op & 1 != 0 { (DOUBLE, SINGLE) } else { (SINGLE, DOUBLE) };
    let r = match op >> 1 {
        0 => u.convert(f, g, x as u64) as i64,
        1 => u.from_int(f, x) as i64,
        k => {
            if k < 4 {
                u.rc = 3;
            }
            u.to_int(f, x as u64, k & 1 != 0)
        }
    };
    u.done();
    r
}

/// The exact part of `fmadd` and `fmaddf`. Bit 0 of `how`: minus the product, bit 1: minus c.
pub fn fma(x: [f64; 3], how: u32) -> f64 {
    let mut u = Unit::new();
    let r = u.fma(DOUBLE, x.map(f64::to_bits), how & 1 != 0, how & 2 != 0);
    u.done();
    f64::from_bits(r)
}
pub fn fmaf(x: [f32; 3], how: u32) -> f32 {
    let mut u = Unit::new();
    let r = u.fma(SINGLE, x.map(|x| x.to_bits() as u64), how & 1 != 0, how & 2 != 0);
    u.done();
    f32::from_bits(r as u32)
}

/// `dpps` and `dppd`.
pub fn dot(wide: bool, a: [u8; 16], b: [u8; 16], imm: u32) -> [u8; 16] {
    let mut u = Unit::new();
    let f = if wide { DOUBLE } else { SINGLE };
    let (n, size) = if wide { (2, 8) } else { (4, 4) };
    let l = |v: &[u8; 16], i: usize| (0..size).fold(0u64, |r, k| r | (v[i * size + k] as u64) << (8 * k));
    let mut p = [0u64; 4];
    for i in 0..n {
        if imm >> (4 + i) & 1 != 0 {
            p[i] = u.mul(f, l(&a, i), l(&b, i));
        }
    }
    let mut s = u.add(f, p[0], p[1], false);
    if !wide {
        let t = u.add(f, p[2], p[3], false);
        s = u.add(f, s, t, false);
    }
    u.done();
    std::array::from_fn(|i| if imm >> (i / size) & 1 != 0 { (s >> (8 * (i % size))) as u8 } else { 0 })
}

/// Sets MXCSR and the state derived from it.
#[no_mangle]
pub extern "C" fn set_mxcsr(v: u32) {
    let c = cpu();
    c.mxcsr = v & 0xffff;
    // Not round-to-nearest, or inexact is unmasked.
    let slow = v >> 13 & 3 != 0 || v & (INEXACT | DENORMAL) << 7 != (INEXACT | DENORMAL) << 7;
    c.slow = [if slow { !0 } else { 0 }; 2];
    c.limit = if slow { f64::NAN } else { f64::INFINITY };
    c.limitf = if slow { f32::NAN } else { f32::INFINITY };
}
