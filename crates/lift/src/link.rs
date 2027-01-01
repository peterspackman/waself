//! Links programs, their files and the kernel into one WebAssembly module.

use crate::elf::{self, Image};
use crate::find;
use crate::func::{self, Ctx, Funcs, Out, Start};
use crate::gen::Env;
use crate::abi::{self, Sig, FAR};
use crate::wasm::{func_body, op, uleb, v, Code, Module, I32, I64, V128};
use crate::map::{HashMap, HashSet};
use std::collections::BTreeMap;

pub enum Kind {
    File(Vec<u8>),
    /// Fetched on demand by the host, which knows it by its place among these, `no`. `end`: of a
    /// fixed-address program in memory, or 0.
    Far { no: u32, len: u32, end: u32 },
    Dir,
    Link(Vec<u8>),
}

pub struct Item {
    pub path: Vec<u8>,
    pub mode: u32,
    pub mtime: u32,
    pub kind: Kind,
}

#[derive(Default)]
pub struct Bundle {
    pub files: Vec<Item>,
    pub program: Vec<u8>,
    pub args: Vec<Vec<u8>>,
    pub env: Vec<Vec<u8>>,
    pub cwd: Vec<u8>,
    /// Arguments given at run time replace `args[1..]` instead of following them.
    pub replace_args: bool,
    /// Also translate functions that seem unused.
    pub everything: bool,
    /// Name functions, for stack traces.
    pub names: bool,
    /// Bit 0: report AVX2 and FMA. Bit 1: trace system calls. Bit 2: stress test. `LAZY`. `EXACT`.
    pub features: u32,
    /// With `LAZY`: functions of other files to translate as well, as recorded in a run. By `file_key`;
    /// addresses are relative to the load address.
    pub used: HashMap<(u32, u32), Vec<u32>>,
    /// Contents of `Kind::Far` files of which recorded functions are translated.
    pub away: HashMap<usize, Vec<u8>>,
}
/// Recognizes a file: its length, and a hash of the start, which has the build ID. As in web/engine.js.
pub fn file_key(b: &[u8]) -> (u32, u32) {
    (b.len() as u32, b.iter().take(1 << 16).fold(0x811c_9dc5, |h, &c| (h ^ c as u32).wrapping_mul(0x0100_0193)))
}
/// Only `program` is translated in advance.
pub const LAZY: u32 = 8;
/// Rounding modes and exceptions work. For run-time translation this is a bit of `gen::HOST`.
pub const EXACT: u32 = 16;
/// From here on: files that the host has from the start.
pub const FAR_FILES: u32 = 1 << 31;
/// Leaves the lowest addresses to non-PIE programs that turn up later.
const ROOM: u64 = 96 << 20;
/// Room for the data of programs with absent parts, and the kernel.
const SPACE: u64 = 192 << 20;

#[derive(Default)]
pub struct Report {
    pub images: u32,
    /// Where each translated file is loaded.
    pub bases: Vec<(Vec<u8>, u32)>,
    pub functions: u32,
    pub twins: u32,
    /// Who may read floating-point exceptions, which takes `EXACT`.
    pub flags: Option<String>,
    /// Files that use functions which take `EXACT`, and one of these.
    pub controls: Vec<(Vec<u8>, String)>,
    pub instructions: u64,
    /// Size of machine code and of its wasm.
    pub machine: u64,
    pub wasm: u64,
    /// Indirect jumps without a recognised table.
    pub lookups: Vec<u32>,
    /// ELF files that weren't translated, and why.
    pub skipped: Vec<(Vec<u8>, String)>,
    /// Untranslated instructions: name -> count.
    pub unsupported: BTreeMap<String, u32>,
}

/// Addresses below belong to the kernel.
const LOW: u32 = 0x20_0000;
const PAGE: u32 = 0x1_0000;

fn word(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn text(b: &mut Vec<u8>, s: &[u8]) {
    word(b, s.len() as u32);
    b.extend_from_slice(s);
}
fn texts(b: &mut Vec<u8>, l: &[Vec<u8>]) {
    word(b, l.len() as u32);
    l.iter().for_each(|s| text(b, s));
}

/// The kernel functions that translated code calls.
const CALLS: [&str; 25] = [
    "syscall", "tick", "trap", "x87", "x87_flags", "cpuid", "rdtsc", "mulhu", "mulhs", "divu", "divs", "rep_movs", "rep_stos", "rep_scan", "fmadd", "fmaddf", "crc32",
    "unsupported", "exotic", "fp64", "fp32", "fpv64", "fpv32", "fpcv", "set_mxcsr",
];
fn env(f: impl Fn(&str) -> u32, helper: u32, several: u32, cpu: u32) -> Env {
    Env {
        cpu,
        far: helper,
        stray: helper + 1,
        go: helper + 2,
        jump: helper + 3,
        rest: helper + 4,
        several,
        syscall: f("syscall"),
        tick: f("tick"),
        trap: f("trap"),
        x87: f("x87"),
        x87_flags: f("x87_flags"),
        cpuid: f("cpuid"),
        rdtsc: f("rdtsc"),
        mulhu: f("mulhu"),
        mulhs: f("mulhs"),
        divu: f("divu"),
        divs: f("divs"),
        rep_movs: f("rep_movs"),
        rep_stos: f("rep_stos"),
        rep_scan: f("rep_scan"),
        fma: f("fmadd"),
        fmaf: f("fmaddf"),
        fp64: f("fp64"),
        fp32: f("fp32"),
        fpv64: f("fpv64"),
        fpv32: f("fpv32"),
        fpcv: f("fpcv"),
        set_mxcsr: f("set_mxcsr"),
        crc32: f("crc32"),
        unsupported: f("unsupported"),
        exotic: f("exotic"),
    }
}

/// Number of helpers before the translated functions: see `helpers`.
const HELPERS: u32 = 10 + SEVERAL;
/// Table slots before those of translated functions.
const FIXED: u32 = 3;
const RETURNS: [u8; 3] = [I32, I64, V128];

/// Translated functions take an entry number (0 for calls) and the remaining wasm stack budget, then
/// registers. They return the return address, `rax` and `xmm0`, with `rsp` restored. Otherwise they
/// return 1 (yield) or 2 (continue at `CPU.pc`), with all registers in `CPU`.
///
/// Helpers, in this order:
/// * `far(pc, budget, return address, rsp)` calls any address.
/// * `stray(pc, rax, xmm0, rsp)` handles returns to other places, and passes on 1 and 2.
/// * `go(pc)` returns with registers in `CPU`.
/// * `jump(pc, budget, usual)` tail-calls any address.
/// * `rest(pc)` yields, to continue at `pc` later.
/// * `enter(pc, budget) -> pc` is for the kernel.
/// * `missed(pc, budget, _)` is the table entry of untranslated addresses.
/// * `other(budget, rsp, rdi, cache line)` calls table entries from `own` on, which are in other modules:
///   see `Code::leave`. It takes wasm stack, so it unwinds when there is none left.
///
/// The last result is for `wasm::hints`.
fn helpers(m: &mut Module, cpu: u32, cache: u32, fill: u32, miss: u32, f0: u32, own: u32, note: Option<(u32, u32)>) -> (Vec<u32>, Vec<u8>, [(u32, Vec<u32>); 2]) {
    use op::*;
    let table = m.typ(&TABLE, &RETURNS);
    let mut types = vec![
        m.typ(&[I32, I32, I32, I64, I64], &RETURNS),
        m.typ(&[I32, I64, V128, I64], &RETURNS),
        m.typ(&[I32], &RETURNS),
        m.typ(&[I32, I32, I32], &RETURNS),
        m.typ(&[I32], &RETURNS),
        m.typ(&[I32, I32], &[I32]),
        table,
    ];
    let (rax, rsp, rdi, xmm0, pc) = (cpu, cpu + 32, cpu + 56, cpu + crate::gen::cpu::XMM, cpu + func::PC);
    let (go, jump) = (f0 + 2, f0 + 3);
    let (far_miss, jump_miss) = (f0 + 7 + SEVERAL, f0 + 8 + SEVERAL);
    let other = f0 + 9 + SEVERAL;
    let away = |c: &mut Code, line: u32, args: &dyn Fn(&mut Code)| {
        c.get(line).mem(I32_LOAD, cache + 4).i32c(own as i32).op(I32_GE_U).if_();
        args(c);
        c.get(line).op(RETURN_CALL).u(other).end();
    };
    let from_cpu = |c: &mut Code| {
        c.get(1).i32c(0).mem(I64_LOAD, rsp).i64c(8).op(I64_ADD).i32c(0).mem(I64_LOAD, rdi);
    };
    let mut out = vec![];

    // far(pc, budget, ret, sp, rdi)
    let mut c = Code::default();
    // Samples one in 16 calls.
    if let Some((count, note)) = note {
        c.i32c(0).i32c(0).mem(I32_LOAD, count).i32c(1).op(I32_SUB).tee(5).mem(I32_STORE, count);
        c.get(5).i32c(0).op(I32_LT_S).rarely().if_().get(2).get(0).call(note).end();
    }
    c.i32c(0).get(3).i64c(8).op(I64_SUB).tee(6).mem(I64_STORE, rsp);
    c.get(6).op(I32_WRAP).get(2).op(I64_EXTEND_I32_U).mem(I64_STORE, 0);
    // Keep the hit path free of `call fill`, so that engines don't inline it or spill live registers.
    func::line(&mut c, 0);
    c.tee(5).mem(I32_LOAD, cache).get(0).op(I32_NE).rarely().if_();
    c.get(0).get(1).get(3).get(4).get(5).op(RETURN_CALL).u(far_miss).end();
    away(&mut c, 5, &|c| _ = c.get(1).get(3).get(4));
    c.get(5).mem(I32_LOAD, cache + 8).get(1).get(3).get(4).get(5).mem(I32_LOAD, cache + 4).op(RETURN_CALL_INDIRECT).u(table).u(0).end();
    let head = func_body(&mut out, &[I32, I64], &c.b);
    let cold = |c: &Code, head: u32| c.cold.iter().map(|p| p + head).collect();
    let far_cold = (f0, cold(&c, head));

    // stray
    let mut c = Code::default();
    c.get(0).i32c(3).op(I32_GE_U).if_();
    c.i32c(0).get(1).mem(I64_STORE, rax).i32c(0).get(2).vmem(v::STORE, xmm0).i32c(0).get(3).mem(I64_STORE, rsp);
    c.i32c(0).get(0).mem(I32_STORE, pc).i32c(2).i64c(0).v128_zero().op(RETURN).end();
    c.get(0).i64c(0).v128_zero().end();
    func_body(&mut out, &[], &c.b);

    let mut c = Code::default();
    c.get(0).i32c(1).op(I32_NE).if_().i32c(0).get(0).mem(I32_STORE, pc).i32c(2).set(0).end();
    c.get(0).i64c(0).v128_zero().end();
    func_body(&mut out, &[], &c.b);

    // jump: functions can only take over a call as a whole
    let mut c = Code::default();
    func::line(&mut c, 0);
    c.tee(3).mem(I32_LOAD, cache).get(0).op(I32_NE).rarely().if_();
    c.get(0).get(1).get(2).get(3).op(RETURN_CALL).u(jump_miss).end();
    c.get(3).mem(I32_LOAD, cache + 8).tee(4).get(2).op(I32_OR).op(I32_EQZ).if_().get(0).op(RETURN_CALL).u(go).end();
    away(&mut c, 3, &from_cpu);
    c.get(4).get(1).i32c(0).mem(I64_LOAD, rsp).i64c(8).op(I64_ADD).i32c(0).mem(I64_LOAD, rdi).get(3).mem(I32_LOAD, cache + 4).op(RETURN_CALL_INDIRECT).u(table).u(0).end();
    let head = func_body(&mut out, &[I32, I32], &c.b);
    let jump_cold = (f0 + 3, cold(&c, head));

    let mut c = Code::default();
    c.i32c(0).get(0).mem(I32_STORE, pc).i32c(1).i64c(0).v128_zero().end();
    func_body(&mut out, &[], &c.b);

    let mut c = Code::default();
    let (sp, ax, x0) = (2, 3, 4);
    c.i32c(0).mem(I64_LOAD, rsp).set(sp);
    c.get(0).get(1).i32c(1).call(jump).set(x0).set(ax).tee(0).i32c(3).op(I32_GE_U).if_();
    c.i32c(0).get(ax).mem(I64_STORE, rax).i32c(0).get(x0).vmem(v::STORE, xmm0);
    c.i32c(0).get(sp).i64c(8).op(I64_ADD).mem(I64_STORE, rsp).get(0).op(RETURN).end();
    c.i32c(1).i32c(0).mem(I32_LOAD, pc).get(0).i32c(1).op(I32_EQ).op(SELECT).end();
    func_body(&mut out, &[I64, I64, V128], &c.b);

    // missed(entry, budget, sp, rdi)
    let mut c = Code::default();
    c.i32c(0).get(3).mem(I64_STORE, rdi).get(0).get(1).call(miss).op(RETURN_CALL).u(go).end();
    func_body(&mut out, &[], &c.b);
    move_several(m, cpu, &mut types, &mut out);

    // far_miss(pc, budget, sp, rdi, line)
    types.push(m.typ(&[I32, I32, I64, I64, I32], &RETURNS));
    let mut c = Code::default();
    c.get(0).call(fill).op(DROP);
    away(&mut c, 4, &|c| _ = c.get(1).get(2).get(3));
    c.get(4).mem(I32_LOAD, cache + 8).get(1).get(2).get(3).get(4).mem(I32_LOAD, cache + 4).op(RETURN_CALL_INDIRECT).u(table).u(0).end();
    func_body(&mut out, &[], &c.b);

    // jump_miss(pc, budget, usual, line)
    types.push(m.typ(&[I32, I32, I32, I32], &RETURNS));
    let mut c = Code::default();
    c.get(0).call(fill).op(DROP);
    c.get(3).mem(I32_LOAD, cache + 8).tee(4).get(2).op(I32_OR).op(I32_EQZ).if_().get(0).op(RETURN_CALL).u(go).end();
    away(&mut c, 3, &from_cpu);
    c.get(4).get(1).i32c(0).mem(I64_LOAD, rsp).i64c(8).op(I64_ADD).i32c(0).mem(I64_LOAD, rdi).get(3).mem(I32_LOAD, cache + 4).op(RETURN_CALL_INDIRECT).u(table).u(0).end();
    func_body(&mut out, &[I32], &c.b);

    // other(budget, sp, rdi, line)
    types.push(m.typ(&[I32, I64, I64, I32], &RETURNS));
    let mut c = Code::default();
    c.get(0).i32c(256).op(I32_SUB).tee(0).i32c(0).op(I32_LT_S).if_();
    c.i32c(0).get(2).mem(I64_STORE, rdi).get(3).mem(I32_LOAD, cache).op(RETURN_CALL).u(go).end();
    c.get(3).mem(I32_LOAD, cache + 8).get(0).get(1).get(2).get(3).mem(I32_LOAD, cache + 4).op(CALL_INDIRECT).u(table).u(0).end();
    func_body(&mut out, &[], &c.b);
    (types, out, [far_cold, jump_cold])
}

/// Functions that store or load 2 to 16 registers. The first parameter is a mask, registers are the
/// others or the results, lowest first.
const SEVERAL: u32 = 15 * 4;
pub fn several(n: u32, vectors: bool, load: bool) -> u32 {
    (n - 2) * 4 + vectors as u32 * 2 + load as u32
}
fn move_several(m: &mut Module, cpu: u32, types: &mut Vec<u32>, out: &mut Vec<u8>) {
    use op::*;
    for n in 2..=16 {
        for vectors in [false, true] {
            for load in [false, true] {
                let regs = vec![if vectors { V128 } else { I64 }; n];
                types.push(if load { m.typ(&[I32], &regs) } else { m.typ(&[&[I32][..], &regs].concat(), &[]) });
                let mut c = Code::default();
                for k in 0..n as u32 {
                    c.get(0).op(I32_CTZ).i32c(if vectors { 4 } else { 3 }).op(I32_SHL);
                    if !load {
                        c.get(1 + k);
                    }
                    match (vectors, load) {
                        (false, false) => c.mem(I64_STORE, cpu),
                        (false, true) => c.mem(I64_LOAD, cpu),
                        (true, false) => c.vmem(v::STORE, cpu + crate::gen::cpu::XMM),
                        (true, true) => c.vmem(v::LOAD, cpu + crate::gen::cpu::XMM),
                    };
                    if k + 1 < n as u32 {
                        c.get(0).get(0).i32c(1).op(I32_SUB).op(I32_AND).set(0);
                    }
                }
                func_body(out, &[], &c.end().b);
            }
        }
    }
}

/// The type of functions in the table: `(entry, budget, rsp, rdi)`.
const TABLE: [u8; 4] = [I32, I32, I64, I64];

/// Table entry of a translated function: loads the remaining arguments from `CPU`.
fn thunk(out: &mut Vec<u8>, cpu: u32, f: u32, sig: &Sig) {
    use op::*;
    let mut c = Code::default();
    let load = |c: &mut Code, r: usize| {
        if r < 16 {
            c.i32c(0).mem(I64_LOAD, cpu + 8 * r as u32);
        } else {
            c.i32c(0).vmem(v::LOAD, cpu + crate::gen::cpu::XMM + 16 * (r as u32 - 16));
        }
    };
    if sig.args & abi::RDI == 0 && sig.reads & abi::RDI != 0 {
        c.i32c(0).get(3).mem(I64_STORE, cpu + 56);
    }
    c.get(0).get(1);
    for r in abi::order(sig.args) {
        match r {
            4 => {
                c.get(2);
            }
            7 => {
                c.get(3);
            }
            _ => load(&mut c, r),
        }
    }
    if sig.rets == abi::RESULTS {
        c.op(RETURN_CALL).u(f);
    } else {
        c.call(f);
        if sig.rets & abi::XMM0 == 0 {
            c.op(DROP);
            if sig.rets & abi::RAX == 0 {
                c.op(DROP);
                load(&mut c, 0);
            }
            load(&mut c, 16);
        } else {
            c.set(4).op(DROP);
            load(&mut c, 0);
            c.get(4);
        }
    }
    c.end();
    func_body(out, if sig.rets == abi::XMM0 { &[V128] } else { &[] }, &c.b);
}

fn sig_type(m: &mut Module, known: &mut HashMap<u64, u32>, args: u64) -> u32 {
    *known.entry(args).or_insert_with(|| {
        let mut p = vec![I32, I32];
        p.extend(abi::order(args).map(|r| if r < 16 { I64 } else { V128 }));
        m.typ(&p, &RETURNS)
    })
}

fn translate(jobs: &[(Ctx, &Start, u32)], progress: &(dyn Fn(usize) + Sync)) -> Vec<Vec<Out>> {
    #[cfg(target_family = "wasm")]
    {
        jobs.iter()
            .enumerate()
            .map(|(i, (cx, s, t))| {
                progress(i);
                func::translate(cx, s, *t)
            })
            .collect()
    }
    #[cfg(not(target_family = "wasm"))]
    {
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
        let next = AtomicUsize::new(0);
        let n = std::thread::available_parallelism().map_or(1, |n| n.get());
        let mut all: Vec<(usize, Vec<Vec<Out>>)> = std::thread::scope(|s| {
            let work = || {
                let mut mine = vec![];
                loop {
                    let at = next.fetch_add(64, Relaxed);
                    if at >= jobs.len() {
                        return mine;
                    }
                    progress(at);
                    let part = &jobs[at..(at + 64).min(jobs.len())];
                    mine.push((at, part.iter().map(|(cx, s, t)| func::translate(cx, s, *t)).collect::<Vec<_>>()));
                }
            };
            let h: Vec<_> = (0..n).map(|_| std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(s, work).unwrap()).collect();
            h.into_iter().flat_map(|h| h.join().unwrap()).collect()
        });
        all.sort_by_key(|x| x.0);
        all.into_iter().flat_map(|x| x.1).collect()
    }
}

/// Resolves imports like `ld.so`: by library load order.
fn resolve(images: &mut [(usize, Image)]) {
    let by_name: HashMap<String, usize> = images.iter().enumerate().filter(|(_, i)| !i.1.soname.is_empty()).map(|(k, i)| (i.1.soname.clone(), k)).collect();
    let all: Vec<HashMap<u32, u32>> = (0..images.len())
        .map(|k| {
            let mut scope = vec![k];
            let mut i = 0;
            while i < scope.len() {
                for n in &images[scope[i]].1.needed {
                    if let Some(&l) = by_name.get(n) {
                        if !scope.contains(&l) {
                            scope.push(l);
                        }
                    }
                }
                i += 1;
            }
            let find = |n: &String| scope.iter().find_map(|&l| images[l].1.exports.get(n)).filter(|x| !x.1);
            images[k].1.slots.iter().filter_map(|(a, n)| find(n).map(|x| (*a, x.0))).collect()
        })
        .collect();
    for (i, e) in images.iter_mut().zip(all) {
        i.1.expected = e;
    }
}

fn signatures(images: &[(usize, Image)], starts: &[Vec<Start>]) -> Vec<Vec<Sig>> {
    let one = |k: usize| abi::signatures(&images[k].1, &starts[k]);
    #[cfg(target_family = "wasm")]
    return (0..images.len()).map(one).collect();
    #[cfg(not(target_family = "wasm"))]
    std::thread::scope(|s| {
        let h: Vec<_> = (0..images.len()).map(|k| s.spawn(move || one(k))).collect();
        h.into_iter().map(|h| h.join().unwrap()).collect()
    })
}

/// See `code::decode` in the kernel. Functions come with their place in the table.
fn encode_entries<'a>(outs: impl Iterator<Item = (u32, &'a Out)>) -> Vec<u8> {
    let mut v: Vec<(u32, u32, u32)> = vec![];
    for (f, o) in outs {
        v.extend(o.entries.iter().enumerate().filter(|e| *e.1 != 0).map(|(no, &pc)| (pc, no as u32 + o.first, f)));
    }
    v.sort();
    v.dedup_by_key(|e| e.0);
    let mut out = vec![];
    let (mut pc, mut func) = (0u32, 0i32);
    for (p, no, f) in v {
        uleb(&mut out, (p - pc) as u64);
        let d = f as i32 - func;
        uleb(&mut out, ((d << 1) ^ (d >> 31)) as u32 as u64);
        uleb(&mut out, no as u64);
        (pc, func) = (p, f as i32);
    }
    out
}

/// Checks whether an ELF file can be translated.
pub fn check(b: &[u8]) -> Result<(), String> {
    let h = elf::header(b)?;
    if !h.pie && h.lo < LOW as u64 {
        return Err(format!("linked at {:#x}, where the kernel lives", h.lo));
    }
    Ok(())
}

/// The first program and its libraries.
pub fn first(b: &Bundle) -> HashSet<usize> {
    fn last(p: &[u8]) -> &[u8] {
        p.rsplit(|&c| c == b'/').next().unwrap_or(p)
    }
    let mut by_name: HashMap<&[u8], Vec<usize>> = HashMap::default();
    for (i, f) in b.files.iter().enumerate() {
        by_name.entry(last(&f.path)).or_default().push(i);
    }
    let mut out = HashSet::default();
    let mut seen: HashSet<Vec<u8>> = HashSet::default();
    let first_name = last(&b.program).to_vec();
    seen.insert(first_name.clone());
    let mut names = vec![first_name];
    let mut at = 0;
    while at < names.len() {
        let mut more = vec![];
        if let Some(indices) = by_name.get(&names[at][..]) {
            for &i in indices {
                match &b.files[i].kind {
                    Kind::Link(to) => more.push(last(to).to_vec()),
                    Kind::File(d) if elf::is_elf(d) => {
                        if out.insert(i) {
                            if let Ok(h) = Image::headers(d) {
                                more.extend(h.needed.iter().chain(&h.interp).map(|n| last(n.as_bytes()).to_vec()));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        at += 1;
        for n in more {
            if seen.insert(n.clone()) {
                names.push(n);
            }
        }
    }
    out
}

pub fn build(kernel: &[u8], b: &Bundle, progress: &(dyn Fn(usize, usize) + Sync)) -> Result<(Vec<u8>, Report), String> {
    let mut m = Module::parse(kernel);
    let mut rep = Report::default();

    let up = |x: u64| x.div_ceil(PAGE as u64) * PAGE as u64;
    let mut heads: Vec<(usize, &[u8], elf::Header)> = vec![];
    let some = (b.features & LAZY != 0).then(|| first(b));
    // Files of which only the recorded functions are translated.
    let mut partial: HashMap<usize, &[u32]> = HashMap::default();
    for (i, f) in b.files.iter().enumerate() {
        let data = if let Kind::File(d) = &f.kind { Some(d) } else { b.away.get(&i) };
        if let Some(d) = data {
            let whole = some.as_ref().is_none_or(|s| s.contains(&i));
            if elf::is_elf(d) {
                if !whole {
                    match b.used.get(&file_key(d)) {
                        Some(u) => partial.insert(i, u),
                        None => continue,
                    };
                }
                match check(d).and_then(|_| elf::header(d)) {
                    Ok(h) => heads.push((i, d, h)),
                    Err(e) if f.path == b.program => return Err(format!("{}: {e}", String::from_utf8_lossy(&f.path))),
                    Err(e) => rep.skipped.push((f.path.clone(), e)),
                }
            }
        }
    }
    // Files translated later need their addresses as well.
    let late = b.files.iter().filter_map(|f| match &f.kind {
        Kind::File(d) if some.is_some() && elf::is_elf(d) => elf::header(d).ok().filter(|h| !h.pie).map(|h| h.hi),
        Kind::Far { end, .. } => Some(*end as u64),
        _ => None,
    });
    let fixed = heads.iter().filter(|h| !h.2.pie).map(|h| h.2.hi).chain(late).map(up).max().unwrap_or(0);
    let mut next = fixed.max(if some.is_some() { ROOM } else { 0x40_0000 });
    let mut images: Vec<(usize, Image)> = vec![];
    for (i, d, h) in heads {
        let base = if h.pie {
            // With a larger alignment, glibc reserves that much more.
            let a = next.next_multiple_of(h.align);
            next = up(a + h.hi) + if h.align > PAGE as u64 { h.align } else { 0 };
            a as u32
        } else {
            0
        };
        if next > 0xc000_0000 {
            return Err("all of this together does not fit into 32-bit memory".into());
        }
        images.push((i, Image::load(d, base).map_err(|e| format!("{}: {e}", String::from_utf8_lossy(&b.files[i].path)))?));
    }

    let copy_type = m.typ(&[I32, I32, I32], &[]);
    let f0 = m.imported_funcs() + m.count(3);
    let mut table = m.section(4).to_vec();
    let mut p = 3;
    let t0 = crate::wasm::read_uleb(&table, &mut p) as u32;
    let (cache, fill, fuel) = (m.address("CACHE"), m.func("fill"), m.address("FUEL"));
    let cpu = m.address("CPU");
    // Functions: copy, helpers, translated ones, their table entries.
    let env = env(|n| m.func(n), f0 + 1, f0 + 8, cpu);
    let body0 = f0 + 1 + HELPERS;

    let mut starts: Vec<Vec<Start>> = images.iter().map(|(_, im)| find::functions(im)).collect();
    let full: Vec<(usize, Vec<Start>)> = images.iter().enumerate().filter(|(_, (i, _))| partial.contains_key(i)).map(|(k, _)| (k, starts[k].clone())).collect();
    if !b.everything {
        find::prune(&images, &mut starts);
    }
    resolve(&mut images);
    // Of all functions, since those that are translated later must agree.
    for (k, s) in full {
        starts[k] = s;
    }
    let mut sigs = signatures(&images, &starts);
    let mut known: Vec<Option<HashMap<u32, Sig>>> = images.iter().map(|_| None).collect();
    for (k, (i, _)) in images.iter().enumerate() {
        let Some(used) = partial.get(i) else { continue };
        known[k] = Some(starts[k].iter().map(|s| s.pc).zip(sigs[k].iter().copied()).collect());
        apart(&mut starts[k]);
        let roots: HashMap<u32, usize> = starts[k].iter().enumerate().flat_map(|(n, s)| s.roots.iter().map(move |&r| (r, n))).collect();
        let mut keep = vec![false; starts[k].len()];
        for a in used.iter().map(|a| a.wrapping_add(images[k].1.base)) {
            if let Some(n) = holder(&starts[k], &roots, a) {
                keep[n] = true;
            }
        }
        let mut it = keep.iter();
        starts[k].retain(|_| *it.next().unwrap());
        let mut it = keep.iter();
        sigs[k].retain(|_| *it.next().unwrap());
    }
    let mut n = 0;
    let mut firsts = vec![];
    for s in &starts {
        firsts.push(n);
        n += s.len() as u32;
    }
    // PLT entries take what their target takes. Fixed-address programs (there may be several) are only
    // known to themselves.
    let mut own: Vec<HashMap<u32, (u32, Sig)>> = images.iter().map(|_| HashMap::default()).collect();
    let mut all = HashMap::default();
    for (i, (_, im)) in images.iter().enumerate() {
        let to = if im.pie { &mut all } else { &mut own[i] };
        to.extend(starts[i].iter().zip(&sigs[i]).enumerate().map(|(k, (s, g))| (s.pc, (body0 + firsts[i] + k as u32, *g))));
    }
    let mut stubs = vec![];
    for (i, (_, im)) in images.iter().enumerate() {
        let known = Funcs { own: Some(&own[i]), all: &all, known: None };
        for (k, s) in starts[i].iter().enumerate() {
            if let Some((_, g)) = abi::stub(im, s.pc).and_then(|t| known.get(&t)) {
                stubs.push((i, k, abi::guessed(g)));
            }
        }
    }
    for (i, k, g) in stubs {
        sigs[i][k] = g;
        let to = if images[i].1.pie { &mut all } else { &mut own[i] };
        to.get_mut(&starts[i][k].pc).unwrap().1 = g;
    }
    if b.features & EXACT == 0 {
        rep.controls = images.iter().filter_map(|(i, im)| Some((b.files[*i].path.clone(), crate::fenv::controls(im)?.to_string()))).collect();
    }
    // Libraries that are not here yet may read exceptions, too.
    rep.flags = if some.is_some() { Some("files that come later".into()) } else { crate::fenv::asked(&images, &starts) };
    let mut jobs = vec![];
    for (i, s) in starts.iter().enumerate() {
        for (k, s) in s.iter().enumerate() {
            jobs.push((Ctx { img: &images[i].1, env: &env, funcs: Funcs { own: Some(&own[i]), all: &all, known: known[i].as_ref() }, cache, fill, fuel, exact: b.features & EXACT != 0, flags: rep.flags.is_some(), seen: None, apart: 0 }, s, t0 + FIXED + firsts[i] + k as u32));
        }
    }
    let total = jobs.len();
    let mut outs = vec![];
    // The image of each function. Pieces of large ones come last.
    let mut owner: Vec<usize> = vec![];
    let mut pieces: Vec<(usize, Out)> = vec![];
    let mut image_of = starts.iter().enumerate().flat_map(|(i, s)| std::iter::repeat_n(i, s.len()));
    for o in translate(&jobs, &|i| progress(i, total)) {
        let i = image_of.next().unwrap();
        let mut o = o.into_iter();
        outs.push(o.next().unwrap());
        owner.push(i);
        pieces.extend(o.map(|o| (i, o)));
    }
    drop(jobs);
    for (_, im) in &mut images {
        im.mem = Vec::new();
    }
    let mut all_sigs: Vec<Sig> = sigs.concat();
    for (i, o) in pieces {
        owner.push(i);
        outs.push(o);
        all_sigs.push(FAR);
    }
    let real = outs.len() as u32;
    for i in twins(&mut outs, &mut all_sigs, body0) {
        owner.push(owner[i]);
        rep.twins += 1;
    }
    let n = outs.len() as u32;

    let mut types = vec![];
    uleb(&mut types, copy_type as u64);
    let mut code = Vec::with_capacity(outs.iter().map(|o| o.code.len()).sum::<usize>() + real as usize * 32);
    let segment = m.count(11);
    let mut c = Code::default();
    c.get(0).get(1).get(2).fc(8).u(segment).u(0).end();
    func_body(&mut code, &[], &c.b);
    let m_miss = m.func("miss");
    let (m_noting, m_note) = (m.address("NOTING"), m.func("note"));
    let ftype = m.typ(&TABLE, &RETURNS);
    let (ht, hc, cold) = helpers(&mut m, cpu, cache, fill, m_miss, f0 + 1, t0 + FIXED + real, some.is_some().then(|| (m_noting, m_note)));
    ht.iter().for_each(|&t| uleb(&mut types, t as u64));
    code.extend(hc);
    m.hint(crate::wasm::hints(cold.iter().map(|x| (x.0, &x.1[..])).chain(outs.iter().enumerate().map(|(k, o)| (body0 + k as u32, &o.cold[..])))));
    let mut known = HashMap::default();
    for (o, sig) in outs.iter_mut().zip(&all_sigs) {
        uleb(&mut types, sig_type(&mut m, &mut known, sig.args) as u64);
        let body = std::mem::take(&mut o.code);
        rep.wasm += body.len() as u64;
        code.extend_from_slice(&body);
        rep.instructions += o.instructions as u64;
        rep.lookups.extend(&o.lookups);
        for i in &o.unsupported {
            *rep.unsupported.entry(format!("{:?}", i.mnemonic()).to_lowercase()).or_default() += 1;
        }
    }
    // Skip thunks for twins and functions that need none.
    let mut elem_funcs = Vec::with_capacity(real as usize);
    let mut thunks = 0u32;
    for (k, sig) in all_sigs[..real as usize].iter().enumerate() {
        if sig.args == (abi::RSP | abi::RDI) && sig.rets == abi::RESULTS {
            elem_funcs.push(body0 + k as u32);
        } else {
            uleb(&mut types, ftype as u64);
            thunk(&mut code, cpu, body0 + k as u32, sig);
            elem_funcs.push(body0 + n + thunks);
            thunks += 1;
        }
    }
    rep.images = images.len() as u32;
    rep.bases = images.iter().map(|(i, im)| (b.files[*i].path.clone(), im.base)).collect();
    rep.functions = real;
    rep.machine = images.iter().flat_map(|i| &i.1.segs).filter(|s| s.exec).map(|s| s.filesz as u64).sum();
    m.append(3, 1 + HELPERS + n + thunks, &types);
    m.append(10, 1 + HELPERS + n + thunks, &code);
    drop(code);
    let mut elem = vec![0, op::I32_CONST];
    crate::wasm::sleb(&mut elem, t0 as i64);
    elem.push(op::END);
    uleb(&mut elem, FIXED as u64 + real as u64);
    // What the kernel calls, and `missed`.
    [f0 + 6, f0, f0 + 7].into_iter().chain(elem_funcs).for_each(|f| uleb(&mut elem, f as u64));
    m.append(9, 1, &elem);
    // No table maximum: code is added at run time.
    table.truncate(1);
    table.extend([0x70, 0]);
    uleb(&mut table, (t0 + FIXED + real) as u64);
    m.replace(4, table);
    // Large programs with most parts absent: some browsers copy all memory when it grows, and the holes
    // would take memory from then on.
    if b.files.iter().any(|f| matches!(f.kind, Kind::Far { .. })) {
        let mut p = 2;
        let least = crate::wasm::read_uleb(m.section(5), &mut p).max((next + SPACE).div_ceil(65536));
        let mut s = m.section(5)[..2].to_vec();
        assert!(s == [1, 0], "one memory without a maximum");
        uleb(&mut s, least);
        m.replace(5, s);
    }

    let mut by_owner: Vec<Vec<usize>> = vec![vec![]; images.len()];
    for (i, &k) in owner[..real as usize].iter().enumerate() {
        by_owner[k].push(i);
    }
    let mut rom: Vec<u8> = vec![];
    let mut man: Vec<u8> = vec![];
    word(&mut man, next as u32);
    word(&mut man, b.features);
    word(&mut man, b.files.len() as u32);
    let mut seen: HashMap<&[u8], u32> = HashMap::default();
    for (i, f) in b.files.iter().enumerate() {
        text(&mut man, &f.path);
        let image = images.binary_search_by_key(&i, |x| x.0).ok();
        word(&mut man, match &f.kind {
            Kind::File(_) if partial.contains_key(&i) && image.is_some() => 5,
            Kind::File(_) if image.is_some() => 3,
            Kind::File(_) => 0,
            Kind::Dir => 1,
            Kind::Link(_) => 2,
            Kind::Far { .. } if image.is_some() => 6,
            Kind::Far { .. } => 4,
        });
        word(&mut man, f.mode & 0o7777);
        word(&mut man, f.mtime);
        match &f.kind {
            Kind::File(d) => {
                let off = *seen.entry(d).or_insert_with(|| {
                    while rom.len() % 16 != 0 {
                        rom.push(0);
                    }
                    let o = rom.len() as u32;
                    rom.extend_from_slice(d);
                    o
                });
                word(&mut man, off);
                word(&mut man, d.len() as u32);
            }
            Kind::Link(t) => text(&mut man, t),
            Kind::Far { no, len, .. } => {
                word(&mut man, FAR_FILES + no);
                word(&mut man, *len);
            }
            Kind::Dir => {}
        }
        if let Some(k) = image {
            let im = &images[k].1;
            let list = encode_entries(by_owner[k].iter().map(|&i| (i as u32, &outs[i])));
            for x in [im.lo, im.base, im.entry, t0 + FIXED, rom.len() as u32, list.len() as u32] {
                word(&mut man, x);
            }
            rom.extend(list);
        }
    }
    text(&mut man, &b.program);
    texts(&mut man, &b.args);
    texts(&mut man, &b.env);
    text(&mut man, &b.cwd);
    word(&mut man, b.replace_args as u32);
    let manifest = (rom.len() as u32, man.len() as u32);
    rom.extend(man);
    if rom.len() > 0xc000_0000 {
        return Err("too many files".into());
    }

    let mut data = vec![1];
    uleb(&mut data, rom.len() as u64);
    data.extend(rom);
    // The kernel's `Glue`.
    data.extend([0, op::I32_CONST]);
    crate::wasm::sleb(&mut data, m.address("GLUE") as i64);
    data.extend([op::END, 20]);
    for x in [t0 + 1, t0, manifest.0, manifest.1, t0 + 2] {
        word(&mut data, x);
    }
    m.append(11, 2, &data);
    let mut count = vec![];
    uleb(&mut count, segment as u64 + 2);
    m.replace(12, count);
    // For code that is added later.
    let mut e = vec![];
    for (name, i) in [("far", f0 + 1), ("stray", f0 + 2), ("go", f0 + 3), ("jump", f0 + 4), ("rest", f0 + 5)] {
        uleb(&mut e, name.len() as u64);
        e.extend(name.bytes());
        e.push(0);
        uleb(&mut e, i as u64);
    }
    m.append(7, 5, &e);
    if b.names {
        let all_names: usize = starts.iter().map(|s| s.len()).sum();
        let mut l = vec![];
        uleb(&mut l, all_names as u64);
        let mut k = body0;
        for (s, (i, im)) in starts.iter().zip(&images) {
            let file = String::from_utf8_lossy(&b.files[*i].path).into_owned();
            let file = file.rsplit('/').next().unwrap();
            for s in s {
                let sym = im.funcs.get(&s.pc).cloned().unwrap_or_else(|| format!("{:x}", s.pc - im.base));
                let name = format!("{file}:{sym}");
                uleb(&mut l, k as u64);
                uleb(&mut l, name.len() as u64);
                l.extend(name.bytes());
                k += 1;
            }
        }
        let mut s = b"\x04name\x01".to_vec();
        uleb(&mut s, l.len() as u64);
        s.extend(l);
        m.sections.retain(|s| !(s.0 == 0 && s.1.starts_with(b"\x04name")));
        m.sections.push((0, s));
    }
    Ok((m.finish(), rep))
}

/// The function to translate for an address. `ways`: other entry points. PLT entries are functions as
/// well as entry points of the whole PLT; callers pass `rdi` in a way that only the former expect.
fn holder(starts: &[Start], ways: &HashMap<u32, usize>, pc: u32) -> Option<usize> {
    let n = starts.partition_point(|s| s.pc <= pc).checked_sub(1);
    n.filter(|&n| starts[n].pc == pc).or_else(|| ways.get(&pc).copied()).or(n)
}

/// Leaves each entry point to the function that starts there. Otherwise the first PLT entry would serve
/// all others when they are absent, and expect their arguments in the wrong place.
fn apart(starts: &mut [Start]) {
    let all: Vec<u32> = starts.iter().map(|s| s.pc).collect();
    starts.iter_mut().for_each(|s| s.roots.retain(|r| all.binary_search(r).is_err()));
}

/// Run-time translation: generated code, or files that weren't there before. Large files are translated
/// piecemeal.
pub struct Late {
    im: Image,
    starts: Vec<Start>,
    /// Signatures are computed for the whole file, since pieces must agree.
    known: HashMap<u32, Sig>,
    done: Vec<bool>,
    left: usize,
    whole: bool,
    ways: HashMap<u32, usize>,
    /// Functions with the same nonzero number are translated together.
    groups: Vec<u32>,
    /// The program may read floating-point exceptions.
    flags: bool,
    /// See `Ctx::seen`.
    pub seen: HashMap<u32, Vec<u32>>,
    again: bool,
}

/// Result of `more`.
pub enum More {
    Code(Vec<u8>, Vec<u8>, u32),
    /// Parts of the file that are needed first: offsets and lengths.
    Need(Vec<(u32, u32)>),
    Nothing,
}

/// How much to translate at a time. 0 is one function, for recording what a program uses.
pub static mut PIECE: u32 = 64 << 10;

impl Late {
    /// Less code than this is translated at once, more in pieces of `PIECE`. Smaller pieces would make
    /// calls between them noticeable.
    const WHOLE: u32 = 64 << 10;

    pub fn new(mut im: Image) -> Late {
        let mut starts = find::functions(&im);
        im.found();
        starts.sort_by_key(|s| s.pc);
        let sigs = abi::signatures(&im, &starts);
        let groups = vec![0; starts.len()];
        let mut l = Late::known(im, starts, sigs, groups, true);
        l.whole = (0..l.starts.len()).map(|i| l.end(i) - l.starts[i].pc).sum::<u32>() <= Late::WHOLE;
        l
    }
    /// With what was found out before.
    pub(crate) fn known(im: Image, starts: Vec<Start>, sigs: Vec<Sig>, groups: Vec<u32>, flags: bool) -> Late {
        let ways = starts.iter().enumerate().flat_map(|(i, s)| s.roots.iter().map(move |&r| (r, i))).collect();
        let known = starts.iter().map(|s| s.pc).zip(sigs).collect();
        Late { known, im, done: vec![false; starts.len()], left: starts.len(), whole: false, starts, ways, groups, flags, seen: HashMap::default(), again: false }
    }
    pub(crate) fn image(&mut self) -> &mut Image {
        &mut self.im
    }
    fn end(&self, i: usize) -> u32 {
        let next = self.starts.get(i + 1).map_or(self.im.end(), |s| s.pc);
        self.im.fde_at(self.starts[i].pc).map_or(next, |f| f.end.min(next))
    }
    pub(crate) fn at(&self, pc: u32) -> Option<usize> {
        holder(&self.starts, &self.ways, pc)
    }
    pub fn again(&mut self) {
        self.done.fill(false);
        self.left = self.done.len();
    }
    pub fn finished(&self) -> bool {
        self.left == 0
    }
    /// What `pc` needs, and as much of its callees as fits. See `alone`.
    pub fn more(&mut self, pc: u32, at: [u32; 3], table: u32) -> More {
        let Some(first) = self.at(pc).filter(|&i| !self.done[i]) else { return More::Nothing };
        let mut which = vec![];
        if self.whole && unsafe { PIECE } != 0 {
            which.extend(0..self.starts.len());
        } else if self.groups[first] != 0 {
            which.extend((0..self.starts.len()).filter(|&i| self.groups[i] == self.groups[first] && !self.done[i]));
        } else {
            let mut queue = std::collections::VecDeque::from([first]);
            let mut seen = HashSet::default();
            let mut size = 0;
            while let Some(i) = queue.pop_front() {
                let (pc, end) = (self.starts[i].pc, self.end(i));
                // Don't fetch code just because it might be called.
                let absent = i != first && self.im.part.as_ref().is_some_and(|p| self.groups[i] != 0 || !p.has(pc, end));
                if self.done[i] || absent || !seen.insert(i) {
                    continue;
                }
                which.push(i);
                size += end - pc;
                if size > unsafe { PIECE } {
                    break;
                }
                let mut d = iced_x86::Decoder::with_ip(64, self.im.at(pc), pc as u64, iced_x86::DecoderOptions::NONE);
                self.im.need(pc, end.max(pc + 1));
                while (d.ip() as u32) < end && d.can_decode() {
                    let t = d.decode().near_branch64() as u32;
                    if t != 0 {
                        queue.extend(self.starts.binary_search_by_key(&t, |s| s.pc).ok());
                    }
                }
            }
            which.sort();
        }
        if self.im.part.is_some() {
            which.iter().for_each(|&i| self.im.need(self.starts[i].pc, self.end(i)));
            if let Some(n) = self.lacking() {
                return n;
            }
        }
        self.make(&which, at, table)
    }
    /// How much machine code to retranslate at once.
    const AGAIN: u32 = 700 << 10;
    /// Second tier: `calls` has profiled pointer calls (return address, target, count). Hot functions
    /// are retranslated in one module, with direct calls to the usual targets.
    pub fn learn(&mut self, calls: &[(u32, u32, u32)], least: u32, at: [u32; 3], table: u32) -> More {
        let done = |pc: u32| self.starts.partition_point(|s| s.pc <= pc).checked_sub(1).filter(|&i| self.done[i] && pc <= self.end(i));
        let here: Vec<_> = calls.iter().filter(|c| done(c.0 - 1).is_some() && self.starts.binary_search_by_key(&c.1, |s| s.pc).is_ok_and(|i| self.done[i])).collect();
        let targets = crate::far::targets(here.iter().copied());
        let new = |at: &u32, to: &u32| targets[at].contains(to) && !self.seen.get(at).is_some_and(|l| l.contains(to));
        if here.iter().filter(|c| targets.contains_key(&c.0) && new(&c.0, &c.1)).map(|c| c.2 as u64).sum::<u64>() < least as u64 {
            return More::Nothing;
        }
        let all: Vec<usize> = (0..self.starts.len()).filter(|&i| self.done[i]).collect();
        let mut which = all.clone();
        if all.iter().map(|&i| self.end(i) - self.starts[i].pc).sum::<u32>() > Late::AGAIN {
            let mut near: HashMap<usize, Vec<usize>> = HashMap::default();
            let mut both = |a: usize, b: usize| {
                near.entry(a).or_default().push(b);
                near.entry(b).or_default().push(a);
            };
            let mut hot: BTreeMap<usize, u64> = BTreeMap::new();
            for c in &here {
                let (a, b) = (done(c.0 - 1).unwrap(), done(c.1).unwrap());
                *hot.entry(a).or_default() += c.2 as u64;
                *hot.entry(b).or_default() += c.2 as u64;
                both(a, b);
            }
            for &i in &all {
                let (pc, end) = (self.starts[i].pc, self.end(i));
                let mut d = iced_x86::Decoder::with_ip(64, self.im.at(pc), pc as u64, iced_x86::DecoderOptions::NONE);
                while (d.ip() as u32) < end && d.can_decode() {
                    let t = d.decode().near_branch64() as u32;
                    if let Some(b) = self.starts.binary_search_by_key(&t, |s| s.pc).ok().filter(|&b| b != i && self.done[b]) {
                        both(i, b);
                    }
                }
            }
            let mut hot: Vec<(u64, usize)> = hot.into_iter().map(|(i, n)| (n, i)).collect();
            hot.sort_by_key(|h| (std::cmp::Reverse(h.0), h.1));
            let mut queue: std::collections::VecDeque<usize> = hot.into_iter().map(|h| h.1).collect();
            let mut taken = HashSet::default();
            let mut size = 0;
            which.clear();
            while let Some(i) = queue.pop_front().filter(|_| size < Late::AGAIN) {
                if taken.insert(i) {
                    size += self.end(i) - self.starts[i].pc;
                    which.push(i);
                    queue.extend(near.get(&i).into_iter().flatten());
                }
            }
            which.sort();
        }
        for (at, l) in targets {
            let old = self.seen.entry(at).or_default();
            // Newest first: that is what the program does now.
            let mut l = l;
            l.extend(old.iter().filter(|t| !l.contains(t)).copied().collect::<Vec<_>>());
            l.truncate(4);
            *old = l;
        }
        self.again = which.len() == all.len();
        self.make(&which, at, table)
    }
    /// Whether the last `learn` retranslated everything.
    pub fn whole_again(&self) -> bool {
        self.again
    }
    fn make(&mut self, which: &[usize], at: [u32; 3], table: u32) -> More {
        let mut starts: Vec<Start> = which.iter().map(|&i| self.starts[i].clone()).collect();
        if unsafe { PIECE } == 0 {
            starts.iter_mut().for_each(|s| s.roots.retain(|r| !self.known.contains_key(r)));
        }
        let sigs = starts.iter().map(|s| self.known[&s.pc]).collect();
        let mut links = BTreeMap::new();
        for &idx in which {
            let s = &self.starts[idx];
            let end = self.end(idx);
            let mut d = iced_x86::Decoder::with_ip(64, self.im.at(s.pc), s.pc as u64, iced_x86::DecoderOptions::NONE);
            let mut i = iced_x86::Instruction::default();
            while (d.ip() as u32) < end && d.can_decode() {
                d.decode_out(&mut i);
                let t = i.near_branch64() as u32;
                let direct = (t != 0).then_some(t);
                for t in direct.iter().chain(self.seen.get(&(i.next_ip() as u32)).into_iter().flatten()) {
                    if self.starts.binary_search_by_key(t, |s| s.pc).is_ok_and(|k| self.done[k] && which.binary_search(&k).is_err()) {
                        links.insert(*t, self.known[t]);
                    }
                }
            }
        }
        let r = alone(&self.im, &starts, sigs, &self.known, at, table, self.flags, &links, &self.seen);
        // Discard what was made from absent bytes.
        if let Some(n) = self.lacking() {
            return n;
        }
        for &i in which {
            self.left -= !std::mem::replace(&mut self.done[i], true) as usize;
        }
        r.map_or(More::Nothing, |(m, l, n)| More::Code(m, l, n))
    }
    fn lacking(&self) -> Option<More> {
        let l = self.im.part.as_ref()?.lacking();
        let of = |(a, b): (u32, u32)| {
            self.im.segs.iter().filter_map(move |s| {
                let (x, y) = (a.max(s.addr), b.min(s.addr + s.filesz));
                (x < y).then(|| (x - s.addr + s.off, y - x))
            })
        };
        let v: Vec<_> = l.into_iter().flat_map(of).collect();
        (!v.is_empty()).then_some(More::Need(v))
    }
}

/// Puts exact versions behind all other functions, from index `base`, and patches the plain ones.
/// Returns whose they are.
fn twins(outs: &mut Vec<Out>, sigs: &mut Vec<Sig>, base: u32) -> Vec<usize> {
    let mut of = vec![];
    for i in 0..outs.len() {
        if let Some(t) = outs[i].twin.take() {
            let no = base + outs.len() as u32;
            let mut enc = [0u8; 5];
            for k in 0..5 {
                enc[k] = (no >> (7 * k)) as u8 & 0x7f | if k < 4 { 0x80 } else { 0 };
            }
            let mut found = false;
            let mut pos = 0;
            while let Some(rel) = outs[i].code[pos..].windows(5).position(|w| w == func::TWIN) {
                let at = pos + rel;
                outs[i].code[at..at + 5].copy_from_slice(&enc);
                pos = at + 5;
                found = true;
            }
            assert!(found, "a way to the twin");
            sigs.push(sigs[i]);
            outs.push(*t);
            of.push(i);
        }
    }
    of
}

/// Makes a side module that imports the kernel's memory, table and functions. `at`: addresses of CPU,
/// CACHE and FUEL. Returns the module and the entries for the kernel's `translated`; its functions
/// belong at `table`. Functions are exported as `f` and their address; `links` come from earlier
/// modules by these names.
#[allow(clippy::too_many_arguments)]
fn alone(im: &Image, starts: &[Start], mut sigs: Vec<Sig>, known: &HashMap<u32, Sig>, at: [u32; 3], table: u32, flags: bool, links: &BTreeMap<u32, Sig>, seen: &HashMap<u32, Vec<u32>>) -> Option<(Vec<u8>, Vec<u8>, u32)> {
    if starts.is_empty() {
        return None;
    }
    let mut m = Module { sections: vec![] };
    let ftype = m.typ(&TABLE, &RETURNS);
    use crate::wasm::{F32, F64};
    let mut imports = vec![];
    let mut import = |name: &str, d: &[u8]| {
        imports.extend([1, b'k', name.len() as u8]);
        imports.extend(name.bytes());
        imports.extend_from_slice(d);
    };
    import("memory", &[2, 0, 0]);
    import("table", &[1, 0x70, 0, 0]);
    let mut numbers = HashMap::default();
    for (i, name) in CALLS.iter().chain(&["fill", "far", "stray", "go", "jump", "rest"]).enumerate() {
        let (p, r): (&[u8], &[u8]) = match *name {
            "syscall" | "fill" => (&[I32], &[I32]),
            "tick" => (&[], &[I32]),
            "trap" | "x87_flags" => (&[I32, I32], &[I32]),
            "far" => (&[I32, I32, I32, I64, I64], &RETURNS),
            "stray" => (&[I32, I64, V128, I64], &RETURNS),
            "go" | "rest" => (&[I32], &RETURNS),
            "jump" => (&[I32, I32, I32], &RETURNS),
            "x87" | "cpuid" => (&[I32, I32], &[]),
            "rdtsc" => (&[], &[I64]),
            "mulhu" | "mulhs" => (&[I64, I64], &[I64]),
            "divu" | "divs" => (&[I64, I64, I64], &[I64]),
            "rep_movs" => (&[I32, I32, I32, I32], &[]),
            "rep_stos" => (&[I32, I64, I32, I32], &[]),
            "rep_scan" => (&[I32, I32, I64, I32, I64, I32], &[I64]),
            "fmadd" => (&[F64, F64, F64, I32], &[F64]),
            "fmaddf" => (&[F32, F32, F32, I32], &[F32]),
            "fp64" => (&[I32, F64, F64, F64], &[F64]),
            "fp32" => (&[I32, F32, F32, F32], &[F32]),
            "fpv64" | "fpv32" => (&[I32, V128, V128, V128], &[V128]),
            "fpcv" => (&[I32, I64], &[I64]),
            "set_mxcsr" => (&[I32], &[]),
            "crc32" => (&[I32, I64, I32], &[I32]),
            "unsupported" => (&[I32], &[]),
            "exotic" => (&[I32, I32, I64, I64], &[I64]),
            _ => unreachable!(),
        };
        let t = m.typ(p, r);
        import(name, &[0, t as u8]);
        numbers.insert(*name, i as u32);
    }
    let own = numbers.len() as u32;
    let f0 = own + links.len() as u32;
    let env = env(|n| numbers[n], numbers["far"], 0, at[0]);
    let mut funcs: HashMap<u32, (u32, Sig)> = starts.iter().zip(&sigs).enumerate().map(|(k, (s, g))| (s.pc, (f0 + k as u32, *g))).collect();
    let mut known_types = HashMap::default();
    for (k, (pc, g)) in links.iter().enumerate() {
        let t = sig_type(&mut m, &mut known_types, g.args);
        let name = format!("f{pc:x}");
        imports.extend([1, b'k', name.len() as u8]);
        imports.extend(name.bytes());
        imports.push(0);
        uleb(&mut imports, t as u64);
        funcs.insert(*pc, (own + k as u32, *g));
    }
    let mut code = vec![];
    let mut outs = vec![];
    let mut pieces = vec![];
    for (k, s) in starts.iter().enumerate() {
        let cx = Ctx { img: im, env: &env, funcs: Funcs { own: None, all: &funcs, known: Some(known) }, cache: at[1], fill: numbers["fill"], fuel: at[2], exact: crate::gen::host(EXACT), flags, seen: Some(seen), apart: f0 };
        let mut o = func::translate(&cx, s, table + k as u32).into_iter();
        outs.extend(o.next());
        pieces.extend(o);
    }
    outs.extend(pieces);
    sigs.resize(outs.len(), FAR);
    let real = outs.len() as u32;
    twins(&mut outs, &mut sigs, f0);
    let n = outs.len() as u32;
    let mut types = vec![];
    for (o, g) in outs.iter_mut().zip(&sigs) {
        let body = std::mem::take(&mut o.code);
        code.extend_from_slice(&body);
        uleb(&mut types, sig_type(&mut m, &mut known_types, g.args) as u64);
    }
    let mut elem_funcs = Vec::with_capacity(real as usize);
    let mut thunks = 0u32;
    for (k, g) in sigs[..real as usize].iter().enumerate() {
        if g.args == (abi::RSP | abi::RDI) && g.rets == abi::RESULTS {
            elem_funcs.push(f0 + k as u32);
        } else {
            uleb(&mut types, ftype as u64);
            thunk(&mut code, at[0], f0 + k as u32, g);
            elem_funcs.push(f0 + n + thunks);
            thunks += 1;
        }
    }
    m.append(2, 2 + f0, &imports);
    m.append(3, n + thunks, &types);
    let mut names = vec![];
    for (k, s) in starts.iter().enumerate() {
        let name = format!("f{:x}", s.pc);
        names.push(name.len() as u8);
        names.extend(name.bytes());
        names.push(0);
        uleb(&mut names, (f0 + k as u32) as u64);
    }
    m.append(7, starts.len() as u32, &names);
    let mut elem = vec![0, op::I32_CONST];
    crate::wasm::sleb(&mut elem, table as i64);
    elem.push(op::END);
    uleb(&mut elem, real as u64);
    elem_funcs.into_iter().for_each(|f| uleb(&mut elem, f as u64));
    m.append(9, 1, &elem);
    m.append(10, n + thunks, &code);
    m.hint(crate::wasm::hints(outs.iter().enumerate().map(|(k, o)| (f0 + k as u32, &o.cold[..]))));
    let list = encode_entries(outs[..real as usize].iter().enumerate().map(|(i, o)| (i as u32, o)));
    Some((m.finish(), list, real))
}
