//! Logarithms, powers and trigonometry for the x87 unit, with 128-bit mantissas.

use crate::x87::F80;

/// m / 2^127 * 2^e, the top bit of m being set, or zero if m is 0.
#[derive(Clone, Copy)]
pub struct Wide {
    pub neg: bool,
    pub e: i32,
    pub m: u128,
}

const ONE: Wide = Wide { neg: false, e: 0, m: 1 << 127 };
const PI: Wide = Wide { neg: false, e: 1, m: 0xc90fdaa22168c234c4c6628b80dc1cd1 };
const LN2: Wide = Wide { neg: false, e: -1, m: 0xb17217f7d1cf79abc9e3b39803f2f6af };
const LOG2E: Wide = Wide { neg: false, e: 0, m: 0xb8aa3b295c17f0bbbe87fed0691d3e89 };
/// The CPU's pi: 66 bits.
const PI66: Wide = Wide { neg: false, e: 1, m: 0xc90fdaa22168c234_c000000000000000 };

fn norm(neg: bool, e: i32, m: u128) -> Wide {
    let z = m.leading_zeros();
    if z == 128 {
        return Wide { neg, e: 0, m: 0 };
    }
    Wide { neg, e: e - z as i32, m: m << z }
}

impl Wide {
    pub fn from(x: F80) -> Wide {
        if x.m == 0 {
            return Wide { neg: x.neg(), e: 0, m: 0 };
        }
        let (e, m) = x.parts();
        Wide { neg: x.neg(), e, m: (m as u128) << 64 }
    }
    fn int(n: i32) -> Wide {
        norm(n < 0, 127, n.unsigned_abs() as u128)
    }
    fn minus(self) -> Wide {
        Wide { neg: !self.neg, ..self }
    }
    fn times2(self, k: i32) -> Wide {
        Wide { e: self.e + k, ..self }
    }
    pub fn mul(self, o: Wide) -> Wide {
        let lo = u64::MAX as u128;
        let (a, b, c, d) = (self.m >> 64, self.m & lo, o.m >> 64, o.m & lo);
        let mid = (b * d >> 64) + (a * d & lo) + (b * c & lo);
        norm(self.neg != o.neg, self.e + o.e + 1, a * c + (a * d >> 64) + (b * c >> 64) + (mid >> 64))
    }
    pub fn add(self, o: Wide) -> Wide {
        if self.m == 0 {
            return o;
        }
        if o.m == 0 {
            return self;
        }
        let (a, b) = if (self.e, self.m) >= (o.e, o.m) { (self, o) } else { (o, self) };
        let d = (a.e - b.e) as u32;
        let y = if d > 126 { 0 } else { b.m >> 1 >> d };
        let x = a.m >> 1;
        norm(a.neg, a.e + 1, if a.neg == b.neg { x + y } else { x - y })
    }
    pub fn div(self, o: Wide) -> Wide {
        if self.m == 0 {
            return self;
        }
        let less = self.m < o.m;
        let mut r = if less { self.m } else { self.m - o.m };
        let mut q = !less as u128;
        for _ in 0..127 {
            let top = r >> 127 != 0;
            r <<= 1;
            q <<= 1;
            if top || r >= o.m {
                r = r.wrapping_sub(o.m);
                q |= 1;
            }
        }
        norm(self.neg != o.neg, self.e - o.e, q)
    }
    fn over(self, n: u32) -> Wide {
        let d = n as u64;
        let (hi, lo) = ((self.m >> 64) as u64, self.m as u64);
        let (qh, r) = (hi / d, hi % d);
        let mid = (r << 32) | (lo >> 32);
        let (qm, r2) = (mid / d, mid % d);
        let ql = ((r2 << 32) | (lo & 0xffff_ffff)) / d;
        norm(self.neg, self.e, (qh as u128) << 64 | (qm as u128) << 32 | ql as u128)
    }
    fn above(self, o: Wide) -> bool {
        (self.e, self.m) > (o.e, o.m)
    }

    /// 1 + z/3 + z^2/5 + …, which is atanh(x) / x for z = x^2 and atan(x) / x for its negative.
    fn odd(z: Wide) -> Wide {
        let mut n = 3;
        while n < 400 && z.m != 0 && (n / 2) as i32 * (z.e + 1) > -125 {
            n += 2;
        }
        let mut s = ONE.over(n);
        while n > 1 {
            n -= 2;
            s = s.mul(z).add(ONE.over(n));
        }
        s
    }
    /// 1 + z/((a+1)(a+2)) (1 + z/((a+3)(a+4)) (…)): the series of sine (a = 1) and cosine (a = 0).
    fn even(z: Wide, a: u32) -> Wide {
        let mut s = ONE;
        let mut n = a + 40;
        while n > a {
            s = ONE.add(s.mul(z).over((n - 1) * n));
            n -= 2;
        }
        s
    }

    pub fn log2(self) -> Wide {
        let (mut e, mut m) = (self.e, Wide { e: 0, ..self });
        if m.m >= 0xb504f333f9de6484u128 << 64 {
            m.e = -1;
            e += 1;
        }
        let l = Wide::log2p1(m.add(ONE.minus()));
        Wide::int(e).add(l)
    }
    pub fn log2p1(self) -> Wide {
        let s = self.add(ONE);
        if s.e > 0 || s.e < -1 {
            return s.log2();
        }
        let z = self.div(self.add(Wide::int(2)));
        z.mul(Wide::odd(z.mul(z))).mul(LOG2E).times2(1)
    }
    pub fn exp2m1(self) -> Wide {
        let y = self.mul(LN2);
        let mut s = ONE;
        for n in (2..=36).rev() {
            s = ONE.add(s.mul(y).over(n));
        }
        s.mul(y)
    }
    pub fn angle(y: Wide, x: Wide) -> Wide {
        let (ax, ay) = (Wide { neg: false, ..x }, Wide { neg: false, ..y });
        let swap = ay.above(ax);
        let t = if swap { ax.div(ay) } else { ay.div(ax) };
        // Beyond tan(pi/8), use the other side of pi/4.
        let far = t.above(Wide { neg: false, e: -2, m: 0xd413cccfe7799211 << 64 });
        let u = if far { t.add(ONE.minus()).div(t.add(ONE)) } else { t };
        let mut r = u.mul(Wide::odd(u.mul(u).minus()));
        if far {
            r = r.add(PI.times2(-2));
        }
        if swap {
            r = PI.times2(-1).add(r.minus());
        }
        if x.neg {
            r = PI.add(r.minus());
        }
        Wide { neg: y.neg, ..r }
    }
    pub fn pi(quarters: u32) -> Wide {
        PI.times2(-2).mul(Wide::int(quarters as i32))
    }
    pub fn sincos(self) -> (Wide, Wide) {
        // Reduces by the nearest multiple of pi/2, exactly.
        let half = PI66.times2(-1);
        let (mut r, mut q) = (Wide { neg: false, ..self }, 0u32);
        let mut k = r.e - half.e;
        while k >= 0 {
            let h = half.times2(k);
            if !h.above(r) {
                r = r.add(h.minus());
                q = q.wrapping_add(1u32.checked_shl(k as u32).unwrap_or(0));
            }
            k -= 1;
        }
        if r.above(half.times2(-1)) {
            r = r.add(half.minus());
            q = q.wrapping_add(1);
        }
        let z = r.mul(r).minus();
        let (s, c) = (r.mul(Wide::even(z, 1)), Wide::even(z, 0));
        let (s, c) = match q & 3 {
            0 => (s, c),
            1 => (c, s.minus()),
            2 => (s.minus(), c.minus()),
            _ => (c.minus(), s),
        };
        (if self.neg { s.minus() } else { s }, c)
    }
}
