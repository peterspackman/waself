
use crate::abi::{self, Deal, Sig, ANY, FAR, KEPT, RAX, RDI, RESULTS, RETURN_REGS, RSP, XMM0};
use crate::elf::Image;
use crate::flow::{backward, forward};
use crate::gen::*;
use crate::graph::Graph;
use crate::wasm::{func_body, op::*, v, Code, I32, I64, V128};
use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, Mnemonic as M, OpKind, Register};
use crate::map::{HashMap, HashSet};
use std::collections::{BTreeMap, BTreeSet};

/// Functions by address: number and signature.
#[derive(Clone, Copy)]
pub struct Funcs<'a> {
    pub own: Option<&'a HashMap<u32, (u32, Sig)>>,
    /// Functions of files with exclusive addresses.
    pub all: &'a HashMap<u32, (u32, Sig)>,
    /// All functions, if some aren't translated now.
    pub known: Option<&'a HashMap<u32, Sig>>,
}
impl<'a> Funcs<'a> {
    pub fn get(&self, pc: &u32) -> Option<&'a (u32, Sig)> {
        self.own.and_then(|o| o.get(pc)).or_else(|| self.all.get(pc))
    }
    pub fn contains_key(&self, pc: &u32) -> bool {
        self.known.map_or_else(|| self.get(pc).is_some(), |k| k.contains_key(pc))
    }
}

pub struct Ctx<'a> {
    pub img: &'a Image,
    pub env: &'a Env,
    /// Known function starts: wasm function index and signature.
    pub funcs: Funcs<'a>,
    /// The kernel's cache of code addresses, and the function that fills it.
    pub cache: u32,
    pub fill: u32,
    pub fuel: u32,
    /// `--exact`: rounding modes and exceptions work.
    pub exact: bool,
    pub flags: bool,
    /// Profiled targets of pointer calls, by return address.
    pub seen: Option<&'a HashMap<u32, Vec<u32>>>,
    /// Functions below this number are in other modules. See `Code::leave`.
    pub apart: u32,
}

/// How floating point is done. `Plain` uses wasm's own and is the only mode without `Ctx::exact`.
/// `Exact` checks every result and leaves special ones to the kernel. With `Ctx::exact`, functions come
/// twice, and the first version switches to its exact twin if the program changed the rounding mode
/// (`Cpu::slow`). `FastFlags` is the first version if exceptions may be read: it checks a block at
/// once, and the twin repeats the block if a result is special.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Plain,
    FastFlags,
    Exact,
}
/// Placeholder for the twin's function index.
pub const TWIN: [u8; 5] = [0xf9, 0xfe, 0xfd, 0xfc, 0x7f];

/// A function's start, and its other entry points.
#[derive(Clone, Debug, Default)]
pub struct Start {
    pub pc: u32,
    pub range: Option<(u32, u32)>,
    pub roots: Vec<u32>,
}

#[derive(Default)]
pub struct Out {
    /// A code-section entry.
    pub code: Vec<u8>,
    pub cold: Vec<u32>,
    /// Entry points by number; 0 where there is none.
    pub entries: Vec<u32>,
    /// The kernel's number of the first one: 0 for functions that can be called.
    pub first: u32,
    pub instructions: u32,
    /// Indirect jumps without a recognised table, resolved at run time.
    pub lookups: Vec<u32>,
    pub unsupported: Vec<Instruction>,
    /// The exact version, if this one is not.
    pub twin: Option<Box<Out>>,
    computes: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Table {
    load: u32,
    /// The `add`/`lea` combining a 32-bit offset with the table base, if any.
    add: Option<u32>,
    /// The register jumped through (`jmp *reg`), if not a memory jump.
    reg: Option<Register>,
    index: Register,
    /// The register holding the table's address, if it isn't in the instruction.
    base: Option<Register>,
    at: u32,
    targets: Vec<u32>,
    /// The table's address isn't certain.
    guess: bool,
    /// Other loads from this table for the same jump. If there are any, or the only one is in another
    /// block, the index must be checked.
    also: Vec<u32>,
    apart: bool,
    /// Address of the first entry.
    table: u32,
    /// What 32-bit entries are relative to.
    origin: Option<u32>,
}

#[derive(Clone, Debug)]
pub(crate) enum Term {
    Jump(u32),
    Cond(Instruction, u32, u32),
    Call(Instruction, Option<u32>, Option<u32>),
    Indirect(Instruction, Option<Table>),
    Ret(Instruction),
    Syscall(u32),
    Last(u32),
    Trap(u32),
    Unsupported,
    /// Continues in some other function.
    Away(u32),
}

#[derive(Clone)]
pub(crate) struct Block {
    pc: u32,
    pub(crate) ins: Vec<Instruction>,
    pub(crate) term: Term,
}

fn full(r: Register) -> Register {
    if r == Register::None {
        r
    } else {
        r.full_register()
    }
}

struct Explorer<'a> {
    cx: &'a Ctx<'a>,
    start: &'a Start,
    ins: HashMap<u32, Instruction>,
    leaders: BTreeSet<u32>,
    work: Vec<u32>,
    /// `lea` of a possible jump table.
    leas: BTreeMap<u32, (Register, u32)>,
    tables: HashMap<u32, Option<Table>>,
    /// Blocks that an unresolved indirect jump may reach.
    extra: BTreeSet<u32>,
    /// Paths to jumps whose table hasn't been found yet.
    paths: BTreeMap<u32, Vec<Instruction>>,
}

impl Explorer<'_> {
    /// Code of this function, or a detached piece (`.cold`) that nobody else claims.
    fn local(&self, t: u32) -> bool {
        if t == self.start.pc || self.start.range.is_some_and(|(a, b)| t >= a && t < b) {
            return true;
        }
        !self.cx.funcs.contains_key(&t) && self.cx.img.is_code(t) && self.cx.img.fde_at(t).is_none_or(|f| !self.cx.funcs.contains_key(&f.start))
    }
    /// Return address `t`, unless the callee never returns.
    fn returns_to(&self, t: u32) -> Option<u32> {
        let inside = self.start.range.is_some_and(|(a, b)| t >= a && t < b);
        let piece = || match self.cx.img.fde_at(t) {
            Some(f) => f.start != t && !self.cx.funcs.contains_key(&f.start),
            // Hand-written code outside the unwind table, or somebody else jumps to the return address.
            None => !self.cx.funcs.contains_key(&t) || abi::by_hand(self.cx.img, self.start.pc),
        };
        (self.cx.img.is_code(t) && (inside || piece())).then_some(t)
    }
    fn goto(&mut self, t: u32) {
        if self.leaders.insert(t) && self.local(t) {
            self.work.push(t);
        }
    }

    fn run(&mut self) {
        self.goto(self.start.pc);
        self.follow();
        // Uncertain entry points. Often in the middle of something, but not always: the FDE of
        // `__restore_rt` begins a byte early.
        for r in self.start.roots.clone() {
            self.goto(r);
        }
        self.follow();
    }

    /// Whether an address is in the middle of an instruction.
    fn inside(&self, t: u32) -> bool {
        !self.ins.contains_key(&t) && (1..15).any(|n| self.ins.get(&t.wrapping_sub(n)).is_some_and(|i| i.next_ip() as u32 > t))
    }

    fn follow(&mut self) {
        let mut scanned: BTreeSet<u32> = BTreeSet::new();
        loop {
            while let Some(pc) = self.work.pop() {
                self.walk(pc);
            }
            // With the whole function seen, more tables may be recognised.
            for (pc, path) in std::mem::take(&mut self.paths) {
                match self.table(&path).or_else(|| self.table_apart(&path)) {
                    Some(t) => {
                        for x in t.targets.clone() {
                            self.goto(x);
                        }
                        if t.guess {
                            self.paths.insert(pc, path);
                        }
                        self.tables.insert(pc, Some(t));
                    }
                    None => {
                        self.paths.insert(pc, path);
                    }
                }
            }
            if !self.work.is_empty() {
                continue;
            }
            // Unresolved indirect jumps may use any table of the function.
            if self.tables.values().any(|t| t.is_none()) {
                for (_, at) in self.leas.clone().into_values() {
                    if scanned.insert(at) {
                        for t in self.read_table(at, at, 4, None) {
                            if !self.inside(t) {
                                self.goto(t);
                                self.extra.insert(t);
                            }
                        }
                    }
                }
            }
            if self.work.is_empty() {
                break;
            }
        }
    }

    fn walk(&mut self, mut pc: u32) {
        let mut path: Vec<Instruction> = vec![];
        let bytes = self.cx.img.at(pc);
        let mut dec = Decoder::with_ip(64, bytes, pc as u64, DecoderOptions::NONE);
        loop {
            if self.ins.contains_key(&pc) {
                // Joined code seen before: make sure that a block starts here.
                self.leaders.insert(pc);
                return;
            }
            if !self.cx.img.is_code(pc) {
                return;
            }
            let i = dec.decode();
            self.cx.img.need(pc, i.next_ip() as u32);
            self.ins.insert(pc, i);
            path.push(i);
            let next = i.next_ip() as u32;
            if i.mnemonic() == M::Lea && i.is_ip_rel_memory_operand() {
                self.leas.insert(pc, (full(i.op0_register()), i.memory_displacement64() as u32));
            }
            if i.is_invalid() || never(&i) {
                return;
            }
            match i.flow_control() {
                FlowControl::Next => {
                    if matches!(i.mnemonic(), M::Hlt) {
                        return;
                    }
                    if sets_rounding(&i) {
                        self.leaders.insert(next);
                    }
                }
                FlowControl::ConditionalBranch => {
                    self.goto(i.near_branch64() as u32);
                    self.leaders.insert(next);
                    if !self.local(next) {
                        return;
                    }
                }
                FlowControl::UnconditionalBranch => {
                    self.goto(i.near_branch64() as u32);
                    return;
                }
                FlowControl::IndirectBranch => {
                    let t = self.table(&path);
                    if let Some(t) = &t {
                        for x in t.targets.clone() {
                            self.goto(x);
                        }
                    }
                    if t.as_ref().is_none_or(|t| t.guess) {
                        self.paths.insert(pc, path[path.len().saturating_sub(40)..].to_vec());
                    }
                    if t.is_none() {
                        for x in self.strides(&path) {
                            self.goto(x);
                            self.extra.insert(x);
                        }
                    }
                    self.tables.insert(pc, t);
                    return;
                }
                FlowControl::Call | FlowControl::IndirectCall => {
                    if let Some(r) = self.returns_to(next) {
                        self.goto(r);
                    }
                    return;
                }
                _ => return,
            }
            pc = next;
            if pc != self.start.pc && !self.local(pc) {
                self.leaders.insert(pc);
                return;
            }
        }
    }

    fn in_range(&self, t: u32, near: u32) -> bool {
        match self.start.range {
            Some((a, b)) => t >= a && t < b || self.cx.img.fde_at(t).is_some_and(|f| !self.cx.funcs.contains_key(&f.start)),
            None => self.cx.img.is_code(t) && t.abs_diff(near) < 1 << 17,
        }
    }

    /// Reads a table of 32-bit offsets or 64-bit addresses as far as it is plausible.
    fn read_table(&self, at: u32, origin: u32, size: u32, count: Option<u32>) -> Vec<u32> {
        let mut out = vec![];
        for i in 0..count.unwrap_or(4096) {
            let a = at + i * size;
            let t = if size == 4 {
                self.cx.img.u32(a).map(|x| origin.wrapping_add(x))
            } else {
                self.cx.img.u64(a).filter(|x| x >> 32 == 0).map(|x| x as u32)
            };
            match t {
                Some(t) if self.in_range(t, self.start.pc) => out.push(t),
                // A case in another function: a tail jump.
                Some(t) if count.is_some() && self.cx.img.is_code(t) => out.push(t),
                // A hole in a table of known size: keep the numbering.
                _ if count.is_some() && !out.is_empty() => out.push(out[0]),
                _ => break,
            }
        }
        out
    }

    fn strides(&self, path: &[Instruction]) -> Vec<u32> {
        let Some((jmp, before)) = path.split_last() else { return vec![] };
        let near = &before[before.len().saturating_sub(16)..];
        let Some(add) = near.last().filter(|i| i.mnemonic() == M::Add && i.op1_kind() == OpKind::Register && jmp.op0_kind() == OpKind::Register) else {
            return vec![];
        };
        let regs = [full(add.op0_register()), full(add.op1_register())];
        let label = near.iter().rev().find(|i| i.mnemonic() == M::Lea && i.is_ip_rel_memory_operand() && regs.contains(&full(i.op0_register())));
        let shift = near.iter().rev().find(|i| i.mnemonic() == M::Shl && i.op1_kind() == OpKind::Immediate8);
        let (Some(label), Some(shift)) = (label, shift) else { return vec![] };
        let (at, mut size) = (label.memory_displacement64() as u32, 1u32 << (shift.immediate8() & 15));
        // `lea r, [x + x * 2]` in between: three times that.
        if near.iter().any(|i| i.mnemonic() == M::Lea && i.memory_index_scale() == 2 && i.memory_base() == i.memory_index() && i.memory_base() != Register::None) {
            size *= 3;
        }
        (0..16).map(|k| at + k * size).filter(|&t| self.in_range(t, self.start.pc)).collect()
    }

    /// The table load may be in an earlier block than the jump.
    fn table_apart(&self, path: &[Instruction]) -> Option<Table> {
        let start = path.first()?.ip() as u32;
        let mut jump_preds: HashMap<u32, Vec<&Instruction>> = HashMap::default();
        for i in self.ins.values() {
            if matches!(i.flow_control(), FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch) {
                jump_preds.entry(i.near_branch64() as u32).or_default().push(i);
            }
        }
        let mut ways: Vec<Vec<Instruction>> = vec![];
        let before = |pc: u32| -> Vec<&Instruction> {
            let falls = (1..16).filter_map(|n| self.ins.get(&pc.wrapping_sub(n))).filter(|i| i.next_ip() as u32 == pc && matches!(i.flow_control(), FlowControl::Next | FlowControl::ConditionalBranch));
            let jumps = jump_preds.get(&pc).into_iter().flatten().copied();
            falls.chain(jumps).collect()
        };
        for i in before(start) {
            let mut way = vec![*i];
            while way.len() < 24 {
                match before(way.last().unwrap().ip() as u32)[..] {
                    [i] if !way.contains(i) => way.push(*i),
                    _ => break,
                }
            }
            way.reverse();
            way.extend(path);
            ways.push(way);
        }
        ways.sort_by_key(|w| w[0].ip());
        let mut found: Vec<Table> = ways.iter().filter_map(|w| self.table(w)).collect();
        let mut first = found.pop()?;
        // Different tables: resolved at run time.
        first.also = found.iter().filter(|t| t.targets == first.targets).map(|t| t.load).collect();
        first.apart = true;
        Some(first)
    }

    /// Recognises compilers' `switch` patterns, looking back from the jump.
    fn table(&self, path: &[Instruction]) -> Option<Table> {
        let (jmp, before) = path.split_last()?;
        let def = |r: Register, end: usize| -> Option<usize> {
            (0..end).rev().take(24).find(|&k| before[k].op_count() > 0 && before[k].op0_kind() == OpKind::Register && full(before[k].op0_register()) == r
                && !matches!(before[k].mnemonic(), M::Cmp | M::Test | M::Push))
        };
        // What entries are relative to, if not the table.
        let mut origin = None;
        let (load, add, reg, end, rel) = if jmp.op0_kind() == OpKind::Memory {
            (jmp, None, None, before.len(), None)
        } else {
            let r = full(jmp.op0_register());
            let k = def(r, before.len())?;
            let i = &before[k];
            match i.mnemonic() {
                M::Add | M::Lea if i.op1_kind() == OpKind::Register || i.mnemonic() == M::Lea && i.memory_index_scale() == 1 && i.memory_displacement64() == 0 => {
                    let (x, y) = if i.mnemonic() == M::Add { (r, full(i.op1_register())) } else { (full(i.memory_base()), full(i.memory_index())) };
                    // One is the table entry, the other the table.
                    let is_load = |k: usize| before[k].mnemonic() == M::Movsxd && before[k].op1_kind() == OpKind::Memory;
                    let (e, b) = match (def(x, k), def(y, k)) {
                        (Some(a), _) if is_load(a) => (a, y),
                        (_, Some(a)) if is_load(a) => (a, x),
                        _ => return None,
                    };
                    match (def(b, k), def(b, e)) {
                        (p, q) if p == q && before[e].memory_base() == b => {}
                        (Some(p), _) if before[p].mnemonic() == M::Lea && before[p].is_ip_rel_memory_operand() => {
                            origin = Some(before[p].memory_displacement64() as u32)
                        }
                        _ => return None,
                    }
                    (&before[e], Some(i.ip() as u32), Some(r), e, Some(b))
                }
                M::Mov if i.op1_kind() == OpKind::Memory => (i, None, Some(r), k, None),
                _ => return None,
            }
        };
        let index = load.memory_index();
        if index == Register::None || index.size() != 8 || matches!(load.segment_prefix(), Register::FS | Register::GS) {
            return None;
        }
        let size = if rel.is_some() { 4 } else { 8 };
        if load.memory_index_scale() != size {
            return None;
        }
        let mut guess = false;
        let mut find = |b: Register| -> Option<u32> {
            // The definition on this path, or else the closest one above.
            if let Some(i) = def(b, end).map(|k| &before[k]) {
                if i.mnemonic() == M::Lea && i.is_ip_rel_memory_operand() {
                    return Some(i.memory_displacement64() as u32);
                }
            }
            // The register is checked before use, so a wrong guess only costs speed. A better one may
            // turn up later.
            guess = true;
            let at = load.ip() as u32;
            let all = self.leas.range(..at).rev().chain(self.leas.range(at..)).filter(|(_, l)| l.0 == b).map(|(_, l)| l.1);
            all.into_iter().find(|&t| {
                let t = t.wrapping_add(load.memory_displacement64() as u32);
                !self.read_table(t, origin.unwrap_or(t), size, Some(1)).is_empty()
            })
        };
        let (base, at) = match load.memory_base() {
            Register::None => (None, load.memory_displacement64() as u32),
            b => (Some(b), find(b)?.wrapping_add(load.memory_displacement64() as u32)),
        };
        if let Some(r) = rel {
            // Without an origin the entries must be relative to the table itself.
            if origin.is_none() && (Some(r) != base || load.memory_displacement64() != 0) {
                return None;
            }
        }
        // `cmp index, n; ja default` gives the length.
        let mut same = vec![index];
        // The index may have been compared in memory, before or after it was loaded.
        let place = |i: &Instruction| (i.memory_base(), i.memory_index(), i.memory_index_scale(), i.memory_displacement64());
        let mut home = None;
        let mut count = None;
        let mut others: Vec<(Register, Option<u32>)> = vec![];
        let bound = |i: &Instruction, k: usize| {
            let n = i.immediate(1) as u32;
            let after = before[k + 1..].iter().take_while(|j| j.rflags_modified() == 0).map(|j| j.mnemonic());
            match after.into_iter().find(|m| matches!(m, M::Ja | M::Jbe | M::Jae | M::Jb)) {
                Some(M::Ja | M::Jbe) => n.checked_add(1),
                Some(M::Jae | M::Jb) => Some(n),
                _ => None,
            }
        };
        for k in (0..end).rev().take(20) {
            let i = &before[k];
            if i.op_count() < 2 {
                continue;
            }
            let constant = !matches!(i.op1_kind(), OpKind::Register | OpKind::Memory);
            if i.op0_kind() == OpKind::Memory && i.mnemonic() == M::Cmp && constant && home == Some(place(i)) {
                count = bound(i, k);
                break;
            }
            if i.op0_kind() != OpKind::Register {
                continue;
            }
            let r = full(i.op0_register());
            if i.mnemonic() == M::Cmp && constant {
                let n = bound(i, k);
                if same.contains(&r) {
                    count = n;
                    break;
                }
                others.push((r, n));
            } else if same.contains(&r) && !matches!(i.mnemonic(), M::Cmp | M::Test) {
                match i.mnemonic() {
                    M::Mov | M::Movzx if i.op1_kind() == OpKind::Register => {
                        let from = full(i.op1_register());
                        same.push(from);
                        if let Some(o) = others.iter().find(|o| o.0 == from) {
                            count = o.1;
                            break;
                        }
                    }
                    M::Mov | M::Movzx if i.op1_kind() == OpKind::Memory && home.is_none() => home = Some(place(i)),
                    M::And if constant => {
                        count = (i.immediate(1) as u32).checked_add(1);
                        break;
                    }
                    _ => break,
                }
            }
        }
        let mut targets = self.read_table(at, origin.unwrap_or(at), size, count.filter(|&n| n > 0 && n <= 8192));
        if count.is_none() {
            if let Some(next) = self.leas.values().map(|l| l.1).filter(|&a| a > at).min() {
                targets.truncate((next - at).div_ceil(size) as usize);
            }
        }
        if targets.is_empty() && count.is_none() && abi::by_hand(self.cx.img, self.start.pc) {
            // The first cases may be omitted, with the label before the table.
            let skip = (1..=8).find(|k| !self.read_table(at + k * size, origin.unwrap_or(at), size, Some(1)).is_empty())?;
            targets = self.read_table(at + skip * size, origin.unwrap_or(at), size, None);
            let one = *targets.first()?;
            targets.splice(..0, (0..skip).map(|_| one));
        }
        if targets.is_empty() {
            return None;
        }
        Some(Table { load: load.ip() as u32, add, reg, index, base, at: at.wrapping_sub(if base.is_some() { load.memory_displacement64() as u32 } else { 0 }), targets, guess, also: vec![], apart: false, table: at, origin: if size == 4 { Some(origin.unwrap_or(at)) } else { None } })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Node {
    Entry,
    Reload(usize),
    Body(usize),
    /// Resolves an indirect jump at run time: `true` for unresolved jumps, `false` for the default of
    /// jump tables, kept apart since more registers are live after the former.
    Lookup(bool),
    /// Loads registers that only few targets of a shared jump table read, and optionally materialises
    /// the target address in its register.
    Fetch(u64, Option<(u8, u64)>),
    /// A jump table used in many places, as in interpreters.
    Switch(usize),
}

struct Bail {
    at: usize,
    prefix_defs: u64,
    entry: u32,
    uses_flag: bool,
}

struct Part {
    code: Vec<u8>,
    uses: u64,
    defs: u64,
    state: Flags,
    faults: Vec<Fault>,
    /// Registers known to be nonnull at the end, and those no longer known.
    solid: Solid,
    bail: Option<Bail>,
}

/// A null pointer check.
struct Fault {
    from: usize,
    to: usize,
    set: u64,
    pc: u32,
    at: (u8, i32),
    /// The register, if unchanged since the start of the block.
    reg: Option<u8>,
}

/// Pointers: `yes` are not near 0, `no` may be; others are as before.
#[derive(Clone, Copy, Default)]
struct Solid {
    yes: u32,
    no: u32,
}
impl Solid {
    fn is(&mut self, n: usize, solid: bool) {
        (self.yes, self.no) = (self.yes & !(1 << n), self.no & !(1 << n));
        *(if solid { &mut self.yes } else { &mut self.no }) |= 1 << n;
    }
    fn after(&mut self, i: &Instruction, changed: u32) {
        let was = *self;
        for n in (0..16).filter(|n| changed >> n & 1 != 0) {
            self.is(n, false);
        }
        let to = i.op0_register();
        if i.op0_kind() != OpKind::Register || !to.is_gpr64() {
            return;
        }
        let n = to.number();
        let like = |s: &mut Solid, r: Register, up: bool| {
            if up && r == Register::RSP || up && was.yes >> r.number() & 1 != 0 {
                s.is(n, true);
            } else if up && r == to {
                *s = Solid { yes: s.yes & !(1 << n) | was.yes & 1 << n, no: s.no & !(1 << n) | was.no & 1 << n };
            }
        };
        match i.mnemonic() {
            M::Mov if i.op1_kind() == OpKind::Register => like(self, i.op1_register(), true),
            M::Add if i.op1_kind() != OpKind::Register && i.op1_kind() != OpKind::Memory => like(self, to, (0..1 << 31).contains(&(i.immediate(1) as i64))),
            M::Inc => like(self, to, true),
            M::Lea if i.is_ip_rel_memory_operand() => self.is(n, true),
            M::Lea if i.memory_base().is_gpr64() && i.memory_index() == Register::None => {
                let d = i.memory_displacement64() as i64;
                like(self, i.memory_base(), d >= 0 || i.memory_base() == Register::RSP)
            }
            _ => {}
        }
    }
}

/// Larger functions are split: engines take very long for them, or run out of memory.
const MAX_BLOCKS: usize = 4096;

/// Translates a function, whose table index is `index`. Very large ones are split; further pieces are
/// only entered through the table.
pub fn translate(cx: &Ctx, start: &Start, index: u32) -> Vec<Out> {
    let mut ex = Explorer {
        cx,
        start,
        ins: HashMap::default(),
        leaders: BTreeSet::new(),
        work: vec![],
        leas: BTreeMap::new(),
        tables: HashMap::default(),
        extra: BTreeSet::new(),
        paths: BTreeMap::new(),
    };
    ex.run();
    let lookups = ex.tables.iter().filter(|t| t.1.is_none()).map(|t| *t.0).collect();

    let mut blocks: Vec<Block> = vec![];
    let mut at: HashMap<u32, usize> = HashMap::default();
    let mut calls = false;
    let mut unsupported = vec![];
    for &pc in &ex.leaders {
        let mut b = Block { pc, ins: vec![], term: Term::Away(pc) };
        let mut p = pc;
        while let Some(i) = ex.ins.get(&p) {
            let next = i.next_ip() as u32;
            let t = i.near_branch64() as u32;
            let term = match i.flow_control() {
                _ if i.is_invalid() => Some(Term::Unsupported),
                _ if never(i) => {
                    unsupported.push(*i);
                    Some(Term::Unsupported)
                }
                FlowControl::ConditionalBranch => Some(Term::Cond(*i, t, next)),
                FlowControl::UnconditionalBranch => Some(Term::Jump(t)),
                FlowControl::IndirectBranch => Some(Term::Indirect(*i, ex.tables.get(&p).cloned().flatten())),
                FlowControl::Return => Some(Term::Ret(*i)),
                FlowControl::Call | FlowControl::IndirectCall => {
                    calls = true;
                    let ret = ex.returns_to(next);
                    if i.mnemonic() == M::Syscall {
                        Some(ret.map_or(Term::Last(next), Term::Syscall))
                    } else if i.is_call_near() {
                        Some(Term::Call(*i, Some(t), ret))
                    } else if i.mnemonic() == M::Call {
                        Some(Term::Call(*i, None, ret))
                    } else {
                        Some(Term::Unsupported)
                    }
                }
                FlowControl::Next if i.mnemonic() == M::Hlt => Some(Term::Trap(4)),
                FlowControl::Next => None,
                FlowControl::Interrupt if i.mnemonic() == M::Int3 => Some(Term::Trap(5)),
                FlowControl::Exception => Some(Term::Trap(4)),
                _ => Some(Term::Unsupported),
            };
            if let Some(t) = term {
                b.term = t;
                break;
            }
            b.ins.push(*i);
            p = next;
            if ex.leaders.contains(&p) || !ex.ins.contains_key(&p) {
                b.term = Term::Jump(p);
                break;
            }
        }
        at.insert(pc, blocks.len());
        blocks.push(b);
    }
    let first = Out { instructions: ex.ins.len() as u32, lookups, unsupported, ..Out::default() };
    if blocks.len() <= MAX_BLOCKS {
        return vec![versions(cx, start, index, &ex, blocks, at, calls, first)];
    }

    // ---- too large
    let starts_here: BTreeSet<u32> = start.roots.iter().copied().chain(ex.extra.iter().copied()).filter(|r| ex.ins.contains_key(r)).collect();
    let next_of = |b: &Block| -> Vec<u32> {
        match &b.term {
            Term::Jump(t) => vec![*t],
            Term::Cond(_, a, b) => vec![*a, *b],
            Term::Indirect(_, Some(t)) => t.targets.clone(),
            Term::Call(_, _, Some(r)) | Term::Syscall(r) => vec![*r],
            _ => vec![],
        }
    };
    let effect: Vec<(u32, u32)> = blocks.iter().map(flag_effect).collect();
    let mut live = vec![0u32; blocks.len()];
    let mut changed = true;
    while changed {
        changed = false;
        for (k, b) in blocks.iter().enumerate().rev() {
            let out = next_of(b).iter().filter_map(|t| at.get(t)).fold(0, |a, &t| a | live[t]);
            let v = effect[k].0 | out & !effect[k].1;
            changed |= v != live[k];
            live[k] = v;
        }
    }
    // Flags don't travel between pieces: blocks that share them stay together.
    let mut group: Vec<usize> = (0..blocks.len()).collect();
    fn find(g: &mut [usize], mut x: usize) -> usize {
        while g[x] != x {
            g[x] = g[g[x]];
            x = g[x];
        }
        x
    }
    for (k, b) in blocks.iter().enumerate() {
        for t in next_of(b).iter().filter_map(|t| at.get(t)) {
            if live[*t] != 0 {
                let (a, b) = (find(&mut group, k), find(&mut group, *t));
                group[a.max(b)] = a.min(b);
            }
        }
    }
    let n = blocks.len().div_ceil(MAX_BLOCKS * 3 / 4);
    let size = blocks.len().div_ceil(n);
    let home = at[&start.pc];
    let piece: Vec<usize> = (0..blocks.len()).map(|k| find(&mut group, k) / size).collect();
    let main = piece[home];
    let mut roots: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); n];
    for (k, b) in blocks.iter().enumerate() {
        for t in next_of(b) {
            if at.get(&t).is_some_and(|&t| piece[t] != piece[k]) {
                roots[piece[at[&t]]].insert(t);
            }
        }
    }
    for r in &starts_here {
        roots[piece[at[r]]].insert(*r);
    }
    let mut parts: Vec<(Vec<Block>, HashMap<u32, usize>)> = (0..n).map(|_| Default::default()).collect();
    for (b, &p) in blocks.into_iter().zip(&piece) {
        let (v, at) = &mut parts[p];
        at.insert(b.pc, v.len());
        v.push(b);
    }
    ex.extra.clear();
    let mut first = Some(first);
    let mut outs = vec![];
    for p in std::iter::once(main).chain((0..n).filter(|&p| p != main)) {
        let (blocks, at) = std::mem::take(&mut parts[p]);
        if blocks.is_empty() {
            continue;
        }
        let s = Start { pc: if p == main { start.pc } else { blocks[0].pc }, range: start.range, roots: roots[p].iter().copied().collect() };
        let calls = blocks.iter().any(|b| matches!(b.term, Term::Call(..) | Term::Syscall(_)));
        outs.push(versions(cx, &s, if p == main { index } else { u32::MAX }, &ex, blocks, at, calls, first.take().unwrap_or_default()));
    }
    outs
}

/// Which flags a block reads before writing, and which it always writes.
fn flag_effect(b: &Block) -> (u32, u32) {
    let (mut read, mut written) = (0, 0);
    for i in b.ins.iter().chain(match &b.term {
        Term::Cond(i, ..) => Some(i),
        _ => None,
    }) {
        read |= flags_read(i) & !written;
        written |= flags_written(i);
    }
    (read, written)
}

/// Flags read before they are written. Compiled functions expect none at the start, but hand-written
/// code may, and the start may be misidentified.
pub fn flags_wanted(im: &Image, pc: u32) -> u32 {
    let (mut wanted, mut seen, mut work) = (0, HashSet::default(), vec![(pc, 0)]);
    let mut i = Instruction::default();
    while let Some((mut pc, mut written)) = work.pop() {
        'run: while written != ALL && seen.len() <= 200 {
            if !seen.insert(pc) {
                break;
            }
            let code = im.at(pc);
            if code.is_empty() || !im.is_code(pc) {
                break;
            }
            let mut d = Decoder::with_ip(64, code, pc as u64, DecoderOptions::NONE);
            loop {
                d.decode_out(&mut i);
                im.need(pc, i.next_ip() as u32);
                if !flags_kept(&i) {
                    wanted |= flags_read(&i) & !written;
                    written |= flags_written(&i);
                }
                match i.flow_control() {
                    FlowControl::Next => {
                        pc = i.next_ip() as u32;
                        if written == ALL || !seen.insert(pc) || seen.len() > 200 || !im.is_code(pc) {
                            break 'run;
                        }
                    }
                    FlowControl::UnconditionalBranch => {
                        pc = i.near_branch_target() as u32;
                        continue 'run;
                    }
                    FlowControl::ConditionalBranch => {
                        work.push((i.near_branch_target() as u32, written));
                        pc = i.next_ip() as u32;
                        if written == ALL || !seen.insert(pc) || seen.len() > 200 || !im.is_code(pc) {
                            break 'run;
                        }
                    }
                    _ => break 'run,
                }
            }
        }
    }
    wanted
}

/// Flags that may be read after a return or tail jump. SBCL's functions return the carry, and its
/// arithmetic routines compare for the caller.
fn flags_returned(b: &Block) -> u32 {
    match b.ins.iter().rev().find(|i| flags_written(i) != 0).map(|i| i.mnemonic()) {
        Some(M::Clc | M::Stc) => CF,
        _ => CF | ZF | SF | OF,
    }
}

pub fn sets_rounding(i: &Instruction) -> bool {
    matches!(i.mnemonic(), M::Ldmxcsr | M::Vldmxcsr | M::Fxrstor | M::Fxrstor64 | M::Xrstor | M::Xrstor64)
}

#[allow(clippy::too_many_arguments)]
fn versions(cx: &Ctx, start: &Start, index: u32, ex: &Explorer, mut blocks: Vec<Block>, mut at: HashMap<u32, usize>, calls: bool, first: Out) -> Out {
    // Straight-line code may run into an address nobody jumps to.
    let mut k = 0;
    while k < blocks.len() {
        let ts: Vec<u32> = match &blocks[k].term {
            Term::Jump(t) => vec![*t],
            Term::Cond(_, a, b) => vec![*a, *b],
            Term::Indirect(_, Some(t)) => t.targets.clone(),
            Term::Call(_, _, Some(r)) | Term::Syscall(r) => vec![*r],
            _ => vec![],
        };
        for t in ts {
            at.entry(t).or_insert_with(|| {
                blocks.push(Block { pc: t, ins: vec![], term: Term::Away(t) });
                blocks.len() - 1
            });
        }
        k += 1;
    }
    if !cx.exact {
        return assemble(cx, start, index, ex, &blocks, &at, calls, first, None, Mode::Plain, &[], None);
    }
    if cx.flags {
        if !cx.img.strict && index != u32::MAX {
            let mut raw_fp = 0usize;
            let mut has_loop = false;
            for blk in &blocks {
                raw_fp += blk.ins.iter().filter(|i| crate::sse::is_fast_fp(i)).count();
                if !has_loop {
                    has_loop = match &blk.term {
                        Term::Jump(t) => *t <= blk.pc,
                        Term::Cond(_, a, b) => *a <= blk.pc || *b <= blk.pc,
                        _ => false,
                    };
                }
            }
            if raw_fp >= 12 || (has_loop && raw_fp >= 4) {
                let mut factory = iced_x86::InstructionInfoFactory::new();
                // Split blocks around stores when >= 2 fast FP ops follow, so that those run without
                // inline `fp64` spills.
                let mut idx = 0;
                while idx < blocks.len() && blocks.len() < MAX_BLOCKS {
                    let ins = &blocks[idx].ins;
                    let (prefix_cut, prefix_fp) = crate::sse::fast_prefix(&mut factory, ins);
                    let mut split_at = None;
                    let mut k = if prefix_fp >= 2 { prefix_cut } else { 1 };
                    while k < ins.len() {
                        if crate::sse::safe_before_bail(&mut factory, &ins[k]) {
                            let (_, n_fp) = crate::sse::fast_prefix(&mut factory, &ins[k..]);
                            if n_fp >= 2 {
                                let cut_pc = ins[k].ip() as u32;
                                if !at.contains_key(&cut_pc) {
                                    split_at = Some((k, cut_pc));
                                }
                                break;
                            }
                            while k < ins.len() && crate::sse::safe_before_bail(&mut factory, &ins[k]) {
                                k += 1;
                            }
                            continue;
                        }
                        k += 1;
                    }
                    if let Some((pos, cut_pc)) = split_at {
                        let rest = blocks[idx].ins.split_off(pos);
                        let term = std::mem::replace(&mut blocks[idx].term, Term::Jump(cut_pc));
                        let new_idx = blocks.len();
                        at.insert(cut_pc, new_idx);
                        blocks.push(Block { pc: cut_pc, ins: rest, term });
                    }
                    idx += 1;
                }
                let mut fast: Vec<usize> = vec![];
                let mut total_fast_fp = 0usize;
                for (b, blk) in blocks.iter().enumerate() {
                    if b == 0 {
                        continue;
                    }
                    let (_, n_fp) = crate::sse::fast_prefix(&mut factory, &blk.ins);
                    if n_fp >= 2 {
                        fast.push(b);
                        total_fast_fp += n_fp;
                    }
                }
                if total_fast_fp >= 4 {
                    // Build the `Exact` twin first, so that `fast` blocks are entries of the twin only.
                    let twin = assemble(cx, start, index, ex, &blocks, &at, calls, Out::default(), None, Mode::Exact, &fast, None);
                    let twin_map: HashMap<u32, u32> = twin.entries.iter().enumerate().filter(|(_, &pc)| pc != 0).map(|(k, &pc)| (pc, k as u32)).collect();
                    let mut out = assemble(cx, start, index, ex, &blocks, &at, calls, first, None, Mode::FastFlags, &[], Some(&twin_map));
                    if out.computes {
                        out.twin = Some(Box::new(Out { entries: vec![], unsupported: vec![], ..twin }));
                    }
                    return out;
                }
            }
        }
        return assemble(cx, start, index, ex, &blocks, &at, calls, first, None, Mode::Exact, &[], None);
    }
    let mut out = assemble(cx, start, index, ex, &blocks, &at, calls, first, None, Mode::Plain, &[], None);
    if out.computes {
        let twin = assemble(cx, start, index, ex, &blocks, &at, calls, Out::default(), None, Mode::Exact, &[], None);
        out.twin = Some(Box::new(Out { entries: vec![], unsupported: vec![], ..twin }));
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn assemble(cx: &Ctx, start: &Start, index: u32, ex: &Explorer, blocks: &[Block], at: &HashMap<u32, usize>, calls: bool, mut out: Out, fetch: Option<(HashMap<(usize, Option<u32>), (u64, Option<(u8, u64)>)>, Vec<u64>)>, mode: Mode, fast_blocks: &[usize], twin_entries: Option<&HashMap<u32, u32>>) -> Out {
    let unsupported = out.unsupported.len();
    // Pieces are only entered from the table. Their results still follow the function's signature.
    let own = match cx.funcs.get(&ex.start.pc) {
        Some(f) if index == u32::MAX => Sig { gives: f.1.gives, spare: f.1.spare, ..FAR },
        Some(f) => f.1,
        None => FAR,
    };

    // ---- graph
    let mut entries: Vec<u32> = vec![start.pc];
    let mut entry_no: HashMap<u32, usize> = [(start.pc, 0)].into_iter().collect();
    fn enter(pc: u32, entries: &mut Vec<u32>, no: &mut HashMap<u32, usize>) -> usize {
        *no.entry(pc).or_insert_with(|| {
            entries.push(pc);
            entries.len() - 1
        })
    }
    for &r in start.roots.iter().chain(&ex.extra) {
        if ex.ins.contains_key(&r) {
            enter(r, &mut entries, &mut entry_no);
        }
    }
    let jumped = entries.len();
    let mut lookup = false;
    for b in blocks {
        match &b.term {
            Term::Call(_, _, Some(r)) | Term::Syscall(r) => {
                enter(*r, &mut entries, &mut entry_no);
            }
            Term::Indirect(..) => lookup = true,
            _ => {}
        }
    }
    let mut uses: HashMap<&[u32], (usize, bool)> = HashMap::default();
    for blk in blocks {
        if let Term::Indirect(_, Some(t)) = &blk.term {
            let e = uses.entry(&t.targets).or_default();
            e.0 += 1;
            if !e.1 && t.targets.len() >= 24 {
                e.1 = blocks.iter().any(|x| {
                    x.pc > blk.pc
                        && match &x.term {
                            Term::Jump(d) => *d <= blk.pc,
                            Term::Cond(_, a, b) => *a <= blk.pc || *b <= blk.pc,
                            _ => false,
                        }
                });
            }
        }
    }
    let mut switches: Vec<&[u32]> = uses.into_iter().filter(|(t, (n, looped))| *n > 1 && t.len() > 8 || *looped).map(|x| x.0).collect();
    switches.sort_unstable();
    let shared = |t: &Table| switches.iter().position(|s| *s == &t.targets[..]);
    let build = |entries: &[u32], entry_no: &HashMap<u32, usize>| -> (Graph, Vec<Node>) {
        let mut g = Graph::default();
        let nb = blocks.len();
        let (body, reload, look) = (|b: usize| 1 + b, |k: usize| 1 + nb + k, 1 + nb + entries.len());
        let mut nodes = vec![Node::Entry];
        g.add((0..entries.len()).map(reload).collect(), entries.len() > 1);
        for (i, b) in blocks.iter().enumerate() {
            nodes.push(Node::Body(i));
            let (s, multi) = match &b.term {
                Term::Jump(t) => (vec![body(at[t])], false),
                Term::Cond(_, a, b) => (vec![body(at[a]), body(at[b])], false),
                Term::Call(_, _, Some(r)) | Term::Syscall(r) => (vec![body(at[r])], false),
                Term::Indirect(_, None) => (vec![look + 1], false),
                Term::Indirect(_, Some(t)) if shared(t).is_some() => (vec![look + 2 + shared(t).unwrap()], false),
                Term::Indirect(_, Some(t)) => (t.targets.iter().map(|t| body(at[t])).chain([look]).collect(), true),
                _ => (vec![], false),
            };
            g.add(s, multi);
            g.rank[body(i)] = b.pc;
        }
        for (k, pc) in entries.iter().enumerate() {
            nodes.push(Node::Reload(k));
            g.add(vec![body(at[pc])], false);
            g.rank[reload(k)] = *pc;
        }
        if lookup {
            for real in [false, true] {
                nodes.push(Node::Lookup(real));
                let s = entries[..jumped].iter().map(|pc| body(at[pc])).collect();
                let n = g.add(if jumped > 1 { s } else { vec![] }, true);
                g.rank[n] = u32::MAX;
            }
        }
        for (i, s) in switches.iter().enumerate() {
            nodes.push(Node::Switch(i));
            let n = g.add(s.iter().map(|t| body(at[t])).chain([look]).collect(), true);
            g.rank[n] = u32::MAX;
            g.hub[n] = true;
        }
        for i in 0..switches.len() {
            let mut have: HashMap<Option<u32>, usize> = HashMap::default();
            for k in 0..=switches[i].len() {
                let t = switches[i].get(k).copied();
                let Some(&(m, cref)) = fetch.as_ref().and_then(|f| f.0.get(&(i, t))) else { continue };
                let n = *have.entry(t).or_insert_with(|| {
                    nodes.push(Node::Fetch(m, cref));
                    let n = g.add(vec![t.map_or(look, |t| body(at[&t]))], false);
                    g.rank[n] = t.map_or(u32::MAX, |t| t - 1);
                    n
                });
                g.succ[look + 2 + i][k].to = n;
            }
        }
        // Values of the label variable: entries first, then their blocks in the same order. Others get
        // IDs in `reduce`.
        let ne = entries.len() as u32;
        for (b, blk) in blocks.iter().enumerate() {
            if let Some(&k) = entry_no.get(&blk.pc) {
                g.id[body(b)] = ne + k as u32;
            }
        }
        for k in 0..entries.len() {
            g.id[reload(k)] = k as u32;
        }
        g.ids[0] = (0..ne).collect();
        if lookup && jumped > 1 {
            for l in [look, look + 1] {
                g.ids[l] = (0..jumped as u32).map(|k| ne + k).collect();
            }
        }
        (g, nodes)
    };
    // Loops consume fuel and may yield, so their headers are entry points. Lookups and shared tables
    // count for themselves.
    let (mut g, kinds) = build(&entries, &entry_no);
    for (x, k) in kinds.iter().enumerate() {
        if matches!(k, Node::Lookup(_) | Node::Switch(_)) {
            g.succ[x].clear();
        }
    }
    let cycle = g.cycles();
    let mut ticks: BTreeSet<usize> = BTreeSet::new();
    for b in 0..blocks.len() {
        for e in &g.succ[1 + b] {
            let to = e.to.wrapping_sub(1);
            if to < blocks.len() && cycle[1 + b] != 0 && cycle[1 + b] == cycle[e.to] && g.rank[1 + b] >= g.rank[e.to] {
                ticks.insert(to);
            }
        }
    }
    // Loops without calls count in a local, which is much faster.
    let mut before: Vec<Vec<usize>> = vec![vec![]; g.succ.len()];
    for x in 0..g.succ.len() {
        g.succ[x].iter().for_each(|e| before[e.to].push(x));
    }
    let calling: BTreeSet<usize> = ticks
        .iter()
        .copied()
        .filter(|&b| {
            let h = 1 + b;
            let mut seen = BTreeSet::from([h]);
            let mut work: Vec<usize> = before[h].iter().copied().filter(|&p| cycle[p] == cycle[h] && g.rank[p] >= g.rank[h]).collect();
            while let Some(x) = work.pop() {
                if !seen.insert(x) {
                    continue;
                }
                if seen.len() > 1000 {
                    return true;
                }
                work.extend(before[x].iter().filter(|&&p| cycle[p] == cycle[h]));
            }
            seen.iter().any(|&x| x > blocks.len() || matches!(blocks[x - 1].term, Term::Call(..) | Term::Syscall(_) | Term::Indirect(_, None)))
        })
        .collect();
    // Where the exact version may have to take over.
    let turns: BTreeSet<usize> = blocks.iter().filter(|_| cx.exact).filter_map(|b| b.ins.last().filter(|i| sets_rounding(i))).filter_map(|i| at.get(&(i.next_ip() as u32)).copied()).collect();
    for &b in ticks.iter().chain(&turns).chain(fast_blocks) {
        enter(blocks[b].pc, &mut entries, &mut entry_no);
    }
    for &t in switches.iter().flat_map(|s| s.iter()) {
        enter(t, &mut entries, &mut entry_no);
    }
    let (mut g, nodes) = build(&entries, &entry_no);
    let loop_scc = g.cycles();
    // Edges with dispatch nodes skipped, as these mix unrelated paths.
    let flow: Vec<Vec<usize>> = g.succ.iter().map(|s| s.iter().map(|e| e.to).collect()).collect();
    g.reduce();
    g.nest();

    let n = g.succ.len();
    let order: Vec<usize> = g.rpo.iter().copied().filter(|&x| x < nodes.len()).collect();
    let effect: Vec<(u32, u32)> = blocks.iter().map(flag_effect).collect();
    // Flags that go through memory at calls, returns and tail jumps.
    let odd = cx.img.raw || abi::by_hand(cx.img, start.pc);
    let passed: Vec<Option<u32>> = blocks
        .iter()
        .map(|b| match b.term {
            // Hand-written code returns flags. Go's compiler knows which helpers preserve flags.
            Term::Call(_, Some(t), Some(ret)) if odd || cx.img.strict => match flags_wanted(cx.img, ret) {
                0 if !odd => None,
                f => Some(f | flags_wanted(cx.img, t)),
            },
            Term::Call(_, Some(t), _) if odd => Some(flags_wanted(cx.img, t)),
            Term::Call(..) if odd => Some(0),
            Term::Away(t) if odd => Some(flags_returned(b) | flags_wanted(cx.img, t)),
            Term::Ret(_) if odd => Some(flags_returned(b)),
            Term::Away(t) => Some(flags_wanted(cx.img, t)),
            _ => None,
        })
        .collect();
    let live_in: Vec<u32> = backward(&order, &flow, |x, out, _| match nodes.get(x) {
        Some(Node::Entry | Node::Reload(_)) => 0,
        Some(Node::Body(b)) => effect[*b].0 | passed[*b].unwrap_or(out) & !effect[*b].1,
        _ => out,
    });

    // Calls to other files go through a slot with a predicted value.
    let expected = |i: &Instruction| -> Option<(u32, u32, Sig)> {
        let t = abi::expected(cx.img, i)?;
        let (f, sig) = cx.funcs.get(&t)?;
        Some((t, *f, abi::guessed(sig)))
    };
    // Profiled targets of C ABI calls: address, index and signature.
    let seen: Vec<Vec<(u32, u32, Sig)>> = (0..blocks.len())
        .map(|b| match (&blocks[b].term, cx.seen) {
            (Term::Call(i, None, Some(_)), Some(seen)) if expected(i).is_none() && abi::plain(cx.img, blocks[b].ins.last(), i) => {
                seen.get(&(i.next_ip() as u32)).map_or(vec![], |l| l.iter().filter_map(|t| cx.funcs.get(t).map(|&(f, s)| (*t, f, s))).collect())
            }
            _ => vec![],
        })
        .collect();
    let wanted = |b: usize| seen[b].iter().fold(0, |a, s| a | s.2.args);

    // ---- code for each block, predecessors first
    let mut preds: Vec<Vec<usize>> = vec![vec![]; n];
    for &x in &g.rpo {
        for e in &g.succ[x] {
            preds[e.to].push(x);
        }
    }
    let mut gen = Gen::new(cx.env, &abi::order(own.args).collect::<Vec<_>>());
    gen.img = Some(cx.img);
    gen.plain = mode == Mode::Plain;
    let scalar_init = if cx.img.strict || index == u32::MAX || jumped > 1 {
        0
    } else {
        0xffffu16 & !(own.args >> 16) as u16
    };
    let no_escape = if lookup || odd {
        0
    } else {
        0xff00u16 & !((own.gives | own.spare) >> 16) as u16
    };
    gen.scalar = crate::sse::scalar_f64_mask(cx.img, blocks, &g.rpo, &nodes, &flow, scalar_init, no_escape);
    let lbl = gen.local(I32);
    let fuel = gen.local(I32);
    let next = gen.local(I32);
    let (status, other_rax, other_xmm0) = if calls { (gen.local(I32), gen.local(I64), gen.local(V128)) } else { (0, 0, 0) };
    let jpc = if lookup { gen.local(I32) } else { 0 };
    let loads: HashMap<u32, Table> = ex.tables.values().flatten().flat_map(|t| t.also.iter().chain([&t.load]).map(|&l| (l, t.clone()))).collect();
    let jt = if blocks.iter().any(|b| matches!(b.term, Term::Indirect(_, Some(_)))) { gen.local(I32) } else { 0 };
    let mut factory = iced_x86::InstructionInfoFactory::new();
    // Shared switch table `(table_addr, origin, len, reg)` when all jumps to `switches[i]` agree.
    let mut switch_info: Vec<Option<(u32, Option<u32>, usize, Option<Register>)>> = vec![None; switches.len()];
    let mut switch_ok = vec![true; switches.len()];
    for blk in blocks {
        if let Term::Indirect(_, Some(t)) = &blk.term {
            if let Some(si) = shared(t) {
                let info = (t.table, t.origin, t.targets.len(), t.reg);
                match switch_info[si] {
                    None => switch_info[si] = Some(info),
                    Some(prev) if prev != info => switch_ok[si] = false,
                    _ => {}
                }
            }
        }
    }
    for (si, ok) in switch_ok.into_iter().enumerate() {
        if !ok {
            switch_info[si] = None;
        }
    }
    let has_syscall = blocks.iter().any(|b| matches!(b.term, Term::Syscall(_) | Term::Last(_)));
    let mut bounded_block = vec![false; blocks.len()];
    let mut dead_sync = vec![0u64; blocks.len()];
    let mut switch_elided = vec![false; switches.len()];
    let mut parts: Vec<Option<Part>> = (0..blocks.len()).map(|_| None).collect();
    for &x in &g.rpo {
        let Some(&Node::Body(b)) = nodes.get(x) else { continue };
        gen.c = Code::default();
        gen.uses = 0;
        gen.defs = 0;
        gen.in_mmx = false;
        gen.fast_flags = false;
        gen.used_sums = 0;
        gen.st = [Src::Local; 6];
        // Flags pass directly to a block with a single predecessor.
        if let [p] = preds[x][..] {
            if let Some(Node::Body(p)) = nodes.get(p).filter(|p| !matches!(p, Node::Body(p) if passed[*p].is_some())) {
                gen.st = parts[*p].as_ref().unwrap().state;
            }
        }
        let (mut solid, mut faults) = (Solid::default(), vec![]);
        let block = &blocks[b];
        let succ = &flow[x];
        // Whether this edge is the only way there, so that flags needn't be in their locals.
        let own_way = |k: usize| g.succ[x][k].to == succ[k] && preds[succ[k]].len() == 1;
        let live_out = passed[b].unwrap_or_else(|| succ.iter().fold(0, |a, &s| a | live_in[s]));
        let last = match &block.term {
            Term::Cond(i, ..) => live_out & !flags_written(i) | flags_read(i),
            _ => live_out,
        };
        let mut after = vec![0; block.ins.len()];
        let mut l = last;
        for (k, i) in block.ins.iter().enumerate().rev() {
            after[k] = l;
            l = l & !flags_written(i) | flags_read(i) & if flags_kept(i) { l } else { ALL };
        }
        let twin_entry = if mode == Mode::FastFlags && live_in[x] == 0 && b > 0 {
            twin_entries.and_then(|m| m.get(&block.pc).copied())
        } else {
            None
        };
        let fast_cut = if twin_entry.is_some() {
            let (cut, n_fp) = crate::sse::fast_prefix(&mut factory, &block.ins);
            if n_fp >= 2 { cut } else { 0 }
        } else {
            0
        };
        if fast_cut > 0 {
            gen.fast_flags = true;
        }
        // Omit dead jump-table loads (and the offset `add`/`lea`) on shared switches; `jpc` is only
        // computed on the cold paths.
        let elide: Option<(usize, Option<usize>, Option<usize>, bool, u8)> = if !cx.img.strict && !odd && fast_cut == 0 {
            match &block.term {
                Term::Indirect(jmp, Some(t)) if !t.apart && t.also.is_empty() && !t.targets.is_empty() => {
                    shared(t).zip(fetch.as_ref()).and_then(|(si, (_, dead_sw))| {
                        switch_info[si]?;
                        let (load_idx, add_idx, reg_num) = if t.load == jmp.ip() as u32 {
                            (None, None, 255u8)
                        } else {
                            let reg = t.reg?;
                            let rn = reg.number() as usize;
                            if dead_sw[si] >> rn & 1 == 0 {
                                return None;
                            }
                            let li = block.ins.iter().position(|ins| ins.ip() as u32 == t.load)?;
                            if block.ins[li].op0_kind() != OpKind::Register || full(block.ins[li].op0_register()) != reg {
                                return None;
                            }
                            let ai = match t.add {
                                Some(apc) => {
                                    let ai = block.ins.iter().position(|ins| ins.ip() as u32 == apc)?;
                                    if ai <= li || block.ins[ai].mnemonic() == M::Add && after[ai] != 0 {
                                        return None;
                                    }
                                    Some(ai)
                                }
                                None => None,
                            };
                            for (k, ins) in block.ins.iter().enumerate().skip(li + 1) {
                                if Some(k) == ai {
                                    continue;
                                }
                                for u in factory.info(ins).used_registers() {
                                    let fr = full(u.register());
                                    if fr == reg {
                                        return None;
                                    }
                                    if matches!(u.access(), iced_x86::OpAccess::Write | iced_x86::OpAccess::CondWrite | iced_x86::OpAccess::ReadWrite | iced_x86::OpAccess::ReadCondWrite)
                                        && (fr == t.index || Some(fr) == t.base)
                                    {
                                        return None;
                                    }
                                }
                            }
                            (Some(li), ai, rn as u8)
                        };
                        let scan_end = load_idx.unwrap_or(block.ins.len());
                        let bounded = t.base.is_none()
                            && block.ins[..scan_end].iter().rev().find_map(|ins| {
                                let writes = |u: &iced_x86::UsedRegister| full(u.register()) == t.index && !matches!(u.access(), iced_x86::OpAccess::Read | iced_x86::OpAccess::CondRead | iced_x86::OpAccess::NoMemAccess | iced_x86::OpAccess::None);
                                if !factory.info(ins).used_registers().iter().any(writes) {
                                    return None;
                                }
                                // Implicit writes don't count, and 8 and 16-bit writes keep the upper
                                // bits.
                                let all = ins.op0_kind() == OpKind::Register && full(ins.op0_register()) == t.index && ins.op0_register().size() >= 4;
                                let ok = all && match ins.mnemonic() {
                                    M::Movzx => {
                                        t.targets.len() >= 256
                                            && (ins.op1_kind() == OpKind::Register && ins.op1_register().size() == 1
                                                || ins.op1_kind() == OpKind::Memory && ins.memory_size().size() == 1)
                                    }
                                    M::And if !matches!(ins.op1_kind(), OpKind::Register | OpKind::Memory) => {
                                        (ins.immediate(1) as u64) < t.targets.len() as u64
                                    }
                                    _ => false,
                                };
                                Some(ok)
                            }).unwrap_or(false);
                        Some((si, load_idx, add_idx, bounded, reg_num))
                    })
                }
                _ => None,
            }
        } else {
            None
        };
        if let Some((si, _, _, bounded, reg_num)) = elide {
            switch_elided[si] = true;
            bounded_block[b] = bounded;
            if reg_num == 0 && !has_syscall {
                dead_sync[b] = RAX;
            }
        }
        let mut bail = None;
        for (k, i) in block.ins.iter().enumerate() {
            if k == fast_cut && fast_cut > 0 {
                gen.fast_flags = false;
                if gen.used_sums != 0 {
                    let prefix_defs = gen.defs;
                    gen.emit_bail_cond();
                    bail = Some(Bail {
                        at: gen.c.b.len(),
                        prefix_defs,
                        entry: twin_entry.unwrap(),
                        uses_flag: gen.used_sums & crate::sse::BAIL_BIT != 0,
                    });
                }
            }
            gen.live = after[k];
            if let Some(t) = loads.get(&(i.ip() as u32)) {
                index_of(&mut gen, t, jt);
            }
            if elide.is_some_and(|(_, li, ai, _, _)| li == Some(k) || ai == Some(k)) {
                continue;
            }
            if cx.img.nulls {
                near_zero(&mut gen, i, &mut solid, &mut faults);
            }
            gen.changed = 0;
            if !instruction(&mut gen, i) {
                out.unsupported.push(*i);
                gen.c.i32c(i.ip() as i32).call(cx.env.unsupported);
            }
            gen.end_instr();
            solid.after(i, gen.changed as u32);
        }
        if fast_cut > 0 && fast_cut == block.ins.len() {
            gen.fast_flags = false;
            if gen.used_sums != 0 {
                let prefix_defs = gen.defs;
                gen.emit_bail_cond();
                bail = Some(Bail {
                    at: gen.c.b.len(),
                    prefix_defs,
                    entry: twin_entry.unwrap(),
                    uses_flag: gen.used_sums & crate::sse::BAIL_BIT != 0,
                });
            }
        }
        gen.fast_flags = false;
        gen.mm_drop();
        gen.live = live_out;
        // Flags needed in their locals: those of blocks with several predecessors.
        let ordinary = matches!(block.term, Term::Call(..)) && passed[b].is_none();
        let joined = if ordinary { Some(0) } else { passed[b] }.unwrap_or_else(|| (0..succ.len()).filter(|&k| !own_way(k) || !matches!(nodes[succ[k]], Node::Body(_))).fold(0, |a, k| a | live_in[succ[k]]));

        match &block.term {
            Term::Cond(i, ..) => {
                match i.mnemonic() {
                    M::Jrcxz | M::Jecxz => {
                        gen.settle(joined);
                        gen.get(1, if i.mnemonic() == M::Jrcxz { 64 } else { 32 }, false);
                        gen.cmp(if i.mnemonic() == M::Jrcxz { 64 } else { 32 }, I32_EQZ);
                    }
                    M::Loop | M::Loope | M::Loopne => {
                        gen.settle(joined);
                        gen.rget(1);
                        gen.c.i64c(1).op(I64_SUB);
                        gen.rset(1);
                        gen.rget(1);
                        gen.c.op(I64_EQZ).op(I32_EQZ);
                        if i.mnemonic() != M::Loop {
                            gen.flag(ZF);
                            if i.mnemonic() == M::Loopne {
                                gen.c.op(I32_EQZ);
                            }
                            gen.c.op(I32_AND);
                        }
                    }
                    _ => {
                        gen.settle(joined);
                        gen.cond(i.condition_code());
                    }
                }
            }
            Term::Jump(_) => gen.settle(joined),
            Term::Call(i, None, _) => {
                gen.settle(joined);
                if i.op0_kind() == OpKind::Memory {
                    if cx.img.nulls {
                        near_zero(&mut gen, i, &mut solid, &mut faults);
                    }
                    let o = gen.ea(i);
                    gen.c.mem(I32_LOAD, o);
                } else {
                    gen.get(i.op0_register().number() as u8, 32, false);
                }
                gen.c.set(next);
                // Calls to unknown addresses do it on their way.
                if expected(i).is_some() || !seen[b].is_empty() {
                    push_return(&mut gen, i.next_ip() as u32);
                }
            }
            Term::Call(i, Some(_), _) => {
                gen.settle(joined);
                push_return(&mut gen, i.next_ip() as u32)
            }
            Term::Away(_) => gen.settle(joined),
            Term::Ret(_) => {
                gen.settle(joined);
                gen.rget(4);
                gen.c.op(I32_WRAP).mem(I32_LOAD, 0).set(next);
            }
            Term::Indirect(i, t) => {
                gen.settle(joined);
                if t.as_ref().is_some_and(|t| t.load == i.ip() as u32) {
                    index_of(&mut gen, t.as_ref().unwrap(), jt);
                }
                if let Some((_, load_idx, add_idx, bounded, _)) = elide {
                    if !bounded {
                        let t = t.as_ref().unwrap();
                        gen.c.get(jt).i32c(t.targets.len() as i32).op(I32_GE_U).if_();
                        if let Some(li) = load_idx {
                            instruction(&mut gen, &block.ins[li]);
                            gen.end_instr();
                        }
                        if let Some(ai) = add_idx {
                            instruction(&mut gen, &block.ins[ai]);
                            gen.end_instr();
                        }
                        if i.op0_kind() == OpKind::Memory {
                            let o = gen.ea(i);
                            gen.c.mem(I32_LOAD, o);
                        } else {
                            gen.get(i.op0_register().number() as u8, 32, false);
                        }
                        gen.c.set(jpc);
                        if dead_sync[b] != 0 {
                            let l = gen.reg_local(0);
                            gen.c.i32c(0).get(l).mem(I64_STORE, cx.env.cpu);
                        }
                        gen.c.end();
                    }
                } else {
                    if i.op0_kind() == OpKind::Memory {
                        if cx.img.nulls {
                            near_zero(&mut gen, i, &mut solid, &mut faults);
                        }
                        let o = gen.ea(i);
                        gen.c.mem(I32_LOAD, o);
                    } else {
                        gen.get(i.op0_register().number() as u8, 32, false);
                    }
                    gen.c.set(jpc);
                    if let Some(t) = t.as_ref().filter(|t| t.apart || !block.ins.iter().any(|i| i.ip() as u32 == t.load) && t.load != i.ip() as u32) {
                        // Reached another way: check that the table has this address there.
                        let size = if t.origin.is_some() { 4 } else { 8 };
                        let at = t.table;
                        gen.c.get(jt).i32c(t.targets.len() as i32).op(I32_LT_U).if_();
                        gen.c.i32c(at as i32).get(jt).i32c(size).op(I32_MUL).op(I32_ADD).mem(I32_LOAD, 0);
                        if let Some(o) = t.origin {
                            gen.c.i32c(o as i32).op(I32_ADD);
                        }
                        gen.c.get(jpc).op(I32_NE).if_().i32c(-1).set(jt).end().end();
                    }
                }
            }
            _ => {}
        }
        match block.term {
            Term::Call(..) if !cx.img.strict => [0, 1, 2, 6, 7, 8, 9, 10, 11].map(|n| solid.is(n, false)).len(),
            Term::Cond(..) | Term::Jump(_) => 0,
            _ => (0..16).map(|n| solid.is(n, false)).count(),
        };
        gen.end_block((0..succ.len()).filter(|&k| live_in[succ[k]] != 0 && own_way(k) && passed[b].is_none()).count() as u32);
        if let [p] = preds[x][..] {
            if let Some(Node::Body(p)) = nodes.get(p) {
                if live_in[x] != 0 && passed[*p].is_none() {
                    let st = parts[*p].as_ref().unwrap().state;
                    gen.release(&st);
                }
            }
        }
        parts[b] = Some(Part { code: gen.c.take(), uses: gen.uses, defs: gen.defs, state: gen.st, faults, solid, bail });
    }

    // ---- omit null checks that were done on every path
    if parts.iter().flatten().any(|p| p.faults.iter().any(|f| f.reg.is_some())) {
        let mut good = vec![0xffffu32; n];
        let mut changed = true;
        while changed {
            changed = false;
            for &x in &g.rpo {
                let v = match nodes.get(x) {
                    Some(Node::Entry | Node::Reload(_)) => 0,
                    _ => preds[x].iter().fold(0xffff, |a, &p| {
                        a & match nodes.get(p) {
                            Some(Node::Body(b)) => {
                                let s = parts[*b].as_ref().unwrap().solid;
                                good[p] & !s.no | s.yes
                            }
                            _ => good[p],
                        }
                    }),
                };
                changed |= v != good[x];
                good[x] = v;
            }
        }
        for &x in &g.rpo {
            if let Some(&Node::Body(b)) = nodes.get(x) {
                let p = parts[b].as_mut().unwrap();
                p.faults.iter_mut().filter(|f| f.reg.is_some_and(|n| good[x] >> n & 1 != 0)).for_each(|f| f.pc = 0);
            }
        }
    }

    // ---- which registers are live, dirty (forwards) and needed (backwards)
    let part = |x: usize| match nodes.get(x) {
        Some(Node::Body(b)) => parts[*b].as_ref(),
        _ => None,
    };
    let body_of = |pc: &u32| 1 + at[pc];
    let guess = |b: usize| match &blocks[b].term {
        Term::Call(i, None, _) => expected(i),
        Term::Indirect(i, None) => expected(i).filter(|e| e.1 >= cx.apart),
        _ => None,
    };
    let callee = |b: usize| -> Option<(u32, Sig)> {
        match &blocks[b].term {
            Term::Call(_, Some(t), _) => cx.funcs.get(t).copied(),
            Term::Away(t) => cx.funcs.get(t).copied().filter(|f| f.0 >= cx.apart),
            _ => guess(b).map(|g| (g.1, g.2)),
        }
    };
    let strict = cx.img.strict;
    // How registers are passed where a block calls or tail-jumps.
    let deals: Vec<Option<Deal>> = (0..blocks.len())
        .map(|b| match &blocks[b].term {
            Term::Call(i, t, r) => {
                let plain = r.is_some() && abi::plain(cx.img, blocks[b].ins.last(), i);
                let far = || Some(cx.funcs.known?.get(&(*t)?)?.far());
                let several = (!seen[b].is_empty()).then(|| abi::guessed(&Sig { args: wanted(b), ..abi::FAR }));
                let mut d = Deal::call(cx.img, callee(b).map(|c| c.1).or_else(far).or(several).as_ref(), plain);
                // `far` takes `rsp` and `rdi` as parameters, stores `rsp - 8` to `CPU.rsp` and passes
                // `rdi` on.
                if !strict {
                    d.args |= RSP;
                    d.shown &= !RSP;
                }
                if callee(b).is_none() || guess(b).is_some() {
                    d.args |= RDI;
                    if !strict && callee(b).is_none() && seen[b].is_empty() && plain {
                        d.shown &= !RDI;
                    }
                }
                Some(d)
            }
            Term::Away(_) => {
                let to = callee(b);
                let d = Deal::call(cx.img, to.as_ref().map(|c| &c.1), false);
                // Results that the callee passes on for its caller.
                let theirs = to.map_or(0, |c| d.args & (c.1.gives | c.1.spare));
                // Our caller's expectations apply to the tail callee too, even if interrupted. An
                // unknown target may be another piece of this function.
                Some(Deal { shown: if to.is_none() { !0 } else { d.shown | (own.gives | own.spare) & !theirs | KEPT }, ..d })
            }
            Term::Syscall(_) => Some(Deal { args: 0, shown: 0xffff, through: !0, stay: !RAX, rets: 0, back: !0 }),
            Term::Ret(_) => {
                // `push address; ret` is a jump with unknown register use.
                let last = blocks[b].ins.iter().rev().find(|i| matches!(i.mnemonic(), M::Push | M::Pop));
                let jump = last.is_some_and(|i| i.mnemonic() == M::Push);
                let args = RSP | own.rets;
                Some(Deal { args, shown: if strict || jump { !0 } else { RETURN_REGS | own.gives | own.spare } & !args, through: 0, stay: 0, rets: 0, back: 0 })
            }
            Term::Trap(_) | Term::Last(_) | Term::Unsupported => Some(Deal { args: 0, shown: !0, through: 0, stay: 0, rets: 0, back: 0 }),
            Term::Jump(_) | Term::Cond(..) | Term::Indirect(..) => None,
        })
        .collect();
    // Registers that must be in memory there.
    let shown = |live: &[u64], b: usize| -> u64 {
        let after = match &blocks[b].term {
            Term::Call(_, _, Some(r)) | Term::Syscall(r) => live[body_of(r)],
            _ => 0,
        };
        deals[b].map_or(0, |d| d.shown | after & d.through)
    };
    // An unresolved jump is a tail call or leads to one of the entries. A target missing from a table
    // is treated like the others.
    let cases: Vec<usize> = blocks.iter().filter_map(|b| if let Term::Indirect(_, Some(t)) = &b.term { Some(&t.targets) } else { None }).flatten().map(|t| 1 + at[t]).collect::<BTreeSet<_>>().into_iter().collect();
    let live: Vec<u64> = backward(&order, &flow, |x, out, now| match nodes.get(x) {
        Some(Node::Body(b)) => {
            let p = part(x).unwrap();
            p.uses | deals[*b].map_or(out, |d| shown(now, *b) | d.args | out & d.stay) & !p.defs
        }
        Some(Node::Lookup(false)) => cases.iter().fold(out, |a, &t| a | now[t]) | if strict { !0 } else { KEPT | RSP },
        Some(Node::Lookup(true)) => out | if strict || odd { !0 } else { KEPT | RSP | ANY },
        _ => out,
    });
    // Registers read in this function, not only by possible callees. Others are flushed once before a
    // shared jump table instead of at every call behind it.
    let guessed = |b: usize| guess(b).map_or(0, |g| g.2.args);
    let direct: Vec<u64> = backward(&order, &flow, |x, out, _| match nodes.get(x) {
        Some(Node::Body(b)) => {
            let p = part(x).unwrap();
            p.uses | deals[*b].map_or_else(|| out | guessed(*b), |d| d.args | out & d.stay) & !p.defs
        }
        Some(Node::Fetch(m, cref)) => out & !(m | cref.map_or(0, |(r, _)| 1u64 << r)),
        Some(Node::Switch(_)) if fetch.is_none() => 0,
        _ => out,
    });
    if fetch.is_none() && !switches.is_empty() {
        let places: Vec<&Vec<usize>> = (0..switches.len()).map(|i| &flow[nodes.iter().position(|n| *n == Node::Switch(i)).unwrap()]).collect();
        let mut rare = !RSP;
        for p in &places {
            let cases: BTreeSet<usize> = p[..p.len() - 1].iter().copied().collect();
            for r in 0..48 {
                if cases.iter().filter(|&&c| direct[c] >> r & 1 != 0).count() > cases.len() / 8 {
                    rare &= !(1 << r);
                }
            }
        }
        // Also find registers needed inside a switch case only because of a dirty merge or loop tick.
        // Without a `Fetch` node they stay live across the whole dispatch loop.
        let flushed1: Vec<u64> = (0..blocks.len())
            .map(|b| match &blocks[b].term {
                Term::Indirect(_, Some(t)) if shared(t).is_some() => rare,
                _ => 0,
            })
            .collect();
        let dirty1: Vec<u64> = forward(&order, &flow, &live, |x, now| match nodes.get(x) {
            Some(Node::Entry | Node::Reload(0)) => own.args,
            Some(Node::Reload(_)) => 0,
            Some(Node::Body(b)) => {
                let d = now | part(x).unwrap().defs;
                deals[*b].map_or_else(|| d & !flushed1[*b], |e| d & e.stay & !shown(&live, *b) | e.rets)
            }
            _ => now,
        });
        let need1: Vec<u64> = backward(&order, &flow, |x, out, _| match nodes.get(x) {
            Some(Node::Entry | Node::Reload(_) | Node::Switch(_)) => 0,
            Some(Node::Body(b)) => {
                let (p, dirty) = (part(x).unwrap(), dirty1[x]);
                let o = deals[*b].map_or_else(|| out | guessed(*b), |d| shown(&live, *b) & dirty | d.args | out & d.stay);
                p.uses | (o | dirty & flushed1[*b]) & !p.defs | if ticks.contains(b) || turns.contains(b) || p.bail.is_some() { dirty } else if !p.faults.is_empty() { dirty & RSP } else { 0 }
            }
            Some(Node::Lookup(_)) => out | dirty1[x],
            _ => out,
        });
        // Only registers that stay sparse across the switch cases: avoids dead `xmm` reloads without
        // adding `Fetch` nodes for dense GPRs.
        let mut leak = rare;
        for p in &places {
            let cases: BTreeSet<usize> = p[..p.len() - 1].iter().copied().collect();
            for r in 0..48 {
                if leak >> r & 1 != 0 && cases.iter().filter(|&&c| (direct[c] | need1[c]) >> r & 1 != 0).count() > cases.len() / 8 {
                    leak &= !(1 << r);
                }
            }
        }
        let mut found = HashMap::default();
        let mut dead_sw = Vec::with_capacity(switches.len());
        for (i, p) in places.iter().enumerate() {
            let sw_reg = switch_info[i].and_then(|(_, _, _, r)| r).filter(|r| !cx.img.strict && !odd && rare >> r.number() & 1 != 0);
            let names = switches[i].iter().map(|&t| Some(t)).chain([None]);
            for (t, &x) in names.zip(p.iter()) {
                let mut m = direct[x] & rare | need1[x] & leak;
                let cref = sw_reg.zip(t).and_then(|(r, target)| {
                    let rn = r.number() as u8;
                    if m >> rn & 1 != 0 {
                        m &= !(1u64 << rn);
                        Some((rn, target as u64))
                    } else {
                        None
                    }
                });
                if m != 0 || cref.is_some() {
                    found.insert((i, t), (m, cref));
                }
            }
            let mut dead = !p[..p.len() - 1].iter().fold(0u64, |a, &x| a | direct[x]);
            if let Some(r) = sw_reg {
                dead |= 1u64 << r.number();
            }
            dead_sw.push(dead);
        }
        out.unsupported.truncate(unsupported);
        return assemble(cx, start, index, ex, blocks, at, calls, out, Some((found, dead_sw)), mode, fast_blocks, twin_entries);
    }
    let mut flushed_of: Vec<u64> = if switches.is_empty() {
        vec![0; blocks.len()]
    } else {
        (0..blocks.len())
            .map(|b| match &blocks[b].term {
                Term::Indirect(_, Some(t)) if shared(t).is_some() => {
                    let sw = flow[1 + b][0];
                    flow[sw].iter().fold(!direct[sw], |a, &t| if let Some(Node::Fetch(m, cref)) = nodes.get(t) { a | m | cref.map_or(0, |(r, _)| 1u64 << r) } else { a })
                }
                _ => 0,
            })
            .collect()
    };
    // Flush loop-invariant registers once on loop entry instead of at every call or switch inside.
    if !strict {
        let max_c = loop_scc.iter().copied().max().unwrap_or(0) as usize;
        if max_c > 0 {
            let mut ldefs = vec![0u64; max_c + 1];
            let mut lflush = vec![0u64; max_c + 1];
            for b in 0..blocks.len() {
                let c = loop_scc[1 + b] as usize;
                if c != 0 {
                    if let Some(p) = parts[b].as_ref() {
                        ldefs[c] |= p.defs;
                    }
                    if let Some(d) = deals[b] {
                        ldefs[c] |= d.rets;
                        lflush[c] |= shown(&live, b);
                    } else {
                        lflush[c] |= flushed_of[b];
                    }
                }
            }
            for b in 0..blocks.len() {
                if deals[b].is_some() {
                    continue;
                }
                let cb = loop_scc[1 + b];
                let mut h = 0u64;
                for &to in &flow[1 + b] {
                    let ct = loop_scc.get(to).copied().unwrap_or(0);
                    if ct != 0 && ct != cb {
                        h |= lflush[ct as usize] & !ldefs[ct as usize] & live[to];
                    }
                }
                flushed_of[b] |= h;
            }
        }
    }
    let dirty_in: Vec<u64> = forward(&order, &flow, &live, |x, now| match nodes.get(x) {
        Some(Node::Entry | Node::Reload(0)) => own.args,
        Some(Node::Reload(_)) => 0,
        Some(Node::Body(b)) => {
            let d = now | part(x).unwrap().defs;
            deals[*b].map_or_else(|| d & !flushed_of[*b], |e| d & e.stay & !shown(&live, *b) | e.rets)
        }
        _ => now,
    });
    let need_in: Vec<u64> = backward(&order, &flow, |x, out, _| match nodes.get(x) {
        Some(Node::Entry | Node::Reload(_)) => 0,
        Some(Node::Body(b)) => {
            let (p, dirty) = (part(x).unwrap(), dirty_in[x]);
            let o = deals[*b].map_or_else(|| out | guessed(*b), |d| shown(&live, *b) & dirty | d.args | out & d.stay);
            p.uses | (o | dirty & flushed_of[*b]) & !p.defs | if ticks.contains(b) || turns.contains(b) || p.bail.is_some() { dirty } else if !p.faults.is_empty() { dirty & RSP } else { 0 }
        }
        Some(Node::Lookup(_) | Node::Switch(_)) => out | dirty_in[x],
        Some(Node::Fetch(m, cref)) => out & !(m | cref.map_or(0, |(r, _)| 1u64 << r)),
        None => out,
    });

    // Which registers are valid at an entry. Return-only entries have results and callee-saved ones.
    let given: Vec<u64> = {
        let (mut only, mut other) = (HashSet::default(), HashSet::default());
        for (b, block) in blocks.iter().enumerate() {
            match &block.term {
                Term::Call(_, _, Some(r)) if deals[b].is_some_and(|d| d.back == RETURN_REGS) => only.insert(*r),
                Term::Call(_, _, Some(r)) | Term::Syscall(r) => other.insert(*r),
                _ => false,
            };
        }
        other.extend(ticks.iter().chain(&turns).chain(fast_blocks).map(|&b| blocks[b].pc));
        other.extend(switches.iter().flat_map(|s| s.iter()));
        other.extend(&entries[..jumped.max(1)]);
        entries.iter().map(|pc| if only.contains(pc) && !other.contains(pc) { RETURN_REGS } else { !0 }).collect()
    };

    // ---- stack pointer relative to the function's start, where known
    let piece = index == u32::MAX;
    let mut heights: Vec<Option<Height>> = vec![None; n];
    let mut work: Vec<(usize, Height)> = nodes.iter().enumerate().filter(|(_, k)| matches!(k, Node::Reload(0))).map(|(x, _)| (x, Height { sp: Some(0), bp: None })).collect();
    while let Some((x, h)) = work.pop() {
        let h = match heights[x] {
            Some(old) => Height { sp: old.sp.filter(|_| old.sp == h.sp), bp: old.bp.filter(|_| old.bp == h.bp) },
            None => h,
        };
        if heights[x] == Some(h) {
            continue;
        }
        heights[x] = Some(h);
        let h = match nodes.get(x) {
            Some(Node::Body(b)) => {
                let h = blocks[*b].ins.iter().fold(h, Height::after);
                Height { bp: h.bp.filter(|_| deals[*b].is_none_or(|d| d.stay >> 5 & 1 != 0)), ..h }
            }
            _ => h,
        };
        work.extend(flow[x].iter().map(|&t| (t, h)));
    }
    let even: Vec<bool> = (0..blocks.len()).map(|b| heights[1 + b].is_none_or(|h| blocks[b].ins.iter().fold(h, Height::after).sp == Some(0))).collect();
    let level = blocks.iter().enumerate().any(|(b, block)| match &block.term {
        Term::Ret(_) | Term::Away(_) => !even[b],
        Term::Indirect(_, None) => true,
        _ => false,
    });
    let level = (level && !piece).then(|| gen.local(I64));
    // Whether the stack is as at the start: required for tail calls. Resumed functions don't know.
    let resumed = entries.len() > 1;
    let balanced = |c: &mut Code, gen: &mut Gen, b: usize| match level {
        _ if piece => {
            c.i32c(0);
        }
        Some(l) if !even.get(b).copied().unwrap_or(false) => {
            let sp = gen.reg_local(4);
            c.get(sp).get(l).op(I64_EQ);
        }
        _ if resumed => {
            c.get(0).op(I32_EQZ);
        }
        _ => {
            c.i32c(1);
        }
    };

    let cpu = cx.env.cpu;
    let change = cx.exact && mode != Mode::Exact && gen.fp;
    let mut save_loc = [NO; 48];
    let mut get_save = |gen: &mut Gen, r: usize| -> u32 {
        if save_loc[r] == NO {
            let ty = if r < 16 {
                I64
            } else if r < 32 && gen.is_scalar(r - 16) {
                crate::wasm::F64
            } else {
                V128
            };
            save_loc[r] = gen.local(ty);
        }
        save_loc[r]
    };
    out.computes = gen.fp;
    let sync = |c: &mut Code, gen: &mut Gen, mut m: u64| {
        m &= (1u64 << 48) - 1;
        while m != 0 {
            let r = m.trailing_zeros() as usize;
            m &= m - 1;
            let l = gen.reg_local(r);
            if r < 16 {
                c.i32c(0).get(l).mem(I64_STORE, cpu + cpu::GPR + 8 * r as u32);
            } else if r < 32 && gen.is_scalar(r - 16) {
                let off = cpu + cpu::XMM + 16 * (r as u32 - 16);
                c.i32c(0).get(l).mem(F64_STORE, off).i32c(0).i64c(0).mem(I64_STORE, off + 8);
            } else {
                c.i32c(0).get(l).vmem(v::STORE, cpu + cpu::XMM + 16 * (r as u32 - 16));
            }
        }
    };
    // The same for flags; needed by loops with add-with-carry chains.
    let sync_flags = |c: &mut Code, gen: &mut Gen, m: u32| {
        let mut n = 0;
        for f in FLAGS.iter().filter(|&f| m & f != 0) {
            let l = gen.flag_local(*f);
            if n == 0 {
                c.i32c(0);
            }
            c.get(l);
            let s = f.trailing_zeros() as i32;
            if s != 0 {
                c.i32c(s).op(I32_SHL);
            }
            if n > 0 {
                c.op(I32_OR);
            }
            n += 1;
        }
        if n > 0 {
            c.mem(I32_STORE, cpu + EFLAGS);
        }
    };
    let load = |c: &mut Code, gen: &mut Gen, mut m: u64| {
        m &= (1u64 << 48) - 1;
        while m != 0 {
            let r = m.trailing_zeros() as usize;
            m &= m - 1;
            let l = gen.reg_local(r);
            c.i32c(0);
            if r < 16 {
                c.mem(I64_LOAD, cpu + cpu::GPR + 8 * r as u32);
            } else if r < 32 && gen.is_scalar(r - 16) {
                c.mem(F64_LOAD, cpu + cpu::XMM + 16 * (r as u32 - 16));
            } else {
                c.vmem(v::LOAD, cpu + cpu::XMM + 16 * (r as u32 - 16));
            }
            c.set(l);
        }
    };
    let load_flags = |c: &mut Code, gen: &mut Gen, m: u32| {
        if m == 0 {
            return;
        }
        let mut count = 0;
        for f in FLAGS.iter().filter(|&f| m & f != 0) {
            let _ = f;
            count += 1;
        }
        if count == 1 {
            let f = *FLAGS.iter().find(|&f| m & f != 0).unwrap();
            let l = gen.flag_local(f);
            c.i32c(0).mem(I32_LOAD, cpu + EFLAGS);
            let s = f.trailing_zeros() as i32;
            if s != 0 {
                c.i32c(s).op(I32_SHR_U);
            }
            c.i32c(1).op(I32_AND).set(l);
            return;
        }
        let tmp = gen.tmp(I32);
        c.i32c(0).mem(I32_LOAD, cpu + EFLAGS).set(tmp);
        for f in FLAGS.iter().filter(|&f| m & f != 0) {
            let l = gen.flag_local(*f);
            c.get(tmp);
            let s = f.trailing_zeros() as i32;
            if s != 0 {
                c.i32c(s).op(I32_SHR_U);
            }
            c.i32c(1).op(I32_AND).set(l);
        }
        gen.end_instr();
    };
    // The same in less code, for cold paths.
    let several = |m: u64| [(m & 0xffff, false), (m >> 16 & 0xffff, true)].into_iter().filter(|x| x.0 != 0);
    let upper = |m: u64| m >> 32 << 32;
    let put_away = |c: &mut Code, gen: &mut Gen, m: u64| {
        sync(c, gen, upper(m));
        for (mut part, vectors) in several(m) {
            let shift = 16 * vectors as u32;
            if vectors && gen.scalar != 0 {
                let sc = part & gen.scalar as u64;
                if sc != 0 {
                    sync(c, gen, sc << 16);
                    part &= !sc;
                    if part == 0 {
                        continue;
                    }
                }
            }
            if cx.env.several == 0 || part.count_ones() < 2 {
                sync(c, gen, part << shift);
                continue;
            }
            c.i32c(part as i32);
            for r in (0..16).filter(|r| part >> r & 1 != 0) {
                let l = gen.reg_local(r + shift as usize);
                c.get(l);
            }
            c.call(cx.env.several + crate::link::several(part.count_ones(), vectors, false));
        }
    };
    let fetch_back = |c: &mut Code, gen: &mut Gen, m: u64| {
        load(c, gen, upper(m));
        for (mut part, vectors) in several(m) {
            let shift = 16 * vectors as u32;
            if vectors && gen.scalar != 0 {
                let sc = part & gen.scalar as u64;
                if sc != 0 {
                    load(c, gen, sc << 16);
                    part &= !sc;
                    if part == 0 {
                        continue;
                    }
                }
            }
            if cx.env.several == 0 || part.count_ones() < 2 {
                load(c, gen, part << shift);
                continue;
            }
            c.i32c(part as i32).call(cx.env.several + crate::link::several(part.count_ones(), vectors, true));
            for r in (0..16).rev().filter(|r| part >> r & 1 != 0) {
                let l = gen.reg_local(r + shift as usize);
                c.set(l);
            }
        }
    };
    let mut pause: HashMap<usize, Exit> = HashMap::default();
    for &b in ticks.difference(&calling) {
        let mut c = Code::default();
        put_away(&mut c, &mut gen, dirty_in[1 + b]);
        sync_flags(&mut c, &mut gen, live_in[1 + b]);
        c.get(next).leave(cx.env.rest, cx.apart);
        pause.insert(1 + b, Exit { pc: Some(blocks[b].pc), at: None, code: c.b });
    }
    // Jump tables lead to a loop's header without a place to count.
    let mut counted: HashMap<usize, Exit> = HashMap::default();
    for (&h, c) in &pause {
        let ways: Vec<usize> = preds[h].iter().copied().filter(|&p| g.rank[p] >= g.rank[h]).collect();
        let table = |p: usize| g.multi[p] && !g.dispatch[p];
        let through = preds[h].iter().filter(|&&p| g.dispatch[p]).any(|&d| preds[d].iter().any(|&p| table(p)));
        if !through && !ways.iter().any(|&p| table(p)) && ways.len() <= 4 {
            counted.insert(h, c.clone());
        }
    }
    let weight: u32 = 96 + gen.ty.iter().map(|&t| if t == crate::wasm::V128 { 16 } else { 8 }).sum::<u32>();
    let fault = if parts.iter().flatten().any(|p| !p.faults.is_empty()) { gen.local(I32) } else { 0 };
    let mut asm = Asm {
        g: &g,
        c: Code::default(),
        frames: vec![],
        work: vec![Step::Tree(0)],
        lbl,
        weight: weight.min(100_000),
        fuel,
        next,
        counted,
        exits: vec![],
        fault,
        tails: vec![],
        tail_idx: HashMap::default(),
        seen: HashMap::default(),
    };
    if ticks.len() > calling.len() || !switches.is_empty() {
        asm.c.i32c(FUEL.load(std::sync::atomic::Ordering::Relaxed)).set(fuel);
    }
    if gen.tiny64 != NO {
        asm.c.f64c(f64::MIN_POSITIVE).set(gen.tiny64);
    }
    if gen.tiny32 != NO {
        asm.c.f32c(f32::MIN_POSITIVE).set(gen.tiny32);
    }
    while let Some(s) = asm.work.pop() {
        match s {
            Step::Tree(x) => {
                if g.header[x] {
                    asm.c.op(LOOP).op(0x40);
                    asm.frames.push(Frame::Loop(x));
                    asm.work.push(Step::Close);
                }
                let m = &g.merges[x];
                for &y in m.iter().rev() {
                    asm.work.push(Step::Tree(y));
                    asm.work.push(Step::Close);
                }
                for &y in m.iter().rev() {
                    asm.c.op(BLOCK).op(0x40);
                    asm.frames.push(Frame::Block(y));
                }
                asm.work.push(Step::Node(x));
            }
            Step::Close => {
                asm.frames.pop();
                asm.c.end();
            }
            Step::Else => {
                asm.c.else_();
            }
            Step::Edge(x, i) => asm.edge(x, i),
            Step::Node(x) => match nodes.get(x).copied() {
                None => {
                    // A dispatch node, or a branch that only sets the label.
                    if g.dispatch[x] {
                        asm.dispatch(x);
                    } else {
                        asm.work.push(Step::Edge(x, 0));
                    }
                }
                Some(Node::Entry) => {
                    if change {
                        asm.c.i32c(0).mem(I32_LOAD, cpu + cpu::SLOW).rarely().if_().get(0).get(1);
                        for r in abi::order(own.args) {
                            let l = gen.reg_local(r);
                            asm.c.get(l);
                        }
                        asm.c.op(RETURN_CALL).b.extend(TWIN);
                        asm.c.end();
                    }
                    if calls || lookup || cx.apart != 0 {
                        asm.c.get(1).i32c(asm.weight as i32).op(I32_SUB).set(1);
                    }
                    if g.multi[x] {
                        let k = g.succ[x].len();
                        if !piece {
                            let d = asm.target(x, 0).expect("entry without a block");
                            if g.succ[x][0].to >= nodes.len() {
                                asm.c.i32c(g.ids[x][0] as i32).set(lbl);
                            }
                            asm.c.get(0).op(I32_EQZ).br_if(d);
                        }
                        // Other entries are rare: load the union of what they need, as memory is valid
                        // for the rest.
                        let (mut regs, mut flags) = (0, 0);
                        for (y, n) in nodes.iter().enumerate() {
                            if let Node::Reload(k @ 1..) = *n {
                                regs |= need_in[flow[y][0]] & given[k];
                                flags |= live_in[flow[y][0]];
                            }
                        }
                        fetch_back(&mut asm.c, &mut gen, regs);
                        load_flags(&mut asm.c, &mut gen, flags);
                        asm.c.get(0);
                        if piece {
                            asm.c.i32c(1).op(I32_SUB);
                        }
                        if g.succ[x].iter().any(|e| e.to >= nodes.len()) {
                            asm.c.tee(lbl);
                        }
                        asm.table(x, k);
                    } else {
                        asm.work.push(Step::Edge(x, 0));
                    }
                }
                Some(Node::Reload(k)) => {
                    let have = if k == 0 { own.args } else { 0 };
                    if k == 0 && !piece {
                        // The return address is on the stack already.
                        let sp = gen.reg_local(4);
                        asm.c.get(sp).i64c(8).op(I64_SUB);
                        if let Some(l) = level {
                            asm.c.tee(l);
                        }
                        asm.c.set(sp);
                    }
                    if k == 0 && calls {
                        // Out of wasm stack: unwind it. All state is on the guest's stack.
                        asm.c.get(1).i32c(0).op(I32_LT_S).rarely().if_();
                        put_away(&mut asm.c, &mut gen, have);
                        asm.c.i32c(start.pc as i32).leave(cx.env.go, cx.apart).end();
                    }
                    if k == 0 {
                        let m = need_in[flow[x][0]] & !have & given[k];
                        load(&mut asm.c, &mut gen, m);
                        load_flags(&mut asm.c, &mut gen, live_in[flow[x][0]]);
                    }
                    asm.work.push(Step::Edge(x, 0));
                }
                Some(Node::Switch(si)) => {
                    asm.c.get(fuel).i32c(16).op(I32_SUB).tee(fuel).i32c(0).op(I32_LE_S).rarely().if_();
                    put_away(&mut asm.c, &mut gen, dirty_in[x]);
                    sync_flags(&mut asm.c, &mut gen, live_in[x]);
                    if switch_elided[si] {
                        if let Some((table, origin, len, reg)) = switch_info[si] {
                            let size = if origin.is_some() { 4 } else { 8 };
                            asm.c.get(jt).i32c(len as i32).op(I32_LT_U).if_();
                            asm.c.i32c(table as i32).get(jt).i32c(size).op(I32_MUL).op(I32_ADD).mem(I32_LOAD, 0);
                            if let Some(o) = origin {
                                asm.c.i32c(o as i32).op(I32_ADD);
                            }
                            asm.c.set(jpc);
                            if let Some(r) = reg {
                                asm.c.i32c(0).get(jpc).op(I64_EXTEND_I32_U).mem(I64_STORE, cpu + 8 * r.number() as u32);
                            }
                            asm.c.end();
                        }
                    }
                    asm.c.get(jpc).leave(cx.env.rest, cx.apart).end();
                    let k = g.succ[x].len();
                    if let Some(&(first, _)) = g.first.get(&x) {
                        asm.label(first, jt, k);
                        asm.work.push(Step::Edge(x, 0));
                    } else {
                        asm.c.get(jt);
                        asm.table(x, k);
                    }
                }
                Some(Node::Fetch(m, cref)) => {
                    load(&mut asm.c, &mut gen, m);
                    if let Some((r, val)) = cref {
                        let l = gen.reg_local(r as usize);
                        asm.c.i64c(val as i64).set(l);
                    }
                    asm.work.push(Step::Edge(x, 0));
                }
                Some(Node::Lookup(_)) => {
                    // Entry for computed code addresses.
                    let line = next;
                    if jumped > 1 {
                        let mut c = Code::default();
                        put_away(&mut c, &mut gen, dirty_in[x]);
                        sync_flags(&mut c, &mut gen, live_in[x]);
                        c.get(jpc).leave(cx.env.rest, cx.apart);
                        asm.tick_shared(cx, Exit { pc: None, at: None, code: c.b });
                        self::line(&mut asm.c, jpc);
                        asm.c.tee(line).mem(I32_LOAD, cx.cache);
                        asm.c.get(jpc).op(I32_NE).rarely().if_().get(jpc).call(cx.fill).op(DROP).end();
                        asm.c.op(BLOCK).op(0x40);
                        asm.frames.push(Frame::Other);
                        asm.c.get(line).mem(I32_LOAD, cx.cache + 4).i32c(index as i32).op(I32_NE).br_if(0);
                        asm.c.get(line).mem(I32_LOAD, cx.cache + 8);
                        if g.succ[x].iter().any(|e| e.to >= nodes.len()) {
                            asm.c.tee(lbl).get(lbl).i32c(entries.len() as i32).op(I32_ADD).set(lbl);
                        }
                        asm.table_or(x, 0);
                        asm.frames.pop();
                        asm.c.end();
                    }
                    put_away(&mut asm.c, &mut gen, dirty_in[x]);
                    asm.c.get(jpc).get(1);
                    balanced(&mut asm.c, &mut gen, usize::MAX);
                    asm.c.leave(cx.env.jump, cx.apart);
                }
                Some(Node::Body(b)) => {
                    let p = parts[b].as_ref().unwrap();
                    let block = &blocks[b];
                    if change && turns.contains(&b) {
                        let mut c = Code::default();
                        put_away(&mut c, &mut gen, dirty_in[x]);
                        sync_flags(&mut c, &mut gen, live_in[x]);
                        c.i32c(block.pc as i32).leave(cx.env.go, cx.apart);
                        asm.c.i32c(0).mem(I32_LOAD, cpu + cpu::SLOW);
                        let d = asm.exit(&Exit { pc: None, at: None, code: c.b });
                        asm.c.rarely().br_if(d);
                    }
                    if calling.contains(&b) {
                        let mut c = Code::default();
                        put_away(&mut c, &mut gen, dirty_in[x]);
                        sync_flags(&mut c, &mut gen, live_in[x]);
                        c.get(next).leave(cx.env.rest, cx.apart);
                        asm.tick_shared(cx, Exit { pc: Some(block.pc), at: None, code: c.b });
                    } else if ticks.contains(&b) && !asm.counted.contains_key(&x) {
                        asm.c.get(fuel).i32c(1).op(I32_SUB).tee(fuel).op(I32_EQZ);
                        let d = asm.exit(&pause[&x]);
                        asm.c.rarely().br_if(d);
                    }
                    // Checks go in between: null pointers, and fast floating point.
                    let mut from = 0;
                    let mut bail = p.bail.as_ref();
                    let save = bail.map_or(0, |b| b.prefix_defs & dirty_in[x]);
                    let saved: Vec<(u32, u32)> = (0..48).filter(|r| save >> r & 1 != 0).map(|r| (gen.reg_local(r), get_save(&mut gen, r))).collect();
                    saved.iter().for_each(|&(l, s)| {
                        asm.c.get(l).set(s);
                    });
                    if bail.is_some_and(|b| b.uses_flag) {
                        asm.c.i32c(0).set(gen.bail_flag);
                    }
                    for f in p.faults.iter().map(Some).chain([None]) {
                        if let Some(b) = bail.take_if(|b| f.is_none_or(|f| b.at <= f.from)) {
                            asm.c.b.extend_from_slice(&p.code[from..b.at]);
                            from = b.at;
                            // State before the block, which the exact version repeats.
                            let mut c = Code::default();
                            saved.iter().for_each(|&(l, s)| {
                                c.get(s).set(l);
                            });
                            put_away(&mut c, &mut gen, dirty_in[x]);
                            c.get(next).get(1);
                            for (i, _) in abi::order(own.args).enumerate() {
                                c.get(2 + i as u32);
                            }
                            c.op(RETURN_CALL).b.extend(TWIN);
                            let d = asm.exit(&Exit { pc: Some(b.entry), at: None, code: c.b });
                            asm.c.rarely().br_if(d);
                        }
                        let Some(f) = f else { break };
                        asm.c.b.extend_from_slice(&p.code[from..f.from]);
                        from = f.to;
                        if f.pc == 0 {
                            continue;
                        }
                        asm.c.b.extend_from_slice(&p.code[f.from..f.to]);
                        let mut c = Code::default();
                        // Signal handlers either leave the function, for which the stack is enough, or
                        // resume it, as in JIT compilers. Saving everything would make ordinary
                        // programs 15% slower.
                        put_away(&mut c, &mut gen, (dirty_in[x] & need_in[x] | f.set) & if cx.img.raw { !0 } else { RSP });
                        c.get(fault).get(next).call(cx.env.trap).leave(cx.env.go, cx.apart);
                        let at = (gen.reg_local(f.at.0 as usize), f.at.1);
                        let d = asm.exit(&Exit { pc: Some(f.pc), at: Some(at), code: c.b });
                        // No branch hint: there are too many of these, and it gains nothing.
                        asm.c.br_if(d);
                    }
                    asm.c.b.extend_from_slice(&p.code[from..]);
                    let extra_flush = if deals[b].is_none() && !matches!(&block.term, Term::Indirect(_, Some(t)) if shared(t).is_some()) {
                        flushed_of[b]
                    } else {
                        0
                    };
                    sync(&mut asm.c, &mut gen, (dirty_in[x] | p.defs) & (shown(&live, b) | extra_flush));
                    let pass = |c: &mut Code, gen: &mut Gen, (f, sig): (u32, Sig), jump: bool| {
                        c.i32c(0).get(1);
                        for r in abi::order(sig.args) {
                            let l = gen.reg_local(r);
                            if r >= 16 && r < 32 && gen.is_scalar(r - 16) {
                                c.vconst([0; 16]).get(l).lane(v::F64_REPLACE, 0);
                            } else {
                                c.get(l);
                                if r == 4 && jump {
                                    c.i64c(8).op(I64_ADD);
                                }
                            }
                        }
                        // Our caller expects the same of us. Functions that jump to each other in turn
                        // have the same results, so these chains take no stack.
                        let same = sig.rets == RESULTS || sig.rets == own.rets;
                        if jump && same {
                            c.op(RETURN_CALL).u(f);
                        } else {
                            c.call(f);
                        }
                        if jump && !same {
                            // Results that the callee leaves unchanged.
                            let (ax, x0) = (gen.reg_local(0), gen.reg_local(16));
                            let x0_sc = gen.is_scalar(0);
                            let x0_v = if sig.rets & XMM0 != 0 && x0_sc {
                                let t = gen.local(V128);
                                c.set(t);
                                Some(t)
                            } else if sig.rets & XMM0 != 0 {
                                c.set(x0);
                                None
                            } else {
                                c.op(DROP);
                                None
                            };
                            if sig.rets & RAX != 0 {
                                c.set(ax);
                            } else {
                                c.op(DROP);
                            }
                            c.get(ax);
                            if let Some(t) = x0_v {
                                c.get(t);
                            } else if x0_sc {
                                c.v128_zero().get(x0).lane(v::F64_REPLACE, 0);
                            } else {
                                c.get(x0);
                            }
                            c.op(RETURN);
                        }
                    };
                    sync_flags(&mut asm.c, &mut gen, passed[b].unwrap_or(0));
                    match &block.term {
                        Term::Jump(_) => asm.work.push(Step::Edge(x, 0)),
                        Term::Cond(..) => asm.cond(x),
                        Term::Indirect(_, None) => {
                            if let Some((t, f, sig)) = guess(b).filter(|_| !piece) {
                                asm.c.get(jpc).i32c(t as i32).op(I32_EQ);
                                if !even[b] || resumed {
                                    balanced(&mut asm.c, &mut gen, b);
                                    asm.c.op(I32_AND);
                                }
                                asm.c.if_();
                                sync(&mut asm.c, &mut gen, (dirty_in[x] | p.defs) & (ANY | KEPT) & !sig.args);
                                pass(&mut asm.c, &mut gen, (f, sig), true);
                                asm.c.end();
                            }
                            asm.work.push(Step::Edge(x, 0));
                        }
                        Term::Indirect(_, Some(t)) if shared(t).is_some() => {
                            let si = shared(t).unwrap();
                            sync(&mut asm.c, &mut gen, (dirty_in[x] | p.defs) & live[flow[x][0]] & flushed_of[b] & !dead_sync[b]);
                            // Straight to the shared dispatch, with a shared cold exit when out of
                            // fuel.
                            let sw = flow[x][0];
                            if let Some(&(first, d)) = g.first.get(&sw).filter(|f| asm.frames.contains(&Frame::Loop(f.1))) {
                                let mut c = Code::default();
                                put_away(&mut c, &mut gen, dirty_in[sw]);
                                sync_flags(&mut c, &mut gen, live_in[sw]);
                                if switch_elided[si] {
                                    if let Some((table, origin, len, reg)) = switch_info[si] {
                                        let size = if origin.is_some() { 4 } else { 8 };
                                        c.get(jt).i32c(len as i32).op(I32_LT_U).if_();
                                        c.i32c(table as i32).get(jt).i32c(size).op(I32_MUL).op(I32_ADD).mem(I32_LOAD, 0);
                                        if let Some(o) = origin {
                                            c.i32c(o as i32).op(I32_ADD);
                                        }
                                        c.set(jpc);
                                        if let Some(r) = reg {
                                            c.i32c(0).get(jpc).op(I64_EXTEND_I32_U).mem(I64_STORE, cpu + 8 * r.number() as u32);
                                        }
                                        c.end();
                                    }
                                }
                                c.get(jpc).leave(cx.env.rest, cx.apart);
                                let out = asm.exit(&Exit { pc: None, at: None, code: c.b });
                                asm.c.get(fuel).i32c(16).op(I32_SUB).tee(fuel).i32c(0).op(I32_LE_S).rarely().br_if(out);
                                if bounded_block[b] {
                                    asm.c.get(jt).i32c(first as i32).op(I32_ADD).set(lbl);
                                } else {
                                    asm.label(first, jt, g.succ[sw].len());
                                }
                                let d = asm.depth(Frame::Loop(d));
                                asm.c.br(d);
                            } else {
                                asm.work.push(Step::Edge(x, 0));
                            }
                        }
                        Term::Indirect(_, Some(_)) => {
                            asm.c.get(jt);
                            let k = g.succ[x].len();
                            asm.table(x, k);
                        }
                        Term::Call(i, t, ret) => {
                            let back = i.next_ip() as u32;
                            let other = guess(b);
                            let sp = gen.reg_local(4);
                            let Deal { rets, stay, back: results, .. } = deals[b].unwrap();
                            let ax = if rets & RAX != 0 { gen.reg_local(0) } else { other_rax };
                            let x0_scalar = rets & XMM0 != 0 && gen.is_scalar(0);
                            let x0 = if rets & XMM0 != 0 && !x0_scalar { gen.reg_local(16) } else { other_xmm0 };
                            let branching = !seen[b].is_empty() || other.is_some();
                            for &(t, f, sig) in &seen[b] {
                                asm.c.get(next).i32c(t as i32).op(I32_EQ).if_();
                                sync(&mut asm.c, &mut gen, (dirty_in[x] | p.defs) & wanted(b) & !sig.args);
                                pass(&mut asm.c, &mut gen, (f, sig), false);
                                asm.c.set(x0).set(ax).set(status).else_();
                            }
                            if !seen[b].is_empty() {
                                sync(&mut asm.c, &mut gen, (dirty_in[x] | p.defs) & wanted(b));
                            }
                            if let Some((t, ..)) = other {
                                asm.c.get(next).i32c(t as i32).op(I32_EQ).if_();
                            }
                            match callee(b) {
                                Some(to) => pass(&mut asm.c, &mut gen, to, false),
                                None => {
                                    match t {
                                        Some(t) => asm.c.i32c(*t as i32),
                                        None => asm.c.get(next),
                                    };
                                    let rdi = gen.reg_local(7);
                                    asm.c.get(1).i32c(back as i32).get(sp).get(rdi).call(cx.env.far);
                                }
                            }
                            if let Some((_, _, sig)) = other {
                                asm.c.set(x0).set(ax).set(status).else_();
                                sync(&mut asm.c, &mut gen, (dirty_in[x] | p.defs) & sig.args);
                                let rdi = gen.reg_local(7);
                                asm.c.get(next).get(1).i32c(back as i32).get(sp).get(rdi).call(cx.env.far);
                                asm.c.set(x0).set(ax).set(status).end();
                            } else if !seen[b].is_empty() {
                                asm.c.set(x0).set(ax).set(status);
                            }
                            seen[b].iter().for_each(|_| _ = asm.c.end());
                            // Anything but an ordinary return is passed on.
                            let mut c = Code::default();
                            c.get(status).get(ax).get(x0).get(sp).leave(cx.env.stray, cx.apart);
                            if ret.is_none() {
                                if !branching {
                                    asm.c.set(x0).set(ax).set(status);
                                }
                                asm.c.b.extend_from_slice(&c.b);
                                continue;
                            }
                            if branching {
                                asm.c.get(status).i32c(back as i32).op(I32_NE);
                            } else {
                                asm.c.set(x0).set(ax).tee(status).i32c(back as i32).op(I32_NE);
                            }
                            // Most functions can't have changed the rounding mode.
                            let sure = t.is_some() && other.is_none() && seen[b].is_empty() && callee(b).is_some_and(|(_, s)| s.writes & abi::ROUNDING == 0);
                            if change && !sure {
                                asm.c.i32c(0).mem(I32_LOAD, cpu + cpu::SLOW).op(I32_OR);
                            }
                            let d = asm.exit(&Exit { pc: None, at: None, code: c.b });
                            asm.c.rarely().br_if(d);
                            if x0_scalar {
                                let l = gen.reg_local(16);
                                asm.c.get(other_xmm0).lane(v::F64_EXTRACT, 0).set(l);
                            }
                            let to = flow[x][0];
                            load(&mut asm.c, &mut gen, need_in[to] & !stay & !rets & results);
                            if passed[b].is_some() {
                                load_flags(&mut asm.c, &mut gen, live_in[to]);
                            }
                            asm.work.push(Step::Edge(x, 0));
                        }
                        Term::Syscall(ret) => {
                            asm.c.i32c(*ret as i32).call(cx.env.syscall);
                            asm.c.tee(next).i32c(*ret as i32).op(I32_NE).rarely().if_().get(next).leave(cx.env.go, cx.apart).end();
                            load(&mut asm.c, &mut gen, need_in[flow[x][0]] & RAX);
                            asm.work.push(Step::Edge(x, 0));
                        }
                        Term::Ret(i) => {
                            let sp = gen.reg_local(4);
                            let results = |c: &mut Code, gen: &mut Gen, all: bool| {
                                if own.rets & RAX != 0 {
                                    let l = gen.reg_local(0);
                                    c.get(l);
                                } else if all {
                                    c.i32c(0).mem(I64_LOAD, cpu + cpu::GPR);
                                } else {
                                    c.i64c(0);
                                }
                                if own.rets & XMM0 != 0 {
                                    let l = gen.reg_local(16);
                                    if gen.is_scalar(0) {
                                        c.v128_zero().get(l).lane(v::F64_REPLACE, 0);
                                    } else {
                                        c.get(l);
                                    }
                                } else if all {
                                    c.i32c(0).vmem(v::LOAD, cpu + cpu::XMM);
                                } else {
                                    c.v128_zero();
                                }
                            };
                            // The caller only checks the address: the stack must be as it was.
                            let extra = if i.op_count() > 0 { i.immediate(0) as i64 } else { 0 };
                            let sure = even[b] && !piece && extra == 0 && !resumed;
                            if !sure {
                                let mut c = Code::default();
                                c.get(next);
                                results(&mut c, &mut gen, true);
                                c.get(sp).i64c(8 + extra).op(I64_ADD).leave(cx.env.stray, cx.apart);
                                if piece || extra != 0 {
                                    asm.c.b.extend_from_slice(&c.b);
                                    continue;
                                }
                                match level.filter(|_| !even[b]) {
                                    Some(l) => asm.c.get(sp).get(l).op(I64_NE),
                                    None => asm.c.get(0),
                                };
                                let d = asm.exit(&Exit { pc: None, at: None, code: c.b });
                                asm.c.rarely().br_if(d);
                            }
                            asm.c.get(next);
                            results(&mut asm.c, &mut gen, false);
                            asm.c.op(RETURN);
                        }
                        Term::Last(ret) => {
                            asm.c.i32c(*ret as i32).call(cx.env.syscall).leave(cx.env.go, cx.apart);
                        }
                        Term::Trap(k) => {
                            let last = block.ins.last().map_or(block.pc, |i| i.next_ip() as u32);
                            asm.c.i32c(*k as i32).i32c(last as i32).call(cx.env.trap).leave(cx.env.go, cx.apart);
                        }
                        Term::Unsupported => {
                            let last = block.ins.last().map_or(block.pc, |i| i.next_ip() as u32);
                            asm.c.i32c(last as i32).call(cx.env.unsupported);
                            asm.c.i32c(4).i32c(last as i32).call(cx.env.trap).leave(cx.env.go, cx.apart);
                        }
                        Term::Away(t) => match callee(b) {
                            Some(to) => {
                                let mut c = Code::default();
                                sync(&mut c, &mut gen, (dirty_in[x] | p.defs) & to.1.args);
                                c.i32c(*t as i32).leave(cx.env.go, cx.apart);
                                if piece {
                                    asm.c.b.extend_from_slice(&c.b);
                                    continue;
                                }
                                if !even[b] || resumed {
                                    balanced(&mut asm.c, &mut gen, b);
                                    asm.c.op(I32_EQZ);
                                    let d = asm.exit(&Exit { pc: None, at: None, code: c.b });
                                    asm.c.rarely().br_if(d);
                                }
                                pass(&mut asm.c, &mut gen, to, true);
                            }
                            None => {
                                asm.c.i32c(*t as i32).get(1);
                                balanced(&mut asm.c, &mut gen, b);
                                asm.c.leave(cx.env.jump, cx.apart);
                            }
                        },
                    }
                }
            },
        }
    }
    asm.c.op(UNREACHABLE);
    let body = asm.finish();
    let head = func_body(&mut out.code, &gen.ty, &body.b);
    out.cold = body.cold.iter().map(|p| p + head).collect();
    out.first = piece as u32;
    out.entries = entries.iter().map(|pc| if blocks[at[pc]].ins.is_empty() && matches!(blocks[at[pc]].term, Term::Away(_)) { 0 } else { *pc }).collect();
    out
}

/// Iterations of a call-free loop before it yields: a fraction of a millisecond. Yielding takes about a
/// microsecond.
pub static FUEL: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(1 << 18);
pub const PC: u32 = 736;
const EFLAGS: u32 = PC + 4;
const CACHE_MASK: i32 = 0x3fff;
/// Pushes the cache offset for the address in a local. See `code::line` in the kernel.
pub fn line(c: &mut Code, pc: u32) {
    c.get(pc).get(pc).i32c(4).op(I32_SHR_U).op(I32_XOR).i32c(CACHE_MASK).op(I32_AND).i32c(4).op(I32_SHL);
}

/// `rsp` and `rbp` as distances from the initial `rsp`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Height {
    sp: Option<i64>,
    bp: Option<i64>,
}

impl Height {
    fn after(self, i: &Instruction) -> Height {
        let by = |x: Option<i64>, d: i64| x.map(|x| x.wrapping_add(d));
        let to = i.op0_kind() == OpKind::Register;
        let constant = i.op_count() == 2 && !matches!(i.op1_kind(), OpKind::Register | OpKind::Memory);
        let of = |r: Register| match r {
            Register::RSP => self.sp,
            Register::RBP => self.bp,
            _ => None,
        };
        let value = match i.mnemonic() {
            M::Mov if i.op1_kind() == OpKind::Register => of(i.op1_register()),
            M::Lea if i.memory_index() == Register::None => by(of(i.memory_base()), i.memory_displacement64() as i64),
            M::Add if constant && to => by(of(i.op0_register()), i.immediate(1) as i64),
            M::Sub if constant && to => by(of(i.op0_register()), (i.immediate(1) as i64).wrapping_neg()),
            _ => None,
        };
        let r = if to { i.op0_register() } else { Register::None };
        match i.mnemonic() {
            M::Cmp | M::Test | M::Endbr64 | M::Nop => self,
            M::Push if to && r.size() == 8 || !to && i.memory_size().size() == 8 || i.stack_pointer_increment() == -8 => Height { sp: by(self.sp, -8), ..self },
            M::Pop if i.stack_pointer_increment() == 8 => match full(r) {
                Register::RSP => Height { sp: None, ..self },
                Register::RBP => Height { sp: by(self.sp, 8), bp: None },
                _ => Height { sp: by(self.sp, 8), ..self },
            },
            M::Leave => Height { sp: by(self.bp, 8), bp: None },
            _ if i.is_stack_instruction() => Height { sp: None, bp: None },
            M::Xchg | M::Xadd | M::Cmpxchg => Height { sp: None, bp: None },
            _ if r == Register::RSP => Height { sp: value, ..self },
            _ if r == Register::RBP => Height { bp: value, ..self },
            _ if full(r) == Register::RSP => Height { sp: None, ..self },
            _ if full(r) == Register::RBP => Height { bp: None, ..self },
            _ => self,
        }
    }
}

/// Stores the return address. The callee moves the stack pointer.
fn push_return(gen: &mut Gen, ret: u32) {
    gen.rget(4);
    gen.c.op(I32_WRAP).i32c(8).op(I32_SUB).i64c(ret as i64).mem(I64_STORE, 0);
}

/// Saves the index of a jump table before it is overwritten; out of range if the table isn't the
/// predicted one.
fn index_of(gen: &mut Gen, t: &Table, jt: u32) {
    gen.rget(t.index.number());
    gen.c.op(I32_WRAP);
    if let Some(b) = t.base {
        gen.c.i32c(-1);
        gen.rget(b.number());
        gen.c.op(I32_WRAP).i32c(t.at as i32).op(I32_EQ).op(SELECT);
    }
    gen.c.set(jt);
}

fn never(i: &Instruction) -> bool {
    i.encoding() == iced_x86::EncodingKind::EVEX || i.op_mask() != Register::None || (0..i.op_count()).any(|k| i.op_kind(k) == OpKind::Register && (i.op_register(k).is_zmm() || i.op_register(k).is_k()))
}

/// Wasm memory near address 0 is accessible, so null pointers need explicit checks. Those in `solid`
/// are done already.
fn near_zero(gen: &mut Gen, i: &Instruction, solid: &mut Solid, faults: &mut Vec<Fault>) {
    let b = i.memory_base();
    if !b.is_gpr64() || b == Register::RSP || i.memory_index() != Register::None || i.segment_prefix() != Register::None {
        return;
    }
    let (n, d) = (b.number(), i.memory_displacement64() as i64);
    // Nothing below 64 KB is ever mapped.
    if solid.yes >> n & 1 != 0 || !(-61440..61440).contains(&d) || !(0..i.op_count()).any(|k| i.op_kind(k) == OpKind::Memory) {
        return;
    }
    // These access no memory, or conditionally, or elsewhere.
    if matches!(i.mnemonic(), M::Lea | M::Nop | M::Prefetchnta | M::Prefetcht0 | M::Prefetcht1 | M::Prefetcht2 | M::Prefetchw | M::Bt | M::Bts | M::Btr | M::Btc)
        || matches!(i.mnemonic(), M::Vmaskmovps | M::Vmaskmovpd | M::Vpmaskmovd | M::Vpmaskmovq | M::Clflush | M::Clflushopt | M::Clwb | M::Cldemote)
    {
        return;
    }
    let (from, reg) = (gen.c.cut(), (solid.no >> n & 1 == 0).then_some(n as u8));
    solid.is(n, true);
    gen.rget(n);
    gen.c.i64c(4096).op(I64_LT_U);
    faults.push(Fault { from, to: gen.c.b.len(), set: gen.defs, pc: i.ip() as u32, at: (n as u8, d as i32), reg });
}

fn instruction(gen: &mut Gen, i: &Instruction) -> bool {
    if matches!(i.mnemonic(), M::Fxsave | M::Fxsave64 | M::Fxrstor | M::Fxrstor64 | M::Xsave | M::Xsave64 | M::Xsavec | M::Xsavec64 | M::Xsaveopt | M::Xsaveopt64 | M::Xrstor | M::Xrstor64 | M::Div | M::Idiv) {
        gen.mm_drop();
    }
    let len = gen.c.b.len();
    let ok = if crate::mmx::uses(i) { gen.mmx(i) } else { gen.int(i) || gen.sse(i) || gen.fpu(i) };
    if !ok {
        gen.c.truncate(len);
    }
    ok
}

fn is_rep_compare(i: &Instruction) -> bool {
    (i.has_rep_prefix() || i.has_repne_prefix())
        && i.is_string_instruction()
        && matches!(
            i.mnemonic(),
            M::Cmpsb | M::Cmpsw | M::Cmpsd | M::Cmpsq | M::Scasb | M::Scasw | M::Scasd | M::Scasq
        )
}

/// Shifts by a register and repeated comparisons keep the flags if the count is zero.
fn flags_kept(i: &Instruction) -> bool {
    match i.mnemonic() {
        M::Shl | M::Sal | M::Shr | M::Sar | M::Rol | M::Ror => i.op1_kind() == OpKind::Register,
        M::Shld | M::Shrd => i.op2_kind() == OpKind::Register,
        _ => is_rep_compare(i),
    }
}

fn flags_written(i: &Instruction) -> u32 {
    if flags_kept(i) {
        return 0;
    }
    match i.mnemonic() {
        M::Rcl | M::Rcr => CF | OF,
        M::Shl | M::Sal | M::Shr | M::Sar if i.op_count() > 1 && i.immediate(1) & if Gen::op_size(i, 0) == 64 { 63 } else { 31 } == 0 => 0,
        M::Shld | M::Shrd if i.immediate(2) & if Gen::op_size(i, 0) == 64 { 63 } else { 31 } == 0 => 0,
        M::Rol | M::Ror if i.op_count() > 1 && i.immediate(1) & if Gen::op_size(i, 0) == 64 { 63 } else { 31 } == 0 => 0,
        _ => i.rflags_modified() & ALL,
    }
}

fn flags_read(i: &Instruction) -> u32 {
    if flags_kept(i) {
        return match i.mnemonic() {
            M::Rol | M::Ror => CF | OF,
            _ => ALL,
        };
    }
    i.rflags_read() & ALL
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Frame {
    Block(usize),
    Loop(usize),
    Other,
}

enum Step {
    Tree(usize),
    Node(usize),
    Edge(usize, usize),
    Else,
    Close,
}

struct Asm<'a> {
    g: &'a Graph,
    c: Code,
    frames: Vec<Frame>,
    work: Vec<Step>,
    lbl: u32,
    weight: u32,
    fuel: u32,
    /// Loop headers counted at the back edge, with their exits: one taken branch per iteration.
    counted: HashMap<usize, Exit>,
    next: u32,
    /// Cold exits, placed behind the function's body. Those that differ only in the address share a
    /// tail.
    exits: Vec<(Option<u32>, Option<(u32, i32)>, usize)>,
    fault: u32,
    tails: Vec<Vec<u8>>,
    tail_idx: HashMap<Vec<u8>, usize>,
    seen: HashMap<(Option<u32>, usize), usize>,
}

/// Code that leaves the function, with an address for `next`. For faults, `fault` has the signal and
/// the address (a local and an offset), and `next` the place.
#[derive(Clone)]
struct Exit {
    pc: Option<u32>,
    at: Option<(u32, i32)>,
    code: Vec<u8>,
}

impl Asm<'_> {
    fn depth(&self, f: Frame) -> u32 {
        let i = self.frames.iter().rposition(|&x| x == f).unwrap_or_else(|| panic!("no {f:?} in {:?}", self.frames));
        (self.frames.len() - 1 - i) as u32
    }
    fn target(&self, x: usize, i: usize) -> Option<u32> {
        let e = &self.g.succ[x][i];
        if e.back {
            Some(self.depth(Frame::Loop(e.to)))
        } else if self.g.merge[e.to] {
            Some(self.depth(Frame::Block(e.to)))
        } else {
            None
        }
    }
    /// Whether this is a back edge of a loop counted there.
    fn round(&self, x: usize, i: usize) -> Option<usize> {
        let mut e = self.g.succ[x][i];
        if self.counted.is_empty() {
            return None;
        }
        while let Some(l) = e.label {
            let k = self.g.ids[e.to].iter().position(|&i| i == l)?;
            e = self.g.succ[e.to][k];
        }
        (self.counted.contains_key(&e.to) && self.g.rank[x] >= self.g.rank[e.to]).then_some(e.to)
    }
    fn exit(&mut self, e: &Exit) -> u32 {
        let t = match self.tail_idx.get(&e.code) {
            Some(&t) => t,
            None => {
                let t = self.tails.len();
                self.tails.push(e.code.clone());
                self.tail_idx.insert(e.code.clone(), t);
                t
            }
        };
        let k = *self.seen.entry((e.pc, t)).or_insert_with(|| {
            self.exits.push((e.pc, e.at, t));
            self.exits.len() - 1
        });
        (self.frames.len() + k) as u32
    }
    /// The whole body: exits first found are innermost, tails go around them.
    fn finish(self) -> Code {
        let (n, m) = (self.exits.len(), self.tails.len());
        let mut c = Code::default();
        for _ in 0..n + m {
            c.op(BLOCK).op(0x40);
        }
        let shift = c.b.len() as u32;
        c.cold.extend(self.c.cold.iter().map(|p| p + shift));
        c.b.extend_from_slice(&self.c.b);
        for (k, (pc, at, t)) in self.exits.iter().enumerate() {
            c.end();
            if let Some((l, d)) = at {
                c.get(*l).op(I32_WRAP).i32c(*d).op(I32_ADD).i32c(8).op(I32_SHL).i32c(11).op(I32_OR).set(self.fault);
            }
            if let Some(pc) = pc {
                c.i32c(*pc as i32).set(self.next);
            }
            c.br((n - 1 - k + t) as u32);
        }
        for t in &self.tails {
            c.end();
            c.b.extend_from_slice(t);
        }
        c.end();
        c
    }
    fn edge(&mut self, x: usize, i: usize) {
        let e = self.g.succ[x][i];
        if let Some(l) = e.label {
            self.c.i32c(l as i32).set(self.lbl);
        }
        if let Some(h) = self.round(x, i) {
            self.c.get(self.fuel).i32c(1).op(I32_SUB).tee(self.fuel);
            if let Some(d) = self.target(x, i) {
                self.c.br_if(d);
                let out = self.counted[&h].clone();
                let d = self.exit(&out);
                self.c.br(d);
                return;
            }
            self.c.op(I32_EQZ);
            let out = self.counted[&h].clone();
            let d = self.exit(&out);
            self.c.rarely().br_if(d);
        }
        match self.target(x, i) {
            Some(d) => {
                self.c.br(d);
            }
            None => self.work.push(Step::Tree(e.to)),
        }
    }
    fn cond(&mut self, x: usize) {
        let plain = |s: &Self, i: usize| if s.g.succ[x][i].label.is_none() && s.round(x, i).is_none() { s.target(x, i) } else { None };
        if let Some(d) = plain(self, 0) {
            self.c.br_if(d);
            self.work.push(Step::Edge(x, 1));
        } else if let Some(d) = plain(self, 1) {
            self.c.op(I32_EQZ).br_if(d);
            self.work.push(Step::Edge(x, 0));
        } else {
            self.c.if_();
            self.frames.push(Frame::Other);
            self.work.push(Step::Close);
            self.work.push(Step::Edge(x, 1));
            self.work.push(Step::Else);
            self.work.push(Step::Edge(x, 0));
        }
    }
    /// A jump table over the first `k` successors; the last of them is the default.
    fn table(&mut self, x: usize, k: usize) {
        let d: Vec<u32> = (0..k).map(|i| self.target(x, i).expect("jump table without a block")).collect();
        if k == 1 {
            self.c.op(DROP).br(d[0]);
        } else if k == 2 {
            self.c.op(I32_EQZ).br_if(d[0]).br(d[1]);
        } else {
            self.c.op(BR_TABLE).u(k as u32 - 1);
            for x in d {
                self.c.u(x);
            }
        }
    }
    /// Sets the label for a case of a shared jump table with `k` ways, the last being the default.
    fn label(&mut self, first: u32, jt: u32, k: usize) {
        let n = k as i32 - 1;
        self.c.get(jt).i32c(n).get(jt).i32c(n).op(I32_LT_U).op(SELECT).i32c(first as i32).op(I32_ADD).set(self.lbl);
    }
    fn dispatch(&mut self, x: usize) {
        let ids = &self.g.ids[x];
        let d: Vec<u32> = (0..ids.len()).map(|i| self.target(x, i).expect("dispatch without a block")).collect();
        if d.len() <= 3 && !self.g.alias.contains_key(&x) {
            for i in 1..d.len() {
                self.c.get(self.lbl).i32c(ids[i] as i32).op(I32_EQ).br_if(d[i]);
            }
            self.c.br(d[0]);
            return;
        }
        let alias = self.g.alias.get(&x).map_or(&[][..], |a| a);
        let all = || ids.iter().copied().chain(alias.iter().map(|a| a.0));
        let (lo, hi) = (all().min().unwrap(), all().max().unwrap());
        let mut t = vec![d[0]; (hi - lo + 1) as usize];
        for (i, &l) in ids.iter().enumerate() {
            t[(l - lo) as usize] = d[i];
        }
        for &(l, i) in alias {
            t[(l - lo) as usize] = d[i];
        }
        self.c.get(self.lbl).i32c(lo as i32).op(I32_SUB).op(BR_TABLE).u(hi - lo);
        for x in t {
            self.c.u(x);
        }
    }
    fn table_or(&mut self, x: usize, other: u32) {
        let k = self.g.succ[x].len();
        self.c.op(BR_TABLE).u(k as u32);
        for i in 0..k {
            let d = self.target(x, i).expect("jump table without a block");
            self.c.u(d);
        }
        self.c.u(other);
    }
    /// Counts down in memory, for loops that contain calls.
    fn tick_shared(&mut self, cx: &Ctx, exit: Exit) {
        self.c.i32c(0).i32c(0).mem(I32_LOAD, cx.fuel).i32c(1).op(I32_SUB).tee(self.lbl).mem(I32_STORE, cx.fuel);
        self.c.get(self.lbl).i32c(0).op(I32_LE_S).rarely().if_().call(cx.env.tick);
        let d = self.exit(&exit) + 1;
        self.c.br_if(d).end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moved(code: &[u8]) -> Option<i64> {
        let d = iced_x86::Decoder::with_ip(64, code, 0x40_0000, 0);
        d.into_iter().inspect(|i| assert!(!i.is_invalid())).fold(Height { sp: Some(0), bp: None }, |h, i| h.after(&i)).sp
    }

    #[test]
    fn stack_heights() {
        // push rbp; mov rbp, rsp; push rbx; sub rsp, 0x18
        let enter = [0x55, 0x48, 0x89, 0xe5, 0x53, 0x48, 0x83, 0xec, 0x18];
        let with = |rest: &[u8]| moved(&[&enter, rest].concat());
        assert_eq!(with(&[]), Some(-40));
        // add rsp, 0x18; pop rbx; pop rbp
        assert_eq!(with(&[0x48, 0x83, 0xc4, 0x18, 0x5b, 0x5d]), Some(0));
        // and rsp, -16: from here only the frame pointer helps
        let align = [0x48, 0x83, 0xe4, 0xf0];
        assert_eq!(with(&align), None);
        // leave
        assert_eq!(with(&[&align[..], &[0xc9]].concat()), Some(0));
        // lea rsp, [rbp-8]; pop rbx; pop rbp
        assert_eq!(with(&[&align[..], &[0x48, 0x8d, 0x65, 0xf8, 0x5b, 0x5d]].concat()), Some(0));
        // xor ebp, ebp; leave
        assert_eq!(with(&[0x31, 0xed, 0xc9]), None);
        // pop rsp; mov esp, eax; xchg rsp, rax; add rsp, rax; lea rsp, [rsp+rax]
        for odd in [&[0x5c][..], &[0x89, 0xc4], &[0x48, 0x94], &[0x48, 0x01, 0xc4], &[0x48, 0x8d, 0x24, 0x04]] {
            assert_eq!(with(odd), None, "{odd:x?}");
        }
        // push 1; push qword [rax]
        assert_eq!(moved(&[0x6a, 0x01]), Some(-8));
        assert_eq!(moved(&[0xff, 0x30]), Some(-8));
        // pushfq is too rare to follow; push ax moves it by 2
        assert_eq!(moved(&[0x9c]), None);
        assert_ne!(moved(&[0x66, 0x50]), Some(-8));
        // cmp rsp, rax; test rsp, rsp; mov [rsp], rax: none of them moves it
        assert_eq!(moved(&[0x48, 0x39, 0xc4, 0x48, 0x85, 0xe4, 0x48, 0x89, 0x04, 0x24]), Some(0));
    }
}
