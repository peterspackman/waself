//! The x87 FPU: every instruction is a call into the kernel, which does 80-bit arithmetic in software.

use crate::gen::*;
use crate::wasm::{op::*, I32};
use iced_x86::{ConditionCode as C, Instruction, Mnemonic as M, OpKind};

/// Operation numbers, shared with `kernel/src/x87.rs`.
pub mod n {
    pub const LD: u32 = 0; // + operand format
    pub const ST: u32 = 8;
    pub const STT: u32 = 16; // truncating integer store
    pub const ADD: u32 = 24; // st0 = st0 op x; + operand format
    pub const MUL: u32 = 32;
    pub const COM: u32 = 40;
    pub const SUB: u32 = 48;
    pub const SUBR: u32 = 56;
    pub const DIV: u32 = 64;
    pub const DIVR: u32 = 72;
    pub const TO: u32 = 80; // st(i) = st(i) op st0; + (op - ADD) / 8
    pub const CONST: u32 = 88; // 1 l2t l2e pi lg2 ln2 z
    pub const MISC: u32 = 96;
    pub const POP: u32 = 256;
    pub const POP2: u32 = 512;
    /// A comparison on which only signalling NaNs are invalid.
    pub const QUIET: u32 = 1024;
    pub const F32: u32 = 0;
    pub const F64: u32 = 1;
    pub const F80: u32 = 2;
    pub const I16: u32 = 3;
    pub const I32: u32 = 4;
    pub const I64: u32 = 5;
    pub const REG: u32 = 6;
}

impl Gen<'_> {
    fn fp(&mut self, op: u32, ins: &Instruction, arg: Option<u32>) {
        self.c.i32c(op as i32);
        match arg {
            Some(i) if ins.op_kind(i) == OpKind::Memory => self.ea_full(ins),
            Some(i) => {
                self.c.i32c(ins.op_register(i).number() as i32);
            }
            None => {
                self.c.i32c(0);
            }
        }
        let f = self.env.x87;
        self.c.call(f);
    }

    fn format(ins: &Instruction, int: bool) -> u32 {
        match (ins.memory_size().size(), int) {
            (4, false) => n::F32,
            (8, false) => n::F64,
            (_, false) => n::F80,
            (2, true) => n::I16,
            (4, true) => n::I32,
            _ => n::I64,
        }
    }

    fn misc_op(m: M) -> Option<u32> {
        let i = match m {
            M::Fchs => 0,
            M::Fabs => 1,
            M::Fsqrt => 2,
            M::Frndint => 3,
            M::Fsin => 4,
            M::Fcos => 5,
            M::Fsincos => 6,
            M::Fptan => 7,
            M::Fpatan => 8,
            M::F2xm1 => 9,
            M::Fyl2x => 10,
            M::Fyl2xp1 => 11,
            M::Fscale => 12,
            M::Fprem => 13,
            M::Fprem1 => 14,
            M::Fxtract => 15,
            M::Ftst => 16,
            M::Fxam => 17,
            M::Fldcw => 18,
            M::Fnstcw => 19,
            M::Fnstsw => 20,
            M::Fninit => 21,
            M::Fnclex => 22,
            M::Fnstenv => 23,
            M::Fldenv => 24,
            M::Ffree => 25,
            M::Fincstp => 26,
            M::Fdecstp => 27,
            M::Fxch => 28,
            // 29 = Fcmov
            M::Fbld => 30,
            M::Fbstp => 31,
            M::Fucom => 32,
            _ => return None,
        };
        Some(n::MISC + i)
    }

    pub fn fpu(&mut self, ins: &Instruction) -> bool {
        let m = ins.mnemonic();
        let mem = ins.op_count() > 0 && ins.op0_kind() == OpKind::Memory;
        let arith = match m {
            M::Fadd | M::Faddp | M::Fiadd => n::ADD,
            M::Fmul | M::Fmulp | M::Fimul => n::MUL,
            M::Fsub | M::Fsubp | M::Fisub => n::SUB,
            M::Fsubr | M::Fsubrp | M::Fisubr => n::SUBR,
            M::Fdiv | M::Fdivp | M::Fidiv => n::DIV,
            M::Fdivr | M::Fdivrp | M::Fidivr => n::DIVR,
            _ => 0,
        };
        if arith != 0 {
            self.mm_drop();
            self.in_mmx = false;
            let int = matches!(m, M::Fiadd | M::Fimul | M::Fisub | M::Fisubr | M::Fidiv | M::Fidivr);
            let pop = matches!(m, M::Faddp | M::Fmulp | M::Fsubp | M::Fsubrp | M::Fdivp | M::Fdivrp);
            if mem {
                self.fp(arith + Self::format(ins, int), ins, Some(0));
            } else if ins.op0_register().number() == 0 && !pop {
                self.fp(arith + n::REG, ins, Some(1));
            } else {
                self.fp(n::TO + (arith - n::ADD) / 8 + if pop { n::POP } else { 0 }, ins, Some(0));
            }
            return true;
        }
        let misc = Self::misc_op(m);
        if misc.is_none()
            && !matches!(
                m,
                M::Fld
                    | M::Fild
                    | M::Fst
                    | M::Fstp
                    | M::Fist
                    | M::Fistp
                    | M::Fstpnce
                    | M::Fisttp
                    | M::Fcom
                    | M::Fcomp
                    | M::Ficom
                    | M::Ficomp
                    | M::Fucom
                    | M::Fucomp
                    | M::Fcompp
                    | M::Fucompp
                    | M::Fcomi
                    | M::Fcomip
                    | M::Fucomi
                    | M::Fucomip
                    | M::Fld1
                    | M::Fldl2t
                    | M::Fldl2e
                    | M::Fldpi
                    | M::Fldlg2
                    | M::Fldln2
                    | M::Fldz
                    | M::Fcmovb
                    | M::Fcmove
                    | M::Fcmovbe
                    | M::Fcmovu
                    | M::Fcmovnb
                    | M::Fcmovne
                    | M::Fcmovnbe
                    | M::Fcmovnu
                    | M::Fstsw
                    | M::Fstcw
                    | M::Fstenv
                    | M::Finit
                    | M::Fclex
                    | M::Ffreep
                    | M::Fnop
                    | M::Fxsave
                    | M::Fxsave64
                    | M::Fxrstor
                    | M::Fxrstor64
            )
        {
            return false;
        }
        self.mm_drop();
        self.in_mmx = false;
        match m {
            M::Fld | M::Fild => {
                let f = if mem { Self::format(ins, m == M::Fild) } else { n::REG };
                self.fp(n::LD + f, ins, Some(0));
            }
            M::Fst | M::Fstp | M::Fist | M::Fistp | M::Fstpnce => {
                let f = if mem { Self::format(ins, matches!(m, M::Fist | M::Fistp)) } else { n::REG };
                let pop = if matches!(m, M::Fstp | M::Fistp | M::Fstpnce) { n::POP } else { 0 };
                self.fp(n::ST + f + pop, ins, Some(0));
            }
            M::Fisttp => self.fp(n::STT + Self::format(ins, true) + n::POP, ins, Some(0)),
            M::Fcom | M::Fcomp | M::Ficom | M::Ficomp | M::Fucom | M::Fucomp => {
                let f = if mem { Self::format(ins, matches!(m, M::Ficom | M::Ficomp)) } else { n::REG };
                let pop = if matches!(m, M::Fcomp | M::Ficomp | M::Fucomp) { n::POP } else { 0 };
                let i = if ins.op_count() == 2 { 1 } else { 0 };
                let quiet = if matches!(m, M::Fucom | M::Fucomp) { n::QUIET } else { 0 };
                self.fp(n::COM + f + pop + quiet, ins, Some(i));
            }
            M::Fcompp | M::Fucompp => {
                let quiet = if m == M::Fucompp { n::QUIET } else { 0 };
                self.c.i32c((n::COM + n::REG + n::POP2 + quiet) as i32).i32c(1).call(self.env.x87);
            }
            M::Fcomi | M::Fcomip | M::Fucomi | M::Fucomip => {
                let how = matches!(m, M::Fcomip | M::Fucomip) as i32 | (matches!(m, M::Fucomi | M::Fucomip) as i32) << 1;
                self.c.i32c(ins.op1_register().number() as i32).i32c(how).call(self.env.x87_flags);
                let t = self.tmp(I32);
                self.c.set(t);
                for f in FLAGS {
                    if self.need(f) {
                        let bit = match f {
                            CF => 0,
                            PF => 1,
                            ZF => 2,
                            _ => {
                                self.const_flag(f, false);
                                continue;
                            }
                        };
                        self.c.get(t);
                        if bit != 0 {
                            self.c.i32c(bit).op(I32_SHR_U);
                        }
                        self.c.i32c(1).op(I32_AND);
                        self.set_flag(f);
                    }
                }
            }
            M::Fld1 | M::Fldl2t | M::Fldl2e | M::Fldpi | M::Fldlg2 | M::Fldln2 | M::Fldz => {
                let i = [M::Fld1, M::Fldl2t, M::Fldl2e, M::Fldpi, M::Fldlg2, M::Fldln2, M::Fldz].iter().position(|&x| x == m).unwrap();
                self.fp(n::CONST + i as u32, ins, None);
            }
            M::Fcmovb | M::Fcmove | M::Fcmovbe | M::Fcmovu | M::Fcmovnb | M::Fcmovne | M::Fcmovnbe | M::Fcmovnu => {
                self.cond(match m {
                    M::Fcmovb => C::b,
                    M::Fcmove => C::e,
                    M::Fcmovbe => C::be,
                    M::Fcmovu => C::p,
                    M::Fcmovnb => C::ae,
                    M::Fcmovne => C::ne,
                    M::Fcmovnbe => C::a,
                    _ => C::np,
                });
                self.c.if_();
                self.fp(n::MISC + 29, ins, Some(1));
                self.c.end();
            }
            M::Fnstsw | M::Fstsw if !mem => {
                // The result is returned through memory.
                self.c.i32c((n::MISC + 20) as i32).i32c((self.env.cpu + cpu::OUT) as i32).call(self.env.x87);
                self.c.i32c(0).mem(I32_LOAD16_U, self.env.cpu + cpu::OUT);
                self.set(0, 16, false);
            }
            M::Fxch => self.fp(n::MISC + 28, ins, Some(ins.op_count() - 1)),
            M::Fstcw => self.fp(n::MISC + 19, ins, Some(0)),
            M::Fstsw => self.fp(n::MISC + 20, ins, Some(0)),
            M::Fstenv => self.fp(n::MISC + 23, ins, Some(0)),
            M::Finit => self.fp(n::MISC + 21, ins, None),
            M::Fclex => self.fp(n::MISC + 22, ins, None),
            M::Ffree | M::Ffreep => {
                self.fp(n::MISC + 25, ins, Some(0));
                if m == M::Ffreep {
                    self.fp(n::MISC + 26, ins, None);
                }
            }
            M::Fnop => {}
            M::Fxsave | M::Fxsave64 | M::Fxrstor | M::Fxrstor64 => {
                let save = matches!(m, M::Fxsave | M::Fxsave64);
                let a = self.tmp(I32);
                self.ea_full(ins);
                self.c.set(a);
                self.c.i32c(if save { 1000 } else { 1001 }).get(a).call(self.env.x87);
                for i in 0..16 {
                    if save {
                        self.c.get(a);
                        self.xget(i, 0);
                        self.c.vmem(crate::wasm::v::STORE, 160 + 16 * i as u32);
                    } else {
                        self.c.get(a).vmem(crate::wasm::v::LOAD, 160 + 16 * i as u32);
                        self.xset(i, 0);
                    }
                }
            }
            _ => {
                let arg = if ins.op_count() > 0 { Some(0) } else { None };
                self.fp(misc.unwrap(), ins, arg);
            }
        }
        true
    }
}
