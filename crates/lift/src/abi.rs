//! How translated functions pass registers to each other.
//!
//! Arguments and results travel as wasm parameters and results, everything else through the kernel's
//! `CPU`. Signatures may be imprecise as long as both sides use the same one.

use crate::elf::Image;
use crate::flow::{backward, Flow, Next as _};
use crate::func::Start;
use iced_x86::{Decoder, DecoderOptions, EncodingKind, FlowControl, Instruction, InstructionInfoFactory, Mnemonic, OpAccess, OpKind, Register};
use crate::map::{HashMap, HashSet};
use std::num::NonZeroU32;
use std::collections::VecDeque;

pub const RAX: u64 = 1;
pub const RSP: u64 = 1 << 4;
pub const RDI: u64 = 1 << 7;
pub const XMM0: u64 = 1 << 16;
/// Registers returned as wasm results, besides `rsp`.
pub const RESULTS: u64 = RAX | XMM0;
/// Callee-saved: `rbx`, `rbp`, `r12` to `r15`.
pub const KEPT: u64 = 0xf028;
/// The upper halves of the `ymm` registers.
const UPPER: u64 = 0xffff_0000_0000;
/// In `Sig::writes`: MXCSR's rounding mode and exception masks.
pub const ROUNDING: u64 = 1 << 48;
/// Parameter order. Engines pass only the first few in machine registers.
const ORDER: [usize; 15] = [4, 7, 6, 2, 1, 8, 9, 16, 17, 18, 19, 20, 21, 22, 23];
/// `rsp`, integer arguments, `xmm0` to `xmm7`.
const ARGS: u64 = 0x00ff_03d6;
/// What an unknown function may read: general registers but `r11`, `xmm0` to `xmm7` with upper halves.
pub const ANY: u64 = 0x00ff_00ff_f7ff;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sig {
    /// Registers that are wasm parameters.
    pub args: u64,
    /// May be read before it is written, here or in callees; includes `args`.
    pub reads: u64,
    /// Which of `RESULTS` it may change. The others are undefined on return.
    pub rets: u64,
    /// What it or its callees may change.
    pub writes: u64,
    /// Callee-saved registers that hand-written functions clobber.
    pub breaks: u64,
    /// Like `reads`, without what unknown C functions might read.
    pub needs: u64,
    /// Results in non-standard registers that some caller reads.
    pub gives: u64,
    /// The same for what unknown C functions might read.
    pub spare: u64,
}

/// For addresses only known at run time.
pub const FAR: Sig = Sig { args: 0, reads: ANY | KEPT, rets: RESULTS, writes: !0, breaks: 0, needs: 0, gives: 0, spare: 0 };

impl Sig {
    pub fn words(&self) -> [u64; 8] {
        [self.args, self.reads, self.rets, self.writes, self.breaks, self.needs, self.gives, self.spare]
    }
    pub fn from_words([args, reads, rets, writes, breaks, needs, gives, spare]: [u64; 8]) -> Sig {
        Sig { args, reads, rets, writes, breaks, needs, gives, spare }
    }
}

pub fn order(args: u64) -> impl Iterator<Item = usize> {
    ORDER.into_iter().filter(move |r| args >> r & 1 != 0)
}

/// (read, written completely, written at all)
fn touched(f: &mut InstructionInfoFactory, i: &Instruction) -> (u64, u64, u64) {
    let (mut read, mut full, mut any) = (0, 0, 0);
    // `xor r, r` and the like don't depend on the old value.
    use Mnemonic as M;
    let same = |a: u32, b: u32| i.op_count() == b + 1 && i.op_register(a) != Register::None && i.op_kind(b) == OpKind::Register && i.op_register(a) == i.op_register(b);
    let zero = match i.mnemonic() {
        M::Xor | M::Sub | M::Sbb | M::Pxor | M::Xorps | M::Xorpd | M::Psubb | M::Psubw | M::Psubd | M::Psubq | M::Pcmpeqb | M::Pcmpeqw | M::Pcmpeqd | M::Pcmpeqq | M::Pcmpgtb | M::Pcmpgtw | M::Pcmpgtd => same(0, 1),
        M::Vpxor | M::Vxorps | M::Vxorpd | M::Vpcmpeqb | M::Vpcmpeqw | M::Vpcmpeqd | M::Vpcmpeqq => same(1, 2),
        M::Or => i.op0_kind() == OpKind::Register && !matches!(i.op1_kind(), OpKind::Register | OpKind::Memory) && i.immediate(1) == !0,
        M::And => i.op0_kind() == OpKind::Register && !matches!(i.op1_kind(), OpKind::Register | OpKind::Memory) && i.immediate(1) == 0,
        _ => false,
    };
    for u in f.info(i).used_registers() {
        let r = u.register();
        let (m, whole) = if r.is_gpr() {
            (1u64 << r.full_register().number(), r.size() >= 4)
        } else if r.is_xmm() && r.number() < 16 {
            (1 << (16 + r.number()), true)
        } else if (r.is_ymm() || r.is_zmm()) && r.number() < 16 {
            (0x1_0001 << (16 + r.number()), true)
        } else {
            continue;
        };
        let (rd, wr, sure) = match u.access() {
            OpAccess::Read | OpAccess::CondRead => (true, false, false),
            OpAccess::Write => (false, true, true),
            OpAccess::CondWrite => (false, true, false),
            OpAccess::ReadWrite => (true, true, true),
            OpAccess::ReadCondWrite => (true, true, false),
            _ => (false, false, false),
        };
        if rd && !zero {
            read |= m;
        }
        if wr {
            any |= m;
            // These clear the upper half.
            if m >> 16 != 0 && i.encoding() != EncodingKind::Legacy {
                any |= m << 16 & UPPER;
            }
            if sure && whole {
                full |= m;
            }
        }
    }
    if matches!(i.mnemonic(), Mnemonic::Vzeroupper | Mnemonic::Vzeroall) {
        any |= UPPER;
    }
    if i.mnemonic() == Mnemonic::Vzeroall {
        any |= 0xffff << 16;
    }
    (read, full, any)
}

/// For PLT entries and other functions that only jump to another file: the target.
pub fn stub(im: &Image, pc: u32) -> Option<u32> {
    expected(im, &linkage(im, pc)?)
}
pub fn is_stub(im: &Image, pc: u32) -> bool {
    linkage(im, pc).is_some_and(|i| i.op0_kind() == OpKind::Memory && i.is_ip_rel_memory_operand())
}
/// The function of this file that a call or jump through a slot leads to, unless another file replaces it.
fn local(im: &Image, i: &Instruction) -> Option<u32> {
    let i = if i.is_call_near() { linkage(im, i.near_branch64() as u32)? } else { *i };
    (i.op0_kind() == OpKind::Memory && i.is_ip_rel_memory_operand()).then(|| im.odd_slots.get(&(i.memory_displacement64() as u32)).copied())?.filter(|&t| t != 0)
}
fn linkage(im: &Image, pc: u32) -> Option<Instruction> {
    let mut d = Decoder::with_ip(64, im.at(pc), pc as u64, DecoderOptions::NONE);
    let mut i = d.decode();
    if i.mnemonic() == Mnemonic::Endbr64 {
        i = d.decode();
    }
    im.need(pc, d.ip() as u32);
    if i.flow_control() != FlowControl::IndirectBranch {
        return None;
    }
    Some(i)
}
pub fn expected(im: &Image, i: &Instruction) -> Option<u32> {
    (i.op0_kind() == OpKind::Memory && i.is_ip_rel_memory_operand()).then(|| im.expected.get(&(i.memory_displacement64() as u32)).copied())?
}
/// Compilers put all code in the unwind table, so code outside it is hand-written and may use registers
/// in any way.
pub fn by_hand(im: &Image, pc: u32) -> bool {
    !im.fdes.is_empty() && im.fde_at(pc).is_none()
}
/// Whether a call follows the C ABI, so that caller-saved registers are dead after it: calls through
/// pointers and to other files. Within a file, also through the PLT, compilers may use what they know
/// about a callee.
pub fn plain(im: &Image, before: Option<&Instruction>, call: &Instruction) -> bool {
    let from = |i: &Instruction| {
        // Profiling hooks preserve all registers, and MKL's compiler knew what its functions preserve.
        let slot = i.memory_displacement64() as u32;
        !im.odd_slots.contains_key(&slot)
    };
    if im.strict {
        return false;
    }
    if call.is_call_near() {
        let t = call.near_branch64() as u32;
        return linkage(im, t).is_some_and(|i| i.op0_kind() == OpKind::Memory && i.is_ip_rel_memory_operand() && from(&i));
    }
    if call.is_ip_rel_memory_operand() {
        return from(call);
    }
    if by_hand(im, call.ip() as u32) {
        return false;
    }
    if call.op0_kind() == OpKind::Memory {
        // `lea rax, [rip + descriptor]; call [rax]` is a TLS descriptor call.
        let lea = before.is_some_and(|b| b.mnemonic() == Mnemonic::Lea && b.op0_register() == Register::RAX && b.is_ip_rel_memory_operand());
        return !(lea && call.memory_base() == Register::RAX);
    }
    true
}
/// How to call a function in another file. The prediction may be wrong, so other registers must be in
/// memory.
pub fn guessed(s: &Sig) -> Sig {
    Sig { args: s.args, ..FAR }
}

/// What a caller may expect from any function: `rax`, `rdx`, `xmm0`, `xmm1` and callee-saved registers.
/// Anything else is in `gives`.
pub const RETURN_REGS: u64 = 0x0003_0003_f03d;

/// What happens to registers at a call, return or tail jump.
#[derive(Clone, Copy, Debug)]
pub struct Deal {
    /// Passed in locals.
    pub args: u64,
    /// Stored to memory for others to read.
    pub shown: u64,
    /// If read here after the call, must be in memory before it: the callee may keep or change it.
    pub through: u64,
    /// Locals that are still valid after a call.
    pub stay: u64,
    /// Locals set by a call.
    pub rets: u64,
    /// What to reload from memory after a call.
    pub back: u64,
}

impl Sig {
    /// The same function called through the table: everything goes through memory.
    pub fn far(self) -> Sig {
        Sig { args: 0, reads: self.reads | self.args | RESULTS & !self.rets, rets: RESULTS, writes: self.writes | RESULTS, ..self }
    }
}

impl Deal {
    /// A call or a tail jump to `to`, if known. `plain`: by the C ABI.
    pub fn call(im: &Image, to: Option<&Sig>, plain: bool) -> Deal {
        let s = to.unwrap_or(&FAR);
        let rets = RSP | s.rets;
        if im.strict {
            return Deal { args: s.args, shown: !0, through: 0, stay: RSP, rets, back: !0 };
        }
        // If the callee is interrupted, this function resumes from memory.
        let d = Deal { args: s.args, shown: s.reads & !s.args, through: KEPT, stay: KEPT | RSP | RESULTS & !s.rets, rets, back: RETURN_REGS };
        match to {
            _ if plain => d,
            // What the callee writes conditionally is among what it reads.
            Some(s) => Deal { through: !(s.writes | s.rets | RSP) | KEPT, stay: d.stay & !s.breaks, back: !0, ..d },
            None => Deal { shown: !(s.args | RSP), through: !(s.rets | RSP), stay: d.stay & !KEPT, back: !0, ..d },
        }
    }
}

/// The signatures of all functions of an image.
pub fn signatures(im: &Image, starts: &[Start]) -> Vec<Sig> {
    let all: HashSet<u32> = starts.iter().map(|s| s.pc).collect();
    let at: HashMap<u32, usize> = starts.iter().enumerate().map(|(i, s)| (s.pc, i)).collect();
    let mut factory = InstructionInfoFactory::new();
    let mut v: Vec<Seen> = starts.iter().enumerate().map(|(i, s)| sig(im, &all, starts.get(i + 1).map(|n| n.pc), s, &mut factory)).collect();
    let mut out: Vec<Sig> = v.iter().map(|x| x.sig).collect();
    if im.strict {
        return out;
    }

    // ---- inputs, and results beyond the usual
    let mut callers: Vec<Vec<u32>> = vec![vec![]; starts.len()];
    for (k, x) in v.iter_mut().enumerate() {
        for b in &mut x.blocks {
            if let End::Own(t) = b.1 {
                b.1 = at.get(&t).map_or(End::Odd, |&g| End::Own(g as u32));
            } else if let End::OwnTail(t) = b.1 {
                b.1 = at.get(&t).map_or(End::Table, |&g| End::OwnTail(g as u32));
            } else if let End::Call(t) | End::Tail(t) = &mut b.1 {
                match at.get(t) {
                    Some(&g) => {
                        *t = g as u32;
                        callers[g].push(k as u32);
                    }
                    None => b.1 = End::Odd,
                }
            }
        }
    }
    // Functions that never return.
    let mut returns = vec![false; v.len()];
    loop {
        let mut changed = false;
        for (k, x) in v.iter().enumerate() {
            let now = returns[k] || x.blocks.iter().any(|b| match b.1 {
                End::Return | End::Table | End::OwnTail(_) | End::Odd => true,
                End::Tail(g) => returns[g as usize],
                _ => false,
            });
            changed |= now != returns[k];
            returns[k] = now;
        }
        if !changed {
            break;
        }
    }
    // Effects of callees propagate if they can return.
    let calls: Vec<Vec<usize>> = v.iter().map(|x| x.calls.iter().filter_map(|t| at.get(t).copied()).collect()).collect();
    loop {
        let mut changed = false;
        for k in 0..out.len() {
            let mut s = out[k];
            for &g in &calls[k] {
                if returns[g] {
                    s.writes |= out[g].writes;
                    s.breaks |= out[g].breaks & !v[k].saved;
                }
            }
            s.rets = s.writes & RESULTS;
            changed |= s != out[k];
            out[k] = s;
        }
        if !changed {
            break;
        }
    }
    // Address-taken in hand-written code: whoever waits for the return may use anything it writes.
    for t in v.iter().flat_map(|x| &x.leas).filter_map(|t| at.get(t)) {
        let s = &mut out[*t];
        s.gives |= s.writes & !(KEPT | RSP);
    }
    let order: Vec<usize> = (0..v.iter().map(|x| x.blocks.len()).max().unwrap_or(0)).collect();
    // All sets only grow, so the order doesn't matter.
    let mut work: VecDeque<u32> = (0..v.len() as u32).rev().collect();
    let mut waiting = vec![true; v.len()];
    while let Some(k) = work.pop_front() {
        let k = k as usize;
        waiting[k] = false;
        let x = &v[k];
        let (gives, spare) = (out[k].gives, out[k].spare);
        let first = |v: &[u64]| v.get(x.first).map_or(0, |r| r & !RSP);
        let whole = &order[..x.blocks.len()];
        // What is read after a block's own instructions.
        let read = backward(whole, &x.next, |b, later, _| {
            x.blocks[b].0.before(match x.blocks[b].1 {
                End::Through => later,
                End::Call(g) if !returns[g as usize] => out[g as usize].reads,
                End::Call(g) => out[g as usize].reads | later & !out[g as usize].rets,
                End::Tail(g) => out[g as usize].reads | gives | spare | later,
                End::Syscall => SYSCALL | later,
                End::Return => gives | spare,
                End::Table => FAR.reads | later,
                End::Own(_) => FAR.reads | later & !RESULTS,
                End::OwnTail(_) => FAR.reads | gives | spare | later,
                // What is read after a C ABI call comes from its results.
                End::Away => FAR.reads,
                End::Odd => ALL,
            })
        });
        // The same without speculative reads, given what is wanted on return. Paths that end in a
        // noreturn call are ignored.
        let sure = |gives: u64| {
            backward(whole, &x.next, |b, later, _| {
                x.blocks[b].0.before(match x.blocks[b].1 {
                    End::Through | End::Table => later,
                    End::Call(g) if !returns[g as usize] => return 0,
                    End::Call(g) => out[g as usize].needs | later & !out[g as usize].writes,
                    End::Tail(g) => out[g as usize].needs | gives | later,
                    End::Own(g) => later & !RESULTS & !out[g as usize].writes,
                    End::OwnTail(_) => gives | later,
                    End::Syscall => later & !RAX,
                    End::Return => gives,
                    End::Away => 0,
                    // Perhaps a return: `push rax; call f; add rsp, 8; ret`.
                    End::Odd => gives,
                })
            })
        };
        // Values that are only passed back unchanged aren't inputs.
        let own = sure(0);
        let sure = if gives == 0 { None } else { Some(sure(gives)) };
        let sure = sure.as_ref().unwrap_or(&own);
        let reads = first(&read);
        // Variadic functions save all argument registers; that doesn't make them inputs.
        let mut needs = first(&own);
        if x.varied || needs & VECTORS == VECTORS {
            needs &= !ARGS;
        }
        let args = needs & ARGS;
        let mut wake = |k: u32| {
            if !std::mem::replace(&mut waiting[k as usize], true) {
                work.push_back(k);
            }
        };
        for (b, n) in x.blocks.iter().zip(&x.next) {
            let (g, gv, sp) = match b.1 {
                End::Call(g) | End::Own(g) => {
                    let after = |v: &[u64]| n.each().fold(0, |a, s| a | v[s]);
                    (g, after(if x.hand { &read } else { sure }), after(&read) & RCX)
                }
                End::Tail(g) | End::OwnTail(g) => (g, gives, spare),
                _ => continue,
            };
            let s = &mut out[g as usize];
            let can = s.writes & !(KEPT | RSP);
            let new = (s.gives | gv & can, s.spare | sp & can);
            if new != (s.gives, s.spare) {
                (s.gives, s.spare) = new;
                wake(g);
            }
        }
        let s = &mut out[k];
        let new = (s.reads | reads, s.needs | needs, s.args | args);
        if new != (s.reads, s.needs, s.args) {
            (s.reads, s.needs, s.args) = new;
            callers[k].iter().for_each(|&c| wake(c));
        }
    }
    for s in &mut out {
        s.reads |= s.args;
    }
    out
}

const ALL: u64 = 0xffff_ffff_ffff;
/// GCC and Clang return values between local functions in `rax`, `rdx`, `rcx` and `xmm0` up, and may
/// pass those on to C functions.
const RCX: u64 = 1 << 1;
const VECTORS: u64 = 0xff << 16;
/// What a system call may read.
const SYSCALL: u64 = 0x07c5;

/// How a block ends, for liveness.
#[derive(Clone, Copy, Debug)]
enum End {
    Through,
    /// By address at first, then by index.
    Call(u32),
    Tail(u32),
    /// The same through the PLT, where another file may replace the function.
    Own(u32),
    OwnTail(u32),
    Syscall,
    Return,
    /// A jump through a table, to blocks that nothing else leads to.
    Table,
    Away,
    Odd,
}

/// Successors of a block within a function.
#[derive(Clone, Copy, Debug, Default)]
struct Next([Option<NonZeroU32>; 2]);
impl Next {
    fn add(&mut self, to: usize) {
        let i = self.0[0].is_some() as usize;
        self.0[i] = NonZeroU32::new(to as u32 + 1);
    }
    fn to(to: usize) -> Next {
        let mut n = Next::default();
        n.add(to);
        n
    }
}
impl crate::flow::Next for Next {
    fn each(&self) -> impl Iterator<Item = usize> {
        self.0.iter().flatten().map(|n| n.get() as usize - 1)
    }
}

/// The result of scanning one function.
#[derive(Default)]
struct Seen {
    sig: Sig,
    hand: bool,
    calls: Vec<u32>,
    /// Addresses taken, in hand-written code.
    leas: Vec<u32>,
    /// Callee-saved registers it saves first.
    saved: u64,
    varied: bool,
    /// Basic blocks, and the entry block.
    blocks: Vec<(Flow, End)>,
    next: Vec<Next>,
    first: usize,
}

fn sig(im: &Image, starts: &HashSet<u32>, next_pc: Option<u32>, s: &Start, f: &mut InstructionInfoFactory) -> Seen {
    if im.strict {
        return Seen { sig: Sig { args: RSP, reads: !0, breaks: KEPT, ..FAR }, ..Seen::default() };
    }
    // Without an FDE, a function ends where the next begins. Cold parts have FDEs of their own and are
    // found through jumps.
    let end = || {
        let limit = next_pc.map_or(1 << 14, |n| n.saturating_sub(s.pc).min(1 << 14));
        let seg_end = im.segs.iter().find(|g| g.exec && s.pc >= g.addr && s.pc - g.addr < g.filesz).map_or(0, |g| g.addr + g.filesz - s.pc);
        limit.min(seg_end).max(1)
    };
    // All PLT entries share one FDE but are independent.
    let own = s.range.filter(|r| r.0 == s.pc || !is_stub(im, s.pc));
    let mut ranges = vec![own.unwrap_or_else(|| (s.pc, s.pc + end()))];
    let (mut written, mut saved, mut breaks) = (0, 0, 0);
    let mut calls = vec![];
    let mut i = Instruction::default();
    // Straight-line runs and the jumps at their ends.
    struct Run {
        pc: u32,
        flow: Flow,
        end: End,
        falls: bool,
        jump: u32,
        pad: bool,
    }
    let mut steps: Vec<(u32, Flow, bool)> = vec![];
    let mut ends: Vec<Run> = vec![];
    let mut leaders: Vec<u32> = vec![s.pc];
    let mut marks: Vec<(u32, End)> = vec![];
    let (mut r8, mut r9) = (None, None);
    let mut last = Mnemonic::INVALID;
    // In hand-written code, registers with computed values. Jumps through other registers are
    // continuations.
    let hand = by_hand(im, s.pc);
    let mut computed = 0u64;
    let mut leas = vec![];
    let mut at = 0;
    while let Some(&(a, b)) = ranges.get(at) {
        at += 1;
        let code = im.at(a);
        let mut d = Decoder::with_ip(64, &code[..((b - a) as usize).min(code.len())], a as u64, DecoderOptions::NONE);
        // The last jump or return, if only `nop`s have followed.
        let mut fill = None;
        while d.can_decode() {
            d.decode_out(&mut i);
            let pc = i.ip() as u32;
            let is_pad = matches!(i.mnemonic(), Mnemonic::Nop | Mnemonic::Int3);
            if !is_pad {
                fill = None;
            }
            let mut end = |end: End, falls: bool, jump: u32| {
                if !falls {
                    fill = Some(i.next_ip() as u32);
                }
                ends.push(Run { pc, flow: Flow::NOTHING, end, falls, jump, pad: false });
                leaders.push(i.next_ip() as u32);
                if jump != 0 {
                    leaders.push(jump);
                }
            };
            if i.is_invalid() {
                // Data in between; code behind it may be missed.
                written = !0;
                steps.push((pc, Flow::NOTHING, false));
                end(End::Odd, false, 0);
                continue;
            }
            let (r, full, w) = touched(f, &i);
            steps.push((pc, Flow::new(r, full), is_pad));
            let t = i.near_branch64() as u32;
            match i.flow_control() {
                FlowControl::Next => {}
                FlowControl::Return => end(if last == Mnemonic::Push { End::Odd } else { End::Return }, false, 0),
                FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch | FlowControl::Call if t != 0 => {
                    let falls = i.flow_control() != FlowControl::UnconditionalBranch;
                    if i.is_call_near() {
                        end(if plain(im, None, &i) { End::Away } else { local(im, &i).map_or(End::Call(t), End::Own) }, true, 0);
                    } else if !starts.contains(&t) && !ranges.iter().any(|r| t >= r.0 && t < r.1) {
                        match im.fde_at(t).filter(|f| !starts.contains(&f.start)) {
                            Some(f) => {
                                ranges.push((f.start, f.end));
                                end(End::Through, falls, t);
                            }
                            None => end(End::Tail(t), falls, 0),
                        }
                    } else if ranges.iter().any(|r| t >= r.0 && t < r.1) {
                        end(End::Through, falls, t);
                    } else {
                        end(End::Tail(t), falls, 0);
                    }
                    if matches!(ends.last().unwrap().end, End::Call(_) | End::Tail(_)) && starts.contains(&t) {
                        calls.push(t);
                    } else if !matches!(ends.last().unwrap().end, End::Through) {
                        written = !0;
                    }
                }
                c => {
                    written = !0;
                    match c {
                        FlowControl::IndirectBranch if hand && i.op0_kind() == OpKind::Register && computed >> i.op0_register().full_register().number() & 1 == 0 => {
                            end(End::Odd, false, 0);
                            breaks |= KEPT;
                        }
                        FlowControl::IndirectBranch => end(local(im, &i).map_or(End::Table, End::OwnTail), false, 0),
                        FlowControl::IndirectCall if local(im, &i).is_some() => end(End::Own(local(im, &i).unwrap()), true, 0),
                        FlowControl::IndirectCall => end(if !i.is_ip_rel_memory_operand() && by_hand(im, pc) { End::Odd } else { End::Away }, true, 0),
                        _ if i.mnemonic() == Mnemonic::Syscall => end(End::Syscall, true, 0),
                        _ => end(End::Away, false, 0),
                    }
                }
            }
            if hand {
                let to = i.memory_displacement64() as u32;
                let place = i.mnemonic() == Mnemonic::Lea && i.is_ip_rel_memory_operand();
                if place && starts.contains(&to) {
                    leas.push(to);
                }
                let load = i.op_count() > 1 && i.op1_kind() == OpKind::Memory && !place;
                let sum = load || matches!(i.mnemonic(), Mnemonic::Add | Mnemonic::Sub);
                computed = if sum { computed | w & 0xffff } else { computed & !(w & 0xffff) };
            }
            last = if matches!(i.mnemonic(), Mnemonic::Push | Mnemonic::Pop) { i.mnemonic() } else { last };
            // Pushed before it is changed: callee-saved.
            let store = i.mnemonic() == Mnemonic::Push && i.op0_kind() == OpKind::Register
                || i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Memory && matches!(i.memory_base(), Register::RSP | Register::RBP) && i.op1_kind() == OpKind::Register && i.op1_register().size() == 8;
            if store && i.op0_kind() == OpKind::Memory {
                match i.op1_register() {
                    Register::R8 => r8 = Some((i.memory_base(), i.memory_displacement64().wrapping_add(8))),
                    Register::R9 => r9 = Some((i.memory_base(), i.memory_displacement64())),
                    _ => {}
                }
            }
            if store {
                saved |= r & KEPT & !breaks;
            }
            breaks |= w & KEPT & !saved;
            written |= w;
            if crate::func::sets_rounding(&i) {
                written |= ROUNDING;
            }
        }
        // Fallthrough into the next function, unless after a noreturn call or for padding.
        let filled = fill.is_some_and(|p| !ends.iter().any(|e| e.jump >= p && e.jump < b));
        if filled {
            let p = fill.unwrap();
            while steps.last().is_some_and(|&(pc, _, _)| pc >= p && pc < b) {
                steps.pop();
            }
        }
        let over = filled || ends.last().is_some_and(|e| e.pc == i.ip() as u32 && (!e.falls || !hand && matches!(e.end, End::Call(_) | End::Away | End::Odd)));
        marks.push((b, if over { End::Through } else { End::Tail(b) }));
        if !over && b != s.pc {
            if starts.contains(&b) {
                calls.push(b);
            } else if !ranges.iter().any(|r| r.0 == b) {
                written = !0;
            }
        }
        leaders.extend([a, b]);
    }
    // Behind the last instructions.
    for &(b, end) in marks.iter().filter(|m| !ranges.iter().any(|r| r.0 == m.0)) {
        steps.push((b, Flow::NOTHING, false));
        ends.push(Run { pc: b, flow: Flow::NOTHING, end, falls: false, jump: 0, pad: false });
    }
    steps.sort_by_key(|x| x.0);
    ends.sort_by_key(|x| x.pc);

    leaders.sort_unstable();
    leaders.dedup();
    let mut runs: Vec<Run> = vec![];
    let mut ends = ends.into_iter().peekable();
    let mut led = leaders.iter().peekable();
    let mut open = false;
    for (pc, flow, is_pad) in steps {
        while led.next_if(|&&l| l <= pc).is_some() {
            open = false;
        }
        if !open {
            runs.push(Run { pc, flow: Flow::NOTHING, end: End::Through, falls: true, jump: 0, pad: true });
            open = true;
        }
        let run = runs.last_mut().unwrap();
        run.flow = run.flow.then(flow);
        run.pad &= is_pad;
        if let Some(e) = ends.next_if(|e| e.pc == pc) {
            (run.end, run.falls, run.jump, run.pad) = (e.end, e.falls, e.jump, false);
        }
    }
    let find = |pc: u32| runs.binary_search_by_key(&pc, |r| r.pc).ok();
    let mut led_to = vec![false; runs.len()];
    for r in &runs {
        if let Some(to) = find(r.jump) {
            led_to[to] = true;
        }
    }
    let first = find(s.pc).unwrap_or(0);
    let mut next: Vec<Next> = (0..runs.len())
        .map(|k| {
            let mut n = Next::default();
            if runs[k].pad && !led_to[k] && k != first {
                return n;
            }
            let falls = Some(k + 1).filter(|&f| runs[k].falls && f < runs.len());
            for to in falls.into_iter().chain(find(runs[k].jump)) {
                n.add(to);
                led_to[to] = true;
            }
            n
        })
        .collect();
    let mut blocks: Vec<(Flow, End)> = runs.iter().map(|r| (r.flow, r.end)).collect();
    // Table targets are otherwise unreachable. They share one chain of empty blocks, so the cost
    // doesn't grow with the number of tables.
    let tables: Vec<usize> = (0..runs.len()).filter(|&k| matches!(runs[k].end, End::Table)).collect();
    if !tables.is_empty() {
        for case in (0..runs.len()).filter(|&k| !led_to[k] && k != first && !runs[k].pad) {
            let k = blocks.len();
            if k > runs.len() {
                next[k - 1].add(k);
            }
            blocks.push((Flow::NOTHING, End::Through));
            next.push(Next::to(case));
        }
        if blocks.len() > runs.len() {
            tables.iter().for_each(|&t| next[t] = Next::to(runs.len()));
        } else if hand {
            tables.iter().for_each(|&t| blocks[t].1 = End::Odd);
            breaks |= KEPT;
        }
    }
    let sig = Sig { args: RSP, reads: 0, rets: 0, writes: written, breaks, needs: 0, gives: 0, spare: 0 };
    blocks.shrink_to_fit();
    next.shrink_to_fit();
    calls.shrink_to_fit();
    leas.shrink_to_fit();
    Seen { sig, hand, calls, leas, saved, varied: r8.is_some() && r8 == r9, first, next, blocks }
}
