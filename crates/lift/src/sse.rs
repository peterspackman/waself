//! SSE to AVX2 on 128-bit vectors. Everything is in three-operand form, shared by legacy and VEX
//! encodings; 256-bit registers are two halves.

use crate::gen::*;
use crate::wasm::{op::*, v, F32, F64, I32, I64, V128};
use iced_x86::{Code, EncodingKind, Instruction, InstructionInfoFactory, Mnemonic as M, OpAccess, OpKind};
use crate::map::HashMap;
use std::sync::OnceLock;

pub(crate) const BAIL_BIT: u8 = 1;
pub(crate) const SUM64_BIT: u8 = 2;
pub(crate) const SUM32_BIT: u8 = 4;
pub(crate) const VSUM64_BIT: u8 = 8;
pub(crate) const VSUM32_BIT: u8 = 16;

/// Maps `Vaddpd` to `Addpd` and so on, where the plain one exists.
fn plain(m: M) -> M {
    static T: OnceLock<Vec<M>> = OnceLock::new();
    let t = T.get_or_init(|| {
        let max = M::values().map(|x| x as usize).max().unwrap_or(0);
        let mut table: Vec<M> = vec![M::INVALID; max + 1];
        let names: HashMap<String, M> = M::values().map(|m| (format!("{m:?}"), m)).collect();
        for m in M::values() {
            table[m as usize] = m;
            let n = format!("{m:?}");
            if let Some(rest) = n.strip_prefix('V') {
                let mut c = rest.chars();
                if let Some(ch) = c.next() {
                    let up = ch.to_uppercase().collect::<String>() + c.as_str();
                    if let Some(&p) = names.get(&up) {
                        table[m as usize] = p;
                    }
                }
            }
        }
        table
    });
    t[m as usize]
}

const fn sh32(a: u8, b: u8, c: u8, d: u8) -> [u8; 16] {
    [
        a * 4, a * 4 + 1, a * 4 + 2, a * 4 + 3, b * 4, b * 4 + 1, b * 4 + 2, b * 4 + 3, c * 4, c * 4 + 1, c * 4 + 2, c * 4 + 3, d * 4,
        d * 4 + 1, d * 4 + 2, d * 4 + 3,
    ]
}
const fn sh64(a: u8, b: u8) -> [u8; 16] {
    sh32(a * 2, a * 2 + 1, b * 2, b * 2 + 1)
}
fn sh16(l: [u8; 8]) -> [u8; 16] {
    let mut m = [0; 16];
    for i in 0..8 {
        m[2 * i] = l[i] * 2;
        m[2 * i + 1] = l[i] * 2 + 1;
    }
    m
}

/// Operation numbers of `kernel/src/fp.rs`.
#[derive(Clone, Copy, PartialEq)]
enum Fp {
    Add,
    Sub,
    Mul,
    Div,
    Sqrt,
    AddSub,
    /// Comparisons that signal on any NaN, and on signalling ones only.
    Order,
    Quiet,
}

struct Vop {
    vex: bool,
    n: usize,
    d: usize,
    a: u32,
    b: u32,
}

impl Gen<'_> {
    fn vop(&self, ins: &Instruction, sources: u32) -> Vop {
        let vex = ins.encoding() != EncodingKind::Legacy;
        let d = if ins.op0_kind() == OpKind::Register { ins.op0_register().number() } else { 0 };
        let wide = (0..ins.op_count()).any(|i| ins.op_kind(i) == OpKind::Register && ins.op_register(i).is_ymm());
        let (a, b) = if vex && sources == 2 { (1, 2) } else { (0, 1) };
        Vop { vex, n: 1 + wide as usize, d, a, b }
    }

    /// Finishes a write to a vector register: VEX instructions clear the bits above.
    fn vend(&mut self, o: &Vop) {
        if o.vex && o.n == 1 {
            self.vzero();
            self.xset(o.d, 1);
        }
    }

    /// Lane-wise binary operation. Computes both halves before writing either.
    fn vbin(&mut self, ins: &Instruction, f: impl Fn(&mut Self, usize)) {
        let o = self.vop(ins, 2);
        for h in 0..o.n {
            self.vsrc(ins, o.a, h);
            self.vsrc(ins, o.b, h);
            f(self, h);
            self.xset(o.d, h);
        }
        self.vend(&o);
    }
    fn vbin1(&mut self, ins: &Instruction, op: u32) {
        self.vbin(ins, |g, _| {
            g.c.simd(op);
        });
    }
    /// Lane-wise, but with the operands in the other order.
    fn vrev(&mut self, ins: &Instruction, op: u32) {
        let o = self.vop(ins, 2);
        for h in 0..o.n {
            self.vsrc(ins, o.b, h);
            self.vsrc(ins, o.a, h);
            self.c.simd(op);
            self.xset(o.d, h);
        }
        self.vend(&o);
    }
    fn vun(&mut self, ins: &Instruction, f: impl Fn(&mut Self, usize)) {
        let mut o = self.vop(ins, 1);
        o.b = 1;
        for h in 0..o.n {
            self.vsrc(ins, o.b, h);
            f(self, h);
            self.xset(o.d, h);
        }
        self.vend(&o);
    }

    /// Scalar float operation on the lowest element; the rest comes from the first source.
    fn sbin(&mut self, ins: &Instruction, dbl: bool, f: impl Fn(&mut Self)) {
        let o = self.vop(ins, 2);
        if dbl && self.is_scalar(o.d) {
            self.fsrc(ins, o.a, true);
            self.fsrc(ins, o.b, true);
            f(self);
            self.xset(o.d, 0);
            self.vend(&o);
            return;
        }
        self.xget_v128(ins.op_register(o.a).number());
        self.fsrc(ins, o.a, dbl);
        self.fsrc(ins, o.b, dbl);
        f(self);
        self.c.lane(if dbl { v::F64_REPLACE } else { v::F32_REPLACE }, 0);
        self.xset(o.d, 0);
        self.vend(&o);
    }
    /// Like `sbin` with a value of the second source only.
    fn sun(&mut self, ins: &Instruction, dbl: bool, f: impl Fn(&mut Self, u32)) {
        let o = self.vop(ins, 2);
        if dbl && self.is_scalar(o.d) {
            f(self, o.b);
            self.xset(o.d, 0);
            self.vend(&o);
            return;
        }
        self.xget_v128(ins.op_register(o.a).number());
        f(self, o.b);
        self.c.lane(if dbl { v::F64_REPLACE } else { v::F32_REPLACE }, 0);
        self.xset(o.d, 0);
        self.vend(&o);
    }
    fn xget_op(&mut self, ins: &Instruction, i: u32) {
        self.xget(ins.op_register(i).number(), 0);
    }
    fn xget_v128(&mut self, r: usize) {
        if self.is_scalar(r) {
            self.vzero();
            self.xget(r, 0);
            self.c.lane(v::F64_REPLACE, 0);
        } else {
            self.xget(r, 0);
        }
    }

    fn sarith(&mut self, ins: &Instruction, dbl: bool, op: u8, f: Fp) {
        let op = if dbl { op + (F64_ADD - F32_ADD) } else { op };
        if self.quick() {
            self.sbin(ins, dbl, |g| {
                g.c.op(op);
            });
            return;
        }
        if self.fast_flags && !matches!(f, Fp::Mul | Fp::Div) {
            self.sbin(ins, dbl, |g| {
                g.c.op(op);
                g.fast_special(f, dbl, NO, NO);
            });
            return;
        }
        let t = Self::fty(dbl);
        let (a, b) = (self.tmp(t), self.tmp(t));
        self.sbin(ins, dbl, |g| {
            g.c.set(b).set(a).get(a).get(b).op(op);
            g.special(f, dbl, a, b);
        });
    }
    /// Accumulates Inf/NaN/tininess checks without calling `fp64`/`fp32` inside loops.
    fn fast_special(&mut self, f: Fp, dbl: bool, a: u32, b: u32) {
        self.fp = true;
        let t = Self::fty(dbl);
        let r = self.tmp(t);
        self.c.tee(r);
        let bit = if dbl { SUM64_BIT } else { SUM32_BIT };
        let sum = if dbl {
            if self.sum64 == NO {
                self.sum64 = self.local(F64);
            }
            self.sum64
        } else {
            if self.sum32 == NO {
                self.sum32 = self.local(F32);
            }
            self.sum32
        };
        if self.used_sums & bit == 0 {
            self.c.get(r).set(sum);
            self.used_sums |= bit;
        } else {
            self.c.get(sum).get(r).op(if dbl { F64_ADD } else { F32_ADD }).set(sum);
        }
        if matches!(f, Fp::Mul | Fp::Div) {
            if self.bail_flag == NO {
                self.bail_flag = self.local(I32);
            }
            self.used_sums |= BAIL_BIT;
            let bf = self.bail_flag;
            let (z, tiny) = if dbl {
                if self.zero64 == NO {
                    self.zero64 = self.local(F64);
                }
                if self.tiny64 == NO {
                    self.tiny64 = self.local(F64);
                }
                (self.zero64, self.tiny64)
            } else {
                if self.zero32 == NO {
                    self.zero32 = self.local(F32);
                }
                if self.tiny32 == NO {
                    self.tiny32 = self.local(F32);
                }
                (self.zero32, self.tiny32)
            };
            let (mul, abs, eq, lt, gt) = if dbl {
                (F64_MUL, F64_ABS, F64_EQ, F64_LT, F64_GT)
            } else {
                (F32_MUL, F32_ABS, F32_EQ, F32_LT, F32_GT)
            };
            // Hot path: `r * r > 0.0` holds for all |r| >= 2^-511 (f64) / 2^-63 (f32); Inf is caught by
            // `sum - sum == 0.0`.
            self.c.get(r).get(r).op(mul).get(z).op(gt).op(I32_EQZ).if_();
            // Cold path: safe iff |r| > TINY, or r == 0 from an exact zero operand (matches
            // `fp64`/`fp32` when slow == 0).
            self.c.get(tiny).get(r).op(abs).op(lt);
            self.c.get(r).get(z).op(eq).get(a).get(z).op(eq);
            if f == Fp::Mul {
                self.c.get(b).get(z).op(eq).op(I32_OR);
            }
            self.c.op(I32_AND).op(I32_OR).op(I32_EQZ).get(bf).op(I32_OR).set(bf).end();
        }
    }
    /// The same for vectors in `Mode::FastFlags`.
    fn fast_vspecial(&mut self, f: Fp, dbl: bool, a: u32, b: u32) {
        self.fp = true;
        let r = self.tmp(V128);
        self.c.tee(r);
        let bit = if dbl { VSUM64_BIT } else { VSUM32_BIT };
        let sum = if dbl {
            if self.vsum64 == NO {
                self.vsum64 = self.local(V128);
            }
            self.vsum64
        } else {
            if self.vsum32 == NO {
                self.vsum32 = self.local(V128);
            }
            self.vsum32
        };
        if self.used_sums & bit == 0 {
            self.c.get(r).set(sum);
            self.used_sums |= bit;
        } else {
            self.c.get(sum).get(r).simd(if dbl { v::F64_ADD } else { v::F32_ADD }).set(sum);
        }
        if matches!(f, Fp::Mul | Fp::Div) {
            if self.bail_flag == NO {
                self.bail_flag = self.local(I32);
            }
            self.used_sums |= BAIL_BIT;
            let bf = self.bail_flag;
            let tiny_mask = self.tmp(V128);
            let le = if dbl { v::F64_LE } else { v::F32_LE };
            let eq = if dbl { v::F64_EQ } else { v::F32_EQ };
            let abs = if dbl { v::F64_ABS } else { v::F32_ABS };
            self.c.get(r).simd(abs);
            if dbl {
                self.c.f64c(f64::MIN_POSITIVE).simd(v::F64_SPLAT);
            } else {
                self.c.f32c(f32::MIN_POSITIVE).simd(v::F32_SPLAT);
            }
            self.c.simd(le).tee(tiny_mask).simd(v::ANY_TRUE).if_();
            // A lane <= TINY is safe iff r == 0 from an exact zero operand (matches `fpv64`/`fpv32` when slow == 0).
            self.c.get(tiny_mask);
            self.c.get(r);
            self.vzero();
            self.c.simd(eq);
            self.c.get(a);
            self.vzero();
            self.c.simd(eq);
            if f == Fp::Mul {
                self.c.get(b);
                self.vzero();
                self.c.simd(eq).simd(v::OR);
            }
            self.c.simd(v::AND).simd(v::NOT).simd(v::AND).simd(v::ANY_TRUE);
            self.c.get(bf).op(I32_OR).set(bf).end();
        }
    }
    /// The result of `f` with `a` and `b` is on the stack. Special ones are recomputed by the kernel:
    /// see `fp.rs` there.
    fn special(&mut self, f: Fp, dbl: bool, a: u32, b: u32) {
        if self.quick() {
            return;
        }
        if self.fast_flags {
            self.fast_special(f, dbl, a, b);
            return;
        }
        let t = Self::fty(dbl);
        let (r, size) = (self.tmp(t), self.tmp(t));
        let at = self.env.cpu;
        let (load, lt) = if dbl { (F64_LOAD, F64_LT) } else { (F32_LOAD, F32_LT) };
        self.c.set(r).get(r).op(if dbl { F64_ABS } else { F32_ABS });
        let small = matches!(f, Fp::Mul | Fp::Div);
        if small {
            self.c.set(size).get(size);
        }
        self.c.i32c(0).mem(load, at + if dbl { cpu::LIMIT } else { cpu::LIMITF }).op(lt);
        if small {
            // Tiny results may be inexact; zeros are among them.
            self.c.i32c(0).mem(load, at + if dbl { cpu::TINY } else { cpu::TINYF }).get(size).op(lt).op(I32_AND);
        }
        self.c.op(I32_EQZ).if_().i32c(f as i32).get(a).get(b).get(r).call(if dbl { self.env.fp64 } else { self.env.fp32 }).set(r).end().get(r);
    }
    /// The same for vectors.
    fn vspecial(&mut self, f: Fp, dbl: bool, a: u32, b: u32) {
        if self.quick() {
            return;
        }
        if self.fast_flags {
            self.fast_vspecial(f, dbl, a, b);
            return;
        }
        let r = self.tmp(V128);
        let at = self.env.cpu;
        let d = if dbl { v::F64_EQ - v::F32_EQ } else { 0 };
        let sub = if dbl { v::F64_SUB } else { v::F32_SUB };
        self.c.set(r).get(r).get(r).simd(sub).i32c(0).vmem(v::LOAD, at + cpu::SLOW).simd(v::OR);
        if matches!(f, Fp::Mul | Fp::Div) {
            self.c.get(r).simd(if dbl { v::F64_ABS } else { v::F32_ABS });
            self.c.i32c(0);
            self.c.vmem(if dbl { v::LOAD64_SPLAT } else { v::LOAD32_SPLAT }, at + if dbl { cpu::TINY } else { cpu::TINYF });
            self.c.simd(v::F32_LE + d).simd(v::OR);
        }
        self.c.simd(v::ANY_TRUE).if_().i32c(f as i32).get(a).get(b).get(r).call(if dbl { self.env.fpv64 } else { self.env.fpv32 }).set(r).end().get(r);
    }
    /// Comparisons raise invalid if `a` or `b` is a NaN.
    fn unordered(&mut self, f: Fp, dbl: bool, a: u32, b: u32) {
        if self.quick() {
            return;
        }
        let ne = if dbl { F64_EQ + 1 } else { F32_EQ + 1 };
        if self.fast_flags {
            if self.bail_flag == NO {
                self.bail_flag = self.local(I32);
            }
            self.used_sums |= BAIL_BIT;
            let bf = self.bail_flag;
            self.c.get(a).get(a).op(ne);
            if a != b {
                self.c.get(b).get(b).op(ne).op(I32_OR);
            }
            self.c.get(bf).op(I32_OR).set(bf);
            return;
        }
        self.c.get(a).get(a).op(ne);
        if a != b {
            self.c.get(b).get(b).op(ne).op(I32_OR);
        }
        self.c.if_().i32c(f as i32).get(a).get(b).get(a).call(if dbl { self.env.fp64 } else { self.env.fp32 }).op(DROP).end();
    }
    fn vunordered(&mut self, f: Fp, dbl: bool, a: u32, b: u32) {
        if self.quick() {
            return;
        }
        let ne = if dbl { v::F64_NE } else { v::F32_NE };
        if self.fast_flags {
            if self.bail_flag == NO {
                self.bail_flag = self.local(I32);
            }
            self.used_sums |= BAIL_BIT;
            let bf = self.bail_flag;
            self.c.get(a).get(a).simd(ne).get(b).get(b).simd(ne).simd(v::OR).simd(v::ANY_TRUE).get(bf).op(I32_OR).set(bf);
            return;
        }
        self.c.get(a).get(a).simd(ne).get(b).get(b).simd(ne).simd(v::OR).simd(v::ANY_TRUE);
        self.c.if_().i32c(f as i32).get(a).get(b).get(a).call(if dbl { self.env.fpv64 } else { self.env.fpv32 }).op(DROP).end();
    }
    /// Whether rounding isn't to nearest, or an exception is unmasked.
    fn slow(&mut self) {
        if self.quick() || self.fast_flags {
            self.c.i32c(0);
            return;
        }
        self.c.i32c(0).mem(I32_LOAD, self.env.cpu + cpu::SLOW);
    }
    /// Whether this is the plain version of a function: see `Mode` in `func.rs`.
    fn quick(&mut self) -> bool {
        self.fp = true;
        self.plain
    }
    /// `min` and `max` return the second operand if the comparison fails, for NaNs too.
    fn sminmax(&mut self, ins: &Instruction, dbl: bool, op: u8) {
        let t = Self::fty(dbl);
        let (a, b) = (self.tmp(t), self.tmp(t));
        self.sbin(ins, dbl, |g| {
            g.c.set(b).set(a);
            g.unordered(Fp::Order, dbl, a, b);
            g.c.get(a).get(b).get(a).get(b).op(if dbl { op + (F64_EQ - F32_EQ) } else { op }).op(SELECT);
        });
    }
    fn varith(&mut self, ins: &Instruction, dbl: bool, op: u32, f: Fp) {
        let op = if dbl { op + (v::F64_ADD - v::F32_ADD) } else { op };
        if self.quick() {
            self.vbin1(ins, op);
            return;
        }
        if self.fast_flags && !matches!(f, Fp::Mul | Fp::Div) {
            self.vbin(ins, |g, _| {
                g.c.simd(op);
                g.fast_vspecial(f, dbl, NO, NO);
            });
            return;
        }
        let (a, b) = (self.tmp(V128), self.tmp(V128));
        self.vbin(ins, |g, _| {
            g.c.set(b).set(a).get(a).get(b).simd(op);
            g.vspecial(f, dbl, a, b);
        });
    }
    /// pmin(x, y) is y < x ? y : x, the reverse of minpd
    fn vminmax(&mut self, ins: &Instruction, dbl: bool, op: u32) {
        if self.quick() {
            self.vrev(ins, op);
            return;
        }
        let (a, b) = (self.tmp(V128), self.tmp(V128));
        self.vbin(ins, |g, _| {
            g.c.set(b).set(a);
            g.vunordered(Fp::Order, dbl, a, b);
            g.c.get(b).get(a).simd(op);
        });
    }

    fn comis(&mut self, ins: &Instruction, dbl: bool, f: Fp) {
        let t = Self::fty(dbl);
        let (a, b) = (self.hold(t), self.hold(t));
        self.fsrc(ins, 0, dbl);
        self.c.set(a);
        self.fsrc(ins, 1, dbl);
        self.c.set(b);
        self.unordered(f, dbl, a, b);
        if self.need(ALL) {
            self.rec(ALL, if dbl { Kind::F64 } else { Kind::F32 }, 32, a, b, NO);
        }
    }

    /// Vector comparisons, by predicate. Operands are in locals.
    fn vcmp(&mut self, p: u32, dbl: bool, a: u32, b: u32) {
        let d = if dbl { v::F64_EQ - v::F32_EQ } else { 0 };
        let two = |g: &mut Self, o: u32| {
            g.c.get(a).get(b).simd(o + d);
        };
        match p & 7 {
            0 => {
                two(self, v::F32_EQ);
                if p & 0x18 == 8 {
                    // EQ_UQ: also true if unordered
                    self.vcmp(3, dbl, a, b);
                    self.c.simd(v::OR);
                }
            }
            1 => two(self, v::F32_LT),
            2 => two(self, v::F32_LE),
            3 => {
                self.c.get(a).get(a).simd(v::F32_NE + d).get(b).get(b).simd(v::F32_NE + d).simd(v::OR);
                if p & 0x18 == 8 {
                    self.c.op(DROP);
                    self.vzero();
                }
            }
            4 => {
                two(self, v::F32_NE);
                if p & 0x18 == 8 {
                    // NEQ_OQ: false if unordered
                    self.vcmp(7, dbl, a, b);
                    self.c.simd(v::AND);
                }
            }
            5 | 6 => {
                // NLT and NLE; as GE and GT (8 set) they are false if unordered.
                if p & 8 != 0 {
                    self.c.get(b).get(a).simd(d + if p & 7 == 5 { v::F32_LE } else { v::F32_LT });
                } else {
                    two(self, if p & 7 == 5 { v::F32_LT } else { v::F32_LE });
                    self.c.simd(v::NOT);
                }
            }
            _ => {
                if p & 0x18 == 8 {
                    self.c.vconst([255; 16]);
                } else {
                    self.c.get(a).get(a).simd(v::F32_EQ + d).get(b).get(b).simd(v::F32_EQ + d).simd(v::AND);
                }
            }
        }
    }

    fn fcmp(&mut self, ins: &Instruction, dbl: bool, scalar: bool) {
        let o = self.vop(ins, 2);
        let p = ins.immediate(ins.op_count() - 1) as u32;
        let (a, b) = (self.tmp(V128), self.tmp(V128));
        for h in 0..o.n {
            self.vsrc(ins, o.a, h);
            self.c.set(a);
            if scalar && ins.op_kind(o.b) == OpKind::Memory {
                let off = self.ea(ins);
                self.c.vmem(if dbl { v::LOAD64_ZERO } else { v::LOAD32_ZERO }, off);
            } else {
                self.vsrc(ins, o.b, h);
            }
            self.c.set(b);
            // Ordering predicates signal on NaNs, or with 16 the others.
            if !self.quick() {
                let f = if matches!(p & 3, 1 | 2) != (p & 16 != 0) { Fp::Order } else { Fp::Quiet };
                if scalar {
                    let t = Self::fty(dbl);
                    let (x, y) = (self.tmp(t), self.tmp(t));
                    let ex = if dbl { v::F64_EXTRACT } else { v::F32_EXTRACT };
                    self.c.get(a).lane(ex, 0).set(x).get(b).lane(ex, 0).set(y);
                    self.unordered(f, dbl, x, y);
                } else {
                    self.vunordered(f, dbl, a, b);
                }
            }
            self.vcmp(p, dbl, a, b);
            if scalar {
                self.c.get(a).shuffle(if dbl { sh64(0, 3) } else { sh32(0, 5, 6, 7) });
            }
            self.xset(o.d, h);
        }
        self.vend(&o);
    }

    /// Shifts of packed integers by an immediate or by the low half of a register.
    fn vshift(&mut self, ins: &Instruction, bits: i32, op: u32, arith: bool) {
        let o = self.vop(ins, 2);
        // The immediate forms have the destination as first source even with two operands.
        let imm = ins.op_kind(ins.op_count() - 1) != OpKind::Register && ins.op_kind(ins.op_count() - 1) != OpKind::Memory;
        let (a, b) = if o.vex { (1, 2) } else { (0, 1) };
        let cap = if arith { bits - 1 } else { bits };
        let n = if !imm {
            // A count of `bits` or more clears everything (or saturates to `bits - 1` for arithmetic).
            let n = self.tmp(I32);
            let c = self.tmp(I64);
            if ins.op_kind(b) == OpKind::Memory {
                let off = self.ea(ins);
                self.c.mem(I64_LOAD, off);
            } else {
                self.xget_op(ins, b);
                self.c.lane(v::I64_EXTRACT, 0);
            }
            self.c.tee(c).op(I32_WRAP).i32c(cap).get(c).i64c(cap as i64).op(I64_LT_U).op(SELECT).set(n);
            n
        } else {
            NO
        };
        for h in 0..o.n {
            if imm {
                let k = ins.immediate(b) as i32 & 255;
                if k >= bits && !arith {
                    self.vzero();
                } else {
                    self.vsrc(ins, a, h);
                    self.c.i32c(k.min(bits - 1)).simd(op);
                }
            } else if arith {
                self.vsrc(ins, a, h);
                self.c.get(n).simd(op);
            } else {
                self.vsrc(ins, a, h);
                self.c.get(n).simd(op);
                self.vzero();
                self.c.get(n).i32c(bits).op(I32_LT_U).op(SELECT);
            }
            self.xset(o.d, h);
        }
        self.vend(&o);
    }

    /// Whole-register byte shifts.
    fn vbytes(&mut self, ins: &Instruction, left: bool) {
        let o = self.vop(ins, 2);
        let (a, b) = if o.vex { (1, 2) } else { (0, 1) };
        let k = (ins.immediate(b) as u32).min(16) as u8;
        let mut m = [0u8; 16];
        for i in 0..16u8 {
            // zero comes first in the shuffle's operands
            m[i as usize] = if left { 16 + i - k } else { i + k };
        }
        for h in 0..o.n {
            if left {
                self.vzero();
                self.vsrc(ins, a, h);
            } else {
                self.vsrc(ins, a, h);
                self.vzero();
            }
            self.c.shuffle(m);
            self.xset(o.d, h);
        }
        self.vend(&o);
    }

    /// Truncates (or rounds) the float on the stack to an integer; out of range becomes MIN.
    fn to_int(&mut self, dbl: bool, sz: u32, round: bool) {
        let t = Self::fty(dbl);
        let n = if sz == 64 { I64 } else { I32 };
        let (x, r) = (self.tmp(t), self.tmp(n));
        self.c.set(x).get(x);
        if round {
            self.c.op(if dbl { F64_NEAREST } else { F32_NEAREST });
        }
        self.c.fc(match (dbl, sz) {
            (false, 32) => 0,
            (true, 32) => 2,
            (false, _) => 4,
            _ => 6,
        });
        // Clamps out-of-range values, and turns NaN into 0.
        self.c.set(r);
        let odd = |c: &mut crate::wasm::Code| {
            if sz == 64 {
                c.get(r).i64c(1).op(I64_ADD).i64c(i64::MIN + 1).op(I64_LE_S);
            } else {
                c.get(r).i32c(1).op(I32_ADD).i32c(i32::MIN + 1).op(I32_LE_S);
            }
            c.get(x).get(x).op(if dbl { F64_EQ + 1 } else { F32_EQ + 1 }).op(I32_OR);
        };
        odd(&mut self.c);
        if !self.quick() {
            self.slow();
            self.c.op(I32_OR);
        }
        self.c.if_().i32c(dbl as i32 | (if round { 4 } else { 2 } + (sz == 64) as i32) << 1).get(x);
        if dbl {
            self.c.op(I64_REINTERPRET_F64);
        } else {
            self.c.op(I32_REINTERPRET_F32).op(I64_EXTEND_I32_U);
        }
        self.c.call(self.env.fpcv);
        if sz != 64 {
            self.c.op(I32_WRAP);
        }
        self.c.set(r).end().get(r);
    }

    fn lanes(&mut self, n: u8, f: impl Fn(&mut Self, u8)) {
        self.vzero();
        (0..n).for_each(|l| f(self, l));
    }

    /// The same for vectors of i32; the vector is in `x`.
    fn vto_int(&mut self, dbl: bool, x: u32, round: bool) {
        let r = self.tmp(V128);
        self.c.get(x);
        if round {
            self.c.simd(if dbl { v::F64_NEAREST } else { v::F32_NEAREST });
        }
        self.c.simd(if dbl { v::I32_TRUNC_SAT_F64_S_ZERO } else { v::I32_TRUNC_SAT_F32_S }).set(r);
        self.c.get(x).get(x).simd(if dbl { v::F64_NE } else { v::F32_NE });
        self.c.get(r).i32c(1).simd(v::I32_SPLAT).simd(v::I32_ADD).i32c(i32::MIN + 1).simd(v::I32_SPLAT).simd(v::I32_LE_S);
        self.c.simd(v::OR).simd(v::ANY_TRUE);
        if !self.quick() {
            self.slow();
            self.c.op(I32_OR);
        }
        self.c.if_();
        let how = dbl as i32 | (if round { 4 } else { 2 }) << 1;
        self.lanes(if dbl { 2 } else { 4 }, |g, l| {
            g.c.i32c(how).get(x);
            if dbl {
                g.c.lane(v::I64_EXTRACT, l);
            } else {
                g.c.lane(v::I32_EXTRACT, l).op(I64_EXTEND_I32_U);
            }
            g.c.call(g.env.fpcv).op(I32_WRAP).lane(v::I32_REPLACE, l);
        });
        self.c.set(r).end().get(r);
    }

    /// The two lower singles of the vector on the stack as doubles, and the reverse.
    fn vpromote(&mut self) {
        if self.quick() {
            self.c.simd(v::F64_PROMOTE_LOW);
            return;
        }
        let (x, r) = (self.tmp(V128), self.tmp(V128));
        self.c.set(x).get(x).simd(v::F64_PROMOTE_LOW).set(r).get(r).get(r).simd(v::F64_NE).simd(v::ANY_TRUE).if_();
        self.lanes(2, |g, l| {
            g.c.i32c(0).get(x).lane(v::I32_EXTRACT, l).op(I64_EXTEND_I32_U).call(g.env.fpcv).lane(v::I64_REPLACE, l);
        });
        self.c.set(r).end().get(r);
    }
    fn vdemote(&mut self) {
        if self.quick() {
            self.c.simd(v::F32_DEMOTE_ZERO);
            return;
        }
        let (x, r) = (self.tmp(V128), self.tmp(V128));
        let at = self.env.cpu;
        self.c.set(x).get(x).simd(v::F32_DEMOTE_ZERO).set(r).get(r).get(r).simd(v::F32_SUB).i32c(0).vmem(v::LOAD, at + cpu::SLOW).simd(v::OR);
        self.c.get(r).simd(v::F32_ABS).i32c(0).vmem(v::LOAD32_SPLAT, at + cpu::TINYF).simd(v::F32_LE).get(x).simd(v::F64_ABS);
        self.vzero();
        self.c.simd(v::F64_NE).get(x).shuffle(sh32(0, 2, 0, 2)).simd(v::AND).simd(v::OR).simd(v::ANY_TRUE).if_();
        self.lanes(2, |g, l| {
            g.c.i32c(1).get(x).lane(v::I64_EXTRACT, l).call(g.env.fpcv).op(I32_WRAP).lane(v::I32_REPLACE, l);
        });
        self.c.set(r).end().get(r);
    }

    fn shuffle(&mut self, ins: &Instruction, m: [u8; 16]) {
        self.vbin(ins, |g, _| {
            g.c.shuffle(m);
        });
    }

    fn round(&mut self, ins: &Instruction, dbl: bool, scalar: bool) {
        let imm = ins.immediate(ins.op_count() - 1) as u32 & 15;
        // 4: the mode in MXCSR
        let k = if imm & 4 != 0 { 0 } else { imm & 3 };
        let op = [v::F32_NEAREST, v::F32_FLOOR, v::F32_CEIL, v::F32_TRUNC][k as usize];
        let op64 = [v::F64_NEAREST, v::F64_FLOOR, v::F64_CEIL, v::F64_TRUNC][k as usize];
        let how = 8 | (imm as i32) << 8;
        if scalar {
            // 0x8d ceil, 0x8e floor, 0x8f trunc, 0x90 nearest; f64 from 0x9b
            let s = [3, 1, 0, 2][k as usize];
            let x = self.tmp(Self::fty(dbl));
            self.sun(ins, dbl, |g, b| {
                g.fsrc(ins, b, dbl);
                g.c.set(x);
                g.c.get(x).get(x).op(if dbl { F64_EQ + 1 } else { F32_EQ + 1 });
                if !g.quick() {
                    g.slow();
                    g.c.op(I32_OR);
                }
                g.c.if_t(Self::fty(dbl));
                g.c.i32c(how).get(x).get(x).get(x).call(if dbl { g.env.fp64 } else { g.env.fp32 });
                g.c.else_().get(x).op(if dbl { 0x9b } else { 0x8d } + s).end();
            });
        } else {
            let x = self.tmp(V128);
            self.vun(ins, |g, _| {
                g.c.set(x);
                g.c.get(x).get(x).simd(if dbl { v::F64_NE } else { v::F32_NE }).simd(v::ANY_TRUE);
                if !g.quick() {
                    g.slow();
                    g.c.op(I32_OR);
                }
                g.c.if_t(V128);
                g.c.i32c(how).get(x).get(x).get(x).call(if dbl { g.env.fpv64 } else { g.env.fpv32 });
                g.c.else_().get(x).simd(if dbl { op64 } else { op }).end();
            });
        }
    }

    fn fma(&mut self, ins: &Instruction, name: &str) -> bool {
        let (neg, rest) = match name.strip_prefix("Vfn") {
            Some(r) => (true, r),
            None => (false, name.strip_prefix("Vf").unwrap_or("")),
        };
        let Some(rest) = rest.strip_prefix('m') else { return false };
        let (sub, alt, rest) = if let Some(r) = rest.strip_prefix("addsub") {
            (false, true, r)
        } else if let Some(r) = rest.strip_prefix("subadd") {
            (true, true, r)
        } else if let Some(r) = rest.strip_prefix("add") {
            (false, false, r)
        } else if let Some(r) = rest.strip_prefix("sub") {
            (true, false, r)
        } else {
            return false;
        };
        if rest.len() != 5 {
            return false;
        }
        let (x, y, z) = match &rest[..3] {
            "132" => (0, 2, 1),
            "213" => (1, 0, 2),
            "231" => (1, 2, 0),
            _ => return false,
        };
        let dbl = rest.ends_with('d');
        let o = self.vop(ins, 2);
        let f = if dbl { self.env.fma } else { self.env.fmaf };
        let (ex, re) = if dbl { (v::F64_EXTRACT, v::F64_REPLACE) } else { (v::F32_EXTRACT, v::F32_REPLACE) };
        let r = self.tmp(V128);
        if rest.as_bytes()[3] == b's' {
            if dbl && self.is_scalar(o.d) {
                self.fsrc(ins, x, true);
                self.fsrc(ins, y, true);
                self.fsrc(ins, z, true);
                self.c.i32c(neg as i32 | (sub as i32) << 1).call(f);
                self.xset(o.d, 0);
                self.vend(&o);
                return true;
            }
            self.xget_v128(o.d);
            self.fsrc(ins, x, dbl);
            self.fsrc(ins, y, dbl);
            self.fsrc(ins, z, dbl);
            self.c.i32c(neg as i32 | (sub as i32) << 1).call(f).lane(re, 0);
            self.xset(o.d, 0);
            self.vend(&o);
            return true;
        }
        let ops = [self.tmp(V128), self.tmp(V128), self.tmp(V128)];
        let _ = r;
        for h in 0..o.n {
            for (i, k) in [x, y, z].into_iter().enumerate() {
                self.vsrc(ins, k, h);
                self.c.set(ops[i]);
            }
            self.lanes(if dbl { 2 } else { 4 }, |g, l| {
                // addsub: even elements subtract
                let sub = if alt { sub ^ (l & 1 == 0) } else { sub };
                g.c.get(ops[0]).lane(ex, l).get(ops[1]).lane(ex, l).get(ops[2]).lane(ex, l);
                g.c.i32c(neg as i32 | (sub as i32) << 1).call(f).lane(re, l);
            });
            self.xset(o.d, h);
        }
        self.vend(&o);
        true
    }

    /// Moves that copy whole registers.
    fn vmov(&mut self, ins: &Instruction) {
        let o = self.vop(ins, 1);
        if o.n == 1 && ins.op0_kind() == OpKind::Register && ins.op1_kind() == OpKind::Register {
            let s = ins.op_register(1).number();
            if self.is_scalar(o.d) {
                self.fsrc(ins, 1, true);
                self.xset(o.d, 0);
                self.vend(&o);
                return;
            }
            if self.is_scalar(s) {
                self.xget_v128(s);
                self.xset(o.d, 0);
                self.vend(&o);
                return;
            }
        }
        if ins.op0_kind() == OpKind::Memory {
            for h in 0..o.n {
                let off = self.ea(ins);
                self.vsrc(ins, 1, h);
                self.c.vmem(v::STORE, off + 16 * h as u32);
            }
        } else {
            for h in 0..o.n {
                self.vsrc(ins, 1, h);
                self.xset(o.d, h);
            }
            self.vend(&o);
        }
    }

    /// Loads of one element clear the rest; register moves only change the element.
    fn smov(&mut self, ins: &Instruction, dbl: bool) {
        let o = self.vop(ins, 1);
        if ins.op0_kind() == OpKind::Memory {
            let off = self.ea(ins);
            let s = ins.op_register(1).number();
            if dbl && self.is_scalar(s) {
                self.xget(s, 0);
                self.c.mem(F64_STORE, off);
            } else {
                self.xget(s, 0);
                self.c.vmem_lane(if dbl { v::STORE64_LANE } else { v::STORE32_LANE }, off, 0);
            }
        } else if ins.op1_kind() == OpKind::Memory {
            let off = self.ea(ins);
            if dbl && self.is_scalar(o.d) {
                self.c.mem(F64_LOAD, off);
            } else {
                self.c.vmem(if dbl { v::LOAD64_ZERO } else { v::LOAD32_ZERO }, off);
            }
            self.xset(o.d, 0);
            self.vend(&o);
        } else {
            let (a, b) = if ins.op_count() == 3 { (1, 2) } else { (0, 1) };
            if dbl && self.is_scalar(o.d) {
                self.fsrc(ins, b, true);
            } else if dbl && self.is_scalar(ins.op_register(b).number()) {
                self.xget_v128(ins.op_register(a).number());
                self.xget_op(ins, b);
                self.c.lane(v::F64_REPLACE, 0);
            } else {
                self.xget_op(ins, b);
                self.xget_v128(ins.op_register(a).number());
                self.c.shuffle(if dbl { sh64(0, 3) } else { sh32(0, 5, 6, 7) });
            }
            self.xset(o.d, 0);
            self.vend(&o);
        }
    }

    /// `movlps`, `movhps` and the like: one half to or from memory.
    fn half(&mut self, ins: &Instruction, high: u8) {
        if ins.op0_kind() == OpKind::Memory {
            let off = self.ea(ins);
            self.xget_op(ins, 1);
            self.c.vmem_lane(v::STORE64_LANE, off, high);
        } else {
            let o = self.vop(ins, 2);
            let off = self.ea(ins);
            self.xget_op(ins, o.a);
            self.c.vmem_lane(v::LOAD64_LANE, off, high);
            self.xset(o.d, 0);
            self.vend(&o);
        }
    }

    /// `movd` and `movq` between vector and other registers or memory.
    fn movdq(&mut self, ins: &Instruction, sz: u32) {
        let o = self.vop(ins, 1);
        let is_x = |i: u32| ins.op_kind(i) == OpKind::Register && ins.op_register(i).is_vector_register();
        if is_x(0) {
            if sz == 64 && self.is_scalar(o.d) {
                if is_x(1) {
                    self.fsrc(ins, 1, true);
                } else if ins.op1_kind() == OpKind::Memory {
                    let off = self.ea(ins);
                    self.c.mem(F64_LOAD, off);
                } else {
                    self.src(ins, 1, 64);
                    self.c.op(F64_REINTERPRET_I64);
                }
                self.xset(o.d, 0);
                self.vend(&o);
                return;
            }
            if is_x(1) {
                let s = ins.op_register(1).number();
                if sz == 64 && self.is_scalar(s) {
                    self.xget_v128(s);
                } else {
                    self.xget(s, 0);
                    self.vzero();
                    self.c.shuffle(sh64(0, 2));
                }
            } else if ins.op1_kind() == OpKind::Memory {
                let off = self.ea(ins);
                self.c.vmem(if sz == 64 { v::LOAD64_ZERO } else { v::LOAD32_ZERO }, off);
            } else {
                self.vzero();
                self.src(ins, 1, sz);
                self.c.lane(if sz == 64 { v::I64_REPLACE } else { v::I32_REPLACE }, 0);
            }
            self.xset(o.d, 0);
            self.vend(&o);
        } else if ins.op0_kind() == OpKind::Memory {
            let off = self.ea(ins);
            let s = ins.op_register(1).number();
            if sz == 64 && self.is_scalar(s) {
                self.xget(s, 0);
                self.c.mem(F64_STORE, off);
            } else {
                self.xget(s, 0);
                self.c.vmem_lane(if sz == 64 { v::STORE64_LANE } else { v::STORE32_LANE }, off, 0);
            }
        } else {
            let s = ins.op_register(1).number();
            if sz == 64 && self.is_scalar(s) {
                self.xget(s, 0);
                self.c.op(I64_REINTERPRET_F64);
            } else {
                let ex = if sz == 64 { v::I64_EXTRACT } else { v::I32_EXTRACT };
                self.xget(s, 0);
                self.c.lane(ex, 0);
            }
            self.set(gpr(ins.op0_register()).0, sz, false);
        }
    }

    /// Sign or zero extension of the low elements, `ssz` to `dsz` bits.
    fn vextend(&mut self, ins: &Instruction, ssz: u32, dsz: u32, signed: bool) {
        let o = self.vop(ins, 1);
        let bytes = 16 * ssz / dsz;
        let x = if ins.op1_kind() == OpKind::Register {
            let x = self.tmp(V128);
            self.xget_op(ins, 1);
            self.c.set(x);
            x
        } else {
            NO
        };
        for h in 0..o.n {
            let mut hi = false;
            if ins.op1_kind() == OpKind::Memory {
                let off = self.ea(ins) + bytes * h as u32;
                match bytes {
                    8 => {
                        self.c.vmem(v::LOAD64_ZERO, off);
                    }
                    4 => {
                        self.c.vmem(v::LOAD32_ZERO, off);
                    }
                    _ => {
                        self.c.mem(I32_LOAD16_U, off).simd(v::I32_SPLAT);
                    }
                }
            } else {
                self.c.get(x);
                if h == 1 {
                    if bytes == 8 {
                        hi = true;
                    } else {
                        let mut m = [0u8; 16];
                        for (i, b) in m.iter_mut().enumerate() {
                            *b = (bytes as u8 + i as u8) % 16;
                        }
                        self.c.get(x).shuffle(m);
                    }
                }
            }
            let mut s = ssz;
            while s < dsz {
                self.c.simd(match (s, signed, hi) {
                    (8, true, false) => v::I16_EXTEND_LOW_S,
                    (8, true, true) => v::I16_EXTEND_HIGH_S,
                    (8, false, false) => v::I16_EXTEND_LOW_U,
                    (8, false, true) => v::I16_EXTEND_HIGH_U,
                    (16, true, false) => v::I32_EXTEND_LOW_S,
                    (16, true, true) => v::I32_EXTEND_HIGH_S,
                    (16, false, false) => v::I32_EXTEND_LOW_U,
                    (16, false, true) => v::I32_EXTEND_HIGH_U,
                    (_, true, false) => v::I64_EXTEND_LOW_S,
                    (_, true, true) => v::I64_EXTEND_HIGH_S,
                    (_, false, false) => v::I64_EXTEND_LOW_U,
                    (_, false, true) => v::I64_EXTEND_HIGH_U,
                });
                hi = false;
                s *= 2;
            }
            self.xset(o.d, h);
        }
        self.vend(&o);
    }

    /// Horizontal operations on pairs of neighbours, first those of `a`, then of `b`.
    fn horizontal(&mut self, ins: &Instruction, even: [u8; 16], odd: [u8; 16], op: u32) {
        let (a, b) = (self.tmp(V128), self.tmp(V128));
        self.vbin(ins, |g, _| {
            g.c.set(b).set(a).get(a).get(b).shuffle(even).get(a).get(b).shuffle(odd).simd(op);
        });
    }
    fn fhorizontal(&mut self, ins: &Instruction, dbl: bool, f: Fp) {
        let (even, odd) = if dbl { (sh64(0, 2), sh64(1, 3)) } else { (sh32(0, 2, 4, 6), sh32(1, 3, 5, 7)) };
        let op = match (f, dbl) {
            (Fp::Add, true) => v::F64_ADD,
            (Fp::Add, _) => v::F32_ADD,
            (_, true) => v::F64_SUB,
            _ => v::F32_SUB,
        };
        if self.quick() {
            self.horizontal(ins, even, odd, op);
            return;
        }
        let (a, b, x, y) = (self.tmp(V128), self.tmp(V128), self.tmp(V128), self.tmp(V128));
        self.vbin(ins, |g, _| {
            g.c.set(b).set(a).get(a).get(b).shuffle(even).set(x).get(a).get(b).shuffle(odd).set(y).get(x).get(y).simd(op);
            g.vspecial(f, dbl, x, y);
        });
    }

    /// Writes scalar element `i` of the vector on the stack to operand 0.
    fn extract(&mut self, ins: &Instruction, sz: u32, i: u8) {
        if ins.op0_kind() == OpKind::Memory {
            let x = self.tmp(V128);
            self.c.set(x);
            let off = self.ea(ins);
            self.c.get(x).vmem_lane(
                match sz {
                    8 => v::STORE8_LANE,
                    16 => v::STORE16_LANE,
                    32 => v::STORE32_LANE,
                    _ => v::STORE64_LANE,
                },
                off,
                i,
            );
        } else {
            self.c.lane(
                match sz {
                    8 => v::I8_EXTRACT_U,
                    16 => v::I16_EXTRACT_U,
                    32 => v::I32_EXTRACT,
                    _ => v::I64_EXTRACT,
                },
                i,
            );
            self.set(gpr(ins.op0_register()).0, sz.max(32), false);
        }
    }

    fn insert(&mut self, ins: &Instruction, sz: u32) {
        let o = self.vop(ins, 2);
        let i = ins.immediate(ins.op_count() - 1) as u8 & (128 / sz - 1) as u8;
        if ins.op_kind(o.b) == OpKind::Memory {
            let off = self.ea(ins);
            self.xget_op(ins, o.a);
            self.c.vmem_lane(
                match sz {
                    8 => v::LOAD8_LANE,
                    16 => v::LOAD16_LANE,
                    32 => v::LOAD32_LANE,
                    _ => v::LOAD64_LANE,
                },
                off,
                i,
            );
        } else {
            self.xget_op(ins, o.a);
            let r = gpr(ins.op_register(o.b));
            self.get(r.0, sz.max(32), false);
            self.c.lane(
                match sz {
                    8 => v::I8_REPLACE,
                    16 => v::I16_REPLACE,
                    32 => v::I32_REPLACE,
                    _ => v::I64_REPLACE,
                },
                i,
            );
        }
        self.xset(o.d, 0);
        self.vend(&o);
    }

    /// Immediate-mask blend by `bytes`-wide elements.
    fn blend(&mut self, ins: &Instruction, bytes: usize) {
        let o = self.vop(ins, 2);
        let imm = ins.immediate(ins.op_count() - 1);
        for h in 0..o.n {
            let mut m = [0u8; 16];
            for (i, b) in m.iter_mut().enumerate() {
                let bit = if bytes == 2 { i / 2 } else { i / bytes + h * 16 / bytes };
                *b = i as u8 + if imm >> bit & 1 != 0 { 16 } else { 0 };
            }
            self.vsrc(ins, o.a, h);
            self.vsrc(ins, o.b, h);
            self.c.shuffle(m);
            self.xset(o.d, h);
        }
        self.vend(&o);
    }

    /// Selects by the top bit of each element of a mask.
    fn blendv(&mut self, ins: &Instruction, sz: u32) {
        let o = self.vop(ins, 2);
        for h in 0..o.n {
            self.vsrc(ins, o.b, h);
            self.vsrc(ins, o.a, h);
            if o.vex {
                self.xget(ins.op_register(3).number(), h);
            } else {
                self.xget(0, h);
            }
            if sz == 8 && host(BLENDV) {
                self.c.simd(265);
                self.xset(o.d, h);
                continue;
            }
            match sz {
                8 => self.c.i32c(7).simd(108),
                32 => self.c.i32c(31).simd(v::I32_SHR_S),
                _ => self.c.i32c(63).simd(204),
            };
            self.c.simd(v::BITSELECT);
            self.xset(o.d, h);
        }
        self.vend(&o);
    }

    pub fn sse(&mut self, ins: &Instruction) -> bool {
        let raw = ins.mnemonic();
        let m = plain(raw);
        match m {
            M::Movaps | M::Movups | M::Movapd | M::Movupd | M::Movdqa | M::Movdqu | M::Movntps | M::Movntpd | M::Movntdq | M::Movntdqa | M::Lddqu => {
                self.vmov(ins)
            }
            M::Movsd => self.smov(ins, true),
            M::Movss => self.smov(ins, false),
            M::Movd => self.movdq(ins, 32),
            M::Movq => self.movdq(ins, 64),
            M::Movlps | M::Movlpd => self.half(ins, 0),
            M::Movhps | M::Movhpd => self.half(ins, 1),
            M::Movhlps => self.shuffle(ins, sh64(3, 1)),
            M::Movlhps => self.shuffle(ins, sh64(0, 2)),
            M::Movddup => {
                let o = self.vop(ins, 1);
                if ins.op1_kind() == OpKind::Memory && o.n == 1 {
                    let off = self.ea(ins);
                    self.c.vmem(v::LOAD64_SPLAT, off);
                    self.xset(o.d, 0);
                    self.vend(&o);
                } else {
                    let x = self.tmp(V128);
                    self.vun(ins, |g, _| {
                        g.c.tee(x).get(x).shuffle(sh64(0, 0));
                    });
                }
            }
            M::Movshdup | M::Movsldup => {
                let x = self.tmp(V128);
                let s = if m == M::Movshdup { sh32(1, 1, 3, 3) } else { sh32(0, 0, 2, 2) };
                self.vun(ins, |g, _| {
                    g.c.tee(x).get(x).shuffle(s);
                });
            }
            M::Movmskps => self.maskmov(ins, v::I32_BITMASK, 4),
            M::Movmskpd => self.maskmov(ins, v::I64_BITMASK, 2),
            M::Pmovmskb => self.maskmov(ins, v::I8_BITMASK, 16),

            M::Addsd => self.sarith(ins, true, F32_ADD, Fp::Add),
            M::Addss => self.sarith(ins, false, F32_ADD, Fp::Add),
            M::Subsd => self.sarith(ins, true, F32_SUB, Fp::Sub),
            M::Subss => self.sarith(ins, false, F32_SUB, Fp::Sub),
            M::Mulsd => self.sarith(ins, true, F32_MUL, Fp::Mul),
            M::Mulss => self.sarith(ins, false, F32_MUL, Fp::Mul),
            M::Divsd => self.sarith(ins, true, F32_DIV, Fp::Div),
            M::Divss => self.sarith(ins, false, F32_DIV, Fp::Div),
            M::Minsd => self.sminmax(ins, true, F32_LT),
            M::Minss => self.sminmax(ins, false, F32_LT),
            M::Maxsd => self.sminmax(ins, true, F32_GT),
            M::Maxss => self.sminmax(ins, false, F32_GT),
            M::Sqrtsd | M::Sqrtss => {
                let dbl = m == M::Sqrtsd;
                let op = if dbl { F64_SQRT } else { F32_SQRT };
                if self.quick() {
                    self.sun(ins, dbl, |g, b| {
                        g.fsrc(ins, b, dbl);
                        g.c.op(op);
                    });
                } else {
                    let x = self.tmp(Self::fty(dbl));
                    self.sun(ins, dbl, |g, b| {
                        g.fsrc(ins, b, dbl);
                        g.c.set(x).get(x).op(op);
                        g.special(Fp::Sqrt, dbl, x, x);
                    });
                }
            }
            M::Addpd => self.varith(ins, true, v::F32_ADD, Fp::Add),
            M::Addps => self.varith(ins, false, v::F32_ADD, Fp::Add),
            M::Subpd => self.varith(ins, true, v::F32_SUB, Fp::Sub),
            M::Subps => self.varith(ins, false, v::F32_SUB, Fp::Sub),
            M::Mulpd => self.varith(ins, true, v::F32_MUL, Fp::Mul),
            M::Mulps => self.varith(ins, false, v::F32_MUL, Fp::Mul),
            M::Divpd => self.varith(ins, true, v::F32_DIV, Fp::Div),
            M::Divps => self.varith(ins, false, v::F32_DIV, Fp::Div),
            M::Minpd => self.vminmax(ins, true, v::F64_PMIN),
            M::Minps => self.vminmax(ins, false, v::F32_PMIN),
            M::Maxpd => self.vminmax(ins, true, v::F64_PMAX),
            M::Maxps => self.vminmax(ins, false, v::F32_PMAX),
            M::Sqrtpd | M::Sqrtps => {
                let dbl = m == M::Sqrtpd;
                let op = if dbl { v::F64_SQRT } else { v::F32_SQRT };
                if self.quick() {
                    self.vun(ins, |g, _| {
                        g.c.simd(op);
                    });
                } else {
                    let x = self.tmp(V128);
                    self.vun(ins, |g, _| {
                        g.c.set(x).get(x).simd(op);
                        g.vspecial(Fp::Sqrt, dbl, x, x);
                    });
                }
            }
            M::Rcpss | M::Rsqrtss => self.sun(ins, false, |g, b| {
                g.c.f32c(1.0);
                g.fsrc(ins, b, false);
                if m == M::Rsqrtss {
                    g.c.op(F32_SQRT);
                }
                g.c.op(F32_DIV);
            }),
            M::Rcpps | M::Rsqrtps => {
                let x = self.tmp(V128);
                self.vun(ins, |g, _| {
                    if m == M::Rsqrtps {
                        g.c.simd(v::F32_SQRT);
                    }
                    g.c.set(x).f32c(1.0).simd(v::F32_SPLAT).get(x).simd(v::F32_DIV);
                });
            }
            M::Andps | M::Andpd | M::Pand => {
                let o = self.vop(ins, 2);
                if o.n == 1 && m != M::Pand {
                    if let Some(c) = ro_const16(self.img, ins, o.b) {
                        if self.is_scalar(o.d) && (c == [0x7fff_ffff_ffff_ffff, 0] || c == [0x7fff_ffff_ffff_ffff, 0x7fff_ffff_ffff_ffff]) {
                            self.fsrc(ins, o.a, true);
                            self.c.op(F64_ABS);
                            self.xset(o.d, 0);
                            self.vend(&o);
                            return true;
                        }
                        if !self.is_scalar(o.d) && c == [0x7fff_ffff_ffff_ffff, 0x7fff_ffff_ffff_ffff] {
                            self.vsrc(ins, o.a, 0);
                            self.c.simd(v::F64_ABS);
                            self.xset(o.d, 0);
                            self.vend(&o);
                            return true;
                        }
                    }
                }
                self.vbin1(ins, v::AND);
            }
            M::Orps | M::Orpd | M::Por => self.vbin1(ins, v::OR),
            M::Xorps | M::Xorpd | M::Pxor => {
                let n = ins.op_count();
                let o = self.vop(ins, 2);
                if ins.op_kind(n - 1) == OpKind::Register && ins.op_register(n - 1) == ins.op_register(n - 2) {
                    if o.n == 1 && self.is_scalar(o.d) {
                        self.c.f64c(0.0);
                        self.xset(o.d, 0);
                        self.vend(&o);
                    } else {
                        for h in 0..if o.vex { 2 } else { 1 } {
                            self.vzero();
                            self.xset(o.d, h);
                        }
                    }
                } else {
                    if o.n == 1 && m != M::Pxor {
                        if let Some(c) = ro_const16(self.img, ins, o.b) {
                            if self.is_scalar(o.d) && c == [0x8000_0000_0000_0000, 0] {
                                self.fsrc(ins, o.a, true);
                                self.c.op(F64_NEG);
                                self.xset(o.d, 0);
                                self.vend(&o);
                                return true;
                            }
                            if !self.is_scalar(o.d) && c == [0x8000_0000_0000_0000, 0x8000_0000_0000_0000] {
                                self.vsrc(ins, o.a, 0);
                                self.c.simd(v::F64_NEG);
                                self.xset(o.d, 0);
                                self.vend(&o);
                                return true;
                            }
                        }
                    }
                    self.vbin1(ins, v::XOR);
                }
            }
            M::Andnps | M::Andnpd | M::Pandn => self.vrev(ins, v::ANDNOT),
            M::Cmppd => self.fcmp(ins, true, false),
            M::Cmpps => self.fcmp(ins, false, false),
            M::Cmpsd => self.fcmp(ins, true, true),
            M::Cmpss => self.fcmp(ins, false, true),
            M::Ucomisd => self.comis(ins, true, Fp::Quiet),
            M::Comisd => self.comis(ins, true, Fp::Order),
            M::Ucomiss => self.comis(ins, false, Fp::Quiet),
            M::Comiss => self.comis(ins, false, Fp::Order),
            M::Addsubpd | M::Addsubps => {
                let dbl = m == M::Addsubpd;
                let mut sign = [0u8; 16];
                if dbl {
                    sign[7] = 0x80
                } else {
                    sign[3] = 0x80;
                    sign[11] = 0x80
                }
                let add = if dbl { v::F64_ADD } else { v::F32_ADD };
                if self.quick() {
                    self.vbin(ins, |g, _| {
                        g.c.vconst(sign).simd(v::XOR).simd(add);
                    });
                } else {
                    let (a, b) = (self.tmp(V128), self.tmp(V128));
                    self.vbin(ins, |g, _| {
                        g.c.set(b).set(a).get(a).get(b).vconst(sign).simd(v::XOR).simd(add);
                        g.vspecial(Fp::AddSub, dbl, a, b);
                    });
                }
            }
            M::Haddpd => self.fhorizontal(ins, true, Fp::Add),
            M::Haddps => self.fhorizontal(ins, false, Fp::Add),
            M::Hsubpd => self.fhorizontal(ins, true, Fp::Sub),
            M::Hsubps => self.fhorizontal(ins, false, Fp::Sub),
            M::Phaddd => self.horizontal(ins, sh32(0, 2, 4, 6), sh32(1, 3, 5, 7), v::I32_ADD),
            M::Phsubd => self.horizontal(ins, sh32(0, 2, 4, 6), sh32(1, 3, 5, 7), v::I32_SUB),
            M::Phaddw => self.horizontal(ins, sh16([0, 2, 4, 6, 8, 10, 12, 14]), sh16([1, 3, 5, 7, 9, 11, 13, 15]), v::I16_ADD),
            M::Phsubw => self.horizontal(ins, sh16([0, 2, 4, 6, 8, 10, 12, 14]), sh16([1, 3, 5, 7, 9, 11, 13, 15]), v::I16_SUB),
            M::Roundsd => self.round(ins, true, true),
            M::Roundss => self.round(ins, false, true),
            M::Roundpd => self.round(ins, true, false),
            M::Roundps => self.round(ins, false, false),

            M::Cvtsi2sd | M::Cvtsi2ss => {
                let dbl = m == M::Cvtsi2sd;
                let sz = Self::op_size(ins, ins.op_count() - 1);
                let op = match (dbl, sz) {
                    (true, 64) => F64_CONVERT_I64_S,
                    (true, _) => F64_CONVERT_I32_S,
                    (false, 64) => F32_CONVERT_I64_S,
                    _ => F32_CONVERT_I32_S,
                };
                let inexact = !(dbl && sz == 32);
                if !inexact || self.quick() || self.fast_flags {
                    self.sun(ins, dbl, |g, b| {
                        g.src(ins, b, sz);
                        g.c.op(op);
                    });
                } else {
                    let x = self.tmp(if sz == 64 { I64 } else { I32 });
                    self.sun(ins, dbl, |g, b| {
                        g.src(ins, b, sz);
                        g.c.set(x);
                        g.slow();
                        g.c.if_t(Self::fty(dbl)).i32c(2 | dbl as i32).get(x);
                        if sz == 32 {
                            g.c.op(I64_EXTEND_I32_S);
                        }
                        g.c.call(g.env.fpcv);
                        if dbl {
                            g.c.op(F64_REINTERPRET_I64);
                        } else {
                            g.c.op(I32_WRAP).op(F32_REINTERPRET_I32);
                        }
                        g.c.else_().get(x).op(op).end();
                    });
                }
            }
            M::Cvttsd2si | M::Cvtsd2si | M::Cvttss2si | M::Cvtss2si => {
                let dbl = matches!(m, M::Cvttsd2si | M::Cvtsd2si);
                let (n, sz, _) = gpr(ins.op0_register());
                self.fsrc(ins, 1, dbl);
                self.to_int(dbl, sz, matches!(m, M::Cvtsd2si | M::Cvtss2si));
                self.set(n, sz, false);
            }
            M::Cvtss2sd => {
                let x = self.tmp(F32);
                self.sun(ins, true, |g, b| {
                    g.fsrc(ins, b, false);
                    if g.quick() {
                        g.c.op(F64_PROMOTE);
                        return;
                    }
                    g.c.set(x).get(x).get(x).op(F32_EQ).if_t(F64).get(x).op(F64_PROMOTE).else_();
                    g.c.i32c(0).get(x).op(I32_REINTERPRET_F32).op(I64_EXTEND_I32_U).call(g.env.fpcv).op(F64_REINTERPRET_I64).end();
                });
            }
            M::Cvtsd2ss => {
                if self.quick() {
                    self.sun(ins, false, |g, b| {
                        g.fsrc(ins, b, true);
                        g.c.op(F32_DEMOTE);
                    });
                } else {
                    let (x, r, mag) = (self.tmp(F64), self.tmp(F32), self.tmp(F32));
                    self.sun(ins, false, |g, b| {
                        g.fsrc(ins, b, true);
                        g.c.set(x).get(x).op(F32_DEMOTE).tee(r).op(F32_ABS).tee(mag).i32c(0).mem(F32_LOAD, g.env.cpu + cpu::LIMITF).op(F32_LT);
                        g.c.i32c(0).mem(F32_LOAD, g.env.cpu + cpu::TINYF).get(mag).op(F32_LT).op(I32_AND).if_t(F32).get(r).else_();
                        g.c.i32c(1).get(x).op(I64_REINTERPRET_F64).call(g.env.fpcv).op(I32_WRAP).op(F32_REINTERPRET_I32).end();
                    });
                }
            }
            M::Cvtdq2pd | M::Cvtps2pd => {
                let o = self.vop(ins, 1);
                let x = self.tmp(V128);
                if ins.op1_kind() == OpKind::Memory {
                    let off = self.ea(ins);
                    self.c.vmem(if o.n == 2 { v::LOAD } else { v::LOAD64_ZERO }, off);
                } else {
                    self.xget_op(ins, 1);
                }
                self.c.set(x);
                for h in 0..o.n {
                    self.c.get(x);
                    if h == 1 {
                        self.c.get(x).shuffle(sh64(1, 1));
                    }
                    if m == M::Cvtps2pd {
                        self.vpromote();
                    } else {
                        self.c.simd(v::F64_CONVERT_LOW_I32_S);
                    }
                    self.xset(o.d, h);
                }
                self.vend(&o);
            }
            M::Cvtdq2ps => {
                if self.quick() {
                    self.vun(ins, |g, _| {
                        g.c.simd(v::F32_CONVERT_I32_S);
                    });
                } else {
                    let x = self.tmp(V128);
                    self.vun(ins, |g, _| {
                        g.c.set(x);
                        g.slow();
                        g.c.if_t(V128);
                        g.lanes(4, |g, l| {
                            g.c.i32c(2).get(x).lane(v::I32_EXTRACT, l).op(I64_EXTEND_I32_S).call(g.env.fpcv).op(I32_WRAP).lane(v::I32_REPLACE, l);
                        });
                        g.c.else_().get(x).simd(v::F32_CONVERT_I32_S).end();
                    });
                }
            }
            M::Cvtpd2ps | M::Cvttpd2dq | M::Cvtpd2dq => {
                let wide = ins.op1_kind() == OpKind::Register && ins.op1_register().is_ymm() || ins.memory_size().size() == 32;
                let vex = self.vop(ins, 1).vex;
                let d = ins.op0_register().number();
                let (x, lo) = (self.tmp(V128), self.tmp(V128));
                for h in 0..1 + wide as usize {
                    self.vsrc(ins, 1, h);
                    if m == M::Cvtpd2ps {
                        self.vdemote();
                    } else {
                        self.c.set(x);
                        self.vto_int(true, x, m == M::Cvtpd2dq);
                    }
                    if h == 0 {
                        self.c.set(lo);
                    } else {
                        self.c.set(x).get(lo).get(x).shuffle(sh64(0, 2)).set(lo);
                    }
                }
                self.c.get(lo);
                self.xset(d, 0);
                if vex {
                    self.vzero();
                    self.xset(d, 1);
                }
            }
            M::Cvttps2dq | M::Cvtps2dq => {
                let x = self.tmp(V128);
                self.vun(ins, |g, _| {
                    g.c.set(x);
                    g.vto_int(false, x, m == M::Cvtps2dq);
                });
            }

            M::Unpcklps | M::Punpckldq => self.shuffle(ins, sh32(0, 4, 1, 5)),
            M::Unpckhps | M::Punpckhdq => self.shuffle(ins, sh32(2, 6, 3, 7)),
            M::Unpcklpd | M::Punpcklqdq => self.shuffle(ins, sh64(0, 2)),
            M::Unpckhpd | M::Punpckhqdq => self.shuffle(ins, sh64(1, 3)),
            M::Punpcklwd => self.shuffle(ins, sh16([0, 8, 1, 9, 2, 10, 3, 11])),
            M::Punpckhwd => self.shuffle(ins, sh16([4, 12, 5, 13, 6, 14, 7, 15])),
            M::Punpcklbw => self.shuffle(ins, [0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23]),
            M::Punpckhbw => self.shuffle(ins, [8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31]),
            M::Shufps => {
                let i = ins.immediate(ins.op_count() - 1) as u8;
                self.shuffle(ins, sh32(i & 3, i >> 2 & 3, 4 + (i >> 4 & 3), 4 + (i >> 6)));
            }
            M::Shufpd => {
                let i = ins.immediate(ins.op_count() - 1) as u8;
                self.vbin(ins, |g, h| {
                    let i = i >> (2 * h);
                    g.c.shuffle(sh64(i & 1, 2 + (i >> 1 & 1)));
                });
            }
            M::Pshufd | M::Pshuflw | M::Pshufhw => {
                let i = ins.immediate(ins.op_count() - 1) as u8;
                let p = [i & 3, i >> 2 & 3, i >> 4 & 3, i >> 6];
                let s = match m {
                    M::Pshufd => sh32(p[0], p[1], p[2], p[3]),
                    M::Pshuflw => sh16([p[0], p[1], p[2], p[3], 4, 5, 6, 7]),
                    _ => sh16([0, 1, 2, 3, 4 + p[0], 4 + p[1], 4 + p[2], 4 + p[3]]),
                };
                let x = self.tmp(V128);
                self.vun(ins, |g, _| {
                    g.c.tee(x).get(x).shuffle(s);
                });
            }
            M::Pshufb if host(SWIZZLE) => self.vbin1(ins, 256),
            M::Pshufb => self.vbin(ins, |g, _| {
                g.c.vconst([0x8f; 16]).simd(v::AND).simd(v::SWIZZLE);
            }),
            M::Palignr => {
                let i = (ins.immediate(ins.op_count() - 1) as u32).min(32);
                self.vbin(ins, |g, _| {
                    // b:a shifted right by i bytes
                    let (a, b) = (g.tmp(V128), g.tmp(V128));
                    g.c.set(b).set(a);
                    let (lo, hi, k) = if i < 16 { (Some(b), Some(a), i) } else { (Some(a), None, i - 16) };
                    for x in [lo, hi] {
                        match x {
                            Some(l) => {
                                g.c.get(l);
                            }
                            None => g.vzero(),
                        }
                    }
                    let mut s = [0u8; 16];
                    for (j, x) in s.iter_mut().enumerate() {
                        *x = (j as u32 + k).min(31) as u8;
                    }
                    g.c.shuffle(s);
                });
            }
            M::Pslldq => self.vbytes(ins, true),
            M::Psrldq => self.vbytes(ins, false),
            M::Pinsrb => self.insert(ins, 8),
            M::Pinsrw => self.insert(ins, 16),
            M::Pinsrd => self.insert(ins, 32),
            M::Pinsrq => self.insert(ins, 64),
            M::Pextrb | M::Pextrw | M::Pextrd | M::Pextrq | M::Extractps => {
                let sz = match m {
                    M::Pextrb => 8,
                    M::Pextrw => 16,
                    M::Pextrq => 64,
                    _ => 32,
                };
                let i = ins.immediate(2) as u8 & (128 / sz - 1) as u8;
                self.xget_op(ins, 1);
                self.extract(ins, sz, i);
            }
            M::Insertps => {
                let o = self.vop(ins, 2);
                let i = ins.immediate(ins.op_count() - 1) as u8;
                if ins.op_kind(o.b) == OpKind::Memory {
                    let off = self.ea(ins);
                    self.xget_op(ins, o.a);
                    self.c.vmem_lane(v::LOAD32_LANE, off, i >> 4 & 3);
                } else {
                    self.xget_op(ins, o.a);
                    self.xget_op(ins, o.b);
                    self.c.lane(v::F32_EXTRACT, i >> 6).lane(v::F32_REPLACE, i >> 4 & 3);
                }
                for l in 0..4 {
                    if i >> l & 1 != 0 {
                        self.c.f32c(0.0).lane(v::F32_REPLACE, l);
                    }
                }
                self.xset(o.d, 0);
                self.vend(&o);
            }
            M::Pblendw => self.blend(ins, 2),
            M::Blendps => self.blend(ins, 4),
            M::Blendpd => self.blend(ins, 8),
            M::Pblendvb => self.blendv(ins, 8),
            M::Blendvps => self.blendv(ins, 32),
            M::Blendvpd => self.blendv(ins, 64),

            M::Paddb => self.vbin1(ins, v::I8_ADD),
            M::Paddw => self.vbin1(ins, v::I16_ADD),
            M::Paddd => self.vbin1(ins, v::I32_ADD),
            M::Paddq => self.vbin1(ins, v::I64_ADD),
            M::Psubb => self.vbin1(ins, v::I8_SUB),
            M::Psubw => self.vbin1(ins, v::I16_SUB),
            M::Psubd => self.vbin1(ins, v::I32_SUB),
            M::Psubq => self.vbin1(ins, v::I64_SUB),
            M::Paddsb => self.vbin1(ins, v::I8_ADD_SAT_S),
            M::Paddsw => self.vbin1(ins, v::I16_ADD_SAT_S),
            M::Paddusb => self.vbin1(ins, v::I8_ADD_SAT_U),
            M::Paddusw => self.vbin1(ins, v::I16_ADD_SAT_U),
            M::Psubsb => self.vbin1(ins, v::I8_SUB_SAT_S),
            M::Psubsw => self.vbin1(ins, v::I16_SUB_SAT_S),
            M::Psubusb => self.vbin1(ins, v::I8_SUB_SAT_U),
            M::Psubusw => self.vbin1(ins, v::I16_SUB_SAT_U),
            M::Pmullw => self.vbin1(ins, v::I16_MUL),
            M::Pmulld => self.vbin1(ins, v::I32_MUL),
            M::Pmaddwd => self.vbin1(ins, v::I32_DOT),
            M::Pmulhw | M::Pmulhuw => {
                let (lo, hi) = if m == M::Pmulhw {
                    (v::I32_EXTMUL_LOW_S, v::I32_EXTMUL_HIGH_S)
                } else {
                    (v::I32_EXTMUL_LOW_U, v::I32_EXTMUL_HIGH_U)
                };
                let (a, b) = (self.tmp(V128), self.tmp(V128));
                self.vbin(ins, |g, _| {
                    g.c.set(b).set(a).get(a).get(b).simd(lo).get(a).get(b).simd(hi);
                    g.c.shuffle(sh16([1, 3, 5, 7, 9, 11, 13, 15]));
                });
            }
            M::Pmulhrsw if host(Q15) => self.vbin1(ins, 273),
            M::Pmulhrsw => self.vbin(ins, |g, _| {
                // Like q15mulr, except that MIN * MIN does not saturate.
                let r = g.tmp(V128);
                g.c.simd(130).tee(r).get(r).i32c(0x7fff).simd(v::I16_SPLAT).simd(v::I16_EQ);
                g.c.simd(v::XOR);
            }),
            M::Pmaddubsw if host(DOT) => self.vrev(ins, 274),
            M::Pmaddubsw => {
                let (a, b) = (self.tmp(V128), self.tmp(V128));
                self.vbin(ins, |g, _| {
                    // unsigned a, signed b: multiply even and odd bytes as words, add saturating
                    g.c.set(b).set(a);
                    g.c.get(a).i32c(255).simd(v::I16_SPLAT).simd(v::AND);
                    g.c.get(b).i32c(8).simd(v::I16_SHL).i32c(8).simd(v::I16_SHR_S).simd(v::I16_MUL);
                    g.c.get(a).i32c(8).simd(v::I16_SHR_U).get(b).i32c(8).simd(v::I16_SHR_S).simd(v::I16_MUL);
                    g.c.simd(v::I16_ADD_SAT_S);
                });
            }
            M::Pmuludq | M::Pmuldq => {
                let (a, b) = (self.tmp(V128), self.tmp(V128));
                let op = if m == M::Pmuludq { v::I64_EXTMUL_LOW_U } else { v::I64_EXTMUL_LOW_S };
                self.vbin(ins, |g, _| {
                    g.c.set(b).set(a).get(a).get(a).shuffle(sh32(0, 2, 0, 2)).get(b).get(b).shuffle(sh32(0, 2, 0, 2)).simd(op);
                });
            }
            M::Psadbw => {
                let (a, b, x) = (self.tmp(V128), self.tmp(V128), self.tmp(V128));
                self.vbin(ins, |g, _| {
                    g.c.set(b).set(a).get(a).get(b).simd(v::I8_SUB_SAT_U).get(b).get(a).simd(v::I8_SUB_SAT_U).simd(v::OR);
                    g.c.simd(v::I16_EXTADD_I8_U).simd(v::I32_EXTADD_I16_U).set(x);
                    // two sums of 32 bits each, in the pairs of lanes
                    g.c.get(x).i64c(0xffff_ffff).simd(v::I64_SPLAT).simd(v::AND).get(x).i32c(32).simd(v::I64_SHR_U).simd(v::I64_ADD);
                });
            }
            M::Pavgb => self.vbin1(ins, v::I8_AVGR_U),
            M::Pavgw => self.vbin1(ins, v::I16_AVGR_U),
            M::Pminub => self.vbin1(ins, v::I8_MIN_U),
            M::Pminsb => self.vbin1(ins, v::I8_MIN_S),
            M::Pminuw => self.vbin1(ins, v::I16_MIN_U),
            M::Pminsw => self.vbin1(ins, v::I16_MIN_S),
            M::Pminud => self.vbin1(ins, v::I32_MIN_U),
            M::Pminsd => self.vbin1(ins, v::I32_MIN_S),
            M::Pmaxub => self.vbin1(ins, v::I8_MAX_U),
            M::Pmaxsb => self.vbin1(ins, v::I8_MAX_S),
            M::Pmaxuw => self.vbin1(ins, v::I16_MAX_U),
            M::Pmaxsw => self.vbin1(ins, v::I16_MAX_S),
            M::Pmaxud => self.vbin1(ins, v::I32_MAX_U),
            M::Pmaxsd => self.vbin1(ins, v::I32_MAX_S),
            M::Pabsb => self.vun(ins, |g, _| {
                g.c.simd(v::I8_ABS);
            }),
            M::Pabsw => self.vun(ins, |g, _| {
                g.c.simd(v::I16_ABS);
            }),
            M::Pabsd => self.vun(ins, |g, _| {
                g.c.simd(v::I32_ABS);
            }),
            M::Pcmpeqb => self.vbin1(ins, v::I8_EQ),
            M::Pcmpeqw => self.vbin1(ins, v::I16_EQ),
            M::Pcmpeqd => self.vbin1(ins, v::I32_EQ),
            M::Pcmpeqq => self.vbin1(ins, v::I64_EQ),
            M::Pcmpgtb => self.vbin1(ins, v::I8_GT_S),
            M::Pcmpgtw => self.vbin1(ins, v::I16_GT_S),
            M::Pcmpgtd => self.vbin1(ins, v::I32_GT_S),
            M::Pcmpgtq => self.vbin1(ins, v::I64_GT_S),
            M::Packsswb => self.vbin1(ins, v::I8_NARROW_I16_S),
            M::Packuswb => self.vbin1(ins, v::I8_NARROW_I16_U),
            M::Packssdw => self.vbin1(ins, v::I16_NARROW_I32_S),
            M::Packusdw => self.vbin1(ins, v::I16_NARROW_I32_U),
            M::Psignb | M::Psignw | M::Psignd => {
                let (a, b, z) = (self.tmp(V128), self.tmp(V128), self.tmp(V128));
                let (neg, gt) = match m {
                    M::Psignb => (v::I8_NEG, v::I8_GT_S),
                    M::Psignw => (v::I16_NEG, v::I16_GT_S),
                    _ => (v::I32_NEG, v::I32_GT_S),
                };
                self.vbin(ins, |g, _| {
                    g.c.set(b).set(a);
                    g.vzero();
                    g.c.set(z);
                    g.c.get(a).simd(neg).get(z).get(b).simd(gt).simd(v::AND);
                    g.c.get(a).get(b).get(z).simd(gt).simd(v::AND).simd(v::OR);
                });
            }
            M::Psllw => self.vshift(ins, 16, v::I16_SHL, false),
            M::Pslld => self.vshift(ins, 32, v::I32_SHL, false),
            M::Psllq => self.vshift(ins, 64, v::I64_SHL, false),
            M::Psrlw => self.vshift(ins, 16, v::I16_SHR_U, false),
            M::Psrld => self.vshift(ins, 32, v::I32_SHR_U, false),
            M::Psrlq => self.vshift(ins, 64, v::I64_SHR_U, false),
            M::Psraw => self.vshift(ins, 16, v::I16_SHR_S, true),
            M::Psrad => self.vshift(ins, 32, v::I32_SHR_S, true),
            M::Pmovzxbw => self.vextend(ins, 8, 16, false),
            M::Pmovzxbd => self.vextend(ins, 8, 32, false),
            M::Pmovzxbq => self.vextend(ins, 8, 64, false),
            M::Pmovzxwd => self.vextend(ins, 16, 32, false),
            M::Pmovzxwq => self.vextend(ins, 16, 64, false),
            M::Pmovzxdq => self.vextend(ins, 32, 64, false),
            M::Pmovsxbw => self.vextend(ins, 8, 16, true),
            M::Pmovsxbd => self.vextend(ins, 8, 32, true),
            M::Pmovsxbq => self.vextend(ins, 8, 64, true),
            M::Pmovsxwd => self.vextend(ins, 16, 32, true),
            M::Pmovsxwq => self.vextend(ins, 16, 64, true),
            M::Pmovsxdq => self.vextend(ins, 32, 64, true),
            M::Ptest | M::Vtestps | M::Vtestpd => {
                if !self.need(ALL) {
                    return true;
                }
                let wide = ins.op0_register().is_ymm();
                let (want_z, want_c) = (self.need(ZF), self.need(CF));
                if want_z || want_c {
                    let z = if want_z { self.tmp(I32) } else { NO };
                    let c = if want_c { self.tmp(I32) } else { NO };
                    let (va, vb) = if want_z && want_c { (self.tmp(V128), self.tmp(V128)) } else { (NO, NO) };
                    for h in 0..1 + wide as usize {
                        if want_z && want_c {
                            self.vsrc(ins, 0, h);
                            self.c.set(va);
                            self.vsrc(ins, 1, h);
                            self.c.set(vb);
                            self.c.get(va).get(vb).simd(v::AND);
                            self.top_bits(m);
                            self.c.simd(v::ANY_TRUE);
                            if h > 0 {
                                self.c.get(z).op(I32_OR);
                            }
                            self.c.set(z);
                            self.c.get(vb).get(va).simd(v::ANDNOT);
                            self.top_bits(m);
                            self.c.simd(v::ANY_TRUE);
                            if h > 0 {
                                self.c.get(c).op(I32_OR);
                            }
                            self.c.set(c);
                        } else if want_z {
                            self.vsrc(ins, 0, h);
                            self.vsrc(ins, 1, h);
                            self.c.simd(v::AND);
                            self.top_bits(m);
                            self.c.simd(v::ANY_TRUE);
                            if h > 0 {
                                self.c.get(z).op(I32_OR);
                            }
                            self.c.set(z);
                        } else {
                            self.vsrc(ins, 1, h);
                            self.vsrc(ins, 0, h);
                            self.c.simd(v::ANDNOT);
                            self.top_bits(m);
                            self.c.simd(v::ANY_TRUE);
                            if h > 0 {
                                self.c.get(c).op(I32_OR);
                            }
                            self.c.set(c);
                        }
                    }
                    if want_z {
                        self.c.get(z).op(I32_EQZ);
                        self.set_flag(ZF);
                    }
                    if want_c {
                        self.c.get(c).op(I32_EQZ);
                        self.set_flag(CF);
                    }
                }
                for f in [SF, OF, AF, PF] {
                    if self.need(f) {
                        self.const_flag(f, false);
                    }
                }
            }

            M::Maskmovdqu | M::Vmaskmovdqu => {
                let (a, b) = (self.tmp(V128), self.tmp(V128));
                self.xget_op(ins, 1);
                self.c.set(a);
                self.xget_op(ins, 2);
                self.c.set(b);
                self.masked(a, b, 16);
            }
            M::Ldmxcsr => {
                let off = self.ea(ins);
                self.c.mem(I32_LOAD, off).call(self.env.set_mxcsr);
            }
            M::Stmxcsr => {
                let off = self.ea(ins);
                self.c.i32c(0).mem(I32_LOAD, self.env.cpu + cpu::MXCSR).mem(I32_STORE, off);
            }
            _ => return self.avx(ins, raw),
        }
        true
    }

    fn top_bits(&mut self, m: M) {
        match m {
            M::Vtestps => {
                self.c.i32c(i32::MIN).simd(v::I32_SPLAT).simd(v::AND);
            }
            M::Vtestpd => {
                self.c.i64c(i64::MIN).simd(v::I64_SPLAT).simd(v::AND);
            }
            _ => {}
        }
    }

    fn maskmov(&mut self, ins: &Instruction, op: u32, lanes: i32) {
        let (n, _, _) = gpr(ins.op0_register());
        self.vsrc(ins, 1, 0);
        self.c.simd(op);
        if ins.op1_register().is_ymm() {
            self.vsrc(ins, 1, 1);
            self.c.simd(op).i32c(lanes).op(I32_SHL).op(I32_OR);
        }
        self.set(n, 32, false);
    }

    /// AVX instructions without an SSE counterpart.
    fn avx(&mut self, ins: &Instruction, m: M) -> bool {
        let o = self.vop(ins, 1);
        match m {
            // The upper halves are caller-saved and dead after this.
            M::Vzeroupper => {}
            M::Vzeroall => {
                for n in 0..16 {
                    for h in 0..2 {
                        self.vzero();
                        self.xset(n, h);
                    }
                }
            }
            M::Vbroadcastss | M::Vbroadcastsd | M::Vpbroadcastb | M::Vpbroadcastw | M::Vpbroadcastd | M::Vpbroadcastq => {
                let (load, bytes) = match m {
                    M::Vpbroadcastb => (v::LOAD8_SPLAT, 1u8),
                    M::Vpbroadcastw => (v::LOAD16_SPLAT, 2),
                    M::Vbroadcastss | M::Vpbroadcastd => (v::LOAD32_SPLAT, 4),
                    _ => (v::LOAD64_SPLAT, 8),
                };
                let x = self.tmp(V128);
                if ins.op1_kind() == OpKind::Memory {
                    let off = self.ea(ins);
                    self.c.vmem(load, off).set(x);
                } else {
                    let mut s = [0; 16];
                    for (i, b) in s.iter_mut().enumerate() {
                        *b = i as u8 % bytes;
                    }
                    self.xget_op(ins, 1);
                    self.c.tee(x).get(x).shuffle(s).set(x);
                }
                for h in 0..o.n {
                    self.c.get(x);
                    self.xset(o.d, h);
                }
                self.vend(&o);
            }
            M::Vbroadcastf128 | M::Vbroadcasti128 => {
                let x = self.tmp(V128);
                let off = self.ea(ins);
                self.c.vmem(v::LOAD, off).tee(x);
                self.xset(o.d, 0);
                self.c.get(x);
                self.xset(o.d, 1);
            }
            M::Vextractf128 | M::Vextracti128 => {
                let h = ins.immediate(2) as usize & 1;
                if ins.op0_kind() == OpKind::Memory {
                    let off = self.ea(ins);
                    self.xget(ins.op1_register().number(), h);
                    self.c.vmem(v::STORE, off);
                } else {
                    self.xget(ins.op1_register().number(), h);
                    self.xset(o.d, 0);
                    self.vzero();
                    self.xset(o.d, 1);
                }
            }
            M::Vinsertf128 | M::Vinserti128 => {
                let h = ins.immediate(3) as usize & 1;
                let x = self.tmp(V128);
                self.vsrc(ins, 2, 0);
                self.c.set(x);
                self.xget(ins.op1_register().number(), 1 - h);
                self.xset(o.d, 1 - h);
                self.c.get(x);
                self.xset(o.d, h);
            }
            M::Vperm2f128 | M::Vperm2i128 => {
                let i = ins.immediate(3) as usize;
                let t = [self.tmp(V128), self.tmp(V128)];
                for h in 0..2 {
                    let s = i >> (4 * h);
                    if s & 8 != 0 {
                        self.vzero();
                    } else {
                        self.vsrc(ins, 1 + (s as u32 >> 1 & 1), s & 1);
                    }
                    self.c.set(t[h]);
                }
                for h in 0..2 {
                    self.c.get(t[h]);
                    self.xset(o.d, h);
                }
            }
            M::Vpermq | M::Vpermpd if ins.op2_kind() != OpKind::Register && ins.op2_kind() != OpKind::Memory => {
                let i = ins.immediate(2) as u8;
                let (a, b) = (self.tmp(V128), self.tmp(V128));
                self.vsrc(ins, 1, 0);
                self.c.set(a);
                self.vsrc(ins, 1, 1);
                self.c.set(b);
                for h in 0..2 {
                    let i = i >> (4 * h);
                    self.c.get(a).get(b).shuffle(sh64(i & 3, i >> 2 & 3));
                    self.xset(o.d, h);
                }
            }
            M::Vpermd | M::Vpermps => {
                // Element by element: the index vector is operand 1.
                let (ix, r) = ([self.tmp(V128), self.tmp(V128)], [self.tmp(V128), self.tmp(V128)]);
                let s = [self.tmp(V128), self.tmp(V128)];
                for h in 0..2 {
                    self.vsrc(ins, 1, h);
                    self.c.set(ix[h]);
                    self.vsrc(ins, 2, h);
                    self.c.set(s[h]);
                }
                for h in 0..2 {
                    // byte indexes: index * 4 + (0,1,2,3), taken from either half
                    self.c.get(ix[h]).i32c(7).simd(v::I32_SPLAT).simd(v::AND).i32c(0x04040404).simd(v::I32_SPLAT).simd(v::I32_MUL);
                    self.c.i32c(0x03020100).simd(v::I32_SPLAT).simd(v::I8_ADD).set(r[h]);
                    self.c.get(s[0]).get(r[h]).simd(v::SWIZZLE);
                    self.c.get(s[1]).get(r[h]).i32c(16).simd(v::I8_SPLAT).simd(v::I8_SUB).simd(v::SWIZZLE).simd(v::OR).set(r[h]);
                }
                for h in 0..2 {
                    self.c.get(r[h]);
                    self.xset(o.d, h);
                }
            }
            M::Vpermilpd | M::Vpermilps => {
                let dbl = m == M::Vpermilpd;
                if ins.op2_kind() == OpKind::Register || ins.op2_kind() == OpKind::Memory {
                    self.vbin(ins, |g, _| {
                        if dbl {
                            let mut c = [0u8; 16];
                            for (i, x) in c.iter_mut().enumerate() {
                                *x = i as u8 % 8;
                            }
                            g.c.i32c(1).simd(v::I64_SHR_U).i64c(1).simd(v::I64_SPLAT).simd(v::AND);
                            let x = g.tmp(V128);
                            g.c.tee(x).get(x).shuffle([0, 0, 0, 0, 0, 0, 0, 0, 8, 8, 8, 8, 8, 8, 8, 8]);
                            g.c.i32c(3).simd(v::I8_SHL).vconst(c).simd(v::I8_ADD).simd(v::SWIZZLE);
                        } else {
                            g.c.i32c(3).simd(v::I32_SPLAT).simd(v::AND).i32c(0x04040404).simd(v::I32_SPLAT).simd(v::I32_MUL);
                            g.c.i32c(0x03020100).simd(v::I32_SPLAT).simd(v::I8_ADD).simd(v::SWIZZLE);
                        }
                    });
                } else {
                    let i = ins.immediate(2) as u8;
                    let x = self.tmp(V128);
                    self.vun(ins, |g, h| {
                        let s = if dbl {
                            let i = i >> (2 * h);
                            sh64(i & 1, i >> 1 & 1)
                        } else {
                            sh32(i & 3, i >> 2 & 3, i >> 4 & 3, i >> 6)
                        };
                        g.c.tee(x).get(x).shuffle(s);
                    });
                }
            }
            M::Vpblendd => self.blend(ins, 4),
            M::Vpsllvd | M::Vpsrlvd | M::Vpsravd | M::Vpsllvq | M::Vpsrlvq => {
                let sz = if matches!(m, M::Vpsllvq | M::Vpsrlvq) { 64 } else { 32 };
                let (ex, re) = if sz == 64 { (v::I64_EXTRACT, v::I64_REPLACE) } else { (v::I32_EXTRACT, v::I32_REPLACE) };
                let op = match m {
                    M::Vpsllvd | M::Vpsllvq => I32_SHL,
                    M::Vpsravd => I32_SHR_S,
                    _ => I32_SHR_U,
                };
                let (a, b, sh) = (self.tmp(V128), self.tmp(V128), self.tmp(Self::ty_of(sz)));
                self.vbin(ins, |g, _| {
                    g.c.set(b).set(a);
                    g.lanes((128 / sz) as u8, |g, l| {
                        g.c.get(b).lane(ex, l).set(sh);
                        g.c.get(a).lane(ex, l);
                        if op == I32_SHR_S {
                            g.c.get(sh).i32c(31).get(sh).i32c(31).op(I32_LT_U).op(SELECT);
                            g.ar(sz, op);
                        } else {
                            g.c.get(sh);
                            g.ar(sz, op);
                            g.con(sz, 0);
                            g.c.get(sh);
                            g.con(sz, sz as i64);
                            g.cmp(sz, I32_LT_U);
                            g.c.op(SELECT);
                        }
                        g.c.lane(re, l);
                    });
                });
            }
            M::Vmaskmovpd | M::Vmaskmovps | M::Vpmaskmovd | M::Vpmaskmovq => {
                let sz = if matches!(m, M::Vmaskmovpd | M::Vpmaskmovq) { 64 } else { 32 };
                let lanes = (128 / sz) as u8;
                let (ex, op) = if sz == 64 { (v::I64_BITMASK, v::STORE64_LANE) } else { (v::I32_BITMASK, v::STORE32_LANE) };
                let addr = self.tmp(I32);
                let off = self.ea(ins);
                self.c.set(addr);
                let k = self.tmp(I32);
                if ins.op0_kind() == OpKind::Memory {
                    let src = self.tmp(V128);
                    for h in 0..o.n {
                        self.vsrc(ins, 1, h);
                        self.c.simd(ex).set(k);
                        self.vsrc(ins, 2, h);
                        self.c.set(src);
                        for l in 0..lanes {
                            self.c.get(k).i32c(1 << l).op(I32_AND).if_();
                            self.c.get(addr).get(src).vmem_lane(op, off + 16 * h as u32 + l as u32 * sz / 8, l).end();
                        }
                    }
                } else {
                    let x = self.tmp(V128);
                    for h in 0..o.n {
                        self.vsrc(ins, 1, h);
                        self.c.simd(ex).set(k);
                        self.vzero();
                        self.c.set(x);
                        for l in 0..lanes {
                            self.c.get(k).i32c(1 << l).op(I32_AND).if_();
                            self.c.get(addr).get(x).vmem_lane(op - 4, off + 16 * h as u32 + l as u32 * sz / 8, l).set(x).end();
                        }
                        self.c.get(x);
                        self.xset(o.d, h);
                    }
                    self.vend(&o);
                }
            }
            M::Vgatherdpd | M::Vgatherqpd | M::Vpgatherdq | M::Vpgatherqq | M::Vgatherdps | M::Vgatherqps | M::Vpgatherdd | M::Vpgatherqd => {
                self.gather(ins, m)
            }
            M::Pcmpistri | M::Pcmpistrm | M::Pcmpestri | M::Pcmpestrm => {
                let (a, b) = (self.tmp(V128), self.tmp(V128));
                self.vsrc(ins, 0, 0);
                self.c.set(a);
                self.vsrc(ins, 1, 0);
                self.c.set(b);
                self.exotic_args(a, b);
                let explicit = matches!(m, M::Pcmpestri | M::Pcmpestrm);
                self.c.i32c(if explicit { 14 } else { 13 }).i32c(ins.immediate(2) as i32);
                for n in [0, 2] {
                    self.rget(n);
                    if !matches!(ins.code(), Code::Pcmpestri64_xmm_xmmm128_imm8 | Code::Pcmpestrm64_xmm_xmmm128_imm8) {
                        self.c.op(I64_EXTEND32_S);
                    }
                }
                let r = self.tmp(I64);
                let f = self.env.exotic;
                self.c.call(f).set(r);
                if matches!(m, M::Pcmpistri | M::Pcmpestri) {
                    self.c.get(r).i64c(0xffff_ffff).op(I64_AND);
                    self.rset(1);
                } else {
                    self.c.i32c(0).vmem(v::LOAD, self.env.cpu + cpu::OUT);
                    self.xset(0, 0);
                }
                for (f, bit) in [(CF, 0), (ZF, 6), (SF, 7), (OF, 11)] {
                    if self.need(f) {
                        self.c.get(r).i64c(32 + bit).op(I64_SHR_U).op(I32_WRAP).i32c(1).op(I32_AND);
                        self.set_flag(f);
                    }
                }
                self.const_flag(AF, false);
                self.const_flag(PF, false);
            }
            M::Aesimc | M::Aeskeygenassist | M::Phminposuw => {
                let op = match m {
                    M::Aesimc => 4,
                    M::Aeskeygenassist => 5,
                    _ => 8,
                };
                let imm = if op == 5 { ins.immediate(2) as i32 } else { 0 };
                let x = self.tmp(V128);
                self.vun(ins, |g, _| {
                    g.c.set(x);
                    g.exotic_args(x, x);
                    g.exotic(op, imm);
                });
            }
            M::Aesenc | M::Aesenclast | M::Aesdec | M::Aesdeclast | M::Pclmulqdq | M::Mpsadbw | M::Phaddsw | M::Phsubsw | M::Dpps | M::Dppd => {
                let op = match m {
                    M::Aesenc => 0,
                    M::Aesenclast => 1,
                    M::Aesdec => 2,
                    M::Aesdeclast => 3,
                    M::Pclmulqdq => 6,
                    M::Mpsadbw => 7,
                    M::Phaddsw => 9,
                    M::Phsubsw => 10,
                    M::Dpps => 11,
                    _ => 12,
                };
                let last = ins.op_count() - 1;
                let imm = if matches!(op, 6 | 7 | 11 | 12) { ins.immediate(last) as i32 } else { 0 };
                let (a, b) = (self.tmp(V128), self.tmp(V128));
                self.vbin(ins, |g, _| {
                    g.c.set(b).set(a);
                    g.exotic_args(a, b);
                    g.exotic(op, imm);
                });
            }
            _ => return ins.encoding() == EncodingKind::VEX && self.fma(ins, &format!("{m:?}")),
        }
        true
    }

    fn exotic_args(&mut self, a: u32, b: u32) {
        let at = self.env.cpu + cpu::OUT;
        self.c.i32c(0).get(a).vmem(v::STORE, at).i32c(0).get(b).vmem(v::STORE, at + 16);
    }
    fn exotic(&mut self, op: i32, imm: i32) {
        let (f, at) = (self.env.exotic, self.env.cpu + cpu::OUT);
        self.c.i32c(op).i32c(imm).i64c(0).i64c(0).call(f).op(DROP).i32c(0).vmem(v::LOAD, at);
    }

    fn gather(&mut self, ins: &Instruction, m: M) {
        let o = self.vop(ins, 1);
        let ix64 = matches!(m, M::Vgatherqpd | M::Vpgatherqq | M::Vgatherqps | M::Vpgatherqd);
        let el64 = matches!(m, M::Vgatherdpd | M::Vgatherqpd | M::Vpgatherdq | M::Vpgatherqq);
        let index = ins.memory_index();
        let wide = ins.op0_register().is_ymm() || index.is_ymm();
        let bytes = if wide { 32 } else { 16 };
        let n = (bytes / if ix64 { 8 } else { 4 }).min(bytes / if el64 { 8 } else { 4 });
        let ix = [self.tmp(V128), self.tmp(V128)];
        let mask = [self.tmp(V128), self.tmp(V128)];
        let mr = ins.op2_register().number();
        for h in 0..1 + wide as usize {
            self.xget(index.number(), h);
            self.c.set(ix[h]);
            self.xget(mr, h);
            self.c.set(mask[h]);
        }
        let scale = ins.memory_index_scale().trailing_zeros() as i32;
        let base = self.tmp(I32);
        // Negative indices have to wrap: no offset in the instruction.
        let off = self.ea(ins);
        if off != 0 {
            self.c.i32c(off as i32).op(I32_ADD);
        }
        self.c.set(base);
        let bm = [self.tmp(I32), self.tmp(I32)];
        let bm_op = if el64 { v::I64_BITMASK } else { v::I32_BITMASK };
        for h in 0..1 + wide as usize {
            self.c.get(mask[h]).simd(bm_op).set(bm[h]);
        }
        for i in 0..n {
            let (dh, dl) = if el64 { (i / 2, i % 2) } else { (i / 4, i % 4) };
            self.c.get(bm[dh]).i32c(1 << dl).op(I32_AND).if_();
            self.c.get(base);
            if ix64 {
                self.c.get(ix[i / 2]).lane(v::I64_EXTRACT, i as u8 % 2).op(I32_WRAP);
            } else {
                self.c.get(ix[i / 4]).lane(v::I32_EXTRACT, i as u8 % 4);
            }
            if scale != 0 {
                self.c.i32c(scale).op(I32_SHL);
            }
            self.c.op(I32_ADD);
            self.xget(o.d, dh);
            self.c.vmem_lane(if el64 { v::LOAD64_LANE } else { v::LOAD32_LANE }, 0, dl as u8);
            self.xset(o.d, dh);
            self.c.end();
        }
        for h in 0..2 {
            self.vzero();
            self.xset(mr, h);
        }
        if !ins.op0_register().is_ymm() {
            self.vzero();
            self.xset(o.d, 1);
        }
    }

    /// Pushes the bail condition: nonzero if any fast-flags check failed.
    pub(crate) fn emit_bail_cond(&mut self) {
        let mut has = false;
        let u = self.used_sums;
        if u & BAIL_BIT != 0 {
            self.c.get(self.bail_flag);
            has = true;
        }
        if u & SUM64_BIT != 0 {
            if self.zero64 == NO {
                self.zero64 = self.local(F64);
            }
            let z = self.zero64;
            self.c.get(self.sum64).get(self.sum64).op(F64_SUB).get(z).op(F64_EQ).op(I32_EQZ);
            if has {
                self.c.op(I32_OR);
            }
            has = true;
        }
        if u & SUM32_BIT != 0 {
            if self.zero32 == NO {
                self.zero32 = self.local(F32);
            }
            let z = self.zero32;
            self.c.get(self.sum32).get(self.sum32).op(F32_SUB).get(z).op(F32_EQ).op(I32_EQZ);
            if has {
                self.c.op(I32_OR);
            }
            has = true;
        }
        if u & VSUM64_BIT != 0 {
            self.c.get(self.vsum64).get(self.vsum64).simd(v::F64_SUB).simd(v::ANY_TRUE);
            if has {
                self.c.op(I32_OR);
            }
            has = true;
        }
        if u & VSUM32_BIT != 0 {
            self.c.get(self.vsum32).get(self.vsum32).simd(v::F32_SUB).simd(v::ANY_TRUE);
            if has {
                self.c.op(I32_OR);
            }
            has = true;
        }
        if !has {
            self.c.i32c(0);
        }
    }
}

pub(crate) fn is_fast_fp(ins: &Instruction) -> bool {
    matches!(
        plain(ins.mnemonic()),
        M::Addsd | M::Addss | M::Subsd | M::Subss | M::Mulsd | M::Mulss | M::Divsd | M::Divss | M::Sqrtsd | M::Sqrtss
            | M::Addpd | M::Addps | M::Subpd | M::Subps | M::Mulpd | M::Mulps | M::Divpd | M::Divps | M::Sqrtpd | M::Sqrtps
            | M::Addsubpd | M::Addsubps | M::Haddpd | M::Haddps | M::Hsubpd | M::Hsubps
            | M::Comisd | M::Comiss | M::Ucomisd | M::Ucomiss
            | M::Minsd | M::Minss | M::Maxsd | M::Maxss | M::Minpd | M::Minps | M::Maxpd | M::Maxps
    )
}

/// Whether `ins` can run in a speculative `Mode::FastFlags` prefix.
pub(crate) fn safe_before_bail(factory: &mut InstructionInfoFactory, ins: &Instruction) -> bool {
    if ins.is_stack_instruction() || ins.is_string_instruction() || ins.has_lock_prefix() {
        return false;
    }
    let m = plain(ins.mnemonic());
    if matches!(
        m,
        M::Div | M::Idiv | M::Syscall | M::Cpuid | M::Rdtsc | M::Rdtscp | M::Int | M::Int3 | M::Ud2
            | M::Ldmxcsr | M::Stmxcsr | M::Fxrstor | M::Fxrstor64 | M::Fxsave | M::Fxsave64
            | M::Xrstor | M::Xrstor64 | M::Xsave | M::Xsave64 | M::Xsavec | M::Xsavec64 | M::Xsaveopt | M::Xsaveopt64
            | M::Emms | M::Femms | M::Cmpxchg | M::Cmpxchg8b | M::Cmpxchg16b | M::Xadd | M::Xchg
            | M::Cmpsd | M::Cmpss | M::Cmppd | M::Cmpps | M::Roundsd | M::Roundss | M::Roundpd | M::Roundps
            | M::Cvtsd2si | M::Cvttsd2si | M::Cvtss2si | M::Cvttss2si | M::Cvtpd2dq | M::Cvttpd2dq | M::Cvtps2dq | M::Cvttps2dq
            | M::Cvtps2pd | M::Cvtpd2ps | M::Cvtsd2ss | M::Cvtss2sd | M::Cvtdq2pd | M::Cvtdq2ps
            | M::Vgatherdps | M::Vgatherdpd | M::Vgatherqps | M::Vgatherqpd | M::Vpgatherdd | M::Vpgatherdq | M::Vpgatherqd | M::Vpgatherqq
            | M::Vmaskmovps | M::Vmaskmovpd | M::Vpmaskmovd | M::Vpmaskmovq | M::Maskmovdqu
    ) {
        return false;
    }
    if ins.encoding() == EncodingKind::VEX {
        let s = format!("{:?}", ins.mnemonic());
        if s.starts_with("Vfm") || s.starts_with("Vfnm") {
            return false;
        }
    }
    // x87 and MMX instructions change `cpu.fpu`.
    for k in 0..ins.op_count() {
        if ins.op_kind(k) == OpKind::Register {
            let r = ins.op_register(k);
            if r.is_st() || r.is_mm() {
                return false;
            }
        }
    }
    if ins.cpuid_features().iter().any(|&f| matches!(f, iced_x86::CpuidFeature::FPU | iced_x86::CpuidFeature::MMX)) {
        return false;
    }
    !factory.info(ins).used_memory().iter().any(|u| u.access() != OpAccess::Read)
}

/// Number of leading instructions in `ins` safe to run in `Mode::FastFlags`, and how many are fast-FP ops.
pub(crate) fn fast_prefix(factory: &mut InstructionInfoFactory, ins: &[Instruction]) -> (usize, usize) {
    let mut n_fp = 0;
    let mut last_fp = 0;
    for (k, i) in ins.iter().enumerate() {
        if !safe_before_bail(factory, i) {
            return (last_fp, n_fp);
        }
        if is_fast_fp(i) {
            n_fp += 1;
            last_fp = k + 1;
        }
    }
    (last_fp, n_fp)
}

pub(crate) fn ro_const16(img: Option<&crate::elf::Image>, ins: &Instruction, op: u32) -> Option<[u64; 2]> {
    if ins.op_kind(op) == OpKind::Memory && ins.is_ip_rel_memory_operand() {
        img?.ro16(ins.memory_displacement64() as u32)
    } else {
        None
    }
}

/// XMM registers (`0..16`) that only hold scalar `f64` values. Those in `no_escape` (never exposed
/// outside) don't need provably zero upper halves unless copied whole into a non-scalar register.
pub(crate) fn scalar_f64_mask(
    img: &crate::elf::Image,
    blocks: &[crate::func::Block],
    rpo: &[usize],
    nodes: &[crate::func::Node],
    flow: &[Vec<usize>],
    init: u16,
    no_escape: u16,
) -> u16 {
    if init == 0 {
        return 0;
    }
    let mut cand = init;
    let mut used = 0u16;
    // Bitmask `deps[d]`: bits `s` such that `d` can stay scalar only if `s` stays scalar.
    let mut deps = [0u16; 16];
    // Bitmask `copy_to[s]`: bits `d` that copy all 128 bits from `s` (via movapd/xorpd/andpd).
    let mut copy_to = [0u16; 16];
    let vec_regs = |ins: &Instruction| -> (u16, bool) {
        let mut m = 0u16;
        let mut wide = false;
        for k in 0..ins.op_count() {
            if ins.op_kind(k) == OpKind::Register {
                let r = ins.op_register(k);
                if r.is_vector_register() {
                    if !r.is_xmm() || r.number() >= 16 {
                        wide = true;
                        if r.number() < 16 {
                            m |= 1 << r.number();
                        }
                    } else {
                        m |= 1 << r.number();
                    }
                }
            }
        }
        (m, wide)
    };
    for b in blocks {
        for ins in &b.ins {
            // Writes them all, without naming any.
            if ins.mnemonic() == M::Vzeroall {
                return 0;
            }
            let (regs, wide) = vec_regs(ins);
            if regs == 0 {
                continue;
            }
            if wide {
                cand &= !regs;
                continue;
            }
            let raw = ins.mnemonic();
            let m = plain(raw);
            let vex = ins.encoding() != EncodingKind::Legacy;
            let op0_x = ins.op0_kind() == OpKind::Register && ins.op0_register().is_xmm();
            let op1_x = ins.op_count() > 1 && ins.op1_kind() == OpKind::Register && ins.op1_register().is_xmm();
            let d = if op0_x { ins.op0_register().number() } else { 0 };
            let (a, b_op) = if vex { (1, 2) } else { (0, 1) };
            match m {
                M::Movsd => {
                    used |= regs;
                    if vex && ins.op_count() == 3 && op0_x && op1_x {
                        deps[d] |= 1 << ins.op_register(1).number();
                    }
                }
                M::Addsd | M::Subsd | M::Mulsd | M::Divsd | M::Minsd | M::Maxsd | M::Sqrtsd | M::Roundsd | M::Cvtsi2sd => {
                    used |= regs;
                    if vex && op0_x && ins.op_kind(a) == OpKind::Register && ins.op_register(a).is_xmm() {
                        deps[d] |= 1 << ins.op_register(a).number();
                    }
                }
                M::Cvtss2sd => {
                    if op0_x {
                        used |= 1 << d;
                        if vex && ins.op_kind(a) == OpKind::Register && ins.op_register(a).is_xmm() {
                            deps[d] |= 1 << ins.op_register(a).number();
                        }
                    }
                    if ins.op_kind(b_op) == OpKind::Register && ins.op_register(b_op).is_xmm() {
                        cand &= !(1 << ins.op_register(b_op).number());
                    }
                }
                M::Cvtsd2ss => {
                    if op0_x {
                        cand &= !(1 << d);
                    }
                    if vex && ins.op_kind(a) == OpKind::Register && ins.op_register(a).is_xmm() {
                        cand &= !(1 << ins.op_register(a).number());
                    }
                    if ins.op_kind(b_op) == OpKind::Register && ins.op_register(b_op).is_xmm() {
                        used |= 1 << ins.op_register(b_op).number();
                    }
                }
                M::Comisd | M::Ucomisd | M::Cvtsd2si | M::Cvttsd2si => {
                    used |= regs;
                }
                M::Movq => {
                    let mmx = (0..ins.op_count()).any(|k| ins.op_kind(k) == OpKind::Register && ins.op_register(k).is_mm());
                    if mmx {
                        cand &= !regs;
                    } else {
                        used |= regs;
                    }
                }
                M::Movapd | M::Movaps | M::Movupd | M::Movups | M::Movdqa | M::Movdqu => {
                    if op0_x && op1_x {
                        let s = ins.op_register(1).number();
                        if no_escape >> d & 1 == 0 {
                            deps[d] |= 1 << s;
                        }
                        copy_to[s] |= 1 << d;
                    } else {
                        cand &= !regs;
                    }
                }
                M::Pxor | M::Xorpd | M::Xorps => {
                    let n = ins.op_count();
                    if op0_x && n >= 2 && ins.op_kind(n - 1) == OpKind::Register && ins.op_register(n - 1) == ins.op_register(n - 2) {
                        // Zeroing register (same-reg xor).
                    } else if m != M::Pxor && op0_x && ins.op_kind(a) == OpKind::Register && ins.op_register(a).is_xmm()
                        && ro_const16(Some(img), ins, b_op) == Some([0x8000_0000_0000_0000, 0])
                    {
                        let s = ins.op_register(a).number();
                        if no_escape >> d & 1 == 0 {
                            deps[d] |= 1 << s;
                        }
                        copy_to[s] |= 1 << d;
                        used |= 1 << d;
                    } else {
                        cand &= !regs;
                    }
                }
                M::Andpd | M::Andps => {
                    if op0_x && ins.op_kind(a) == OpKind::Register && ins.op_register(a).is_xmm()
                        && matches!(
                            ro_const16(Some(img), ins, b_op),
                            Some([0x7fff_ffff_ffff_ffff, 0] | [0x7fff_ffff_ffff_ffff, 0x7fff_ffff_ffff_ffff])
                        )
                    {
                        let s = ins.op_register(a).number();
                        if no_escape >> d & 1 == 0 {
                            deps[d] |= 1 << s;
                        }
                        copy_to[s] |= 1 << d;
                        used |= 1 << d;
                    } else {
                        cand &= !regs;
                    }
                }
                _ => {
                    let fma_sd = ins.encoding() == EncodingKind::VEX && op0_x && {
                        let s = format!("{raw:?}");
                        (s.starts_with("Vfm") || s.starts_with("Vfnm")) && s.ends_with("sd")
                    };
                    if fma_sd {
                        used |= regs;
                    } else {
                        cand &= !regs;
                    }
                }
            }
        }
    }
    // Forward dataflow over `flow`: every candidate's upper 64 bits must be 0 before any read or
    // partial write.
    let nb = blocks.len();
    let mut bpreds: Vec<Vec<usize>> = vec![vec![]; nb];
    let mut force_zero = vec![false; nb];
    if nb > 0 {
        force_zero[0] = true;
    }
    for (x, succs) in flow.iter().enumerate() {
        match nodes.get(x) {
            Some(crate::func::Node::Body(pb)) => {
                for &y in succs {
                    if let Some(&crate::func::Node::Body(tb)) = nodes.get(y) {
                        bpreds[tb].push(*pb);
                    }
                }
            }
            Some(crate::func::Node::Lookup(_) | crate::func::Node::Switch(_)) => {
                for &y in succs {
                    if let Some(&crate::func::Node::Body(tb)) = nodes.get(y) {
                        force_zero[tb] = true;
                    }
                }
            }
            _ => {}
        }
    }
    let mut z_out = vec![0xffffu16; nb];
    let mut z_in = vec![0u16; nb];
    for _ in 0..12 {
        let mut changed = false;
        for &x in rpo {
            let Some(&crate::func::Node::Body(b)) = nodes.get(x) else { continue };
            let z = if force_zero[b] || bpreds[b].is_empty() {
                0
            } else {
                let mut acc = 0xffffu16;
                for &pb in &bpreds[b] {
                    if matches!(blocks[pb].term, crate::func::Term::Call(..) | crate::func::Term::Syscall(_)) {
                        acc = 0;
                        break;
                    }
                    acc &= z_out[pb];
                }
                acc
            };
            z_in[b] = z;
            let mut cur = z;
            for ins in &blocks[b].ins {
                let (regs, wide) = vec_regs(ins);
                if regs == 0 || wide {
                    continue;
                }
                let m = plain(ins.mnemonic());
                let op0_x = ins.op0_kind() == OpKind::Register && ins.op0_register().is_xmm();
                let d = if op0_x { ins.op0_register().number() } else { 0 };
                let zeros_hi = match m {
                    M::Movsd => op0_x && ins.op1_kind() == OpKind::Memory,
                    M::Movq => op0_x && (ins.op1_kind() != OpKind::Register || cur >> ins.op_register(1).number() & 1 != 0),
                    M::Pxor | M::Xorpd | M::Xorps => {
                        let n = ins.op_count();
                        op0_x && n >= 2 && ins.op_kind(n - 1) == OpKind::Register && ins.op_register(n - 1) == ins.op_register(n - 2)
                    }
                    M::Movapd | M::Movaps | M::Movupd | M::Movups | M::Movdqa | M::Movdqu => {
                        op0_x && ins.op1_kind() == OpKind::Register && ins.op_register(1).is_xmm() && cur >> ins.op_register(1).number() & 1 != 0
                    }
                    M::Andpd | M::Andps => {
                        let b_op = if ins.encoding() != EncodingKind::Legacy { 2 } else { 1 };
                        op0_x && ro_const16(Some(img), ins, b_op) == Some([0x7fff_ffff_ffff_ffff, 0])
                    }
                    _ => false,
                };
                if zeros_hi {
                    cur |= 1 << d;
                }
            }
            if cur != z_out[b] {
                z_out[b] = cur;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // Track which registers have provably-zero upper 64 bits before every read/partial write.
    let mut z_ok = cand;
    for (b, blk) in blocks.iter().enumerate() {
        let mut cur = z_in[b];
        for ins in &blk.ins {
            let (regs, wide) = vec_regs(ins);
            if regs == 0 || wide {
                continue;
            }
            let m = plain(ins.mnemonic());
            let op0_x = ins.op0_kind() == OpKind::Register && ins.op0_register().is_xmm();
            let d = if op0_x { ins.op0_register().number() } else { 0 };
            let pure_zero_def = match m {
                M::Movsd => op0_x && ins.op1_kind() == OpKind::Memory,
                M::Movq => op0_x && ins.op1_kind() != OpKind::Register,
                M::Pxor | M::Xorpd | M::Xorps => {
                    let n = ins.op_count();
                    op0_x && n >= 2 && ins.op_kind(n - 1) == OpKind::Register && ins.op_register(n - 1) == ins.op_register(n - 2)
                }
                _ => false,
            };
            if pure_zero_def {
                cur |= 1 << d;
                continue;
            }
            let pure_copy = matches!(m, M::Movapd | M::Movaps | M::Movupd | M::Movups | M::Movdqa | M::Movdqu | M::Movq)
                && op0_x && ins.op1_kind() == OpKind::Register && ins.op_register(1).is_xmm();
            if pure_copy {
                let s = ins.op_register(1).number();
                if cur >> s & 1 != 0 {
                    cur |= 1 << d;
                } else {
                    z_ok &= !((1 << d) | (1 << s));
                }
                continue;
            }
            // Any other op reads its registers or preserves their upper bits: they must be zero
            // already.
            let bad = regs & !cur;
            if bad != 0 {
                z_ok &= !bad;
            }
        }
    }
    // Registers outside `no_escape` require `z_ok`; those inside can do without if every full copy goes
    // to another scalar register.
    cand &= z_ok | no_escape;
    loop {
        let mut changed = false;
        for r in 0..16 {
            if cand >> r & 1 != 0 {
                let bad_dep = deps[r] & !cand != 0;
                let bad_copy = z_ok >> r & 1 == 0 && copy_to[r] & !cand != 0;
                if bad_dep || bad_copy {
                    cand &= !(1 << r);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    cand & used
}
