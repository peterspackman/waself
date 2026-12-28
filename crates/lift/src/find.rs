//! Finds the functions of an image, from unwind tables where there are any (FDEs are functions or
//! detached parts, depending on calls and jumps), otherwise by following calls.

use crate::elf::Image;
use crate::func::Start;
use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, Mnemonic, OpKind, Register};
use crate::map::{HashMap, HashSet};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Refs {
    /// Landing pads and other targets named by the compiler.
    marked: Vec<u32>,
    calls: BTreeSet<u32>,
    /// Address-taken code.
    taken: BTreeSet<u32>,
    /// (from FDE, to)
    jumps: Vec<(u32, u32)>,
    /// Registers with data addresses, and the table that an offset was just loaded from.
    leas: HashMap<Register, u32>,
    table: Option<u32>,
}

/// Whether this decodes as plausible code from beginning to end.
pub(crate) fn runs_to_an_end(im: &Image, pc: u32) -> bool {
    let mut d = Decoder::with_ip(64, im.at(pc), pc as u64, DecoderOptions::NONE);
    for _ in 0..100_000 {
        let i = d.decode();
        if i.is_invalid() || i.is_privileged() || !im.is_code(i.ip() as u32) {
            return false;
        }
        if matches!(i.flow_control(), FlowControl::Return | FlowControl::UnconditionalBranch | FlowControl::IndirectBranch) {
            return true;
        }
    }
    false
}
/// Whether a function may begin there; needed since tables have no visible end.
fn begins(im: &Image, pc: u32) -> bool {
    if let Some(f) = im.fde_at(pc) {
        return f.start == pc;
    }
    // Follows the end of another function, or padding.
    let before = im.is_code(pc.wrapping_sub(1)) && !matches!(im.at(pc - 1)[0], 0xc3 | 0xcc | 0x90 | 0x00);
    im.is_code(pc) && (pc % 16 == 0 || !before) && runs_to_an_end(im, pc)
}

impl Refs {
    fn see(&mut self, im: &Image, i: &Instruction, frame: u32) {
        match i.flow_control() {
            FlowControl::Call if i.is_call_near() => {
                let t = i.near_branch64() as u32;
                if im.is_code(t) {
                    self.calls.insert(t);
                }
            }
            // Functions in a table of relative offsets: `movsxd rax, [rsi + rdx*4]; add rax, rsi; call
            // rax`.
            FlowControl::IndirectCall if i.op0_kind() == OpKind::Register => {
                if let Some(t) = self.table.take() {
                    let to = |k: u32| im.u32(t + 4 * k).map(|x| t.wrapping_add(x)).filter(|&a| begins(im, a));
                    self.taken.extend((0..256).map_while(to));
                }
            }
            FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch => {
                let t = i.near_branch64() as u32;
                if im.is_code(t) {
                    self.jumps.push((frame, t));
                }
            }
            _ => {
                if i.mnemonic() == Mnemonic::Endbr64 && i.ip() as u32 != frame {
                    self.marked.push(i.ip() as u32);
                }
                if i.mnemonic() == Mnemonic::Lea && i.is_ip_rel_memory_operand() {
                    let t = i.memory_displacement64() as u32;
                    if im.is_code(t) {
                        self.taken.insert(t);
                    }
                    self.leas.insert(i.op0_register(), t);
                }
                if i.mnemonic() == Mnemonic::Movsxd && i.memory_index_scale() == 4 && i.memory_index() != Register::None && i.memory_displacement64() == 0 {
                    self.table = self.leas.get(&i.memory_base()).copied();
                }
                if !im.pie && matches!(i.mnemonic(), Mnemonic::Mov | Mnemonic::Push | Mnemonic::Cmp) {
                    for k in 0..i.op_count() {
                        if !matches!(i.op_kind(k), OpKind::Register | OpKind::Memory) {
                            let t = i.immediate(k);
                            if t >> 32 == 0 && im.is_code(t as u32) && im.fde_at(t as u32).is_none_or(|f| f.start == t as u32) {
                                self.taken.insert(t as u32);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Follows code from `from` without unwind tables.
fn crawl(im: &Image, from: u32, refs: &mut Refs, seen: &mut BTreeSet<u32>) {
    let mut work = vec![from];
    while let Some(pc) = work.pop() {
        if !im.is_code(pc) || seen.contains(&pc) {
            continue;
        }
        let mut d = Decoder::with_ip(64, im.at(pc), pc as u64, DecoderOptions::NONE);
        loop {
            let at = d.ip() as u32;
            if !im.is_code(at) || !seen.insert(at) {
                break;
            }
            let i = d.decode();
            if i.is_invalid() {
                break;
            }
            refs.see(im, &i, from);
            match i.flow_control() {
                FlowControl::ConditionalBranch => work.push(i.near_branch64() as u32),
                FlowControl::UnconditionalBranch => {
                    work.push(i.near_branch64() as u32);
                    break;
                }
                FlowControl::Next | FlowControl::Call | FlowControl::IndirectCall => {}
                _ => break,
            }
        }
    }
}

pub fn functions(im: &Image) -> Vec<Start> {
    let mut refs = Refs::default();
    for f in &im.fdes {
        let len = (f.end - f.start) as usize;
        let code = im.at(f.start);
        let mut d = Decoder::with_ip(64, &code[..len.min(code.len())], f.start as u64, DecoderOptions::NONE);
        while d.can_decode() {
            let i = d.decode();
            refs.see(im, &i, f.start);
        }
    }

    // ---- real functions
    let mut starts: BTreeSet<u32> = BTreeSet::new();
    let mut roots: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    let mut inner: Vec<u32> = vec![];
    starts.insert(im.entry);
    for (&a, n) in &im.funcs {
        if !n.contains(".cold") {
            starts.insert(a);
        }
    }
    starts.extend(&refs.calls);
    for &a in im.pointers.iter().chain(&refs.taken).chain(&refs.marked) {
        match im.fde_at(a) {
            Some(f) if f.start != a => inner.push(a),
            _ => {
                starts.insert(a);
            }
        }
    }

    if im.strict {
        for g in im.segs.iter().filter(|s| s.exec) {
            let d = im.at(g.addr);
            let d = &d[..d.len().min(g.filesz as usize)];
            for k in (0..d.len().saturating_sub(8)).step_by(16) {
                if matches!(d[k..k + 8], [0x90, 0xe8, _, _, _, _, 0x90, 0xcc]) {
                    match im.fde_at(g.addr + k as u32) {
                        Some(_) => inner.push(g.addr + k as u32 + 1),
                        None => {
                            starts.insert(g.addr + k as u32 + 1);
                        }
                    }
                }
            }
            // Go's recovery resumes at the call of `deferreturn`, which nothing else leads to.
            let Some(back) = im.funcs.iter().find(|f| f.1 == "runtime.deferreturn").map(|f| *f.0) else { continue };
            for k in 0..d.len().saturating_sub(5) {
                let next = g.addr + k as u32 + 5;
                if d[k] == 0xe8 && next.wrapping_add(u32::from_le_bytes(d[k + 1..k + 5].try_into().unwrap())) == back && im.fde_at(next).is_none() {
                    starts.insert(next - 5);
                }
            }
        }
    }

    // Code outside of any FDE. Calls found there may lead to more.
    let mut seen = BTreeSet::new();
    let mut queue: Vec<u32> = starts.iter().copied().filter(|&a| im.fde_at(a).is_none()).collect();
    while let Some(a) = queue.pop() {
        let mut r = Refs::default();
        crawl(im, a, &mut r, &mut seen);
        for t in r.calls.iter().chain(&r.taken).copied() {
            match im.fde_at(t) {
                None => {
                    if starts.insert(t) {
                        queue.push(t);
                    }
                }
                Some(f) if f.start == t => {
                    starts.insert(t);
                }
                Some(_) => inner.push(t),
            }
        }
        refs.jumps.extend(r.jumps.iter().filter(|j| im.fde_at(j.1).is_some()));
    }

    // ---- FDEs that are only jumped to belong to the jumping function, if that is unique
    let mut parents: HashMap<u32, BTreeSet<u32>> = HashMap::default();
    for &(from, to) in &refs.jumps {
        if let Some(f) = im.fde_at(to) {
            if f.start != from {
                parents.entry(f.start).or_default().insert(from);
            }
        }
    }
    for f in &im.fdes {
        for &p in &f.pads {
            if let Some(g) = im.fde_at(p) {
                if g.start != f.start {
                    parents.entry(g.start).or_default().insert(f.start);
                }
            }
        }
    }
    let mut parent: HashMap<u32, u32> = HashMap::default();
    for f in &im.fdes {
        if starts.contains(&f.start) {
            continue;
        }
        match parents.get(&f.start) {
            Some(p) if p.len() == 1 => {
                parent.insert(f.start, *p.iter().next().unwrap());
            }
            _ => {
                starts.insert(f.start);
            }
        }
    }
    // The owner of an FDE: follow pieces of pieces.
    let owner = |mut a: u32, starts: &BTreeSet<u32>| {
        for _ in 0..8 {
            if starts.contains(&a) {
                return Some(a);
            }
            a = *parent.get(&a)?;
        }
        None
    };
    let orphans: Vec<u32> = im.fdes.iter().map(|f| f.start).filter(|&a| owner(a, &starts).is_none()).collect();
    starts.extend(orphans);

    // ---- other entry points
    let mut root = |at: u32| {
        if let Some(f) = im.fde_at(at) {
            if let Some(o) = owner(f.start, &starts) {
                if at != o {
                    roots.entry(o).or_default().insert(at);
                }
            }
        }
    };
    for a in inner {
        root(a);
    }
    for &(from, to) in &refs.jumps {
        // Jumps between functions to somewhere other than the start.
        if let Some(f) = im.fde_at(to) {
            let from = im.fde_at(from).map_or(from, |f| f.start);
            if f.start != from && f.start != to && owner(f.start, &starts) != owner(from, &starts) {
                root(to);
            }
        }
    }
    for f in &im.fdes {
        for &p in &f.pads {
            root(p);
        }
    }

    starts
        .iter()
        .map(|&pc| Start {
            pc,
            range: im.fde_at(pc).map(|f| (f.start, f.end)),
            roots: roots.get(&pc).map(|r| r.iter().copied().collect()).unwrap_or_default(),
        })
        .collect()
}

/// Leaves out functions that no live code, data or name leads to. Conservative.
pub fn prune(images: &[(usize, Image)], starts: &mut [Vec<Start>]) {
    let mut named: HashMap<&str, Vec<(usize, u32)>> = HashMap::default();
    for (k, (_, im)) in images.iter().enumerate() {
        for (n, (a, _)) in &im.exports {
            named.entry(n).or_default().push((k, *a));
        }
        for (n, a) in &im.old {
            named.entry(n).or_default().push((k, *a));
        }
    }
    let mut work: Vec<(usize, u32)> = vec![];
    // Libraries that nobody links are opened by name, and so may be their symbols.
    let linked: HashSet<&String> = images.iter().flat_map(|i| &i.1.needed).collect();
    // With libffi (Python's `ctypes`) any export may be called.
    let scripted = images.iter().any(|i| i.1.exports.contains_key("ffi_call"));
    for (k, (_, im)) in images.iter().enumerate() {
        work.push((k, im.entry));
        work.extend(im.pointers.iter().map(|&p| (k, p)));
        work.extend(im.wanted.iter().filter_map(|n| named.get(&n[..])).flatten());
        if scripted || !linked.contains(&im.soname) {
            work.extend(im.exports.values().map(|e| (k, e.0)));
        }
    }
    // `dlsym`: the name must be in the data, perhaps as the suffix of another string.
    let word = |c: u8| c == b'_' || c.is_ascii_alphanumeric();
    let min_name = named.keys().map(|k| k.len()).min().unwrap_or(usize::MAX);
    if min_name <= 80 {
        for (_, im) in images {
            for seg in im.segs.iter().filter(|s| s.filesz > 0) {
                let d = im.at(seg.addr);
                let d = &d[..d.len().min(seg.filesz as usize)];
                let mut from = 0;
                for (i, &c) in d.iter().enumerate() {
                    if word(c) {
                        continue;
                    }
                    let a = seg.addr + from as u32;
                    let len = i - from;
                    if c == 0 && len >= min_name && len <= 80 && !(im.names.0 <= a && a < im.names.1) {
                        let s = std::str::from_utf8(&d[from..i]).unwrap();
                        work.extend((0..=s.len() - min_name).filter_map(|j| named.get(&s[j..])).flatten());
                    }
                    from = i + 1;
                }
            }
        }
    }

    // ---- references
    struct Map<'a> {
        im: &'a Image,
        slots: HashMap<u32, &'a str>,
        /// FDEs, or code outside of them, that have been followed.
        done: HashSet<u32>,
        live: HashSet<u32>,
        seen: HashSet<u32>,
    }
    let mut maps: Vec<Map> = images
        .iter()
        .map(|(_, im)| Map { im, slots: im.slots.iter().map(|(a, n)| (*a, &n[..])).collect(), done: HashSet::default(), live: HashSet::default(), seen: HashSet::default() })
        .collect();
    for (k, (_, im)) in images.iter().enumerate() {
        let mut to: HashSet<u32> = HashSet::default();
        for f in &im.fdes {
            let len = (f.end - f.start) as usize;
            let code = im.at(f.start);
            for i in Decoder::with_ip(64, &code[..len.min(code.len())], f.start as u64, DecoderOptions::NONE) {
                references(im, &i, &mut |a| {
                    if let Some(g) = im.fde_at(a).filter(|g| g.start != f.start) {
                        to.insert(g.start);
                    }
                });
            }
            to.extend(f.pads.iter().filter_map(|&p| im.fde_at(p)).map(|g| g.start));
        }
        to.extend(im.exports.values().filter_map(|e| im.fde_at(e.0)).map(|g| g.start));
        work.extend(im.fdes.iter().filter(|f| !to.contains(&f.start)).map(|f| (k, f.start)));
        // Code without FDEs is followed as it is.
        work.extend(starts[k].iter().filter(|s| im.fde_at(s.pc).is_none()).map(|s| (k, s.pc)));
    }
    while let Some((k, a)) = work.pop() {
        let m = &mut maps[k];
        let im = m.im;
        if !im.is_code(a) {
            continue;
        }
        let see = |i: &Instruction, work: &mut Vec<(usize, u32)>| {
            references(im, i, &mut |t| work.push((k, t)));
            if i.memory_base() == Register::RIP || i.memory_base() == Register::None {
                if let Some(l) = m.slots.get(&(i.memory_displacement64() as u32)).and_then(|n| named.get(n)) {
                    work.extend(l);
                }
            }
        };
        // Only this PLT entry.
        if !m.live.insert(a) {
            continue;
        }
        if crate::abi::is_stub(im, a) {
            let mut d = Decoder::with_ip(64, im.at(a), a as u64, DecoderOptions::NONE);
            for _ in 0..3 {
                let i = d.decode();
                see(&i, &mut work);
                if i.flow_control() == FlowControl::IndirectBranch {
                    break;
                }
            }
            continue;
        }
        match im.fde_at(a) {
            Some(f) => {
                m.live.insert(f.start);
                if m.done.insert(f.start) {
                    let len = (f.end - f.start) as usize;
                    let code = im.at(f.start);
                    let mut d = Decoder::with_ip(64, &code[..len.min(code.len())], f.start as u64, DecoderOptions::NONE);
                    let mut i = Instruction::default();
                    while d.can_decode() {
                        d.decode_out(&mut i);
                        references(im, &i, &mut |t| {
                            if !(f.start <= t && t < f.end && matches!(i.flow_control(), FlowControl::UnconditionalBranch | FlowControl::ConditionalBranch)) {
                                work.push((k, t));
                            }
                        });
                        if i.memory_base() == Register::RIP || i.memory_base() == Register::None {
                            if let Some(l) = m.slots.get(&(i.memory_displacement64() as u32)).and_then(|n| named.get(n)) {
                                work.extend(l);
                            }
                        }
                    }
                    work.extend(f.pads.iter().map(|&p| (k, p)));
                }
            }
            None => {
                let mut at = vec![a];
                let mut i = Instruction::default();
                while let Some(start) = at.pop() {
                    if !im.is_code(start) || im.fde_at(start).is_some() || !m.seen.insert(start) {
                        continue;
                    }
                    let mut d = Decoder::with_ip(64, im.at(start), start as u64, DecoderOptions::NONE);
                    loop {
                        d.decode_out(&mut i);
                        see(&i, &mut work);
                        if i.is_invalid() || matches!(i.flow_control(), FlowControl::UnconditionalBranch | FlowControl::IndirectBranch | FlowControl::Return) {
                            break;
                        }
                        let next = i.next_ip() as u32;
                        if !im.is_code(next) || im.fde_at(next).is_some() || !m.seen.insert(next) {
                            break;
                        }
                    }
                }
            }
        }
    }
    for ((s, m), _) in starts.iter_mut().zip(&maps).zip(images) {
        s.retain(|s| m.live.contains(&s.pc) || s.range.is_some_and(|r| m.done.contains(&r.0)) || s.roots.iter().any(|r| m.live.contains(r)));
    }
}

fn references(im: &Image, i: &Instruction, to: &mut impl FnMut(u32)) {
    let mut see = |a: u64| {
        if a >> 32 == 0 && im.is_code(a as u32) {
            to(a as u32);
        }
    };
    for k in 0..i.op_count() {
        match i.op_kind(k) {
            OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64 => see(i.near_branch64()),
            OpKind::Memory => see(i.memory_displacement64()),
            OpKind::Register => {}
            _ if !im.pie => see(i.immediate(k)),
            _ => {}
        }
    }
}
