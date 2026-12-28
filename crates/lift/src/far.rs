//! Large programs that are fetched in parts. The analysis is done when packing and comes first with the
//! data; code comes when it is translated, in packs of functions that ran together, or in blocks.

use crate::abi::{self, Sig};
use crate::elf::{self, Fde, Image, Seg};
use crate::find;
use crate::func::Start;
use crate::link::{Late, More};
use crate::map::HashMap;
use crate::wasm::uleb;
use iced_x86::{Decoder, DecoderOptions, FlowControl, Mnemonic, OpKind, Register};
use std::sync::Mutex;
use std::collections::{BTreeMap, BTreeSet};

/// Granularity of presence tracking.
const GRAIN: u32 = 16;

/// Which parts of an image are present. Absent bytes read as zeros and are recorded.
pub struct Part {
    lo: u32,
    here: Vec<u64>,
    lacking: Mutex<BTreeSet<u32>>,
}

impl Part {
    fn new(lo: u32, len: u32) -> Part {
        Part { lo, here: vec![0; (len / GRAIN / 64 + 1) as usize], lacking: Default::default() }
    }
    fn grains(&self, a: u32, b: u32) -> std::ops::Range<u32> {
        (a.max(self.lo) - self.lo) / GRAIN..(b.max(self.lo) - self.lo).div_ceil(GRAIN).min(self.here.len() as u32 * 64)
    }
    fn is(&self, g: u32) -> bool {
        self.here[g as usize / 64] >> (g % 64) & 1 != 0
    }
    pub fn has(&self, a: u32, b: u32) -> bool {
        self.grains(a, b).all(|g| self.is(g))
    }
    pub fn need(&self, a: u32, b: u32) {
        let mut lacking = None;
        for g in self.grains(a, b) {
            if !self.is(g) {
                lacking.get_or_insert_with(|| self.lacking.lock().unwrap()).insert(g);
            }
        }
    }
    /// Only whole grains count.
    fn came(&mut self, a: u32, b: u32) {
        for g in (a - self.lo).div_ceil(GRAIN)..(b - self.lo) / GRAIN {
            self.here[g as usize / 64] |= 1 << (g % 64);
        }
    }
    /// Ranges missed since the last call.
    pub fn lacking(&self) -> Vec<(u32, u32)> {
        let mut v: Vec<(u32, u32)> = vec![];
        for g in std::mem::take(&mut *self.lacking.lock().unwrap()) {
            let a = self.lo + g * GRAIN;
            match v.last_mut() {
                Some(l) if l.1 == a => l.1 += GRAIN,
                _ => v.push((a, a + GRAIN)),
            }
        }
        v
    }
}

struct Reader<'a>(&'a [u8], usize);
impl Reader<'_> {
    fn num(&mut self) -> Option<u64> {
        let (mut x, mut s) = (0, 0);
        loop {
            let c = *self.0.get(self.1)?;
            self.1 += 1;
            x |= ((c & 0x7f) as u64) << s;
            if c & 0x80 == 0 {
                return Some(x);
            }
            s += 7;
            if s > 63 {
                return None;
            }
        }
    }
    fn u32(&mut self) -> Option<u32> {
        self.num().map(|x| x as u32)
    }
}

/// Input of `open`. `groups` has a number for each function; those with the same nonzero one are
/// translated together.
fn describe(im: &Image, starts: &[Start], sigs: &[Sig], groups: &[u32], flags: bool, seen: &BTreeMap<u32, Vec<u32>>) -> Vec<u8> {
    let mut v = vec![];
    let mut num = |x: u64| uleb(&mut v, x);
    for x in [im.lo, im.mem.len() as u32, im.entry, im.pie as u32, im.strict as u32 | (im.nulls as u32) << 1, flags as u32, im.segs.len() as u32] {
        num(x as u64);
    }
    for s in &im.segs {
        for x in [s.addr, s.memsz, s.filesz, s.off, s.exec as u32, s.write as u32] {
            num(x as u64);
        }
    }
    num(im.fdes.len() as u64);
    let mut at = 0;
    for f in &im.fdes {
        // FDEs may nest.
        num((f.start - at) as u64);
        num((f.end - f.start) as u64);
        at = f.start;
    }
    let mut kinds: Vec<Sig> = vec![];
    let mut which: HashMap<[u64; 8], usize> = HashMap::default();
    let of: Vec<usize> = sigs
        .iter()
        .map(|s| {
            *which.entry(s.words()).or_insert_with(|| {
                kinds.push(*s);
                kinds.len() - 1
            })
        })
        .collect();
    num(kinds.len() as u64);
    kinds.iter().flat_map(|k| k.words()).for_each(&mut num);
    num(starts.len() as u64);
    at = 0;
    for (i, s) in starts.iter().enumerate() {
        num((s.pc - at) as u64);
        at = s.pc;
        num(of[i] as u64);
        num(groups[i] as u64);
        num(s.roots.len() as u64);
        s.roots.iter().for_each(|&r| num(r as u64));
    }
    num(seen.len() as u64);
    at = 0;
    for (pc, l) in seen {
        num((pc - at) as u64);
        at = *pc;
        num(l.len() as u64);
        l.iter().for_each(|&t| num(t as u64));
    }
    v
}

/// The inverse of the above, without contents: see `Late::supply`.
pub fn open(b: &[u8]) -> Option<Late> {
    let mut r = Reader(b, 0);
    // Every item takes at least a byte.
    let fits = |n: u32| (n as usize <= b.len()).then_some(n as usize);
    let (lo, len, entry, pie, strict, flags, n) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?);
    let mut im = Image::raw(vec![0; len as usize], lo, entry);
    (im.pie, im.strict, im.nulls, im.raw) = (pie != 0, strict & 1 != 0, strict & 2 != 0, false);
    im.segs.clear();
    for _ in 0..n {
        im.segs.push(Seg { addr: r.u32()?, memsz: r.u32()?, filesz: r.u32()?, off: r.u32()?, exec: r.u32()? != 0, write: r.u32()? != 0 });
    }
    let mut at = 0;
    let n = r.u32()?;
    im.fdes.reserve_exact(fits(n)?);
    for _ in 0..n {
        at += r.u32()?;
        im.fdes.push(Fde { start: at, end: at + r.u32()?, pads: vec![] });
    }
    let mut kinds = vec![];
    for _ in 0..r.u32()? {
        let mut w = [0; 8];
        for x in &mut w {
            *x = r.num()?;
        }
        kinds.push(Sig::from_words(w));
    }
    let n = r.u32()?;
    let m = fits(n)?;
    let (mut starts, mut sigs, mut groups) = (Vec::with_capacity(m), Vec::with_capacity(m), Vec::with_capacity(m));
    at = 0;
    for _ in 0..n {
        at += r.u32()?;
        sigs.push(*kinds.get(r.u32()? as usize)?);
        groups.push(r.u32()?);
        let roots = (0..r.u32()?).map(|_| r.u32()).collect::<Option<_>>()?;
        starts.push(Start { pc: at, range: im.fde_at(at).map(|f| (f.start, f.end)), roots });
    }
    let mut seen = HashMap::default();
    at = 0;
    for _ in 0..r.u32()? {
        at += r.u32()?;
        let l = (0..r.u32()?).map(|_| r.u32()).collect::<Option<_>>()?;
        seen.insert(at, l);
    }
    im.part = Some(Part::new(lo, len));
    let mut l = Late::known(im, starts, sigs, groups, flags != 0);
    l.seen = seen;
    Some(l)
}

impl Late {
    /// Ranges of the file: offset and length.
    pub fn supply(&mut self, mut b: &[u8], ranges: &[(u32, u32)]) {
        let im = self.image();
        let (lo, segs, mem, part) = (im.lo, &im.segs, &mut im.mem, im.part.as_mut().unwrap());
        for &(off, n) in ranges {
            let (now, rest) = b.split_at(n as usize);
            b = rest;
            for s in segs {
                let (x, y) = (off.max(s.off), (off + n).min(s.off + s.filesz));
                if x < y {
                    let a = s.addr + (x - s.off);
                    mem[(a - lo) as usize..][..(y - x) as usize].copy_from_slice(&now[(x - off) as usize..(y - off) as usize]);
                    // Zero-filled part of a segment: always present.
                    let (from, to) = (a, if y == s.off + s.filesz { s.addr + s.memsz.max(s.filesz) } else { a + (y - x) });
                    let to = if y == s.off + s.filesz { to.next_multiple_of(GRAIN) } else { to };
                    let from = if x == s.off { from / GRAIN * GRAIN } else { from };
                    part.came(from.max(lo), to);
                }
            }
        }
    }
}

/// What a page fetches: byte ranges of the program.
pub struct Pack {
    /// The runs that need it. All, for the initial one.
    pub runs: Vec<usize>,
    pub ranges: Vec<(u32, u32)>,
}

pub struct Far {
    pub index: Vec<u8>,
    pub packs: Vec<Pack>,
    /// End of the program in memory. It must have a fixed address.
    pub end: u32,
    /// Offset and length of the code in the file.
    pub code_at: (u32, u32),
    /// Load address of offset 0, by the code segment.
    pub base: u32,
    /// Code size, and how much of it is packed because it ran or may be data.
    pub code: (u32, u32, u32),
}

/// Padding between functions.
fn padding(b: &[u8]) -> bool {
    b.iter().all(|&c| c == 0xcc || c == 0 || c == 0x90) || {
        let mut d = Decoder::with_ip(64, b, 0, DecoderOptions::NONE);
        let mut fine = true;
        while d.can_decode() && fine {
            let i = d.decode();
            // `nop word [rax + rax]`, `xchg ax, ax`, `lea rsi, [rsi]`
            fine = matches!(i.mnemonic(), Mnemonic::Nop | Mnemonic::Int3 | Mnemonic::Endbr64) || i.mnemonic() == Mnemonic::Xchg && i.op0_register() == i.op1_register() || i.mnemonic() == Mnemonic::Lea && i.op0_register() == i.memory_base() && i.memory_index() == Register::None && i.memory_displacement64() == 0;
        }
        fine
    }
}


/// Recorded during a run.
#[derive(Default)]
pub struct Run {
    pub at: Vec<u32>,
    /// Pointer calls: return address, target, count.
    pub calls: Vec<(u32, u32, u32)>,
}

/// Main targets of pointer calls that mostly go to a few.
pub fn targets<'a>(calls: impl Iterator<Item = &'a (u32, u32, u32)>) -> BTreeMap<u32, Vec<u32>> {
    let mut all: BTreeMap<u32, BTreeMap<u32, u64>> = BTreeMap::new();
    for &(at, to, n) in calls {
        *all.entry(at).or_default().entry(to).or_default() += n as u64;
    }
    let few = |l: BTreeMap<u32, u64>| {
        let sum: u64 = l.values().sum();
        let mut l: Vec<(u64, u32)> = l.into_iter().map(|(t, n)| (n, t)).filter(|x| x.0 * 12 >= sum).collect();
        l.sort_by_key(|x| (std::cmp::Reverse(x.0), x.1));
        l.truncate(4);
        l.into_iter().map(|x| x.1).collect()
    };
    all.into_iter().map(|(at, l)| (at, few(l))).filter(|x: &(u32, Vec<u32>)| !x.1.is_empty()).collect()
}

/// Merges small sets of runs into others: some runs fetch too much, but with fewer requests.
fn merge(used: &mut [Vec<usize>], size: impl Fn(usize) -> u32) {
    const ENOUGH: u32 = 48 << 10;
    let mut sets: BTreeMap<Vec<usize>, u32> = BTreeMap::new();
    for (i, u) in used.iter().enumerate().filter(|x| !x.1.is_empty()) {
        *sets.entry(u.clone()).or_default() += size(i);
    }
    let mut to: BTreeMap<Vec<usize>, Vec<usize>> = BTreeMap::new();
    while let Some((s, n)) = sets.iter().filter(|x| *x.1 < ENOUGH).min_by_key(|x| x.1).map(|(s, n)| (s.clone(), *n)) {
        // Cost of each choice, in bytes.
        let missing = |a: &[usize], b: &[usize]| a.iter().filter(|x| !b.contains(x)).count() as u64;
        let Some(t) = sets.iter().filter(|x| *x.0 != s).min_by_key(|(t, m)| missing(t, &s) * n as u64 + missing(&s, t) * **m as u64).map(|x| x.0.clone()) else { break };
        let mut both: Vec<usize> = s.iter().chain(&t).copied().collect();
        both.sort();
        both.dedup();
        let sum = sets.remove(&s).unwrap() + sets.remove(&t).unwrap();
        *sets.entry(both.clone()).or_default() += sum;
        for x in [s, t] {
            if x != both {
                to.insert(x, both.clone());
            }
        }
    }
    for u in used.iter_mut() {
        while let Some(t) = to.get(u) {
            *u = t.clone();
        }
    }
}

pub fn pack(b: &[u8], runs: &[Run]) -> Result<Far, String> {
    let h = elf::header(b)?;
    if h.pie {
        return Err("only programs for a fixed address can come in parts".into());
    }
    let mut im = Image::load(b, 0)?;
    if im.interp.is_some() {
        return Err("only static programs can come in parts".into());
    }
    let starts = find::functions(&im);
    let flags = !crate::fenv::readers(&im, &starts).is_empty();
    let sigs = abi::signatures(&im, &starts);
    im.found();
    let end = |i: usize| {
        let next = starts.get(i + 1).map_or(im.end(), |s: &Start| s.pc);
        im.fde_at(starts[i].pc).map_or(next, |f| f.end.min(next))
    };
    let at = |pc: u32| starts.partition_point(|s| s.pc <= pc).checked_sub(1);

    // ---- code that is read as data must be present from the start
    let mut data: Vec<(u32, u32)> = vec![];
    for i in 0..starts.len() {
        let code = im.at(starts[i].pc);
        let len = (end(i) - starts[i].pc) as usize;
        let mut d = Decoder::with_ip(64, &code[..len.min(code.len())], starts[i].pc as u64, DecoderOptions::NONE);
        while d.can_decode() {
            let x = d.decode();
            if !matches!(x.flow_control(), FlowControl::Next | FlowControl::IndirectCall | FlowControl::IndirectBranch) || x.mnemonic() == Mnemonic::Nop {
                continue;
            }
            for k in 0..x.op_count() {
                let (addr, read) = match x.op_kind(k) {
                    OpKind::Memory => (x.memory_displacement64(), x.mnemonic() != Mnemonic::Lea),
                    OpKind::Immediate32 | OpKind::Immediate32to64 | OpKind::Immediate64 if matches!(x.mnemonic(), Mnemonic::Mov | Mnemonic::Push) => (x.immediate(k), false),
                    _ => continue,
                };
                if addr >> 32 != 0 || !im.is_code(addr as u32) {
                    continue;
                }
                let t = addr as u32;
                // Hand-written code has tables between functions. Compiled code only takes addresses of
                // functions.
                let function = im.fde_at(t).is_some() || im.fde_at(x.ip() as u32).is_some() && find::runs_to_an_end(&im, t);
                if read || !function {
                    if let Some(j) = at(t) {
                        data.push((t, starts.get(j + 1).map_or(im.end(), |s| s.pc)));
                    }
                }
            }
        }
    }
    for i in 0..starts.len() {
        let (a, b) = (end(i), starts.get(i + 1).map_or(im.end(), |s| s.pc));
        for s in im.segs.iter().filter(|s| s.exec) {
            let (a, b) = (a.max(s.addr), b.min(s.addr + s.filesz));
            if a < b && !padding(&im.at(a)[..(b - a) as usize]) {
                data.push((a, b));
            }
        }
    }
    let first = starts.first().map_or(im.end(), |s| s.pc);
    for s in im.segs.iter().filter(|s| s.exec && s.addr < first) {
        data.push((s.addr, first.min(s.addr + s.filesz)));
    }

    // ---- the initial pack: everything outside of code, and that
    let mut code = vec![false; b.len() / GRAIN as usize + 1];
    let segs = im.segs.clone();
    let grain = |a: u32| segs.iter().find(|s| a >= s.addr && a - s.addr < s.filesz).map(|s| ((a - s.addr + s.off) / GRAIN) as usize);
    let mut size = (0, 0, 0);
    let code_at = im.segs.iter().filter(|s| s.exec).fold((u32::MAX, 0), |(a, e): (u32, u32), s| (a.min(s.off), e.max(s.off + s.filesz)));
    let code_at = (code_at.0 / GRAIN * GRAIN, code_at.1 - code_at.0 / GRAIN * GRAIN);
    for s in im.segs.iter().filter(|s| s.exec) {
        code[(s.off / GRAIN) as usize..=((s.off + s.filesz - 1) / GRAIN) as usize].fill(true);
        size.0 += s.filesz;
    }
    for (x, y) in &data {
        let mut a = *x;
        while a < *y {
            if let Some(g) = grain(a).filter(|&g| code[g]) {
                code[g] = false;
                size.2 += GRAIN;
            }
            a = (a / GRAIN + 1) * GRAIN;
        }
    }
    let ranges = |mut is: Box<dyn FnMut(usize) -> bool + '_>| {
        let mut v: Vec<(u32, u32)> = vec![];
        for g in 0..b.len().div_ceil(GRAIN as usize) {
            if is(g) {
                let (a, n) = (g as u32 * GRAIN, GRAIN.min(b.len() as u32 - g as u32 * GRAIN));
                match v.last_mut() {
                    Some(l) if l.0 + l.1 == a => l.1 += n,
                    _ => v.push((a, n)),
                }
            }
        }
        v
    };
    let mut packs = vec![Pack { runs: (0..runs.len()).collect(), ranges: ranges(Box::new(|g| !code[g])) }];

    let sizes: Vec<u32> = (0..starts.len()).map(|i| end(i) - starts[i].pc).collect();
    // ---- functions that ran, by set of runs
    let mut l = Late::known(im, starts.clone(), sigs.clone(), vec![0; starts.len()], flags);
    let mut used: Vec<Vec<usize>> = vec![vec![]; starts.len()];
    let calls: Vec<_> = runs.iter().flat_map(|r| {
        let all: u64 = r.calls.iter().map(|c| c.2 as u64).sum::<u64>().max(1);
        r.calls.iter().map(move |c| (c.0, c.1, (c.2 as u64 * 1_000_000_000 / all) as u32 + 1))
    }).collect();
    let seen = targets(calls.iter());
    for (r, run) in runs.iter().enumerate() {
        for i in run.at.iter().filter_map(|&pc| l.at(pc)) {
            if used[i].last() != Some(&r) {
                used[i].push(r);
            }
        }
    }
    merge(&mut used, |i| sizes[i]);
    let mut sets: Vec<Vec<usize>> = used.iter().filter(|u| !u.is_empty()).cloned().collect();
    sets.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    sets.dedup();
    let set_id: HashMap<&[usize], u32> = sets.iter().enumerate().map(|(i, s)| (&s[..], i as u32 + 1)).collect();
    let groups: Vec<u32> = used.iter().map(|u| set_id.get(&u[..]).copied().unwrap_or(0)).collect();
    let index = describe(l.image(), &starts, &sigs, &groups, flags, &seen);
    drop(l);

    // A pack contains what the translator reads while translating its group.
    let cut = |ranges: &[(u32, u32)]| {
        let total: usize = ranges.iter().map(|&(_, n)| n as usize).sum();
        let mut out = Vec::with_capacity(total);
        for &(o, n) in ranges {
            out.extend_from_slice(&b[o as usize..(o + n) as usize]);
        }
        out
    };
    let pack0_bytes = cut(&packs[0].ranges);
    let mut had = vec![BTreeSet::new()];
    for (k, s) in sets.into_iter().enumerate() {
        // Start fresh each time: packs arrive in any order.
        let mut late = open(&index).ok_or("this can't be described")?;
        late.supply(&pack0_bytes, &packs[0].ranges);
        let one = groups.iter().position(|&g| g == k as u32 + 1).unwrap();
        let mut have = BTreeSet::new();
        loop {
            match late.more(starts[one].pc, [0; 3], 0) {
                More::Need(r) => {
                    let grains: Vec<u32> = r.iter().flat_map(|&(o, n)| o / GRAIN..(o + n).div_ceil(GRAIN)).filter(|&g| (g * GRAIN) < b.len() as u32).collect();
                    let r: Vec<_> = grains.iter().map(|&g| (g * GRAIN, GRAIN.min(b.len() as u32 - g * GRAIN))).collect();
                    late.supply(&cut(&r), &r);
                    have.extend(grains);
                }
                _ => break,
            }
        }
        size.1 += have.len() as u32 * GRAIN;
        // Skip what all of these runs have anyway.
        for (o, before) in packs.iter().zip(&had).skip(1) {
            if s.iter().all(|r| o.runs.contains(r)) {
                have.retain(|g| !before.contains(g));
            }
        }
        let mut pack_ranges: Vec<(u32, u32)> = vec![];
        for &g in &have {
            let (a, n) = (g * GRAIN, GRAIN.min(b.len() as u32 - g * GRAIN));
            match pack_ranges.last_mut() {
                Some(l) if l.0 + l.1 == a => l.1 += n,
                _ => pack_ranges.push((a, n)),
            }
        }
        packs.push(Pack { runs: s, ranges: pack_ranges });
        had.push(have);
    }
    let base = segs.iter().find(|s| s.exec).map_or(0, |s| s.addr.wrapping_sub(s.off));
    Ok(Far { index, packs, base, end: h.hi as u32, code_at, code: size })
}
