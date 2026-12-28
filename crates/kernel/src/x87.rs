//! 80-bit floating point in software.

use crate::cpu::cpu;
use crate::wide::Wide;

/// Exceptions, as in the status word. `DENORMAL` is not tracked.
const INVALID: u16 = 1;
const ZERODIVIDE: u16 = 4;
const OVERFLOW: u16 = 8;
const UNDERFLOW: u16 = 16;
const INEXACT: u16 = 32;
static mut RAISED: u16 = 0;
static mut BITS: u32 = 64;
fn raise(e: u16) {
    unsafe { RAISED |= e }
}
fn invalid() -> F80 {
    raise(INVALID);
    NAN
}

/// Sign and exponent, and the mantissa with its explicit leading one.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct F80 {
    pub m: u64,
    pub se: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Fpu {
    st: [F80; 8],
    top: u32,
    cw: u16,
    /// Condition codes and exceptions only; `top` is added when read.
    sw: u16,
    used: u8,
}

// MMX instructions are translated inline: see `lift/src/mmx.rs`.
const _: () = assert!(size_of::<F80>() == 16 && core::mem::offset_of!(Fpu, top) == 128 && core::mem::offset_of!(Fpu, used) == 136);

const BIAS: i32 = 16383;
const NAN: F80 = F80 { m: 0xc000_0000_0000_0000, se: 0xffff };
pub const ZERO: F80 = F80 { m: 0, se: 0 };
const ONE: F80 = F80 { m: 1 << 63, se: 16383 };

impl Fpu {
    pub const fn new() -> Fpu {
        Fpu { st: [ZERO; 8], top: 0, cw: 0x37f, sw: 0, used: 0 }
    }
    fn i(&self, n: u32) -> usize {
        ((self.top + n) & 7) as usize
    }
    fn get(&self, n: u32) -> F80 {
        self.st[self.i(n)]
    }
    fn set(&mut self, n: u32, v: F80) {
        let i = self.i(n);
        self.st[i] = v;
        self.used |= 1 << i;
    }
    fn push(&mut self, v: F80) {
        self.top = (self.top + 7) & 7;
        self.set(0, v);
    }
    fn pop(&mut self) {
        self.used &= !(1 << self.i(0));
        self.top = (self.top + 1) & 7;
    }
    fn status(&self) -> u16 {
        let e = self.sw & !self.cw & 0x3f != 0;
        self.sw & 0x477f | (e as u16) << 7 | (e as u16) << 15 | (self.top as u16) << 11
    }
    fn precision(&self) -> u32 {
        [24, 64, 53, 64][self.cw as usize >> 8 & 3]
    }
    fn rc(&self) -> u32 {
        (self.cw >> 10 & 3) as u32
    }
    fn cc(&mut self, c3: bool, c2: bool, c1: bool, c0: bool) {
        self.sw = self.sw & !0x4700 | (c3 as u16) << 14 | (c2 as u16) << 10 | (c1 as u16) << 9 | (c0 as u16) << 8;
    }
}

impl F80 {
    pub fn neg(self) -> bool {
        self.se >> 15 != 0
    }
    fn exp(self) -> i32 {
        (self.se & 0x7fff) as i32
    }
    fn nan(self) -> bool {
        self.exp() == 0x7fff && self.m << 1 != 0
    }
    fn inf(self) -> bool {
        self.exp() == 0x7fff && self.m << 1 == 0
    }
    fn zero(self) -> bool {
        self.m == 0
    }
    fn negate(self) -> F80 {
        F80 { se: self.se ^ 0x8000, ..self }
    }
    fn loud(self) -> bool {
        self.nan() && self.m >> 62 & 1 == 0
    }
    fn quiet(self) -> F80 {
        F80 { m: self.m | 0xc000_0000_0000_0000, ..self }
    }

    /// Rounds a sign, a 128-bit mantissa and the exponent of its top bit. `sticky`: something nonzero
    /// was already lost.
    pub fn round(neg: bool, mut e: i32, mut m: u128, sticky: bool, rc: u32) -> F80 {
        let s = (neg as u16) << 15;
        if m == 0 {
            return F80 { m: 0, se: s };
        }
        let z = m.leading_zeros();
        m <<= z;
        e -= z as i32;
        let bits = unsafe { BITS } as i32;
        // The upper `n` bits, rounded, and whether that is inexact.
        let cut = |n: i32| -> (u128, bool) {
            let (q, rest) = match n {
                ..0 => (0, 1),
                0 => (0, m),
                _ => (m >> (128 - n), m << n),
            };
            let (half, more) = (rest >> 127 != 0, rest << 1 != 0 || sticky || n < 0);
            let up = match rc {
                0 => half && (more || q & 1 != 0),
                1 => neg && (half || more),
                2 => !neg && (half || more),
                _ => false,
            };
            (q + up as u128, half || more)
        };
        // e: unbiased exponent of the top bit; biased it must be at least 1
        let mut be = e + BIAS;
        if be < 1 {
            // Tininess is detected after rounding with unbounded exponent.
            let tiny = be < 0 || cut(bits).0 >> bits == 0;
            let (q, inexact) = cut(bits - 1 + be);
            raise(if inexact { INEXACT | if tiny { UNDERFLOW } else { 0 } } else { 0 });
            let hi = (q << (64 - bits)) as u64;
            return F80 { m: hi, se: s | (hi >> 63) as u16 };
        }
        let (mut q, inexact) = cut(bits);
        if q >> bits != 0 {
            q >>= 1;
            be += 1;
        }
        raise(if inexact { INEXACT } else { 0 });
        if be >= 0x7fff {
            raise(OVERFLOW | INEXACT);
            if rc == 3 || rc == 1 && !neg || rc == 2 && neg {
                return F80 { m: (((1u128 << bits) - 1) << (64 - bits)) as u64, se: s | 0x7ffe };
            }
            return F80 { m: 1 << 63, se: s | 0x7fff };
        }
        F80 { m: (q << (64 - bits)) as u64, se: s | be as u16 }
    }

    pub fn parts(self) -> (i32, u64) {
        let z = self.m.leading_zeros() as i32;
        (self.exp().max(1) - BIAS - z, self.m << z)
    }

    pub fn from_f64(x: f64) -> F80 {
        let b = x.to_bits();
        let (s, e, f) = ((b >> 63) as u16, (b >> 52 & 0x7ff) as i32, b << 12 >> 1);
        let se = |e: i32| s << 15 | e as u16;
        match e {
            0x7ff => F80 { m: 1 << 63 | f, se: se(0x7fff) },
            0 if f == 0 => F80 { m: 0, se: se(0) },
            0 => {
                let z = f.leading_zeros() as i32;
                F80 { m: f << z, se: se(BIAS - 1022 - z) }
            }
            _ => F80 { m: 1 << 63 | f, se: se(e - 1023 + BIAS) },
        }
    }
    /// Rounds to `bits` of mantissa with exponents of an IEEE format; returns its fields.
    fn narrow(self, bits: u32, bias: i32, rc: u32) -> (u64, u64) {
        let max = 2 * bias as u64 + 1;
        if self.exp() == 0x7fff {
            if self.loud() {
                raise(INVALID);
            }
            return (max, if self.m << 1 == 0 { 0 } else { (self.m << 1 >> (64 - bits)) | 1 << (bits - 1) });
        }
        if self.m == 0 {
            return (0, 0);
        }
        let (e, m) = self.parts();
        let mut be = e + bias;
        // Keep `bits` + 1 (the leading one), fewer for subnormal results.
        let mut drop = 63 - bits as i32;
        if be < 1 {
            drop += 1 - be;
            be = 0;
        }
        let m = m as u128;
        let (mut hi, rest, half) = if drop >= 66 { (0u64, 1u128, 2u128) } else { ((m >> drop) as u64, m & ((1 << drop) - 1), 1u128 << (drop - 1)) };
        let up = |odd: bool, rest: u128, half: u128| match rc {
            0 => rest > half || rest == half && odd,
            1 => self.neg() && rest != 0,
            2 => !self.neg() && rest != 0,
            _ => false,
        };
        if rest != 0 {
            raise(INEXACT);
            // Tiny, unless rounding with all bits makes it the smallest normal number.
            let (low, h) = (m & ((1 << (63 - bits)) - 1), 1u128 << (62 - bits));
            if e + bias < 0 || e + bias == 0 && !(m >> (63 - bits) == (2 << bits) - 1 && up(true, low, h)) {
                raise(UNDERFLOW);
            }
        }
        hi += up(hi & 1 != 0, rest, half) as u64;
        if hi >> (bits + 1) != 0 {
            hi >>= 1;
            be += 1;
        }
        if be == 0 && hi >> bits != 0 {
            be = 1;
        }
        if e + bias > 0 && be as u64 >= max {
            raise(OVERFLOW | INEXACT);
            return if rc == 3 || rc == 1 && !self.neg() || rc == 2 && self.neg() { (max - 1, (1 << bits) - 1) } else { (max, 0) };
        }
        (be as u64, hi & ((1 << bits) - 1))
    }
    pub fn to_f64(self, rc: u32) -> f64 {
        let (e, m) = self.narrow(52, 1023, rc);
        f64::from_bits((self.neg() as u64) << 63 | e << 52 | m)
    }
    fn to_f32(self, rc: u32) -> f32 {
        let (e, m) = self.narrow(23, 127, rc);
        f32::from_bits((self.neg() as u32) << 31 | (e << 23 | m) as u32)
    }
    fn from_i64(x: i64) -> F80 {
        if x == 0 {
            return ZERO;
        }
        let a = x.unsigned_abs();
        let z = a.leading_zeros();
        F80 { m: a << z, se: ((x < 0) as u16) << 15 | (BIAS + 63 - z as i32) as u16 }
    }
    /// Rounds to an integer; `None` if out of range.
    fn to_i64(self, rc: u32) -> Option<i64> {
        if self.exp() == 0x7fff {
            return None;
        }
        let r = self.to_integral(rc);
        if r.m == 0 {
            return Some(0);
        }
        let (e, m) = r.parts();
        if e > 63 || e == 63 && !(r.neg() && m == 1 << 63) {
            return None;
        }
        let v = m >> (63 - e);
        Some(if r.neg() { (v as i64).wrapping_neg() } else { v as i64 })
    }
    fn to_integral(self, rc: u32) -> F80 {
        if self.m == 0 || self.exp() == 0x7fff {
            return self;
        }
        let (e, m) = self.parts();
        if e >= 63 {
            return self;
        }
        let neg = self.neg();
        let s = (neg as u16) << 15;
        let (int, rest, half) = if e < -1 { (0u64, 1u128, 2u128) } else { ((m as u128 >> (63 - e)) as u64, m as u128 & ((1 << (63 - e)) - 1), 1u128 << (62 - e)) };
        let up = match rc {
            0 => rest > half || rest == half && int & 1 != 0,
            1 => neg && rest != 0,
            2 => !neg && rest != 0,
            _ => false,
        };
        if rest != 0 {
            raise(INEXACT);
        }
        let v = int + up as u64;
        if v == 0 {
            return F80 { m: 0, se: s };
        }
        let z = v.leading_zeros();
        F80 { m: v << z, se: s | (BIAS + 63 - z as i32) as u16 }
    }

    fn nans(a: F80, b: F80) -> F80 {
        if a.loud() || b.loud() {
            raise(INVALID);
        }
        match (a.nan(), b.nan()) {
            (true, true) if a.loud() != b.loud() => if a.loud() { b } else { a },
            (true, true) => (if a.m << 2 >= b.m << 2 { a } else { b }).quiet(),
            (true, _) => a.quiet(),
            _ => b.quiet(),
        }
    }

    pub fn add(a: F80, b: F80, rc: u32) -> F80 {
        if a.nan() || b.nan() {
            return F80::nans(a, b);
        }
        if a.inf() || b.inf() {
            return if a.inf() && b.inf() && a.neg() != b.neg() { invalid() } else if a.inf() { a } else { b };
        }
        if a.m == 0 && b.m == 0 {
            return if a.neg() == b.neg() { a } else { F80 { m: 0, se: ((rc == 1) as u16) << 15 } };
        }
        if a.m == 0 || b.m == 0 {
            let x = if a.m == 0 { b } else { a };
            let (e, m) = x.parts();
            return F80::round(x.neg(), e, (m as u128) << 64, false, rc);
        }
        let ((mut ea, mut ma), (mut eb, mut mb)) = (a.parts(), b.parts());
        let (mut na, mut nb) = (a.neg(), b.neg());
        if (eb, mb) > (ea, ma) {
            core::mem::swap(&mut ea, &mut eb);
            core::mem::swap(&mut ma, &mut mb);
            core::mem::swap(&mut na, &mut nb);
        }
        let d = (ea - eb) as u32;
        // One bit of headroom for the carry.
        let x = (ma as u128) << 63;
        let y0 = (mb as u128) << 63;
        let (y, lost) = if d >= 127 { (0, true) } else { (y0 >> d, y0 & ((1 << d) - 1) != 0) };
        let (r, sticky) = if na == nb { (x + y, lost) } else { (x - y - lost as u128, lost) };
        if r == 0 {
            return F80 { m: 0, se: ((rc == 1) as u16) << 15 };
        }
        // After a borrow the lost part is an excess: still nonzero, so `sticky` stands.
        F80::round(na, ea + 1, r, sticky, rc)
    }
    pub fn mul(a: F80, b: F80, rc: u32) -> F80 {
        let neg = a.neg() != b.neg();
        let s = (neg as u16) << 15;
        if a.nan() || b.nan() {
            return F80::nans(a, b);
        }
        if a.inf() || b.inf() {
            return if a.zero() || b.zero() { invalid() } else { F80 { m: 1 << 63, se: s | 0x7fff } };
        }
        if a.zero() || b.zero() {
            return F80 { m: 0, se: s };
        }
        let ((ea, ma), (eb, mb)) = (a.parts(), b.parts());
        F80::round(neg, ea + eb + 1, ma as u128 * mb as u128, false, rc)
    }
    pub fn div(a: F80, b: F80, rc: u32) -> F80 {
        let neg = a.neg() != b.neg();
        let s = (neg as u16) << 15;
        if a.nan() || b.nan() {
            return F80::nans(a, b);
        }
        if a.inf() || b.zero() {
            if a.inf() && b.inf() || a.zero() && b.zero() {
                return invalid();
            }
            if !a.inf() {
                raise(ZERODIVIDE);
            }
            return F80 { m: 1 << 63, se: s | 0x7fff };
        }
        if a.zero() || b.inf() {
            return F80 { m: 0, se: s };
        }
        let ((ea, ma), (eb, mb)) = (a.parts(), b.parts());
        // Quotient with 64 fraction bits, then 32 more.
        let n = (ma as u128) << 63;
        let (q1, r1) = (n / mb as u128, n % mb as u128);
        let n2 = r1 << 32;
        let (q2, r2) = (n2 / mb as u128, n2 % mb as u128);
        let q = q1 << 32 | q2;
        // q is ma/mb * 2^95
        F80::round(neg, ea - eb + 32, q, r2 != 0, rc)
    }
    fn sqrt(a: F80, rc: u32) -> F80 {
        if a.nan() {
            return F80::nans(a, a);
        }
        if a.zero() {
            return a;
        }
        if a.neg() {
            return invalid();
        }
        if a.inf() {
            return a;
        }
        let (e, m) = a.parts();
        // An even exponent and a radicand of 2^126..2^128, whose root has 64 bits.
        let (e, r) = if e & 1 == 0 { (e, (m as u128) << 63) } else { (e - 1, (m as u128) << 64) };
        let x = r.isqrt();
        let rem = r - x * x;
        // One more bit decides the rounding: is the remainder beyond x + 1/4?
        let half = rem > x;
        F80::round(false, e / 2 + 63, x << 1 | half as u128, rem != 0, rc)
    }

    fn cmp(a: F80, b: F80) -> Option<i32> {
        if a.nan() || b.nan() {
            return None;
        }
        if a.zero() && b.zero() {
            return Some(0);
        }
        let key = |x: F80| {
            let k = ((x.exp() as i128) << 64) | x.m as i128;
            if x.neg() {
                -k
            } else {
                k
            }
        };
        Some((key(a) > key(b)) as i32 - (key(a) < key(b)) as i32)
    }
}

unsafe fn load(fmt: u32, a: u32, st: &Fpu) -> F80 {
    match fmt {
        0 => {
            let x = (a as *const f32).read_unaligned();
            if x.is_nan() {
                // Converting it would hide that it was signalling.
                return F80 { m: 1 << 63 | (x.to_bits() as u64) << 41 >> 1, se: (x.to_bits() >> 31 << 15) as u16 | 0x7fff };
            }
            F80::from_f64(x as f64)
        }
        1 => F80::from_f64((a as *const f64).read_unaligned()),
        2 => F80 { m: (a as *const u64).read_unaligned(), se: ((a + 8) as *const u16).read_unaligned() },
        3 => F80::from_i64((a as *const i16).read_unaligned() as i64),
        4 => F80::from_i64((a as *const i32).read_unaligned() as i64),
        5 => F80::from_i64((a as *const i64).read_unaligned()),
        _ => st.get(a),
    }
}

unsafe fn store(fmt: u32, a: u32, v: F80, st: &mut Fpu, rc: u32) {
    match fmt {
        0 => (a as *mut f32).write_unaligned(v.to_f32(rc)),
        1 => (a as *mut f64).write_unaligned(v.to_f64(rc)),
        2 => {
            (a as *mut u64).write_unaligned(v.m);
            ((a + 8) as *mut u16).write_unaligned(v.se);
        }
        3..=5 => {
            let min = [i16::MIN as i64, i32::MIN as i64, i64::MIN][fmt as usize - 3];
            let x = v.to_i64(rc).filter(|x| (min..=!min).contains(x)).unwrap_or_else(|| {
                // Not inexact as well.
                RAISED = INVALID;
                min
            });
            match fmt {
                3 => (a as *mut i16).write_unaligned(x as i16),
                4 => (a as *mut i32).write_unaligned(x as i32),
                _ => (a as *mut i64).write_unaligned(x),
            }
        }
        _ => st.set(a, v),
    }
}

fn arith(op: u32, a: F80, b: F80, rc: u32) -> F80 {
    match op {
        0 => F80::add(a, b, rc),
        1 => F80::mul(a, b, rc),
        3 => F80::add(a, b.negate_num(), rc),
        4 => F80::add(b, a.negate_num(), rc),
        5 => F80::div(a, b, rc),
        _ => F80::div(b, a, rc),
    }
}

impl F80 {
    fn negate_num(self) -> F80 {
        if self.nan() {
            self
        } else {
            self.negate()
        }
    }
}

/// `fprem` and `fprem1`: exact, only shifted subtractions.
fn rem(a: F80, b: F80, nearest: bool) -> (F80, u64, bool) {
    if a.nan() || b.nan() {
        return (F80::nans(a, b), 0, false);
    }
    if a.inf() || b.zero() {
        return (invalid(), 0, false);
    }
    if a.zero() || b.inf() {
        return (a, 0, false);
    }
    let ((ea, ma), (mut eb, mb)) = (a.parts(), b.parts());
    let mut q = 0u64;
    let mut r = ma as u128;
    let mut d = ea - eb;
    if d < -1 {
        return (a, 0, false);
    }
    // Large reductions are partial, as on the CPU.
    let part = d >= 64;
    if part {
        let n = d & 31 | 32;
        eb += d - n;
        d = n;
    }
    if d >= 0 {
        for i in 0..=d {
            if i > 0 {
                r <<= 1;
            }
            q <<= 1;
            if r >= mb as u128 {
                r -= mb as u128;
                q |= 1;
            }
        }
    }
    // r * 2^(eb - 63), except when nothing was subtracted because a < b/1
    let e = if d >= 0 { eb } else { ea };
    let mut v = F80::round(a.neg(), e + 64, r, false, 0);
    if nearest && !part {
        // Is the remainder more than half of the divisor?
        let bb = F80 { se: b.se & 0x7fff, ..b };
        let twice = F80::add(F80 { se: v.se & 0x7fff, ..v }, F80 { se: v.se & 0x7fff, ..v }, 0);
        let c = F80::cmp(twice, bb).unwrap_or(0);
        if c > 0 || c == 0 && q & 1 != 0 {
            v = F80::add(v, F80 { se: bb.se | (!a.neg() as u16) << 15, ..bb }, 0);
            q += 1;
        }
    }
    if v.m == 0 {
        v.se = a.se & 0x8000;
    }
    (v, q, part)
}

const CONST: [F80; 7] = [
    ONE,
    F80 { m: 0xd49a784bcd1b8afe, se: 0x4000 },
    F80 { m: 0xb8aa3b295c17f0bc, se: 0x3fff },
    F80 { m: 0xc90fdaa22168c235, se: 0x4000 },
    F80 { m: 0x9a209a84fbcff799, se: 0x3ffd },
    F80 { m: 0xb17217f7d1cf79ac, se: 0x3ffe },
    ZERO,
];

/// Unmasked exceptions are raised by the next instruction.
fn pending(f: &Fpu) {
    let e = f.sw & !f.cw & 0x3f;
    if e != 0 {
        crate::fp::trap(e as u32);
    }
}

#[no_mangle]
pub unsafe extern "C" fn x87(op: u32, arg: u32) {
    if op == 1000 {
        return fxsave(arg);
    }
    if op == 1001 {
        return fxrstor(arg);
    }
    let f = &mut cpu().fpu;
    let rc = f.rc();
    let base = op & 255;
    if f.sw & !f.cw & 0x3f != 0 && !(96 + 18..96 + 25).contains(&base) {
        pending(f);
    }
    RAISED = 0;
    match base {
        0..=6 => {
            let mut v = load(base, arg, f);
            if base < 2 && v.loud() {
                raise(INVALID);
                v = v.quiet();
            }
            f.push(v);
        }
        8..=14 => {
            let v = f.get(0);
            store(base - 8, arg, v, f, rc);
        }
        16..=21 => {
            let v = f.get(0);
            store(base - 16, arg, v, f, 3);
        }
        40..=46 => {
            let v = load(base - 40, arg, f);
            compare(f, v, op & 1024 != 0);
        }
        24..=78 => {
            let v = load((base - 24) & 7, arg, f);
            BITS = f.precision();
            let r = arith((base - 24) >> 3, f.get(0), v, rc);
            f.set(0, r);
        }
        80..=86 => {
            BITS = f.precision();
            let r = arith(base - 80, f.get(arg), f.get(0), rc);
            f.set(arg, r);
        }
        88..=94 => {
            // Extra bits for directed rounding: whether the 64 were rounded up.
            let i = base as usize - 88;
            let v = CONST[i];
            let up = [None, Some(false), Some(true), Some(true), Some(true), Some(true), None][i];
            let v = match (up, rc) {
                (Some(true), 1 | 3) => F80 { m: v.m - 1, ..v },
                (Some(false), 2) => F80 { m: v.m + 1, ..v },
                _ => v,
            };
            f.push(v)
        }
        _ => misc(f, base - 96, arg),
    }
    BITS = 64;
    let f = &mut cpu().fpu;
    f.sw |= RAISED;
    if op & 256 != 0 {
        f.pop();
    }
    if op & 512 != 0 {
        f.pop();
        f.pop();
    }
}

/// `quiet`: only signalling NaNs are invalid.
fn compare(f: &mut Fpu, v: F80, quiet: bool) {
    let a = f.get(0);
    match F80::cmp(a, v) {
        None => {
            if !quiet || a.loud() || v.loud() {
                raise(INVALID);
            }
            f.cc(true, true, false, true)
        }
        Some(c) => f.cc(c == 0, false, false, c < 0),
    }
}

/// Bit 0 of `how`: pop, bit 1: quiet.
#[no_mangle]
pub extern "C" fn x87_flags(i: u32, how: u32) -> u32 {
    let f = &mut cpu().fpu;
    pending(f);
    let (a, b) = (f.get(0), f.get(i));
    let r = match F80::cmp(a, b) {
        None => {
            if how & 2 == 0 || a.loud() || b.loud() {
                f.sw |= INVALID;
            }
            7
        }
        Some(0) => 4,
        Some(c) => (c < 0) as u32,
    };
    if how & 1 != 0 {
        f.pop();
    }
    r
}

fn from_wide(x: Wide, rc: u32) -> F80 {
    F80::round(x.neg, x.e, x.m, true, rc)
}

/// The angle of (x, y).
fn atan2(y: F80, x: F80, rc: u32) -> F80 {
    if x.nan() || y.nan() {
        return F80::nans(x, y);
    }
    let sign = |w: Wide| from_wide(Wide { neg: y.neg(), ..w }, rc);
    let zero = F80 { m: 0, se: y.se & 0x8000 };
    match (y.inf(), x.inf()) {
        (true, true) => sign(Wide::pi(if x.neg() { 3 } else { 1 })),
        (true, _) => sign(Wide::pi(2)),
        (_, true) if x.neg() => sign(Wide::pi(4)),
        (_, true) => zero,
        _ if y.zero() && x.neg() => sign(Wide::pi(4)),
        _ if y.zero() => zero,
        _ if x.zero() => sign(Wide::pi(2)),
        _ => from_wide(Wide::angle(Wide::from(y), Wide::from(x)), rc),
    }
}

/// y * log2(x), or y * log2(1 + x).
fn ylog(y: F80, x: F80, plus: bool, rc: u32) -> F80 {
    if x.nan() || y.nan() {
        return F80::nans(x, y);
    }
    let infinite = |neg: bool| F80 { m: 1 << 63, se: (neg as u16) << 15 | 0x7fff };
    let finite = |l: Wide| {
        if y.inf() {
            return if l.m == 0 { invalid() } else { infinite(y.neg() != l.neg) };
        }
        if y.zero() || l.m == 0 {
            return F80 { m: 0, se: ((y.neg() != l.neg) as u16) << 15 };
        }
        let r = Wide::from(y).mul(l);
        let exact = !plus && x.m << 1 == 0;
        F80::round(r.neg, r.e, r.m, !exact, rc)
    };
    if plus {
        return if x.inf() { if x.neg() { invalid() } else { F80::mul(y, x, rc) } } else { finite(Wide::from(x).log2p1()) };
    }
    if x.zero() {
        if y.zero() {
            return invalid();
        }
        if !y.inf() {
            raise(ZERODIVIDE);
        }
        return infinite(!y.neg());
    }
    if x.neg() {
        return invalid();
    }
    if x.inf() {
        return F80::mul(y, x, rc);
    }
    finite(Wide::from(x).log2())
}

unsafe fn misc(f: &mut Fpu, n: u32, arg: u32) {
    let rc = f.rc();
    let a = f.get(0);
    match n {
        0 => f.set(0, a.negate()),
        1 => f.set(0, F80 { se: a.se & 0x7fff, ..a }),
        2 => {
            unsafe { BITS = f.precision() };
            f.set(0, F80::sqrt(a, rc))
        }
        3 => f.set(0, if a.nan() { F80::nans(a, a) } else { a.to_integral(rc) }),
        4..=7 => {
            f.sw &= !0x400;
            if a.exp() == 0x7fff {
                let r = if a.nan() { F80::nans(a, a) } else { invalid() };
                f.set(0, r);
                if n > 5 {
                    f.push(r);
                }
            } else if a.exp() >= BIAS + 63 {
                f.sw |= 0x400;
            } else if a.zero() {
                match n {
                    4 => {}
                    5 => f.set(0, ONE),
                    _ => f.push(ONE),
                }
            } else {
                let (s, c) = Wide::from(a).sincos();
                match n {
                    4 => f.set(0, from_wide(s, rc)),
                    5 => f.set(0, from_wide(c, rc)),
                    6 => {
                        f.set(0, from_wide(s, rc));
                        f.push(from_wide(c, rc));
                    }
                    _ => {
                        f.set(0, from_wide(s.div(c), rc));
                        f.push(ONE);
                    }
                }
            }
        }
        8 => {
            let r = atan2(f.get(1), a, rc);
            f.pop();
            f.set(0, r);
        }
        9 => {
            if a.nan() {
                f.set(0, F80::nans(a, a));
            } else if a.exp() < BIAS && !a.zero() {
                f.set(0, from_wide(Wide::from(a).exp2m1(), rc));
            } else if a.exp() == BIAS && a.m << 1 == 0 {
                f.set(0, if a.neg() { F80 { m: 1 << 63, se: 0x8000 | (BIAS as u16 - 1) } } else { ONE });
            }
        }
        10 | 11 => {
            let r = ylog(f.get(1), a, n == 11, rc);
            f.pop();
            f.set(0, r);
        }
        12 => {
            let s = f.get(1);
            if s.inf() && !a.nan() {
                let bad = if s.neg() { a.inf() } else { a.m == 0 };
                let sign = a.se & 0x8000;
                f.set(0, match (bad, s.neg()) {
                    (true, _) => invalid(),
                    (_, true) => F80 { m: 0, se: sign },
                    _ => F80 { m: 1 << 63, se: sign | 0x7fff },
                });
            } else if a.m != 0 && a.exp() != 0x7fff && s.exp() != 0x7fff {
                let k = s.to_i64(3).unwrap_or(if s.neg() { -99999 } else { 99999 }).clamp(-99999, 99999) as i32;
                RAISED = 0;
                let (e, m) = a.parts();
                f.set(0, F80::round(a.neg(), e + k, (m as u128) << 64, false, rc));
            } else if s.nan() || a.nan() {
                f.set(0, F80::nans(a, s));
            }
        }
        13 | 14 => {
            let (r, q, part) = rem(a, f.get(1), n == 14);
            f.set(0, r);
            f.cc(q & 2 != 0 && !part, part, q & 1 != 0 && !part, q & 4 != 0 && !part);
        }
        15 => {
            if a.m == 0 {
                raise(ZERODIVIDE);
                f.set(0, F80 { m: 1 << 63, se: 0xffff });
                f.push(a);
            } else if a.exp() == 0x7fff {
                let r = if a.nan() { F80::nans(a, a) } else { a };
                f.set(0, F80 { se: r.se & if a.inf() { 0x7fff } else { 0xffff }, ..r });
                f.push(r);
            } else {
                let (e, m) = a.parts();
                f.set(0, F80::from_i64(e as i64));
                f.push(F80 { m, se: a.se & 0x8000 | BIAS as u16 });
            }
        }
        16 => compare(f, ZERO, false),
        17 => {
            let s = a.neg();
            let empty = f.used >> f.i(0) & 1 == 0;
            let (c3, c2, c0) = if empty {
                (true, false, true)
            } else if a.nan() {
                (false, false, true)
            } else if a.inf() {
                (false, true, true)
            } else if a.m == 0 {
                (true, false, false)
            } else if a.exp() == 0 {
                (true, true, false)
            } else {
                (false, true, false)
            };
            f.cc(c3, c2, s, c0);
        }
        18 => f.cw = (arg as *const u16).read_unaligned(),
        19 => (arg as *mut u16).write_unaligned(f.cw),
        20 => (arg as *mut u16).write_unaligned(f.status()),
        21 => *f = Fpu::new(),
        22 => f.sw &= 0x4700,
        23 => {
            let p = arg as *mut u32;
            let mut tags = 0u32;
            for i in 0..8 {
                if f.used >> i & 1 == 0 {
                    tags |= 3 << (2 * i);
                }
            }
            for (i, v) in [0xffff_0000 | f.cw as u32, 0xffff_0000 | f.status() as u32, 0xffff_0000 | tags, 0, 0, 0, 0xffff_0000].into_iter().enumerate() {
                p.add(i).write_unaligned(v);
            }
            f.cw |= 0x3f;
        }
        24 => {
            let p = arg as *const u32;
            f.cw = p.read_unaligned() as u16;
            let s = p.add(1).read_unaligned() as u16;
            f.sw = s & 0x477f;
            f.top = (s >> 11 & 7) as u32;
            let t = p.add(2).read_unaligned();
            f.used = 0;
            for i in 0..8 {
                if t >> (2 * i) & 3 != 3 {
                    f.used |= 1 << i;
                }
            }
        }
        25 => f.used &= !(1 << f.i(arg)),
        26 => f.top = (f.top + 1) & 7,
        27 => f.top = (f.top + 7) & 7,
        28 => {
            let b = f.get(arg);
            f.set(arg, a);
            f.set(0, b);
        }
        29 => {
            let b = f.get(arg);
            f.set(0, b);
        }
        30 => {
            let p = arg as *const u8;
            let v = (0..9).rev().fold(0i64, |v, i| v * 100 + (*p.add(i) >> 4) as i64 * 10 + (*p.add(i) & 15) as i64);
            let v = F80::from_i64(v);
            f.push(F80 { se: v.se | (*p.add(9) as u16 & 0x80) << 8, ..v });
        }
        31 => {
            // packed decimal, 18 digits
            let p = arg as *mut u8;
            let Some(mut v) = a.to_i64(rc).filter(|v| v.unsigned_abs() < 1_000_000_000_000_000_000) else {
                RAISED = INVALID;
                p.cast::<[u8; 10]>().write([0, 0, 0, 0, 0, 0, 0, 0xc0, 0xff, 0xff]);
                return f.pop();
            };
            p.add(9).write(if a.neg() { 0x80 } else { 0 });
            v = v.abs();
            for i in 0..9 {
                let d = (v % 100) as u8;
                p.add(i).write(d / 10 << 4 | d % 10);
                v /= 100;
            }
            f.pop();
        }
        _ => core::arch::wasm32::unreachable(),
    }
}

/// The x87 part; vector registers are saved by translated code.
unsafe fn fxsave(a: u32) {
    let c = cpu();
    let f = &c.fpu;
    core::ptr::write_bytes(a as *mut u8, 0, 160);
    (a as *mut u16).write_unaligned(f.cw);
    ((a + 2) as *mut u16).write_unaligned(f.status());
    ((a + 4) as *mut u8).write_unaligned(f.used);
    ((a + 24) as *mut u32).write_unaligned(c.mxcsr);
    ((a + 28) as *mut u32).write_unaligned(0xffff);
    for i in 0..8 {
        let v = f.get(i);
        ((a + 32 + 16 * i) as *mut u64).write_unaligned(v.m);
        ((a + 40 + 16 * i) as *mut u16).write_unaligned(v.se);
    }
}

unsafe fn fxrstor(a: u32) {
    let c = cpu();
    let f = &mut c.fpu;
    f.cw = (a as *const u16).read_unaligned();
    let s = ((a + 2) as *const u16).read_unaligned();
    f.sw = s & 0x477f;
    f.top = (s >> 11 & 7) as u32;
    crate::fp::set_mxcsr(((a + 24) as *const u32).read_unaligned());
    for i in 0..8 {
        f.set(i, F80 { m: ((a + 32 + 16 * i) as *const u64).read_unaligned(), se: ((a + 40 + 16 * i) as *const u16).read_unaligned() });
    }
    f.used = ((a + 4) as *const u8).read_unaligned();
}
