
use crate::gen::*;
use crate::wasm::{op::*, v, I32, I64};
use iced_x86::{Instruction, Mnemonic as M, OpKind, Register};

const ARITH: u32 = ALL;
const NOT_CF: u32 = ALL & !CF;

impl Gen<'_> {
    /// Pushes a value and keeps a copy for the flags.
    fn keep(&mut self, sz: u32) -> u32 {
        let l = self.hold(Self::ty_of(sz));
        self.c.tee(l);
        l
    }

    /// Records the flags of the result on the stack, which stays there.
    fn logic_flags(&mut self, m: u32, sz: u32) {
        if self.need(m) {
            let r = self.keep(sz);
            self.rec(m, Kind::Logic, sz, NO, NO, r);
        }
    }

    fn add_sub(&mut self, ins: &Instruction, add: bool, write: bool) {
        let d = self.place(ins, 0);
        let sz = d.sz();
        let o = if add { I32_ADD } else { I32_SUB };
        if !self.need(ARITH) {
            if write {
                self.rd(d);
                self.src(ins, 1, sz);
                self.ar(sz, o);
                self.norm(sz);
                self.wr(d);
            }
            return;
        }
        self.rd(d);
        let a = self.hold(Self::ty_of(sz));
        self.c.set(a);
        self.src(ins, 1, sz);
        let b = self.hold(Self::ty_of(sz));
        self.c.set(b);
        let mut r = NO;
        if write {
            self.c.get(a).get(b);
            self.ar(sz, o);
            self.norm(sz);
            r = self.keep(sz);
            self.wr(d);
        }
        self.rec(ARITH, if add { Kind::Add } else { Kind::Sub }, sz, a, b, r);
    }

    /// `adc` and `sbb`.
    fn with_carry(&mut self, ins: &Instruction, add: bool) {
        let d = self.place(ins, 0);
        let sz = d.sz();
        let t = Self::ty_of(sz);
        let same = ins.op_kind(1) == OpKind::Register && ins.op0_register() == ins.op1_register();
        self.flag(CF);
        let c = self.tmp(I32);
        self.c.set(c);
        if !add && same {
            // `sbb r, r` turns a carry into a mask.
            self.con(sz, 0);
            self.c.get(c);
            if sz == 64 {
                self.c.op(I64_EXTEND_I32_U);
            }
            self.ar(sz, I32_SUB);
            self.norm(sz);
            if self.need(NOT_CF) {
                let r = self.hold(t);
                self.c.tee(r);
                self.wr(d);
                self.rec(NOT_CF, Kind::Logic, sz, NO, NO, r);
            } else {
                self.wr(d);
            }
            if self.need(AF) {
                self.c.get(c);
                self.set_flag(AF);
            }
            if self.need(CF) {
                self.c.get(c);
                self.set_flag(CF);
            }
            return;
        }
        let o = if add { I32_ADD } else { I32_SUB };
        if !self.need(ARITH) {
            self.rd(d);
            self.src(ins, 1, sz);
            self.ar(sz, o);
            self.c.get(c);
            if sz == 64 {
                self.c.op(I64_EXTEND_I32_U);
            }
            self.ar(sz, o);
            self.norm(sz);
            self.wr(d);
            return;
        }
        let need_rec = self.need(NOT_CF);
        let (a, b, r) = if need_rec { (self.hold(t), self.hold(t), self.hold(t)) } else { (self.tmp(t), self.tmp(t), self.tmp(t)) };
        self.rd(d);
        self.c.set(a);
        self.src(ins, 1, sz);
        self.c.set(b);
        self.c.get(a).get(b);
        self.ar(sz, o);
        self.c.get(c);
        if sz == 64 {
            self.c.op(I64_EXTEND_I32_U);
        }
        self.ar(sz, o);
        self.norm(sz);
        self.c.tee(r);
        self.wr(d);
        if self.need(CF) {
            // Add: r < a, or r == a with a carry in. Subtract: a < b, or a == b with a borrow.
            let (x, y) = if add { (r, a) } else { (a, b) };
            self.c.get(x).get(y);
            self.cmp(sz, I32_LT_U);
            self.c.get(x).get(y);
            self.cmp(sz, I32_EQ);
            self.c.get(c).op(I32_AND).op(I32_OR);
            self.set_flag(CF);
        }
        if need_rec {
            self.rec(NOT_CF, if add { Kind::Add } else { Kind::Sbb }, sz, a, b, r);
        }
    }

    fn logic(&mut self, ins: &Instruction, o: u8, write: bool) {
        let sz = Self::op_size(ins, 0);
        let same = ins.op_kind(1) == OpKind::Register && ins.op0_kind() == OpKind::Register && ins.op0_register() == ins.op1_register();
        if same && o == I32_XOR && sz >= 32 {
            let (n, ..) = gpr(ins.op0_register());
            if self.need(ARITH) {
                self.con(sz, 0);
                let r = self.hold(Self::ty_of(sz));
                self.c.set(r);
                self.rec(ARITH, Kind::Logic, sz, NO, NO, r);
            }
            self.c.i64c(0);
            self.rset(n as usize);
            return;
        }
        if !write && !self.need(ARITH) {
            return;
        }
        let d = self.place(ins, 0);
        self.rd(d);
        if !(same && o != I32_XOR) {
            self.src(ins, 1, sz);
            self.ar(sz, o);
        }
        self.logic_flags(ARITH, sz);
        if write {
            self.wr(d);
        } else {
            self.c.op(DROP);
        }
    }

    fn inc_dec(&mut self, ins: &Instruction, add: bool) {
        let d = self.place(ins, 0);
        let sz = d.sz();
        let o = if add { I32_ADD } else { I32_SUB };
        self.rd(d);
        if self.need(NOT_CF) {
            let a = self.keep(sz);
            self.con(sz, 1);
            let b = self.keep(sz);
            self.ar(sz, o);
            self.norm(sz);
            let r = self.keep(sz);
            self.rec(NOT_CF, if add { Kind::Add } else { Kind::Sub }, sz, a, b, r);
        } else {
            self.con(sz, 1);
            self.ar(sz, o);
            self.norm(sz);
        }
        self.wr(d);
    }

    fn neg(&mut self, ins: &Instruction) {
        let d = self.place(ins, 0);
        let sz = d.sz();
        if !self.need(ARITH) {
            self.con(sz, 0);
            self.rd(d);
            self.ar(sz, I32_SUB);
            self.norm(sz);
            self.wr(d);
            return;
        }
        let t = Self::ty_of(sz);
        let (a, b, r) = (self.hold(t), self.hold(t), self.hold(t));
        self.rd(d);
        self.c.set(b);
        self.con(sz, 0);
        self.c.tee(a).get(b);
        self.ar(sz, I32_SUB);
        self.norm(sz);
        self.c.tee(r);
        self.wr(d);
        self.rec(ARITH, Kind::Sub, sz, a, b, r);
    }

    fn count(&mut self, ins: &Instruction, i: u32, sz: u32) -> Option<u32> {
        let m = if sz == 64 { 63 } else { 31 };
        if ins.op_count() <= i {
            return Some(1);
        }
        if ins.op_kind(i) != OpKind::Register {
            return Some(ins.immediate(i) as u32 & m);
        }
        None
    }

    /// Sets flag `f` from the i32 on the stack unless the shift count was zero.
    fn flag_if(&mut self, f: u32, n: Option<u32>) {
        if let Some(n) = n {
            let t = self.tmp(I32);
            self.c.set(t);
            self.flag(f);
            self.c.get(t).get(n);
            // select(old, new, n == 0)
            self.c.op(I32_EQZ).op(SELECT);
        }
        self.set_flag(f);
    }

    fn shift(&mut self, ins: &Instruction, o: u8) {
        let d = self.place(ins, 0);
        let sz = d.sz();
        let t = Self::ty_of(sz);
        let known = self.count(ins, 1, sz);
        if known == Some(0) {
            if sz == 32 {
                self.rd(d);
                self.wr(d);
            }
            return;
        }
        let flags = self.need(ARITH);
        if !flags {
            self.rd(d);
            if o == I32_SHR_S {
                self.sext(sz);
            }
            match known {
                Some(k) => self.con(sz.max(32), k as i64),
                None => self.get(1, sz.max(32), false),
            }
            self.ar(sz, o);
            self.norm(sz);
            self.wr(d);
            return;
        }
        // The count, as an i32 and in the type of the operand.
        let n = self.tmp(I32);
        if known.is_none() {
            self.get(1, 32, false);
            self.c.i32c(if sz == 64 { 63 } else { 31 }).op(I32_AND).set(n);
        }
        let push_n = |g: &mut Self, minus: u32| {
            match known {
                Some(k) => g.con(sz.max(32), (k - minus) as i64),
                None => {
                    g.c.get(n);
                    if minus != 0 {
                        g.c.i32c(1).op(I32_SUB);
                    }
                    if sz == 64 {
                        g.c.op(I64_EXTEND_I32_U);
                    }
                }
            };
        };
        let (a, r) = (self.tmp(t), self.hold(t));
        self.rd(d);
        if o == I32_SHR_S {
            self.sext(sz);
        }
        self.c.tee(a);
        push_n(self, 0);
        self.ar(sz, o);
        self.norm(sz);
        self.c.tee(r);
        self.wr(d);
        let zero = if known.is_none() { Some(n) } else { None };
        if self.need(CF) {
            // The last bit shifted out. Unused if the count is zero.
            self.c.get(a);
            match o {
                I32_SHL if sz < 32 => {
                    // Bit `sz` of the unmasked result.
                    self.c.op(I64_EXTEND_I32_U);
                    match known {
                        Some(k) => self.c.i64c(k as i64),
                        None => self.c.get(n).op(I64_EXTEND_I32_U),
                    };
                    self.c.op(I64_SHL).i64c(sz as i64).op(I64_SHR_U).op(I32_WRAP);
                }
                I32_SHL => {
                    match known {
                        Some(k) => self.con(sz, (sz - k) as i64),
                        None => {
                            self.con(sz, 0);
                            push_n(self, 0);
                            self.ar(sz, I32_SUB);
                        }
                    }
                    self.ar(sz, I32_SHR_U);
                    self.to32(sz);
                }
                _ => {
                    push_n(self, 1);
                    self.ar(sz, o);
                    self.to32(sz);
                }
            }
            self.c.i32c(1).op(I32_AND);
            self.flag_if(CF, zero);
        }
        if self.need(OF) {
            match o {
                I32_SHL => {
                    // The two top bits of the operand before the last shift differ.
                    self.c.get(a);
                    push_n(self, 1);
                    self.ar(sz, I32_SHL);
                    self.norm(sz);
                    let x = self.tmp(t);
                    self.c.tee(x).get(x);
                    self.con(sz.max(32), 1);
                    self.ar(sz, I32_SHL);
                    self.ar(sz, I32_XOR);
                    self.norm(sz);
                    self.sign(sz);
                }
                I32_SHR_U => {
                    self.c.get(a);
                    push_n(self, 1);
                    self.ar(sz, I32_SHR_U);
                    self.sign(sz);
                }
                _ => {
                    self.c.i32c(0);
                }
            }
            self.flag_if(OF, zero);
        }
        if zero.is_some() {
            let m = [ZF, SF, PF];
            for f in m {
                if self.need(f) {
                    self.c.get(r);
                    match f {
                        ZF => self.cmp(sz, I32_EQZ),
                        SF => self.sign(sz),
                        _ => {
                            self.to32(sz);
                            self.c.i32c(255).op(I32_AND).op(I32_POPCNT).i32c(1).op(I32_AND).op(I32_EQZ);
                        }
                    }
                    self.flag_if(f, zero);
                }
            }
        } else {
            self.rec(ZF | SF | PF, Kind::Logic, sz, NO, NO, r);
            if self.need(AF) {
                self.const_flag(AF, false);
            }
        }
    }

    fn rotate(&mut self, ins: &Instruction, left: bool) {
        let d = self.place(ins, 0);
        let sz = d.sz();
        let t = Self::ty_of(sz);
        let known = self.count(ins, 1, sz);
        if known == Some(0) {
            if sz == 32 {
                self.rd(d);
                self.wr(d);
            }
            return;
        }
        let need_flags = self.need(CF | OF);
        let n = if known.is_none() && need_flags {
            let n = self.tmp(I32);
            self.get(1, 32, false);
            self.c.i32c(if sz == 64 { 63 } else { 31 }).op(I32_AND).set(n);
            n
        } else {
            NO
        };
        self.rd(d);
        if sz >= 32 {
            match known {
                Some(k) => self.con(sz, k as i64),
                None if need_flags => {
                    self.c.get(n);
                    self.to64_if(sz);
                }
                None => self.get(1, sz, false),
            }
            self.ar(sz, if left { I32_ROTL } else { I32_ROTR });
        } else {
            // Double the value up so that a plain shift brings in the right bits.
            let x = self.tmp(I32);
            self.c.tee(x).get(x).i32c(sz as i32).op(I32_SHL).op(I32_OR);
            if sz == 8 {
                self.c.tee(x).get(x).i32c(16).op(I32_SHL).op(I32_OR);
            }
            match known {
                Some(k) => {
                    self.c.i32c(k as i32);
                }
                None if need_flags => {
                    self.c.get(n);
                }
                None => self.get(1, 32, false),
            }
            self.c.op(if left { I32_ROTL } else { I32_ROTR });
            self.norm(sz);
        }
        if !need_flags {
            self.wr(d);
            return;
        }
        let r = self.tmp(t);
        self.c.tee(r);
        self.wr(d);
        {
            let zero = if known.is_none() { Some(n) } else { None };
            let low = |g: &mut Self| {
                g.c.get(r);
                g.to32(sz);
                g.c.i32c(1).op(I32_AND);
            };
            let top = |g: &mut Self| {
                g.c.get(r);
                g.sign(sz);
            };
            if self.need(OF) {
                if left {
                    low(self);
                    top(self);
                } else {
                    top(self);
                    self.c.get(r);
                    self.con(sz.max(32), 1);
                    self.ar(sz, I32_SHL);
                    self.norm(sz);
                    self.sign(sz);
                }
                self.c.op(I32_XOR);
                self.flag_if(OF, zero);
            }
            if self.need(CF) {
                if left {
                    low(self)
                } else {
                    top(self)
                }
                self.flag_if(CF, zero);
            }
        }
    }

    fn to64_if(&mut self, sz: u32) {
        if sz == 64 {
            self.c.op(I64_EXTEND_I32_U);
        }
    }

    /// Rotates through the carry flag, one bit at a time.
    fn rotate_carry(&mut self, ins: &Instruction, left: bool) {
        let d = self.place(ins, 0);
        let sz = d.sz();
        let t = Self::ty_of(sz);
        let (x, c, n, c2) = (self.tmp(t), self.tmp(I32), self.tmp(I32), self.tmp(I32));
        match self.count(ins, 1, sz) {
            Some(k) => {
                self.c.i32c(k as i32);
            }
            None => {
                self.get(1, 32, false);
                self.c.i32c(if sz == 64 { 63 } else { 31 }).op(I32_AND);
            }
        }
        self.c.set(n);
        self.flag(CF);
        self.c.set(c);
        self.rd(d);
        self.c.set(x);
        self.c.op(BLOCK).op(0x40).op(LOOP).op(0x40).get(n).op(I32_EQZ).br_if(1);
        if left {
            self.c.get(x);
            self.sign(sz);
            self.c.set(c2).get(x);
            self.con(sz.max(32), 1);
            self.ar(sz, I32_SHL);
            self.norm(sz);
            self.c.get(c);
            self.to64_if(sz);
            self.ar(sz, I32_OR);
        } else {
            self.c.get(x);
            self.to32(sz);
            self.c.i32c(1).op(I32_AND).set(c2).get(x);
            self.con(sz.max(32), 1);
            self.ar(sz, I32_SHR_U);
            self.c.get(c);
            self.to64_if(sz);
            self.con(sz.max(32), sz as i64 - 1);
            self.ar(sz, I32_SHL);
            self.ar(sz, I32_OR);
        }
        self.c.set(x).get(c2).set(c).get(n).i32c(1).op(I32_SUB).set(n).br(0).end().end();
        self.c.get(x);
        self.wr(d);
        if self.need(OF) {
            self.c.get(x);
            self.sign(sz);
            if left {
                self.c.get(c);
            } else {
                self.c.get(x);
                self.con(sz.max(32), 1);
                self.ar(sz, I32_SHL);
                self.norm(sz);
                self.sign(sz);
            }
            self.c.op(I32_XOR);
            self.set_flag(OF);
        }
        if self.need(CF) {
            self.c.get(c);
            self.set_flag(CF);
        }
    }

    fn shift_double(&mut self, ins: &Instruction, left: bool) {
        let d = self.place(ins, 0);
        let sz = d.sz();
        let known = self.count(ins, 2, sz);
        if known == Some(0) {
            if sz == 32 {
                self.rd(d);
                self.wr(d);
            }
            return;
        }
        let n = if known.is_none() {
            let n = self.tmp(I64);
            self.get(1, 64, false);
            self.c.i64c(if sz == 64 { 63 } else { 31 }).op(I64_AND).set(n);
            n
        } else {
            NO
        };
        let need_flags = self.need(ARITH);
        let (a, b, r) = (self.tmp(I64), self.tmp(I64), if need_flags { self.tmp(I64) } else { NO });
        self.rd(d);
        self.to64(sz);
        self.c.set(a);
        self.src(ins, 1, sz);
        self.to64(sz);
        self.c.set(b);
        // The second shift is split in two for variable counts, so count 0 shifts everything out.
        if sz == 64 {
            match known {
                Some(k) => {
                    self.c.get(a).i64c(k as i64).op(if left { I64_SHL } else { I64_SHR_U });
                    self.c.get(b).i64c(64 - k as i64).op(if left { I64_SHR_U } else { I64_SHL }).op(I64_OR);
                }
                None => {
                    self.c.get(a).get(n).op(if left { I64_SHL } else { I64_SHR_U });
                    self.c.get(b).i64c(1).op(if left { I64_SHR_U } else { I64_SHL });
                    self.c.i64c(63).get(n).op(I64_SUB).op(if left { I64_SHR_U } else { I64_SHL }).op(I64_OR);
                }
            }
        } else {
            // a:b fits in 64 bits.
            let (hi, lo) = if left { (a, b) } else { (b, a) };
            self.c.get(hi).i64c(sz as i64).op(I64_SHL).get(lo).op(I64_OR);
            match known {
                Some(k) => {
                    self.c.i64c(k as i64);
                }
                None => {
                    self.c.get(n);
                }
            }
            self.c.op(if left { I64_SHL } else { I64_SHR_U });
            if left {
                self.c.i64c(sz as i64).op(I64_SHR_U);
            }
            self.c.i64c(mask(sz)).op(I64_AND);
        }
        if !need_flags {
            self.to32_from64(sz);
            self.wr(d);
            return;
        }
        self.c.tee(r);
        self.to32_from64(sz);
        self.wr(d);
        let zero = if known.is_none() {
            let z = self.tmp(I32);
            self.c.get(n).op(I32_WRAP).set(z);
            Some(z)
        } else {
            None
        };
        if self.need(CF) {
            self.c.get(a);
            match known {
                Some(k) => {
                    self.c.i64c(if left { sz as i64 - k as i64 } else { k as i64 - 1 });
                }
                None => {
                    if left {
                        self.c.i64c(sz as i64).get(n).op(I64_SUB);
                    } else {
                        self.c.get(n).i64c(1).op(I64_SUB);
                    }
                }
            }
            self.c.op(I64_SHR_U).op(I32_WRAP).i32c(1).op(I32_AND);
            self.flag_if(CF, zero);
        }
        if self.need(OF) {
            self.c.get(a).get(r).op(I64_XOR).i64c(sz as i64 - 1).op(I64_SHR_U).op(I32_WRAP).i32c(1).op(I32_AND);
            self.flag_if(OF, zero);
        }
        for f in [ZF, SF, PF] {
            if self.need(f) {
                self.c.get(r);
                match f {
                    ZF => self.c.op(I64_EQZ),
                    SF => self.c.i64c(sz as i64 - 1).op(I64_SHR_U).op(I32_WRAP),
                    _ => self.c.op(I32_WRAP).i32c(255).op(I32_AND).op(I32_POPCNT).i32c(1).op(I32_AND).op(I32_EQZ),
                };
                self.flag_if(f, zero);
            }
        }
    }

    fn to32_from64(&mut self, sz: u32) {
        if sz != 64 {
            self.c.op(I32_WRAP);
        }
    }

    fn widening_mul(&mut self, ins: &Instruction, signed: bool) {
        let sz = Self::op_size(ins, 0);
        if sz == 64 {
            let (a, b, lo, hi) = (self.tmp(I64), self.tmp(I64), if self.need(ZF | SF | PF | AF) { self.hold(I64) } else { self.tmp(I64) }, self.tmp(I64));
            self.rget(0);
            self.c.set(a);
            self.src(ins, 0, 64);
            self.c.set(b);
            self.c.get(a).get(b).op(I64_MUL).set(lo);
            let f = if signed { self.env.mulhs } else { self.env.mulhu };
            self.c.get(a).get(b).call(f).set(hi);
            self.c.get(lo);
            self.rset(0);
            self.c.get(hi);
            self.rset(2);
            if self.need(CF | OF) {
                self.c.get(hi);
                if signed {
                    self.c.get(lo).i64c(63).op(I64_SHR_S).op(I64_NE);
                } else {
                    self.c.i64c(0).op(I64_NE);
                }
                let t = self.tmp(I32);
                self.c.tee(t);
                self.set_flag(CF);
                self.c.get(t);
                self.set_flag(OF);
            }
            self.rec(ZF | SF | PF | AF, Kind::Logic, 64, NO, NO, lo);
            return;
        }
        let ext = |g: &mut Self| {
            if signed {
                g.sext(sz);
                g.c.op(I64_EXTEND_I32_S);
            } else {
                g.c.op(I64_EXTEND_I32_U);
            }
        };
        self.get(0, sz, false);
        ext(self);
        self.src(ins, 0, sz);
        ext(self);
        self.c.op(I64_MUL);
        let p = self.tmp(I64);
        self.c.set(p);
        if sz == 8 {
            self.c.get(p).op(I32_WRAP);
            self.norm(16);
            self.set(0, 16, false);
        } else {
            self.c.get(p).op(I32_WRAP);
            self.norm(sz);
            self.set(0, sz, false);
            self.c.get(p).i64c(sz as i64).op(I64_SHR_U).op(I32_WRAP);
            self.norm(sz);
            self.set(2, sz, false);
        }
        self.mul_flags(p, sz, signed);
    }

    /// Flags of a product whose full value is in `p`.
    fn mul_flags(&mut self, p: u32, sz: u32, signed: bool) {
        if self.need(CF | OF) {
            self.c.get(p);
            if signed {
                self.c.get(p);
                match sz {
                    8 => self.c.op(I64_EXTEND8_S),
                    16 => self.c.op(I64_EXTEND16_S),
                    _ => self.c.op(I64_EXTEND32_S),
                };
                self.c.op(I64_NE);
            } else {
                self.c.i64c(sz as i64).op(I64_SHR_U).i64c(0).op(I64_NE);
            }
            let t = self.tmp(I32);
            self.c.tee(t);
            self.set_flag(CF);
            self.c.get(t);
            self.set_flag(OF);
        }
        if self.need(ZF | SF | PF | AF) {
            self.c.get(p).op(I32_WRAP);
            self.norm(sz);
            let r = self.hold(I32);
            self.c.set(r);
            self.rec(ZF | SF | PF | AF, Kind::Logic, sz, NO, NO, r);
        }
    }

    fn imul(&mut self, ins: &Instruction) {
        if ins.op_count() == 1 {
            return self.widening_mul(ins, true);
        }
        let d = self.place(ins, 0);
        let sz = d.sz();
        let (x, y) = if ins.op_count() == 2 { (0, 1) } else { (1, 2) };
        if !self.need(ARITH) {
            self.src(ins, x, sz);
            self.src(ins, y, sz);
            self.ar(sz, I32_MUL);
            self.norm(sz);
            self.wr(d);
            return;
        }
        if sz == 64 {
            let (a, b, lo) = (self.tmp(I64), self.tmp(I64), if self.need(ZF | SF | PF | AF) { self.hold(I64) } else { self.tmp(I64) });
            self.src(ins, x, 64);
            self.c.set(a);
            self.src(ins, y, 64);
            self.c.set(b).get(a).get(b).op(I64_MUL).tee(lo);
            self.wr(d);
            if self.need(CF | OF) {
                let f = self.env.mulhs;
                self.c.get(a).get(b).call(f).get(lo).i64c(63).op(I64_SHR_S).op(I64_NE);
                let t = self.tmp(I32);
                self.c.tee(t);
                self.set_flag(CF);
                self.c.get(t);
                self.set_flag(OF);
            }
            self.rec(ZF | SF | PF | AF, Kind::Logic, 64, NO, NO, lo);
            return;
        }
        for i in [x, y] {
            self.src(ins, i, sz);
            self.sext(sz);
            self.c.op(I64_EXTEND_I32_S);
        }
        let p = self.tmp(I64);
        self.c.op(I64_MUL).tee(p).op(I32_WRAP);
        self.norm(sz);
        self.wr(d);
        self.mul_flags(p, sz, true);
    }

    fn div(&mut self, ins: &Instruction, signed: bool) {
        let sz = Self::op_size(ins, 0);
        let b = self.tmp(I64);
        self.src(ins, 0, sz);
        if sz == 64 {
            self.c.set(b);
            let (a, d) = (self.tmp(I64), self.tmp(I64));
            self.rget(0);
            self.c.set(a);
            self.rget(2);
            self.c.set(d);
            // Usually the high half is only the sign of the low half.
            self.c.get(d);
            if signed {
                self.c.get(a).i64c(63).op(I64_SHR_S).op(I64_EQ);
                // -1 as divisor could overflow, which traps in wasm.
                self.c.get(b).i64c(-1).op(I64_NE).op(I32_AND);
            } else {
                self.c.op(I64_EQZ);
            }
            self.c.if_();
            let (q, r) = (self.tmp(I64), self.tmp(I64));
            self.c.get(a).get(b).op(if signed { I64_DIV_S } else { I64_DIV_U }).set(q);
            self.c.get(a).get(q).get(b).op(I64_MUL).op(I64_SUB).set(r);
            self.c.else_();
            let f = if signed { self.env.divs } else { self.env.divu };
            self.c.get(d).get(a).get(b).call(f).set(q);
            self.c.i32c(0).mem(I64_LOAD, self.env.cpu + cpu::OUT).set(r).end();
            self.c.get(q);
            self.rset(0);
            self.c.get(r);
            self.rset(2);
            return;
        }
        if signed {
            self.sext(sz);
            self.c.op(I64_EXTEND_I32_S);
        } else {
            self.c.op(I64_EXTEND_I32_U);
        }
        self.c.set(b);
        // The dividend fits in 64 bits.
        let a = self.tmp(I64);
        if sz == 8 {
            self.get(0, 16, false);
            if signed {
                self.sext(16);
                self.c.op(I64_EXTEND_I32_S);
            } else {
                self.c.op(I64_EXTEND_I32_U);
            }
        } else {
            self.get(2, sz, false);
            self.c.op(I64_EXTEND_I32_U).i64c(sz as i64).op(I64_SHL);
            self.get(0, sz, false);
            self.c.op(I64_EXTEND_I32_U).op(I64_OR);
            if signed && sz == 16 {
                self.c.op(I64_EXTEND32_S);
            }
        }
        self.c.set(a);
        let q = self.tmp(I64);
        self.c.get(a).get(b);
        if signed {
            // i64::MIN / -1 has no 32-bit quotient, but must not trap in wasm.
            self.c.op(I64_DIV_S);
        } else {
            self.c.op(I64_DIV_U);
        }
        self.c.set(q);
        self.c.get(q).op(I32_WRAP);
        self.norm(sz);
        self.set(0, sz, false);
        self.c.get(a).get(q).get(b).op(I64_MUL).op(I64_SUB).op(I32_WRAP);
        self.norm(sz);
        if sz == 8 {
            self.set(0, 8, true);
        } else {
            self.set(2, sz, false);
        }
    }

    /// `bt`, `bts`, `btr`, `btc`. A bit offset in a register can reach beyond the operand.
    fn bit(&mut self, ins: &Instruction) {
        let sz = Self::op_size(ins, 0);
        let t = Self::ty_of(sz);
        let imm = ins.op1_kind() != OpKind::Register;
        let n = self.tmp(t);
        let d = if ins.op0_kind() == OpKind::Memory && !imm {
            let off = self.ea(ins);
            self.src(ins, 1, sz);
            self.sext(sz);
            self.c.tee(n);
            self.con(sz.max(32), sz.trailing_zeros() as i64);
            self.ar(sz, I32_SHR_S);
            self.to32(sz);
            self.c.i32c((sz / 8).trailing_zeros() as i32).op(I32_SHL).op(I32_ADD);
            let addr = self.tmp(I32);
            self.c.set(addr);
            Place::Mem { addr, off, sz }
        } else {
            let d = self.place(ins, 0);
            if imm {
                self.con(sz.max(32), ins.immediate(1) as i64);
            } else {
                self.src(ins, 1, sz);
            }
            self.c.set(n);
            d
        };
        self.c.get(n);
        self.con(sz.max(32), sz as i64 - 1);
        self.ar(sz, I32_AND);
        self.c.set(n);
        let x = self.tmp(t);
        self.rd(d);
        self.c.set(x);
        let m = ins.mnemonic();
        if m != M::Bt {
            self.c.get(x);
            self.con(sz.max(32), 1);
            self.c.get(n);
            self.ar(sz, I32_SHL);
            match m {
                M::Bts => self.ar(sz, I32_OR),
                M::Btc => self.ar(sz, I32_XOR),
                _ => {
                    self.con(sz.max(32), -1);
                    self.ar(sz, I32_XOR);
                    self.ar(sz, I32_AND);
                }
            }
            self.norm(sz);
            self.wr(d);
        }
        if self.need(CF) {
            self.c.get(x).get(n);
            self.ar(sz, I32_SHR_U);
            self.to32(sz);
            self.c.i32c(1).op(I32_AND);
            self.set_flag(CF);
        }
    }

    fn scan(&mut self, ins: &Instruction) {
        let m = ins.mnemonic();
        let d = self.place(ins, 0);
        let sz = d.sz();
        let t = Self::ty_of(sz);
        let hold_a = matches!(m, M::Bsf | M::Bsr) && self.need(ALL);
        let hold_r = matches!(m, M::Tzcnt | M::Lzcnt) && self.need(ALL & !CF);
        let a = if hold_a { self.hold(t) } else { self.tmp(t) };
        self.src(ins, 1, sz);
        self.c.set(a);
        match m {
            M::Popcnt => {
                self.c.get(a);
                self.ar(sz, I32_POPCNT);
            }
            M::Bsf | M::Tzcnt => {
                self.c.get(a);
                if sz == 16 {
                    self.c.i32c(0x10000).op(I32_OR);
                }
                self.ar(sz, I32_CTZ);
            }
            _ => {
                self.c.get(a);
                self.ar(sz, I32_CLZ);
                if sz == 16 {
                    self.c.i32c(16).op(I32_SUB);
                }
                if m == M::Bsr {
                    self.con(sz.max(32), sz as i64 - 1);
                    self.ar(sz, I32_XOR);
                }
            }
        }
        if matches!(m, M::Bsf | M::Bsr) {
            // Without a set bit the destination keeps its value.
            self.rd(d);
            self.c.get(a);
            if sz == 64 {
                self.c.op(I64_EQZ).op(I32_EQZ);
            }
            self.c.op(SELECT);
        }
        let r = if hold_r {
            let r = self.hold(t);
            self.c.tee(r);
            r
        } else {
            NO
        };
        self.wr(d);
        match m {
            M::Bsf | M::Bsr => {
                if hold_a {
                    self.rec(ALL, Kind::Logic, sz, NO, NO, a);
                }
            }
            M::Popcnt => {
                for f in [OF, SF, AF, CF, PF] {
                    self.const_flag(f, false);
                }
                if self.need(ZF) {
                    self.c.get(a);
                    self.cmp(sz, I32_EQZ);
                    self.set_flag(ZF);
                }
            }
            _ => {
                if hold_r {
                    self.rec(ALL & !CF, Kind::Logic, sz, NO, NO, r);
                }
                if self.need(CF) {
                    self.c.get(a);
                    self.cmp(sz, I32_EQZ);
                    self.set_flag(CF);
                }
            }
        }
    }

    fn cmpxchg(&mut self, ins: &Instruction) {
        let d = self.place(ins, 0);
        let sz = d.sz();
        let t = Self::ty_of(sz);
        let need_flags = self.need(ALL);
        let (a, b, eq) = (if need_flags { self.hold(t) } else { self.tmp(t) }, if need_flags { self.hold(t) } else { self.tmp(t) }, self.tmp(I32));
        self.get(0, sz, false);
        self.c.set(a);
        self.rd(d);
        self.c.set(b).get(a).get(b);
        self.cmp(sz, I32_EQ);
        self.c.set(eq);
        let s = self.tmp(t);
        self.src(ins, 1, sz);
        self.c.set(s);
        if let (32, Place::Reg { n, .. }) = (sz, d) {
            self.c.get(s).op(I64_EXTEND_I32_U);
            self.rget(n as usize);
            self.c.get(eq).op(SELECT);
            self.rset(n as usize);
        } else {
            self.c.get(s).get(b).get(eq).op(SELECT);
            self.wr(d);
        }
        // Likewise the accumulator, which changes on failure.
        if sz == 32 {
            self.c.get(b).op(I64_EXTEND_I32_U);
            self.rget(0);
            self.c.get(eq).op(I32_EQZ).op(SELECT);
            self.rset(0);
        } else {
            self.c.get(b);
            self.set(0, sz, false);
        }
        if need_flags {
            self.rec(ALL, Kind::Sub, sz, a, b, NO);
        }
    }

    fn string_step(&mut self, sz: u32) {
        self.c.i64c(sz as i64 / 8).i64c(-(sz as i64) / 8);
        self.c.i32c(0).mem(I32_LOAD, self.env.cpu + cpu::DF).op(I32_EQZ).op(SELECT);
    }

    fn string(&mut self, ins: &Instruction, sz: u32) {
        let m = ins.mnemonic();
        let rep = ins.has_rep_prefix() || ins.has_repne_prefix();
        let (reads, writes) = match m {
            M::Movsb | M::Movsw | M::Movsd | M::Movsq => (true, true),
            M::Stosb | M::Stosw | M::Stosd | M::Stosq | M::Scasb | M::Scasw | M::Scasd | M::Scasq => (false, true),
            M::Lodsb | M::Lodsw | M::Lodsd | M::Lodsq => (true, false),
            _ => (true, true),
        };
        let compare = matches!(
            m,
            M::Cmpsb | M::Cmpsw | M::Cmpsd | M::Cmpsq | M::Scasb | M::Scasw | M::Scasd | M::Scasq
        );
        let scas = matches!(m, M::Scasb | M::Scasw | M::Scasd | M::Scasq);
        let t = Self::ty_of(sz);
        let step = self.tmp(I64);
        self.string_step(sz);
        self.c.set(step);
        let advance = |g: &mut Self, n: Option<u32>| {
            for (r, on) in [(6, reads), (7, writes)] {
                if on {
                    g.rget(r);
                    g.c.get(step);
                    if let Some(n) = n {
                        g.c.get(n).op(I64_MUL);
                    }
                    g.c.op(I64_ADD);
                    g.rset(r);
                }
            }
        };
        if compare {
            if rep {
                let (a, b) = (self.tmp(t), self.tmp(t));
                let ran = self.tmp(I32);
                let n = self.tmp(I64);
                self.rget(1);
                self.c.set(n).get(n).op(I64_EQZ).op(I32_EQZ).set(ran);
                // rep_scan(rdi, rsi, rcx, step, accumulator, kind) -> elements consumed
                self.rget(7);
                self.c.op(I32_WRAP);
                self.rget(6);
                self.c.op(I32_WRAP).get(n).get(step).op(I32_WRAP);
                self.rget(0);
                self.c.i32c((ins.has_repne_prefix() as i32) | (scas as i32) << 1);
                let f = self.env.rep_scan;
                let done = self.tmp(I64);
                self.c.call(f).set(done);
                self.c.get(n).get(done).op(I64_SUB);
                self.rset(1);
                advance(self, Some(done));
                if self.need(ALL) {
                    self.c.get(ran).if_();
                    if scas {
                        self.get(0, sz, false);
                    } else {
                        self.rget(6);
                        self.c.get(step).op(I64_SUB).op(I32_WRAP);
                        self.load(sz, 0);
                    }
                    self.c.set(a);
                    self.rget(7);
                    self.c.get(step).op(I64_SUB).op(I32_WRAP);
                    self.load(sz, 0);
                    self.c.set(b).end();
                    let old = self.tmp(I32);
                    for f in FLAGS {
                        if self.need(f) {
                            self.flag(f);
                            self.c.set(old);
                            let l = self.flag_local(f);
                            let keep = self.st;
                            self.rec(f, Kind::Sub, sz, a, b, NO);
                            self.flag(f);
                            self.st = keep;
                            self.c.get(old).get(ran).op(SELECT).set(l);
                        }
                    }
                    for (i, &f) in FLAGS.iter().enumerate() {
                        if self.need(f) {
                            self.st[i] = Src::Local;
                        }
                    }
                }
            } else {
                let need = self.need(ALL);
                if need {
                    let (a, b) = (self.hold(t), self.hold(t));
                    if scas {
                        self.get(0, sz, false);
                    } else {
                        self.rget(6);
                        self.c.op(I32_WRAP);
                        self.load(sz, 0);
                    }
                    self.c.set(a);
                    self.rget(7);
                    self.c.op(I32_WRAP);
                    self.load(sz, 0);
                    self.c.set(b);
                    advance(self, None);
                    self.rec(ALL, Kind::Sub, sz, a, b, NO);
                } else {
                    advance(self, None);
                }
            }
            return;
        }
        if rep {
            let n = self.tmp(I64);
            self.rget(1);
            self.c.set(n);
            self.rget(7);
            self.c.op(I32_WRAP);
            if reads {
                self.rget(6);
                self.c.op(I32_WRAP);
            } else {
                self.rget(0);
            }
            self.c.get(n).op(I32_WRAP).get(step).op(I32_WRAP);
            let f = if reads { self.env.rep_movs } else { self.env.rep_stos };
            self.c.call(f);
            advance(self, Some(n));
            self.c.i64c(0);
            self.rset(1);
            return;
        }
        if writes {
            self.rget(7);
            self.c.op(I32_WRAP);
        }
        if reads {
            self.rget(6);
            self.c.op(I32_WRAP);
            self.load(sz, 0);
        } else {
            self.get(0, sz, false);
        }
        if writes {
            self.store(sz, 0);
        } else {
            self.set(0, sz, false);
        }
        advance(self, None);
    }

    pub fn push64(&mut self, value: impl FnOnce(&mut Self)) {
        let t = self.tmp(I64);
        value(self);
        self.c.set(t);
        self.rget(4);
        self.c.i64c(8).op(I64_SUB);
        self.rset(4);
        self.rget(4);
        self.c.op(I32_WRAP).get(t).mem(I64_STORE, 0);
    }
    /// Leaves the popped value on the stack.
    pub fn pop64(&mut self, extra: i64) {
        self.rget(4);
        self.c.op(I32_WRAP).mem(I64_LOAD, 0);
        self.rget(4);
        self.c.i64c(8 + extra).op(I64_ADD);
        self.rset(4);
    }

    fn extend(&mut self, ins: &Instruction, signed: bool) {
        let (n, dsz, _) = gpr(ins.op0_register());
        let ssz = Self::op_size(ins, 1);
        if ins.op1_kind() == OpKind::Memory {
            let off = self.ea(ins);
            if dsz == 64 || (!signed && dsz == 32) {
                let o = match (ssz, signed) {
                    (8, true) => I64_LOAD8_S,
                    (8, false) => I64_LOAD8_U,
                    (16, true) => I64_LOAD16_S,
                    (16, false) => I64_LOAD16_U,
                    (_, true) => I64_LOAD32_S,
                    _ => I64_LOAD32_U,
                };
                self.c.mem(o, off);
                self.rset(n as usize);
                return;
            } else {
                let o = match (ssz, signed) {
                    (8, true) => I32_LOAD8_S,
                    (8, false) => I32_LOAD8_U,
                    (16, true) => I32_LOAD16_S,
                    (16, false) => I32_LOAD16_U,
                    _ => I32_LOAD,
                };
                self.c.mem(o, off);
                if signed {
                    self.norm(dsz);
                }
            }
        } else if signed && dsz == 64 && !gpr(ins.op1_register()).2 {
            self.rget(gpr(ins.op1_register()).0 as usize);
            self.c.op(match ssz {
                8 => I64_EXTEND8_S,
                16 => I64_EXTEND16_S,
                _ => I64_EXTEND32_S,
            });
        } else {
            self.src(ins, 1, ssz);
            if signed {
                self.sext(ssz);
                self.norm(dsz);
            }
            if dsz == 64 {
                self.c.op(if signed { I64_EXTEND_I32_S } else { I64_EXTEND_I32_U });
            }
        }
        self.set(n, dsz, false);
    }

    fn bswap(&mut self, sz: u32) {
        if sz == 16 {
            let x = self.tmp(I32);
            self.c.tee(x).i32c(8).op(I32_SHR_U).get(x).i32c(255).op(I32_AND).i32c(8).op(I32_SHL).op(I32_OR);
            return;
        }
        let m: [u8; 16] = if sz == 64 {
            [7, 6, 5, 4, 3, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        } else {
            [3, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        };
        let x = self.tmp(crate::wasm::V128);
        self.c.simd(if sz == 64 { v::I64_SPLAT } else { v::I32_SPLAT }).tee(x).get(x).shuffle(m);
        self.c.lane(if sz == 64 { v::I64_EXTRACT } else { v::I32_EXTRACT }, 0);
    }

    /// Pushes the flags register. All flags must have been declared live.
    fn eflags(&mut self) {
        self.c.i32c(0x202);
        for (f, bit) in [(CF, 0), (PF, 2), (AF, 4), (ZF, 6), (SF, 7), (OF, 11)] {
            self.flag(f);
            if bit != 0 {
                self.c.i32c(bit).op(I32_SHL);
            }
            self.c.op(I32_OR);
        }
        self.c.i32c(0).mem(I32_LOAD, self.env.cpu + cpu::DF).i32c(10).op(I32_SHL).op(I32_OR);
    }

    fn from_eflags(&mut self, t: u32, all: bool) {
        for (f, bit) in [(CF, 0), (PF, 2), (AF, 4), (ZF, 6), (SF, 7), (OF, 11)] {
            if self.need(f) && (all || f != OF) {
                self.c.get(t);
                if bit != 0 {
                    self.c.i32c(bit).op(I32_SHR_U);
                }
                self.c.i32c(1).op(I32_AND);
                self.set_flag(f);
            }
        }
        if all {
            self.c.i32c(0).get(t).i32c(10).op(I32_SHR_U).i32c(1).op(I32_AND).mem(I32_STORE, self.env.cpu + cpu::DF);
        }
    }

    pub fn int(&mut self, ins: &Instruction) -> bool {
        let m = ins.mnemonic();
        match m {
            M::Mov | M::Movbe | M::Movnti => {
                let sz = Self::op_size(ins, 0);
                if ins.op0_kind() == OpKind::Register && ins.op0_register().is_segment_register() {
                    return true;
                }
                if ins.op1_kind() == OpKind::Register && ins.op1_register().is_segment_register() {
                    let d = self.place(ins, 0);
                    self.con(d.sz(), 0);
                    self.wr(d);
                    return true;
                }
                if !ins.op0_register().is_gpr() && ins.op0_kind() == OpKind::Register {
                    return false;
                }
                if ins.op0_kind() == OpKind::Memory {
                    let off = self.ea(ins);
                    self.src(ins, 1, sz);
                    if m == M::Movbe {
                        self.bswap(sz);
                    }
                    self.store(sz, off);
                } else if ins.op1_kind() != OpKind::Register && ins.op1_kind() != OpKind::Memory && sz == 32 {
                    self.c.i64c(ins.immediate(1) as u32 as i64);
                    self.rset(gpr(ins.op0_register()).0 as usize);
                } else if ins.op1_kind() == OpKind::Memory && sz == 32 && m != M::Movbe {
                    let off = self.ea(ins);
                    self.c.mem(I64_LOAD32_U, off);
                    self.rset(gpr(ins.op0_register()).0 as usize);
                } else {
                    self.src(ins, 1, sz);
                    if m == M::Movbe {
                        self.bswap(sz);
                    }
                    let (n, sz, h) = gpr(ins.op0_register());
                    self.set(n, sz, h);
                }
            }
            M::Lea => {
                let (n, sz, _) = gpr(ins.op0_register());
                if sz == 64 {
                    let (base, index) = (ins.memory_base(), ins.memory_index());
                    let disp = ins.memory_displacement64() as i64;
                    let rip = ins.is_ip_rel_memory_operand();
                    let mut k = 0;
                    if base != Register::None && !rip {
                        self.rget(base.number());
                        k += 1;
                    }
                    if index != Register::None {
                        self.rget(index.number());
                        let s = ins.memory_index_scale().trailing_zeros();
                        if s != 0 {
                            self.c.i64c(s as i64).op(I64_SHL);
                        }
                        if k > 0 {
                            self.c.op(I64_ADD);
                        }
                        k += 1;
                    }
                    if disp != 0 || k == 0 {
                        self.c.i64c(disp);
                        if k > 0 {
                            self.c.op(I64_ADD);
                        }
                    }
                    if ins.memory_base().size() == 4 || index.size() == 4 {
                        self.c.i64c(0xffff_ffff).op(I64_AND);
                    }
                    self.rset(n as usize);
                } else {
                    self.ea_full(ins);
                    self.norm(sz);
                    self.set(n, sz, false);
                }
            }
            M::Movzx => self.extend(ins, false),
            M::Movsx | M::Movsxd => self.extend(ins, true),
            M::Add => self.add_sub(ins, true, true),
            M::Sub => self.add_sub(ins, false, true),
            M::Cmp => self.add_sub(ins, false, false),
            M::Adc => self.with_carry(ins, true),
            M::Sbb => self.with_carry(ins, false),
            M::And => self.logic(ins, I32_AND, true),
            M::Test => self.logic(ins, I32_AND, false),
            M::Or => self.logic(ins, I32_OR, true),
            M::Xor => self.logic(ins, I32_XOR, true),
            M::Inc => self.inc_dec(ins, true),
            M::Dec => self.inc_dec(ins, false),
            M::Neg => self.neg(ins),
            M::Not => {
                let d = self.place(ins, 0);
                self.rd(d);
                self.con(d.sz(), -1);
                self.ar(d.sz(), I32_XOR);
                self.wr(d);
            }
            M::Shl | M::Sal => self.shift(ins, I32_SHL),
            M::Shr => self.shift(ins, I32_SHR_U),
            M::Sar => self.shift(ins, I32_SHR_S),
            M::Rol => self.rotate(ins, true),
            M::Ror => self.rotate(ins, false),
            M::Rcl => self.rotate_carry(ins, true),
            M::Rcr => self.rotate_carry(ins, false),
            M::Shld => self.shift_double(ins, true),
            M::Shrd => self.shift_double(ins, false),
            M::Shlx | M::Shrx | M::Sarx => {
                let (n, sz, _) = gpr(ins.op0_register());
                self.src(ins, 1, sz);
                self.src(ins, 2, sz);
                self.ar(sz, if m == M::Shlx { I32_SHL } else if m == M::Shrx { I32_SHR_U } else { I32_SHR_S });
                self.set(n, sz, false);
            }
            M::Pdep | M::Pext => {
                let (n, sz, _) = gpr(ins.op0_register());
                self.c.i32c(if m == M::Pdep { 15 } else { 16 }).i32c(0);
                self.src(ins, 1, sz);
                self.to64(sz);
                self.src(ins, 2, sz);
                self.to64(sz);
                let f = self.env.exotic;
                self.c.call(f);
                if sz == 32 {
                    self.c.op(I32_WRAP);
                }
                self.set(n, sz, false);
            }
            M::Rorx => {
                let (n, sz, _) = gpr(ins.op0_register());
                self.src(ins, 1, sz);
                self.con(sz, ins.immediate(2) as i64);
                self.ar(sz, I32_ROTR);
                self.set(n, sz, false);
            }
            M::Mulx => {
                let (hi, sz, _) = gpr(ins.op0_register());
                let (lo, ..) = gpr(ins.op1_register());
                let (a, b) = (self.tmp(I64), self.tmp(I64));
                self.get(2, sz, false);
                self.to64(sz);
                self.c.set(a);
                self.src(ins, 2, sz);
                self.to64(sz);
                self.c.set(b);
                if sz == 64 {
                    let f = self.env.mulhu;
                    self.c.get(a).get(b).op(I64_MUL);
                    self.rset(lo as usize);
                    self.c.get(a).get(b).call(f);
                    self.rset(hi as usize);
                } else {
                    self.c.get(a).get(b).op(I64_MUL).tee(a).i64c(0xffff_ffff).op(I64_AND);
                    self.rset(lo as usize);
                    self.c.get(a).i64c(32).op(I64_SHR_U);
                    self.rset(hi as usize);
                }
            }
            M::Andn | M::Blsr | M::Blsi | M::Blsmsk | M::Bzhi | M::Bextr => {
                let (n, sz, _) = gpr(ins.op0_register());
                let t = Self::ty_of(sz);
                let a = self.tmp(t);
                self.src(ins, 1, sz);
                self.c.set(a);
                let mut bzhi_k = NO;
                match m {
                    M::Andn => {
                        self.c.get(a);
                        self.con(sz, -1);
                        self.ar(sz, I32_XOR);
                        self.src(ins, 2, sz);
                        self.ar(sz, I32_AND);
                    }
                    M::Blsi => {
                        self.con(sz, 0);
                        self.c.get(a);
                        self.ar(sz, I32_SUB);
                        self.c.get(a);
                        self.ar(sz, I32_AND);
                    }
                    M::Blsr | M::Blsmsk => {
                        self.c.get(a);
                        self.con(sz, 1);
                        self.ar(sz, I32_SUB);
                        self.c.get(a);
                        self.ar(sz, if m == M::Blsr { I32_AND } else { I32_XOR });
                    }
                    M::Bzhi => {
                        let k = self.tmp(I32);
                        bzhi_k = k;
                        self.src(ins, 2, sz);
                        self.to32(sz);
                        self.c.i32c(255).op(I32_AND).set(k);
                        self.c.get(a);
                        self.con(sz, 1);
                        self.c.get(k);
                        self.to64_if(sz);
                        self.ar(sz, I32_SHL);
                        self.con(sz, 1);
                        self.ar(sz, I32_SUB);
                        self.ar(sz, I32_AND);
                        self.c.get(a).get(k).i32c(sz as i32).op(I32_LT_U).op(SELECT);
                    }
                    _ => {
                        // Bits start..start+len of the source.
                        let (k, len) = (self.tmp(I32), self.tmp(I32));
                        self.src(ins, 2, sz);
                        self.to32(sz);
                        self.c.tee(k).i32c(8).op(I32_SHR_U).i32c(255).op(I32_AND).set(len);
                        self.c.get(k).i32c(255).op(I32_AND).set(k);
                        self.c.get(a).get(k);
                        self.to64_if(sz);
                        self.ar(sz, I32_SHR_U);
                        self.con(sz, 0);
                        self.c.get(k).i32c(sz as i32).op(I32_LT_U).op(SELECT);
                        let x = self.tmp(t);
                        self.c.tee(x);
                        self.con(sz, 1);
                        self.c.get(len);
                        self.to64_if(sz);
                        self.ar(sz, I32_SHL);
                        self.con(sz, 1);
                        self.ar(sz, I32_SUB);
                        self.ar(sz, I32_AND);
                        self.c.get(x).get(len).i32c(sz as i32).op(I32_LT_U).op(SELECT);
                    }
                }
                if self.need(ALL) {
                    let r = self.hold(t);
                    self.c.tee(r);
                    self.set(n, sz, false);
                    self.rec(ALL, Kind::Logic, sz, NO, NO, r);
                    if self.need(CF) {
                        match m {
                            M::Blsr | M::Blsmsk => {
                                self.c.get(a);
                                self.cmp(sz, I32_EQZ);
                                self.set_flag(CF);
                            }
                            M::Blsi => {
                                self.c.get(a);
                                self.cmp(sz, I32_EQZ);
                                self.c.op(I32_EQZ);
                                self.set_flag(CF);
                            }
                            M::Bzhi => {
                                self.c.get(bzhi_k).i32c(sz as i32 - 1).op(I32_GT_U);
                                self.set_flag(CF);
                            }
                            _ => {}
                        }
                    }
                } else {
                    self.set(n, sz, false);
                }
            }
            M::Adcx | M::Adox => {
                let f = if m == M::Adcx { CF } else { OF };
                let (n, sz, _) = gpr(ins.op0_register());
                let t = Self::ty_of(sz);
                let (a, r, c) = (self.tmp(t), self.tmp(t), self.tmp(I32));
                self.flag(f);
                self.c.set(c);
                self.get(n, sz, false);
                self.c.tee(a);
                self.src(ins, 1, sz);
                self.ar(sz, I32_ADD);
                self.c.get(c);
                self.to64_if(sz);
                self.ar(sz, I32_ADD);
                self.c.tee(r);
                self.set(n, sz, false);
                if self.need(f) {
                    self.c.get(r).get(a);
                    self.cmp(sz, I32_LT_U);
                    self.c.get(r).get(a);
                    self.cmp(sz, I32_EQ);
                    self.c.get(c).op(I32_AND).op(I32_OR);
                    self.set_flag(f);
                }
            }
            M::Mul => self.widening_mul(ins, false),
            M::Imul => self.imul(ins),
            M::Div => self.div(ins, false),
            M::Idiv => self.div(ins, true),
            M::Bt | M::Bts | M::Btr | M::Btc => self.bit(ins),
            M::Bsf | M::Bsr | M::Tzcnt | M::Lzcnt | M::Popcnt => self.scan(ins),
            M::Bswap => {
                let (n, sz, _) = gpr(ins.op0_register());
                self.get(n, sz, false);
                self.bswap(sz);
                self.set(n, sz, false);
            }
            // 16-bit operand: rare, more often data that looks like code.
            M::Push if ins.stack_pointer_increment() == -2 => {
                let t = self.tmp(I32);
                match ins.op0_kind() {
                    OpKind::Register if ins.op0_register().is_gpr() => self.src(ins, 0, 16),
                    OpKind::Memory => self.src(ins, 0, 16),
                    OpKind::Register => _ = self.c.i32c(0),
                    _ => _ = self.c.i32c(ins.immediate(0) as u16 as i32),
                }
                self.c.set(t);
                self.rget(4);
                self.c.i64c(2).op(I64_SUB);
                self.rset(4);
                self.rget(4);
                self.c.op(I32_WRAP).get(t).mem(I32_STORE16, 0);
            }
            M::Pop if ins.stack_pointer_increment() == 2 => {
                let t = self.tmp(I32);
                self.rget(4);
                self.c.op(I32_WRAP).mem(I32_LOAD16_U, 0).set(t);
                self.rget(4);
                self.c.i64c(2).op(I64_ADD);
                self.rset(4);
                if ins.op0_kind() == OpKind::Memory || ins.op0_register().is_gpr() {
                    let d = self.place(ins, 0);
                    self.c.get(t);
                    self.wr(d);
                }
            }
            // FS and GS selectors are 0 in 64-bit programs.
            M::Push if ins.op0_register().is_segment_register() => self.push64(|g| _ = g.c.i64c(0)),
            M::Pop if ins.op0_register().is_segment_register() => {
                self.pop64(0);
                self.c.op(DROP);
            }
            M::Push => {
                let imm = !matches!(ins.op0_kind(), OpKind::Register | OpKind::Memory);
                self.push64(|g| {
                    if imm {
                        g.c.i64c(ins.immediate(0) as i64);
                    } else {
                        g.src(ins, 0, 64)
                    }
                });
            }
            M::Pop => {
                if ins.op0_kind() == OpKind::Register {
                    self.pop64(0);
                    self.rset(ins.op0_register().number());
                } else {
                    self.pop64(0);
                    let d = self.place(ins, 0);
                    self.wr(d);
                }
            }
            M::Leave => {
                self.rget(5);
                self.rset(4);
                self.pop64(0);
                self.rset(5);
            }
            M::Enter => {
                let n = ins.immediate(0) as i64;
                self.push64(|g| g.rget(5));
                self.rget(4);
                self.rset(5);
                self.rget(4);
                self.c.i64c(n).op(I64_SUB);
                self.rset(4);
            }
            M::Pushfq => {
                self.push64(|g| {
                    g.eflags();
                    g.c.op(I64_EXTEND_I32_U);
                });
            }
            M::Popfq => {
                self.pop64(0);
                let t = self.tmp(I32);
                self.c.op(I32_WRAP).set(t);
                self.from_eflags(t, true);
            }
            M::Lahf => {
                self.eflags();
                self.norm(8);
                self.set(0, 8, true);
            }
            M::Sahf => {
                self.get(0, 8, true);
                let t = self.tmp(I32);
                self.c.set(t);
                self.from_eflags(t, false);
            }
            M::Xchg => {
                let (a, b) = (self.place(ins, 0), self.place(ins, 1));
                let t = self.tmp(Self::ty_of(a.sz()));
                self.rd(a);
                self.c.set(t);
                self.rd(b);
                self.wr(a);
                self.c.get(t);
                self.wr(b);
            }
            M::Xadd => {
                let (d, s) = (self.place(ins, 0), self.place(ins, 1));
                let sz = d.sz();
                let t = Self::ty_of(sz);
                let need_flags = self.need(ALL);
                let (a, b, r) = if need_flags { (self.hold(t), self.hold(t), self.hold(t)) } else { (self.tmp(t), self.tmp(t), self.tmp(t)) };
                self.rd(d);
                self.c.set(a);
                self.rd(s);
                self.c.set(b).get(a).get(b);
                self.ar(sz, I32_ADD);
                self.norm(sz);
                self.c.set(r).get(a);
                self.wr(s);
                self.c.get(r);
                self.wr(d);
                if need_flags {
                    self.rec(ALL, Kind::Add, sz, a, b, r);
                }
            }
            M::Cmpxchg => self.cmpxchg(ins),
            M::Cmpxchg16b | M::Cmpxchg8b => {
                let sz = if m == M::Cmpxchg16b { 64 } else { 32 };
                let t = Self::ty_of(sz);
                let addr = self.tmp(I32);
                self.ea_full(ins);
                self.c.set(addr);
                let (lo, hi, eq) = (self.tmp(t), self.tmp(t), self.tmp(I32));
                self.c.get(addr);
                self.load(sz, 0);
                self.c.set(lo).get(addr);
                self.load(sz, sz / 8);
                self.c.set(hi).get(lo);
                self.get(0, sz, false);
                self.cmp(sz, I32_EQ);
                self.c.get(hi);
                self.get(2, sz, false);
                self.cmp(sz, I32_EQ);
                self.c.op(I32_AND).tee(eq).if_();
                self.c.get(addr);
                self.get(3, sz, false);
                self.store(sz, 0);
                self.c.get(addr);
                self.get(1, sz, false);
                self.store(sz, sz / 8);
                self.c.end();
                for (n, l) in [(0, lo), (2, hi)] {
                    self.c.get(l);
                    self.to64(sz);
                    self.rget(n);
                    self.c.get(eq).op(I32_EQZ).op(SELECT);
                    self.rset(n);
                }
                if self.need(ZF) {
                    self.c.get(eq);
                    self.set_flag(ZF);
                }
            }
            M::Cbw => {
                self.get(0, 8, false);
                self.sext(8);
                self.norm(16);
                self.set(0, 16, false);
            }
            M::Cwde => {
                self.get(0, 16, false);
                self.sext(16);
                self.set(0, 32, false);
            }
            M::Cdqe => {
                self.rget(0);
                self.c.op(I64_EXTEND32_S);
                self.rset(0);
            }
            M::Cwd => {
                self.get(0, 16, false);
                self.sext(16);
                self.c.i32c(31).op(I32_SHR_S);
                self.norm(16);
                self.set(2, 16, false);
            }
            M::Cdq => {
                self.get(0, 32, false);
                self.c.i32c(31).op(I32_SHR_S);
                self.set(2, 32, false);
            }
            M::Cqo => {
                self.rget(0);
                self.c.i64c(63).op(I64_SHR_S);
                self.rset(2);
            }
            M::Clc | M::Stc => {
                if self.need(CF) {
                    self.const_flag(CF, m == M::Stc);
                }
            }
            M::Cmc => {
                if self.need(CF) {
                    self.flag(CF);
                    self.c.op(I32_EQZ);
                    self.set_flag(CF);
                }
            }
            M::Cld | M::Std => {
                self.c.i32c(0).i32c((m == M::Std) as i32).mem(I32_STORE, self.env.cpu + cpu::DF);
            }
            M::Movsb | M::Stosb | M::Lodsb | M::Cmpsb | M::Scasb => self.string(ins, 8),
            M::Movsw | M::Stosw | M::Lodsw | M::Cmpsw | M::Scasw => self.string(ins, 16),
            M::Stosd | M::Lodsd | M::Scasd => self.string(ins, 32),
            M::Movsd | M::Cmpsd if ins.is_string_instruction() => self.string(ins, 32),
            M::Movsq | M::Stosq | M::Lodsq | M::Cmpsq | M::Scasq => self.string(ins, 64),
            // XCR0: x87, SSE and AVX state.
            M::Xgetbv => {
                for (n, v) in [(0, 7), (2, 0)] {
                    self.c.i64c(v);
                    self.rset(n);
                }
            }
            M::Cpuid => {
                self.get(0, 32, false);
                self.get(1, 32, false);
                let f = self.env.cpuid;
                self.c.call(f);
                for (i, n) in [0, 3, 1, 2].into_iter().enumerate() {
                    self.c.i32c(0).mem(I64_LOAD32_U, self.env.cpu + cpu::OUT + 4 * i as u32);
                    self.rset(n);
                }
            }
            M::Rdtsc | M::Rdtscp => {
                let f = self.env.rdtsc;
                let t = self.tmp(I64);
                self.c.call(f).tee(t).i64c(0xffff_ffff).op(I64_AND);
                self.rset(0);
                self.c.get(t).i64c(32).op(I64_SHR_U);
                self.rset(2);
                if m == M::Rdtscp {
                    self.c.i64c(0);
                    self.rset(1);
                }
            }
            M::Crc32 => {
                let (n, _, _) = gpr(ins.op0_register());
                let sz = Self::op_size(ins, 1);
                self.get(n, 32, false);
                self.src(ins, 1, sz);
                self.to64(sz);
                let f = self.env.crc32;
                self.c.i32c(sz as i32 / 8).call(f);
                self.set(n, 32, false);
            }
            M::Rdfsbase | M::Rdgsbase => {
                let (n, sz, _) = gpr(ins.op0_register());
                self.c.i32c(0).mem(I32_LOAD, self.env.cpu + if m == M::Rdfsbase { cpu::FS } else { cpu::GS });
                self.to64_if(sz);
                self.set(n, sz, false);
            }
            M::Wrfsbase | M::Wrgsbase => {
                let (_, sz, _) = gpr(ins.op0_register());
                self.c.i32c(0);
                self.src(ins, 0, sz);
                self.to32(sz);
                self.c.mem(I32_STORE, self.env.cpu + if m == M::Wrfsbase { cpu::FS } else { cpu::GS });
            }
            M::Xlatb => {
                self.rget(3);
                self.c.op(I32_WRAP);
                self.get(0, 8, false);
                self.c.op(I32_ADD);
                self.load(8, 0);
                self.set(0, 8, false);
            }
            M::Nop | M::Endbr64 | M::Endbr32 | M::Pause | M::Prefetchnta | M::Prefetcht0 | M::Prefetcht1 | M::Prefetcht2 | M::Prefetchw
            | M::Prefetchwt1 | M::Lfence | M::Sfence | M::Mfence | M::Rdsspq | M::Rdsspd | M::Clflush | M::Clflushopt | M::Reservednop
            | M::Wait | M::Incsspq | M::Incsspd | M::Clwb => {}
            _ => {
                let cc = ins.condition_code();
                if cc == iced_x86::ConditionCode::None {
                    return false;
                }
                let name = m as u32;
                let set = (M::Seta as u32..=M::Sets as u32).contains(&name);
                if set {
                    self.set_cc(ins)
                } else if ins.op_count() == 2 {
                    self.cmov(ins)
                } else {
                    return false;
                }
            }
        }
        true
    }

    fn set_cc(&mut self, ins: &Instruction) {
        if ins.op0_kind() == OpKind::Memory {
            let off = self.ea(ins);
            self.cond(ins.condition_code());
            self.store(8, off);
        } else {
            let (n, sz, high) = gpr(ins.op0_register());
            self.cond(ins.condition_code());
            self.set(n, sz, high);
        }
    }

    fn cmov(&mut self, ins: &Instruction) {
        let (n, sz, _) = gpr(ins.op0_register());
        self.src(ins, 1, sz);
        self.get(n, sz, false);
        self.cond(ins.condition_code());
        self.c.op(SELECT);
        self.set(n, sz, false);
    }
}
