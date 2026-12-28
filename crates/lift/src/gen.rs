//! Code generation state for one function.
//!
//! Guest registers are wasm locals, written back to `Cpu` wherever others might look (calls, returns,
//! system calls). `uses` and `defs` determine which.

use crate::wasm::{op::*, v, Code, F32, F64, I32, I64, V128};
use iced_x86::{ConditionCode, Instruction, OpKind, Register, RflagsBits};

pub const OF: u32 = RflagsBits::OF;
pub const SF: u32 = RflagsBits::SF;
pub const ZF: u32 = RflagsBits::ZF;
pub const AF: u32 = RflagsBits::AF;
pub const CF: u32 = RflagsBits::CF;
pub const PF: u32 = RflagsBits::PF;
pub const ALL: u32 = OF | SF | ZF | AF | CF | PF;
pub const FLAGS: [u32; 6] = [OF, SF, ZF, AF, CF, PF];

/// Relaxed SIMD instructions that behave exactly like the x86 ones on this machine.
pub static HOST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// `i16x8.relaxed_dot_i8x16_i7x16_s` as `pmaddubsw`
pub const DOT: u32 = 1;
/// `i16x8.relaxed_q15mulr_s` as `pmulhrsw`
pub const Q15: u32 = 2;
/// `i8x16.relaxed_swizzle` as `pshufb`
pub const SWIZZLE: u32 = 4;
/// `i8x16.relaxed_laneselect` as `pblendvb`
pub const BLENDV: u32 = 8;
pub fn host(what: u32) -> bool {
    HOST.load(std::sync::atomic::Ordering::Relaxed) & what != 0
}

#[derive(Clone, Default, Debug)]
pub struct Env {
    /// Address of the kernel's `CPU` structure.
    pub cpu: u32,
    pub syscall: u32,
    pub tick: u32,
    pub trap: u32,
    pub x87: u32,
    pub x87_flags: u32,
    pub cpuid: u32,
    pub rdtsc: u32,
    pub mulhu: u32,
    pub mulhs: u32,
    pub divu: u32,
    pub divs: u32,
    pub rep_movs: u32,
    pub rep_stos: u32,
    pub rep_scan: u32,
    pub fma: u32,
    pub fmaf: u32,
    pub fp64: u32,
    pub fp32: u32,
    pub fpv64: u32,
    pub fpv32: u32,
    pub fpcv: u32,
    pub set_mxcsr: u32,
    pub crc32: u32,
    pub unsupported: u32,
    /// `(op, immediate, x, y) -> result`, for rare instructions.
    pub exotic: u32,
    /// Helpers between translated functions and the table: see `link`.
    pub far: u32,
    pub stray: u32,
    pub jump: u32,
    pub go: u32,
    pub rest: u32,
    /// First of the helpers that move several registers: see `link::Several`. 0 if none.
    pub several: u32,
}

/// Offsets in `Cpu`; the kernel has the same structure.
pub mod cpu {
    pub const GPR: u32 = 0;
    pub const XMM: u32 = 128;
    pub const FS: u32 = 640;
    pub const GS: u32 = 644;
    pub const DF: u32 = 648;
    pub const MXCSR: u32 = 652;
    /// All ones if floating point needs the kernel, and the limits for ordinary results: see
    /// `kernel/src/fp.rs`.
    pub const SLOW: u32 = 656;
    pub const LIMIT: u32 = 672;
    pub const LIMITF: u32 = 680;
    pub const TINYF: u32 = 684;
    pub const TINY: u32 = 688;
    /// Results of helpers that return more than one value.
    pub const OUT: u32 = 704;
    /// Eight 16-byte registers, the top of stack, and at 136 the tags.
    pub const FPU: u32 = 744;
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Add,
    Sub,
    /// With a borrow: flags follow from the result, but the operands don't give the order.
    Sbb,
    /// Only the result matters; carry and overflow are clear.
    Logic,
    /// An SSE comparison of `a` with `b`.
    F32,
    F64,
}

/// The operands of an instruction that set flags, evaluated lazily.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rec {
    pub id: u32,
    pub k: Kind,
    pub sz: u32,
    pub a: u32,
    pub b: u32,
    pub r: u32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Src {
    Local,
    Const(bool),
    Rec(Rec),
}

pub type Flags = [Src; 6];
pub const NO: u32 = u32::MAX;

#[derive(Clone, Copy, Debug)]
pub enum Place {
    Reg { n: u8, sz: u32, high: bool },
    Mem { addr: u32, off: u32, sz: u32 },
}

impl Place {
    pub fn sz(&self) -> u32 {
        match self {
            Place::Reg { sz, .. } | Place::Mem { sz, .. } => *sz,
        }
    }
}

pub struct Gen<'a> {
    pub c: Code,
    pub env: &'a Env,
    pub img: Option<&'a crate::elf::Image>,
    /// XMM registers (`0..16`) kept in `f64` instead of `v128` locals (upper 64 bits provably 0).
    pub scalar: u16,
    first: u32,
    pub ty: Vec<u8>,
    pub regs: [u32; 48],
    flagl: [u32; 6],
    free: Vec<(u8, u32)>,
    /// Temporaries of the current instruction, and those that hold flags of this block.
    scoped: Vec<(u8, u32)>,
    held: Vec<(u8, u32)>,
    /// How many later blocks refer to a local through flags.
    refs: Vec<u32>,
    pub uses: u64,
    pub defs: u64,
    /// Registers set since this was last cleared.
    pub changed: u64,
    pub st: Flags,
    /// Flags live after the current instruction.
    pub live: u32,
    ids: u32,
    /// Omit support for exceptions and rounding modes, and whether any was needed.
    pub plain: bool,
    pub fp: bool,
    /// In a fast prefix of `Mode::FastFlags`, which bails to the `Exact` twin on Inf, NaN or underflow.
    pub fast_flags: bool,
    pub bail_flag: u32,
    pub sum64: u32,
    pub sum32: u32,
    pub vsum64: u32,
    pub vsum32: u32,
    pub zero64: u32,
    pub tiny64: u32,
    pub zero32: u32,
    pub tiny32: u32,
    pub used_sums: u8,
    /// MMX state is known to be in use.
    pub in_mmx: bool,
    pub mm: [u32; 8],
    pub mm_new: u8,
}

pub fn gpr(r: Register) -> (u8, u32, bool) {
    let high = matches!(r, Register::AH | Register::BH | Register::CH | Register::DH);
    (r.full_register().number() as u8, r.size() as u32 * 8, high)
}

pub fn mask(sz: u32) -> i64 {
    if sz == 64 {
        -1
    } else {
        (1i64 << sz) - 1
    }
}

impl<'a> Gen<'a> {
    /// `args`: registers that are parameters, after the two common ones.
    pub fn new(env: &'a Env, args: &[usize]) -> Self {
        let mut regs = [NO; 48];
        args.iter().enumerate().for_each(|(i, &r)| regs[r] = 2 + i as u32);
        Gen {
            first: 2 + args.len() as u32,
            c: Code::default(),
            env,
            img: None,
            scalar: 0,
            ty: vec![],
            regs,
            flagl: [NO; 6],
            free: vec![],
            scoped: vec![],
            held: vec![],
            refs: vec![],
            uses: 0,
            defs: 0,
            changed: 0,
            st: [Src::Local; 6],
            live: 0,
            ids: 0,
            plain: false,
            fp: false,
            fast_flags: false,
            bail_flag: NO,
            sum64: NO,
            sum32: NO,
            vsum64: NO,
            vsum32: NO,
            zero64: NO,
            tiny64: NO,
            zero32: NO,
            tiny32: NO,
            used_sums: 0,
            in_mmx: false,
            mm: [0; 8],
            mm_new: 0,
        }
    }


    pub fn local(&mut self, t: u8) -> u32 {
        self.ty.push(t);
        self.first + self.ty.len() as u32 - 1
    }
    fn take(&mut self, t: u8) -> u32 {
        match self.free.iter().rposition(|x| x.0 == t) {
            Some(i) => self.free.swap_remove(i).1,
            None => self.local(t),
        }
    }
    pub fn tmp(&mut self, t: u8) -> u32 {
        let l = self.take(t);
        self.scoped.push((t, l));
        l
    }
    /// A temporary that lives as long as the flags of this block.
    pub fn hold(&mut self, t: u8) -> u32 {
        let l = self.take(t);
        self.held.push((t, l));
        l
    }
    pub fn end_instr(&mut self) {
        self.free.append(&mut self.scoped);
    }
    /// Ends a block. Its flags are inherited by `heirs` blocks, which need the locals.
    pub fn end_block(&mut self, heirs: u32) {
        self.end_instr();
        self.refs.resize(self.ty.len() + self.first as usize, 0);
        if heirs > 0 {
            let (buf, n) = Self::locals_of(&self.st);
            for &l in &buf[..n] {
                self.refs[l as usize] += heirs;
            }
        }
        let refs = &self.refs;
        let free = &mut self.free;
        self.held.retain(|&x| {
            if refs[x.1 as usize] > 0 {
                true
            } else {
                free.push(x);
                false
            }
        });
    }
    fn locals_of(st: &Flags) -> ([u32; 18], usize) {
        let mut buf = [0u32; 18];
        let mut n = 0;
        for s in st {
            if let Src::Rec(r) = s {
                for l in [r.a, r.b, r.r] {
                    if l != NO && !buf[..n].contains(&l) {
                        buf[n] = l;
                        n += 1;
                    }
                }
            }
        }
        (buf, n)
    }
    /// One of the blocks that inherited `st` is done.
    pub fn release(&mut self, st: &Flags) {
        let (buf, n) = Self::locals_of(st);
        for &l in &buf[..n] {
            self.refs[l as usize] -= 1;
            if self.refs[l as usize] == 0 {
                if let Some(i) = self.held.iter().position(|x| x.1 == l) {
                    self.free.push(self.held.swap_remove(i));
                }
            }
        }
    }

    #[inline]
    pub fn is_scalar(&self, r: usize) -> bool {
        r < 16 && self.scalar >> r & 1 != 0
    }
    pub fn reg_local(&mut self, n: usize) -> u32 {
        if self.regs[n] == NO {
            let ty = if n < 16 {
                I64
            } else if n < 32 && self.is_scalar(n - 16) {
                F64
            } else {
                V128
            };
            self.regs[n] = self.local(ty);
        }
        self.regs[n]
    }
    pub fn rget(&mut self, n: usize) {
        if self.defs >> n & 1 == 0 {
            self.uses |= 1 << n;
        }
        let l = self.reg_local(n);
        self.c.get(l);
    }
    pub fn rset(&mut self, n: usize) {
        self.defs |= 1 << n;
        self.changed |= 1 << n;
        let l = self.reg_local(n);
        self.c.set(l);
    }
    /// Vector register halves: `h` 0 is the xmm part.
    pub fn xget(&mut self, n: usize, h: usize) {
        self.rget(16 + 16 * h + n)
    }
    pub fn xset(&mut self, n: usize, h: usize) {
        self.rset(16 + 16 * h + n)
    }


    pub fn ty_of(sz: u32) -> u8 {
        if sz == 64 {
            I64
        } else {
            I32
        }
    }
    /// An arithmetic opcode given in its i32 form.
    pub fn ar(&mut self, sz: u32, o: u8) {
        self.c.op(if sz == 64 { o + (I64_ADD - I32_ADD) } else { o });
    }
    /// A comparison given in its i32 form.
    pub fn cmp(&mut self, sz: u32, o: u8) {
        self.c.op(if sz == 64 { o + (I64_EQ - I32_EQ) } else { o });
    }
    pub fn con(&mut self, sz: u32, x: i64) {
        if sz == 64 {
            self.c.i64c(x);
        } else if sz == 32 {
            self.c.i32c(x as i32);
        } else {
            self.c.i32c((x & mask(sz)) as i32);
        }
    }
    /// Drops the bits above `sz` that arithmetic may have left.
    pub fn norm(&mut self, sz: u32) {
        if sz < 32 {
            self.c.i32c(mask(sz) as i32).op(I32_AND);
        }
    }
    pub fn sext(&mut self, sz: u32) {
        match sz {
            8 => {
                self.c.op(I32_EXTEND8_S);
            }
            16 => {
                self.c.op(I32_EXTEND16_S);
            }
            _ => {}
        }
    }
    /// The sign bit of the value on the stack, as an i32.
    pub fn sign(&mut self, sz: u32) {
        if sz == 64 {
            self.c.i64c(63).op(I64_SHR_U).op(I32_WRAP);
        } else {
            self.c.i32c(sz as i32 - 1).op(I32_SHR_U);
            if sz < 32 {
                self.c.i32c(1).op(I32_AND);
            }
        }
    }
    pub fn to64(&mut self, sz: u32) {
        if sz != 64 {
            self.c.op(I64_EXTEND_I32_U);
        }
    }
    pub fn to32(&mut self, sz: u32) {
        if sz == 64 {
            self.c.op(I32_WRAP);
        }
    }


    pub fn get(&mut self, n: u8, sz: u32, high: bool) {
        self.rget(n as usize);
        if sz == 64 {
            return;
        }
        self.c.op(I32_WRAP);
        if high {
            self.c.i32c(8).op(I32_SHR_U);
        }
        self.norm(sz);
    }
    pub fn set(&mut self, n: u8, sz: u32, high: bool) {
        match sz {
            64 => {}
            32 => {
                self.c.op(I64_EXTEND_I32_U);
            }
            _ => {
                self.c.op(I64_EXTEND_I32_U);
                let mut m = mask(sz);
                if high {
                    self.c.i64c(8).op(I64_SHL);
                    m <<= 8;
                }
                self.rget(n as usize);
                self.c.i64c(!m).op(I64_AND).op(I64_OR);
            }
        }
        self.rset(n as usize);
    }

    /// Pushes the address of the memory operand, except for a part that goes into the instruction.
    pub fn ea(&mut self, ins: &Instruction) -> u32 {
        let disp = ins.memory_displacement64() as i32;
        let seg = match ins.segment_prefix() {
            Register::FS => cpu::FS,
            Register::GS => cpu::GS,
            _ => 0,
        };
        let (base, index) = (ins.memory_base(), ins.memory_index());
        let rip = ins.is_ip_rel_memory_operand();
        let mut n = 0;
        if base != Register::None && !rip {
            self.rget(base.number());
            self.c.op(I32_WRAP);
            n += 1;
        }
        if index != Register::None && !index.is_vector_register() {
            self.rget(index.number());
            self.c.op(I32_WRAP);
            let s = ins.memory_index_scale().trailing_zeros();
            if s != 0 {
                self.c.i32c(s as i32).op(I32_SHL);
            }
            if n > 0 {
                self.c.op(I32_ADD);
            }
            n += 1;
        }
        if seg != 0 {
            self.c.i32c(0).mem(I32_LOAD, self.env.cpu + seg);
            if n > 0 {
                self.c.op(I32_ADD);
            }
            n += 1;
        }
        if n == 0 {
            // Wasm offsets don't wrap, so a constant is safe there.
            self.c.i32c(0);
            return disp as u32;
        }
        // Small offsets stay in the instruction. Larger ones could turn a negative index into an
        // address past 4 GB, where x86 would wrap.
        if (0..4096).contains(&disp) {
            return disp as u32;
        }
        self.c.i32c(disp).op(I32_ADD);
        0
    }

    pub fn ea_full(&mut self, ins: &Instruction) {
        let o = self.ea(ins);
        if o != 0 {
            self.c.i32c(o as i32).op(I32_ADD);
        }
    }

    pub fn load(&mut self, sz: u32, off: u32) {
        let o = match sz {
            8 => I32_LOAD8_U,
            16 => I32_LOAD16_U,
            32 => I32_LOAD,
            _ => I64_LOAD,
        };
        self.c.mem(o, off);
    }
    pub fn store(&mut self, sz: u32, off: u32) {
        let o = match sz {
            8 => I32_STORE8,
            16 => I32_STORE16,
            32 => I32_STORE,
            _ => I64_STORE,
        };
        self.c.mem(o, off);
    }

    pub fn op_size(ins: &Instruction, i: u32) -> u32 {
        match ins.op_kind(i) {
            OpKind::Register => ins.op_register(i).size() as u32 * 8,
            OpKind::Memory => ins.memory_size().size() as u32 * 8,
            _ => 0,
        }
    }

    /// Evaluates the address of a read-modify-write operand once.
    pub fn place(&mut self, ins: &Instruction, i: u32) -> Place {
        match ins.op_kind(i) {
            OpKind::Register => {
                let (n, sz, high) = gpr(ins.op_register(i));
                Place::Reg { n, sz, high }
            }
            _ => {
                let sz = Self::op_size(ins, i);
                let off = self.ea(ins);
                let addr = self.tmp(I32);
                self.c.set(addr);
                Place::Mem { addr, off, sz }
            }
        }
    }
    pub fn rd(&mut self, p: Place) {
        match p {
            Place::Reg { n, sz, high } => self.get(n, sz, high),
            Place::Mem { addr, off, sz } => {
                self.c.get(addr);
                self.load(sz, off);
            }
        }
    }
    pub fn wr(&mut self, p: Place) {
        match p {
            Place::Reg { n, sz, high } => self.set(n, sz, high),
            Place::Mem { addr, off, sz } => {
                let t = self.tmp(Self::ty_of(sz));
                self.c.set(t).get(addr).get(t);
                self.store(sz, off);
            }
        }
    }

    pub fn src(&mut self, ins: &Instruction, i: u32, sz: u32) {
        match ins.op_kind(i) {
            OpKind::Register => {
                let (n, s, high) = gpr(ins.op_register(i));
                debug_assert_eq!(s, sz, "{ins:?}");
                self.get(n, s, high)
            }
            OpKind::Memory => {
                let off = self.ea(ins);
                self.load(sz, off);
            }
            _ => self.con(sz, ins.immediate(i) as i64),
        }
    }


    pub fn need(&self, m: u32) -> bool {
        self.live & m != 0
    }
    fn fi(f: u32) -> usize {
        FLAGS.iter().position(|&x| x == f).unwrap()
    }
    pub fn flag_local(&mut self, f: u32) -> u32 {
        let i = Self::fi(f);
        if self.flagl[i] == NO {
            self.flagl[i] = self.local(I32);
        }
        self.flagl[i]
    }
    /// Records an operation as the source of the flags in `m`.
    pub fn rec(&mut self, m: u32, k: Kind, sz: u32, a: u32, b: u32, r: u32) {
        self.ids += 1;
        let rec = Rec { id: self.ids, k, sz, a, b, r };
        for (i, f) in FLAGS.iter().enumerate() {
            if m & self.live & f != 0 {
                self.st[i] = Src::Rec(rec);
            }
        }
    }
    /// Sets a flag from the i32 on the stack.
    pub fn set_flag(&mut self, f: u32) {
        let l = self.flag_local(f);
        self.c.set(l);
        self.st[Self::fi(f)] = Src::Local;
    }
    pub fn const_flag(&mut self, f: u32, v: bool) {
        self.st[Self::fi(f)] = Src::Const(v);
    }

    fn res(&mut self, r: &Rec) {
        if r.r != NO {
            self.c.get(r.r);
        } else {
            debug_assert_eq!(r.k, Kind::Sub);
            self.c.get(r.a).get(r.b);
            self.ar(r.sz, I32_SUB);
            self.norm(r.sz);
        }
    }

    /// Pushes a flag as 0 or 1.
    pub fn flag(&mut self, f: u32) {
        let r = match self.st[Self::fi(f)] {
            Src::Local => {
                let l = self.flag_local(f);
                self.c.get(l);
                return;
            }
            Src::Const(v) => {
                self.c.i32c(v as i32);
                return;
            }
            Src::Rec(r) => r,
        };
        if matches!(r.k, Kind::F32 | Kind::F64) {
            let d = if r.k == Kind::F64 { F64_EQ - F32_EQ } else { 0 };
            match f {
                CF => self.c.get(r.a).get(r.b).op(F32_GE + d).op(I32_EQZ),
                ZF => self.c.get(r.a).get(r.b).op(F32_LT + d).get(r.a).get(r.b).op(F32_GT + d).op(I32_OR).op(I32_EQZ),
                PF => self.c.get(r.a).get(r.b).op(F32_LT + d).get(r.a).get(r.b).op(F32_GE + d).op(I32_OR).op(I32_EQZ),
                _ => self.c.i32c(0),
            };
            return;
        }
        match f {
            ZF => {
                if r.k == Kind::Sub && r.r == NO {
                    self.c.get(r.a).get(r.b);
                    self.cmp(r.sz, I32_EQ);
                } else {
                    self.res(&r);
                    self.cmp(r.sz, I32_EQZ);
                }
            }
            SF => {
                self.res(&r);
                self.sign(r.sz);
            }
            PF => {
                self.res(&r);
                self.to32(r.sz);
                self.c.i32c(255).op(I32_AND).op(I32_POPCNT).i32c(1).op(I32_AND).op(I32_EQZ);
            }
            CF => match r.k {
                Kind::Add => {
                    self.c.get(r.r).get(r.a);
                    self.cmp(r.sz, I32_LT_U);
                }
                Kind::Sub => {
                    self.c.get(r.a).get(r.b);
                    self.cmp(r.sz, I32_LT_U);
                }
                _ => {
                    self.c.i32c(0);
                }
            },
            AF => match r.k {
                Kind::Logic => {
                    self.c.i32c(0);
                }
                _ => {
                    self.c.get(r.a).get(r.b);
                    self.ar(r.sz, I32_XOR);
                    self.res(&r);
                    self.ar(r.sz, I32_XOR);
                    self.to32(r.sz);
                    self.c.i32c(4).op(I32_SHR_U).i32c(1).op(I32_AND);
                }
            },
            _ => match r.k {
                Kind::Logic => {
                    self.c.i32c(0);
                }
                Kind::Add => {
                    // Overflow: both operands' signs differ from the result's sign: (a ^ r) & (b ^ r).
                    self.c.get(r.a);
                    self.res(&r);
                    self.ar(r.sz, I32_XOR);
                    self.c.get(r.b);
                    self.res(&r);
                    self.ar(r.sz, I32_XOR);
                    self.ar(r.sz, I32_AND);
                    self.sign(r.sz);
                }
                _ => {
                    // Subtraction overflow: (a ^ b) & (a ^ r).
                    self.c.get(r.a).get(r.b);
                    self.ar(r.sz, I32_XOR);
                    self.c.get(r.a);
                    self.res(&r);
                    self.ar(r.sz, I32_XOR);
                    self.ar(r.sz, I32_AND);
                    self.sign(r.sz);
                }
            },
        }
    }

    /// Materialises the flags in `m` in their locals.
    pub fn settle(&mut self, m: u32) {
        for (i, f) in FLAGS.iter().enumerate() {
            if m & f != 0 && self.st[i] != Src::Local {
                self.flag(*f);
                let l = self.flag_local(*f);
                self.c.set(l);
            }
        }
    }

    pub fn cc_flags(cc: ConditionCode) -> u32 {
        use ConditionCode::*;
        match cc {
            o | no => OF,
            b | ae => CF,
            e | ne => ZF,
            be | a => CF | ZF,
            s | ns => SF,
            p | np => PF,
            l | ge => SF | OF,
            le | g => SF | OF | ZF,
            _ => 0,
        }
    }

    pub fn cond(&mut self, cc: ConditionCode) {
        use ConditionCode::*;
        let need = Self::cc_flags(cc);
        let mut one: Option<Rec> = Option::None;
        let mut same = true;
        for (i, f) in FLAGS.iter().enumerate() {
            if need & f != 0 {
                match (self.st[i], one) {
                    (Src::Rec(r), Option::None) => one = Some(r),
                    (Src::Rec(r), Some(q)) if r == q => {}
                    _ => same = false,
                }
            }
        }
        if let (Some(r), true) = (one, same) {
            if self.fused(cc, &r) {
                return;
            }
        }
        match cc {
            o => self.flag(OF),
            b => self.flag(CF),
            e => self.flag(ZF),
            s => self.flag(SF),
            p => self.flag(PF),
            be => {
                self.flag(CF);
                self.flag(ZF);
                self.c.op(I32_OR);
            }
            l => {
                self.flag(SF);
                self.flag(OF);
                self.c.op(I32_XOR);
            }
            le => {
                self.flag(SF);
                self.flag(OF);
                self.c.op(I32_XOR);
                self.flag(ZF);
                self.c.op(I32_OR);
            }
            None => {
                self.c.i32c(1);
            }
            _ => {
                self.cond(match cc {
                    no => o,
                    ae => b,
                    ne => e,
                    a => be,
                    ns => s,
                    np => p,
                    ge => l,
                    _ => le,
                });
                self.c.op(I32_EQZ);
            }
        }
    }

    /// Conditions that are a single comparison of the operands.
    fn fused(&mut self, cc: ConditionCode, r: &Rec) -> bool {
        use ConditionCode::*;
        match r.k {
            Kind::F32 | Kind::F64 => {
                let d = if r.k == Kind::F64 { F64_EQ - F32_EQ } else { 0 };
                let test = match cc {
                    a => F32_GT,
                    ae => F32_GE,
                    b => F32_GE,
                    be => F32_GT,
                    _ => return false,
                };
                self.c.get(r.a).get(r.b).op(test + d);
                if matches!(cc, b | be) {
                    self.c.op(I32_EQZ);
                }
                true
            }
            Kind::Sub => {
                let test = match cc {
                    e => I32_EQ,
                    ne => I32_NE,
                    b => I32_LT_U,
                    ae => I32_GE_U,
                    be => I32_LE_U,
                    a => I32_GT_U,
                    l => I32_LT_S,
                    ge => I32_GE_S,
                    le => I32_LE_S,
                    g => I32_GT_S,
                    s | ns if r.sz >= 32 => {
                        self.res(r);
                        self.con(r.sz, 0);
                        self.cmp(r.sz, if cc == s { I32_LT_S } else { I32_GE_S });
                        return true;
                    }
                    _ => return false,
                };
                let signed = matches!(cc, l | ge | le | g);
                self.c.get(r.a);
                if signed {
                    self.sext(r.sz);
                }
                self.c.get(r.b);
                if signed {
                    self.sext(r.sz);
                }
                self.cmp(r.sz, test);
                true
            }
            Kind::Logic | Kind::Add | Kind::Sbb => {
                let logic = r.k == Kind::Logic;
                let test = match cc {
                    e => I32_EQZ,
                    ne => I32_NE,
                    s => I32_LT_S,
                    ns => I32_GE_S,
                    be if logic => I32_EQZ,
                    a if logic => I32_NE,
                    l if logic => I32_LT_S,
                    ge if logic => I32_GE_S,
                    le if logic => I32_LE_S,
                    g if logic => I32_GT_S,
                    _ => return false,
                };
                self.res(r);
                if !matches!(cc, e | ne | be | a) {
                    self.sext(r.sz);
                }
                if test != I32_EQZ {
                    self.con(r.sz, 0);
                }
                self.cmp(r.sz, test);
                true
            }
        }
    }


    /// Pushes 16 bytes of a vector operand; `h` selects the half.
    pub fn vsrc(&mut self, ins: &Instruction, i: u32, h: usize) {
        if ins.op_kind(i) == OpKind::Register {
            let r = ins.op_register(i).number();
            if h == 0 && self.is_scalar(r) {
                self.vzero();
                self.xget(r, 0);
                self.c.lane(v::F64_REPLACE, 0);
            } else {
                self.xget(r, h);
            }
        } else {
            let off = self.ea(ins);
            self.c.vmem(v::LOAD, off + 16 * h as u32);
        }
    }
    /// Pushes the lowest element of a vector operand as a float.
    pub fn fsrc(&mut self, ins: &Instruction, i: u32, double: bool) {
        if ins.op_kind(i) == OpKind::Register {
            let r = ins.op_register(i).number();
            self.xget(r, 0);
            if !(double && self.is_scalar(r)) {
                self.c.lane(if double { v::F64_EXTRACT } else { v::F32_EXTRACT }, 0);
            }
        } else {
            let off = self.ea(ins);
            self.c.mem(if double { F64_LOAD } else { F32_LOAD }, off);
        }
    }
    pub fn fty(double: bool) -> u8 {
        if double {
            F64
        } else {
            F32
        }
    }
    pub fn vzero(&mut self) {
        self.c.vconst([0; 16]);
    }
}
