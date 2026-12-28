
use crate::code::Image;
use crate::cpu::*;
use crate::mm::{up, Map, MmRef};
use crate::sys::*;
use crate::vfs::{self, Kind, Node};
use crate::{k, wasi};

struct Ph {
    typ: u32,
    flags: u32,
    off: u64,
    vaddr: u64,
    filesz: u64,
    memsz: u64,
}

struct Elf {
    entry: u64,
    fixed: bool,
    phoff: u64,
    ph: Vec<Ph>,
}

fn read_at(n: &Node, pos: u64, len: u32) -> Res<Vec<u8>> {
    let mut v = vec![0u8; len as usize];
    let got = match &n.kind {
        Kind::File(d) => d.borrow().read(pos, v.as_mut_ptr() as u32, len),
        Kind::Host(..) => vfs::open_node(n, 0, vec![])?.read(Some(pos), v.as_mut_ptr() as u32, len)?,
        _ => return Err(EACCES),
    };
    v.truncate(got as usize);
    Ok(v)
}

fn parse(b: &[u8]) -> Res<Elf> {
    let u16_ = |o: usize| b.get(o..o + 2).map_or(0, |x| u16::from_le_bytes(x.try_into().unwrap())) as u64;
    let u32_ = |o: usize| b.get(o..o + 4).map_or(0, |x| u32::from_le_bytes(x.try_into().unwrap()));
    let u64_ = |o: usize| b.get(o..o + 8).map_or(0, |x| u64::from_le_bytes(x.try_into().unwrap()));
    if !b.starts_with(b"\x7fELF\x02\x01") || u16_(18) != 62 || !(2..=3).contains(&u16_(16)) {
        return Err(ENOEXEC);
    }
    let (off, sz, n) = (u64_(32), u16_(54), u16_(56));
    let ph = (0..n)
        .map(|i| {
            let p = (off + i * sz) as usize;
            Ph { typ: u32_(p), flags: u32_(p + 4), off: u64_(p + 8), vaddr: u64_(p + 16), filesz: u64_(p + 32), memsz: u64_(p + 40) }
        })
        .collect();
    Ok(Elf { entry: u64_(24), fixed: u16_(16) == 2, phoff: off, ph })
}

/// The executable segments of a translated file as mapped, from page boundaries: address, file offset,
/// length.
pub fn exec_segments(im: &Image) -> Vec<(u32, u32, u32)> {
    vfs::lookup(&k().root.clone(), &im.path, true).map_or(vec![], |n| layout(&n, im.bias))
}
fn layout_of(e: &Elf, bias: u32) -> Vec<(u32, u32, u32)> {
    e.ph.iter().filter(|p| p.typ == 1 && p.flags & 1 != 0)
        .map(|p| (p, p.off as u32 & 4095))
        .map(|(p, more)| (bias.wrapping_add(p.vaddr as u32 - more), p.off as u32 - more, p.filesz as u32 + more))
        .collect()
}
pub fn layout(n: &Node, bias: u32) -> Vec<(u32, u32, u32)> {
    let Ok(e) = read_at(n, 0, 4096).and_then(|b| parse(&b)) else { return vec![] };
    layout_of(&e, bias)
}
/// Address range of a loaded file, and its executable segments (parsed once).
pub fn info(n: &Node, bias: u32) -> ((u32, u32), Vec<(u32, u32, u32)>) {
    let Ok(e) = read_at(n, 0, 4096).and_then(|b| parse(&b)) else { return ((bias, bias), vec![]) };
    let v = e.ph.iter().filter(|p| p.typ == 1).map(|p| (p.vaddr as u32, (p.vaddr + p.memsz) as u32));
    let (lo, hi) = v.fold((u32::MAX, 0), |a, p| (a.0.min(p.0 & !4095), a.1.max(p.1)));
    ((bias.wrapping_add(lo.min(hi)), bias.wrapping_add(up(hi))), layout_of(&e, bias))
}
/// The load address of the ELF file mapped at `s`.
pub fn bias_of(n: &Node, s: u32, off: u64) -> Option<u32> {
    layout(n, 0).iter().find(|&&(_, o, n)| off >= o as u64 && off < (o + n) as u64).map(|&(a, o, _)| s.wrapping_sub(a.wrapping_add((off as u32).wrapping_sub(o))))
}

/// Maps a program or its interpreter. Returns (bias, end).
fn load(mm: &MmRef, n: &Node, e: &Elf) -> Res<(u32, u32)> {
    let (mut lo, mut hi) = (u64::MAX, 0);
    for p in e.ph.iter().filter(|p| p.typ == 1) {
        lo = lo.min(p.vaddr & !4095);
        hi = hi.max(p.vaddr + p.memsz);
    }
    if hi == 0 || hi > 0xf000_0000 {
        return Err(ENOEXEC);
    }
    // Unless the program itself occupies that address.
    let home = n.images.borrow().iter().map(|i| i.bias).find(|b| mm.borrow().free(b + lo as u32, b + up(hi as u32)));
    let bias = match home {
        _ if e.fixed => 0,
        Some(b) => b,
        _ => (k().mem.find(&mm.borrow(), up((hi - lo) as u32), 0).ok_or(ENOMEM)?).wrapping_sub(lo as u32),
    };
    for p in e.ph.iter().filter(|p| p.typ == 1 && p.memsz > 0) {
        let prot = (p.flags & 4) >> 2 | p.flags & 2 | (p.flags & 1) << 2;
        let v = bias.wrapping_add(p.vaddr as u32);
        let a = v & !4095;
        let fend = v + p.filesz as u32;
        let mut m = mm.borrow_mut();
        if p.filesz > 0 {
            let file = Some((n.clone(), p.off - (v - a) as u64));
            m.map(Map { addr: a, len: fend - a, prot, fixed: true, shared: false, file, name: "" })?;
            if p.memsz > p.filesz && prot & 2 != 0 {
                unsafe { bytes_mut(fend, up(fend) - fend) }.fill(0);
            }
        }
        let (b, end) = (if p.filesz > 0 { up(fend) } else { a }, up(v + p.memsz as u32));
        if end > b {
            m.map(Map { addr: b, len: end - b, prot, fixed: true, shared: false, file: None, name: "" })?;
        }
    }
    Ok((bias, up(bias.wrapping_add(hi as u32))))
}

pub struct New {
    pub mm: MmRef,
    pub pc: u32,
    pub sp: u32,
    pub exe: Vec<u8>,
    pub args: Vec<Vec<u8>>,
}

pub fn prepare(cwd: &Node, path: &[u8], mut args: Vec<Vec<u8>>, env: &[Vec<u8>]) -> Res<New> {
    let mut path = path.to_vec();
    let mut depth = 0;
    let (node, head) = loop {
        let n = vfs::lookup(cwd, &path, true)?;
        if n.is_dir() {
            return Err(EACCES);
        }
        if n.mode.get() & 0o111 == 0 {
            return Err(EACCES);
        }
        let head = read_at(&n, 0, 4096)?;
        let Some(l) = head.strip_prefix(b"#!") else { break (n, head) };
        // `#!` scripts: interpreter and at most one argument.
        depth += 1;
        if depth > 4 {
            return Err(ELOOP);
        }
        let l = l.split(|&c| c == b'\n').next().unwrap().trim_ascii();
        let mut w = l.splitn(2, |&c| c == b' ' || c == b'\t');
        let interp = w.next().unwrap_or(b"").to_vec();
        let mut a = vec![interp.clone()];
        a.extend(w.next().map(|x| x.trim_ascii().to_vec()));
        a.push(path);
        a.extend(args.into_iter().skip(1));
        args = a;
        path = interp;
    };
    let e = parse(&head)?;
    let k = k();
    let mm = k.mem.space();
    k.mem.current = mm.borrow().id;
    let r = build(&mm, &node, &e, &path, args, env);
    r.map(|(pc, sp, args)| {
        let exe = if path.starts_with(b"/") {
            vfs::walk(cwd, &path, true, 0).map_or(path.clone(), |f| {
                let mut p = vfs::path_of(&f.dir);
                if !p.ends_with(b"/") {
                    p.push(b'/');
                }
                p.extend(&f.name);
                p
            })
        } else {
            let mut p = vfs::path_of(cwd);
            if !p.ends_with(b"/") {
                p.push(b'/');
            }
            p.extend_from_slice(path.strip_prefix(b"./").unwrap_or(&path));
            p
        };
        New { mm: mm.clone(), pc, sp, exe, args }
    })
}

type Start = (u32, u32, Vec<Vec<u8>>);
fn build(mm: &MmRef, node: &Node, e: &Elf, path: &[u8], args: Vec<Vec<u8>>, env: &[Vec<u8>]) -> Res<Start> {
    let (bias, _) = load(mm, node, e)?;
    let entry = bias.wrapping_add(e.entry as u32);
    let (mut pc, mut base) = (entry, 0);
    if let Some(p) = e.ph.iter().find(|p| p.typ == 3) {
        let mut i = read_at(node, p.off, p.filesz as u32)?;
        while i.last() == Some(&0) {
            i.pop();
        }
        let n = vfs::lookup(&k().root.clone(), &i, true).map_err(|_| {
            crate::say(&format!("{}: needs {}, which was not packed\n", String::from_utf8_lossy(path), String::from_utf8_lossy(&i)));
            ENOENT
        })?;
        let ie = parse(&read_at(&n, 0, 4096)?)?;
        base = load(mm, &n, &ie)?.0;
        pc = base.wrapping_add(ie.entry as u32);
    }
    let phdr = e
        .ph
        .iter()
        .find(|p| p.typ == 6)
        .map(|p| p.vaddr)
        .or_else(|| e.ph.iter().find(|p| p.typ == 1 && e.phoff >= p.off && e.phoff < p.off + p.filesz).map(|p| p.vaddr + e.phoff - p.off))
        .unwrap_or(0);

    let k = k();
    const STACK: u32 = 8 << 20;
    const HEAP: u32 = 32 << 20;
    let mut m = mm.borrow_mut();
    let heap = k.mem.find(&m, HEAP, 0).ok_or(ENOMEM)?;
    (m.brk0, m.brk, m.brk_max) = (heap, heap, heap + HEAP);
    k.mem.windows.insert(m.id, (heap, heap + HEAP));
    let stack = m.map(Map { addr: 0, len: STACK, prot: 3, fixed: false, shared: false, file: None, name: "[stack]" })?;

    // Stack from the top: strings, then the vectors.
    let mut sp = stack + STACK - 16;
    let mut put = |b: &[u8], zero: bool| -> Res<u32> {
        let n = b.len() as u32 + zero as u32;
        if sp - n < stack + STACK / 2 {
            return Err(E2BIG);
        }
        sp -= n;
        let d = unsafe { bytes_mut(sp, n) };
        d[..b.len()].copy_from_slice(b);
        if zero {
            d[b.len()] = 0;
        }
        Ok(sp)
    };
    let fname = put(path, true)?;
    let platform = put(b"x86_64", true)?;
    let mut rnd = [0u8; 16];
    wasi::random(&mut rnd);
    let random = put(&rnd, false)?;
    let envp: Vec<u32> = env.iter().rev().map(|s| put(s, true)).collect::<Res<_>>()?;
    let argv: Vec<u32> = args.iter().rev().map(|s| put(s, true)).collect::<Res<_>>()?;
    let mut v: Vec<u64> = vec![args.len() as u64];
    v.extend(argv.iter().rev().map(|&a| a as u64));
    v.push(0);
    v.extend(envp.iter().rev().map(|&a| a as u64));
    v.push(0);
    for (t, x) in [
        (3, if phdr != 0 { bias.wrapping_add(phdr as u32) } else { 0 }),
        (4, 56),
        (5, e.ph.len() as u32),
        (6, 4096),
        (7, base),
        (8, 0),
        (9, entry),
        (11, 0),
        (12, 0),
        (13, 0),
        (14, 0),
        (15, platform),
        (16, 0x0789_0b91),
        (17, 100),
        (23, 0),
        (25, random),
        (31, fname),
        (51, 2048),
        (0, 0),
    ] {
        v.extend([t as u64, x as u64]);
    }
    let sp = (sp - 8 * v.len() as u32) & !15;
    for (i, x) in v.iter().enumerate() {
        unsafe { ((sp + 8 * i as u32) as *mut u64).write(*x) };
    }
    Ok((pc, sp, args))
}

pub fn registers(n: &New) -> Cpu {
    let mut c = Cpu::new();
    c.gpr[RSP] = n.sp as u64;
    c.pc = n.pc;
    c
}
