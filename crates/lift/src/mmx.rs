//! MMX. Registers stay in memory (they alias the x87 unit's); each instruction uses its SSE version on
//! temporaries with zero upper halves.

use crate::gen::*;
use crate::wasm::{op::*, v, V128};
use iced_x86::{Code as X, Instruction, Mnemonic as M, OpKind, Register};

const PAIR: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 16, 17, 18, 19, 20, 21, 22, 23];

fn is_mm(i: &Instruction, k: u32) -> bool {
    k < i.op_count() && i.op_kind(k) == OpKind::Register && i.op_register(k).is_mm()
}

pub fn uses(i: &Instruction) -> bool {
    matches!(i.mnemonic(), M::Emms | M::Cvtpi2ps | M::Cvtpi2pd) || (0..i.op_count()).any(|k| is_mm(i, k))
}

impl Gen<'_> {
    fn mm(n: usize) -> u32 {
        cpu::FPU + 16 * n as u32
    }
    /// Pushes a register, zero-extended.
    fn mm_get(&mut self, r: Register) {
        let n = r.number();
        if self.mm[n] == 0 {
            self.mm[n] = self.hold(V128);
            self.c.i32c(0).vmem(v::LOAD64_ZERO, self.env.cpu + Self::mm(n)).tee(self.mm[n]);
        } else {
            self.c.get(self.mm[n]);
        }
    }
    fn mm_set(&mut self, r: Register) {
        self.vzero();
        self.c.shuffle(PAIR);
        self.mm_put(r);
    }
    /// The same for one whose upper half is zero.
    fn mm_put(&mut self, r: Register) {
        let n = r.number();
        if self.mm[n] == 0 {
            self.mm[n] = self.hold(V128);
        }
        self.c.set(self.mm[n]);
        self.mm_new |= 1 << n;
    }
    /// Writes them back to memory.
    pub fn mm_drop(&mut self) {
        for n in (0..8).filter(|n| self.mm_new >> n & 1 != 0) {
            let at = self.env.cpu + Self::mm(n);
            self.c.i32c(0).get(self.mm[n]).vmem_lane(v::STORE64_LANE, at, 0);
            self.c.i32c(0).i32c(0xffff).mem(I32_STORE16, at + 8);
        }
        (self.mm, self.mm_new) = ([0; 8], 0);
    }
    /// Pushes an operand, zero-extended.
    fn mm_src(&mut self, i: &Instruction, k: u32) {
        match i.op_kind(k) {
            OpKind::Memory => {
                let off = self.ea(i);
                let load = match i.memory_size().size() {
                    16 => v::LOAD,
                    4 => v::LOAD32_ZERO,
                    _ => v::LOAD64_ZERO,
                };
                self.c.vmem(load, off);
            }
            _ if is_mm(i, k) => self.mm_get(i.op_register(k)),
            _ if i.op_register(k).is_xmm() => self.xget(i.op_register(k).number(), 0),
            _ => {
                let sz = Self::op_size(i, k);
                self.vzero();
                self.src(i, k, sz);
                self.c.lane(if sz == 64 { v::I64_REPLACE } else { v::I32_REPLACE }, 0);
            }
        }
    }
    /// Applies an instruction to `a` and `b` in place of the first two vector registers.
    fn mm_do(&mut self, i: &Instruction, a: u32, b: u32) -> bool {
        const BOTH: u64 = 3 << 16;
        let (regs, uses, defs) = ([self.regs[16], self.regs[17]], self.uses, self.defs);
        (self.regs[16], self.regs[17]) = (a, b);
        self.defs |= BOTH;
        let ok = self.sse(i);
        [self.regs[16], self.regs[17]] = regs;
        self.uses = self.uses & !BOTH | uses & BOTH;
        self.defs = self.defs & !BOTH | defs & BOTH;
        ok
    }

    pub fn mmx(&mut self, i: &Instruction) -> bool {
        let m = i.mnemonic();
        let at = self.env.cpu + cpu::FPU;
        if m == M::Emms {
            self.mm_drop();
            self.c.i32c(0).i32c(0).mem(I32_STORE, at + 128).i32c(0).i32c(0).mem(I32_STORE8, at + 136);
            self.in_mmx = false;
            return true;
        }
        // First one in a block: sets the tags and TOS. Conversions from memory don't, despite the
        // manual.
        let numbers = matches!(m, M::Cvtpi2ps | M::Cvtpi2pd) && i.op1_kind() == OpKind::Memory;
        if !self.in_mmx && !numbers {
            self.c.i32c(0).i32c(0).mem(I32_STORE, at + 128).i32c(0).i32c(0xff).mem(I32_STORE8, at + 136);
            self.in_mmx = true;
        }
        let (r0, r1) = (i.op0_register(), if i.op_count() > 1 && i.op1_kind() == OpKind::Register { i.op1_register() } else { Register::None });
        let mut s = *i;
        match m {
            M::Movd | M::Movq | M::Movntq if is_mm(i, 0) => {
                self.mm_src(i, 1);
                self.mm_put(r0);
                return true;
            }
            M::Movd | M::Movq | M::Movntq => {
                if i.op0_kind() == OpKind::Memory {
                    let sz = i.memory_size().size() as u32 * 8;
                    let off = self.ea(i);
                    self.mm_get(r1);
                    self.c.vmem_lane(if sz == 64 { v::STORE64_LANE } else { v::STORE32_LANE }, off, 0);
                } else {
                    let sz = Self::op_size(i, 0);
                    let ex = if sz == 64 { v::I64_EXTRACT } else { v::I32_EXTRACT };
                    self.mm_get(r1);
                    self.c.lane(ex, 0);
                    self.set(gpr(r0).0, sz, false);
                }
                return true;
            }
            M::Movdq2q => {
                self.mm_src(i, 1);
                self.mm_set(r0);
                return true;
            }
            M::Movq2dq => {
                self.mm_get(r1);
                self.xset(r0.number(), 0);
                return true;
            }
            _ => {}
        }
        let (a, b) = (self.tmp(V128), self.tmp(V128));
        match m {
            M::Maskmovq => {
                self.mm_get(r1);
                self.c.set(a);
                self.mm_src(i, 2);
                self.c.set(b);
                self.masked(a, b, 8);
                return true;
            }
            // `cvt*` between MMX and SSE.
            M::Cvtpi2ps | M::Cvtpi2pd => {
                self.mm_src(i, 1);
                self.c.set(b);
                s.set_code(if m == M::Cvtpi2ps { X::Cvtdq2ps_xmm_xmmm128 } else { X::Cvtdq2pd_xmm_xmmm64 });
                s.set_op0_register(Register::XMM0);
                s.set_op1_kind(OpKind::Register);
                s.set_op1_register(Register::XMM1);
                if !self.mm_do(&s, a, b) {
                    return false;
                }
                self.c.get(a);
                if m == M::Cvtpi2ps {
                    self.xget(r0.number(), 0);
                    self.c.shuffle([0, 1, 2, 3, 4, 5, 6, 7, 24, 25, 26, 27, 28, 29, 30, 31]);
                }
                self.xset(r0.number(), 0);
                return true;
            }
            M::Cvtps2pi | M::Cvttps2pi | M::Cvtpd2pi | M::Cvttpd2pi => {
                self.mm_src(i, 1);
                s.set_code(match m {
                    M::Cvtps2pi => X::Cvtps2dq_xmm_xmmm128,
                    M::Cvttps2pi => X::Cvttps2dq_xmm_xmmm128,
                    M::Cvtpd2pi => X::Cvtpd2dq_xmm_xmmm128,
                    _ => X::Cvttpd2dq_xmm_xmmm128,
                });
                if matches!(m, M::Cvtps2pi | M::Cvttps2pi) {
                    self.vzero();
                    self.c.shuffle(PAIR);
                }
                self.c.set(b);
                s.set_op0_register(Register::XMM0);
                s.set_op1_kind(OpKind::Register);
                s.set_op1_register(Register::XMM1);
                if !self.mm_do(&s, a, b) {
                    return false;
                }
                self.c.get(a);
                self.mm_set(r0);
                return true;
            }
            M::Pmovmskb | M::Pextrw => {
                self.mm_get(r1);
                self.c.set(b);
                s.set_op1_register(Register::XMM1);
                if m == M::Pextrw {
                    s.set_immediate8(i.immediate8() & 3);
                }
                return self.mm_do(&s, a, b);
            }
            M::Pinsrw => {
                self.mm_get(r0);
                self.c.set(a);
                s.set_op0_register(Register::XMM0);
                s.set_immediate8(i.immediate8() & 3);
                if !self.mm_do(&s, a, b) {
                    return false;
                }
                self.c.get(a);
                self.mm_put(r0);
                return true;
            }
            _ => {}
        }
        if !is_mm(i, 0) {
            return false;
        }
        let immediate = i.op1_kind() == OpKind::Immediate8;
        if !immediate {
            self.mm_src(i, 1);
            self.c.set(b);
        }
        if !matches!(m, M::Pshufw | M::Pabsb | M::Pabsw | M::Pabsd) {
            self.mm_get(r0);
            self.c.set(a);
        }
        // Operations across elements.
        let high = |n: u8| -> [u8; 16] { std::array::from_fn(|k| if k > 7 { 0 } else { let k = k as u8; 4 + k / (2 * n) * n + k % n + 16 * (k / n % 2) }) };
        match m {
            M::Pshufw => {
                let p = i.immediate8();
                let o: [u8; 16] = std::array::from_fn(|k| if k > 7 { k as u8 } else { (p >> (k / 2 * 2) & 3) * 2 + k as u8 % 2 });
                self.c.get(b).get(b).shuffle(o);
                self.mm_put(r0);
                return true;
            }
            M::Punpckhbw | M::Punpckhwd | M::Punpckhdq => {
                let n = if m == M::Punpckhbw { 1 } else if m == M::Punpckhwd { 2 } else { 4 };
                self.c.get(a).get(b).shuffle(high(n));
                self.mm_set(r0);
                return true;
            }
            M::Palignr => {
                let n = i.immediate8();
                self.c.get(b).get(a).shuffle(PAIR).set(b);
                self.c.get(b);
                self.vzero();
                self.c.shuffle(std::array::from_fn(|k| if k > 7 { 16 } else { (k as u8).saturating_add(n).min(16) }));
                self.mm_put(r0);
                return true;
            }
            M::Pshufb => {
                self.c.get(b).i32c(0x87).simd(v::I8_SPLAT).simd(v::AND).set(b);
            }
            M::Packsswb | M::Packssdw | M::Packuswb | M::Phaddw | M::Phaddd | M::Phaddsw | M::Phsubw | M::Phsubd | M::Phsubsw => {
                self.c.get(a).get(b).shuffle(PAIR).set(a).get(a).set(b);
            }
            _ => {}
        }
        s.set_op0_register(Register::XMM0);
        if !immediate {
            s.set_op1_kind(OpKind::Register);
            s.set_op1_register(Register::XMM1);
        }
        if !self.mm_do(&s, a, b) {
            return false;
        }
        self.c.get(a);
        if matches!(m, M::Paddb | M::Paddw | M::Paddd | M::Paddq | M::Paddsb | M::Paddsw | M::Paddusb | M::Paddusw | M::Psubb | M::Psubw | M::Psubd | M::Psubq | M::Psubsb | M::Psubsw | M::Psubusb | M::Psubusw)
            || matches!(m, M::Pand | M::Por | M::Pxor | M::Pandn | M::Pmaxub | M::Pmaxsw | M::Pminub | M::Pminsw | M::Pabsb | M::Pabsw | M::Pabsd | M::Pmullw | M::Pmulhw | M::Pmulhuw | M::Pmaddwd | M::Pmaddubsw | M::Pmulhrsw | M::Psadbw)
            || matches!(m, M::Psllw | M::Pslld | M::Psllq | M::Psrlw | M::Psrld | M::Psrlq | M::Psraw | M::Psrad | M::Pavgb | M::Pavgw)
        {
            self.mm_put(r0);
        } else {
            self.mm_set(r0);
        }
        true
    }

    /// `maskmovq`: stores bytes of `a` whose mask in `b` has its top bit set to `[rdi]`.
    pub fn masked(&mut self, a: u32, b: u32, n: u8) {
        let bits = self.tmp(crate::wasm::I32);
        self.c.get(b).simd(v::I8_BITMASK).set(bits);
        for k in 0..n {
            self.c.get(bits).i32c(1 << k).op(I32_AND).if_();
            self.rget(7);
            self.c.op(I32_WRAP).get(a).lane(v::I8_EXTRACT_U, k).mem(I32_STORE8, k as u32).end();
        }
    }
}
