//! Finds the translation of a guest address.

use crate::cpu::CACHE;
use crate::k;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeMap;

/// A translated file, as described by the packer.
pub struct Image {
    pub path: Vec<u8>,
    /// Lowest address, where offset 0 of the file is mapped.
    pub lo: u32,
    pub bias: u32,
    pub entry: u32,
    pub table: u32,
    pub list: (u32, u32),
    pub index: OnceCell<Vec<Entry>>,
    /// Entries translated at run time: lists sorted by `pc`, newest last, each less than half as long
    /// as the one before. So adding many small ones doesn't copy everything each time.
    pub late: RefCell<Vec<Vec<Entry>>>,
    /// The translator's handle for the rest of the file, if any, or `PARTIAL`.
    pub open: Cell<u32>,
    /// Executable segments: address, file offset, length.
    pub layout: OnceCell<Vec<(u32, u32, u32)>>,
}

/// Only some functions were translated in advance, and the translator doesn't have the file yet.
pub const PARTIAL: u32 = u32::MAX;

#[derive(Clone, Copy)]
pub struct Entry {
    pub pc: u32,
    pub func: u32,
    pub no: u32,
}

/// Sorted by address: delta of address, zigzag delta of function, entry number, all LEB128.
pub fn decode(b: &[u8]) -> Vec<Entry> {
    let mut v = vec![];
    let mut p = 0;
    let mut num = || {
        let (mut x, mut s) = (0u32, 0);
        loop {
            let c = *b.get(p)?;
            p += 1;
            x |= ((c & 0x7f) as u32) << s;
            s += 7;
            if c & 0x80 == 0 {
                return Some(x);
            }
        }
    };
    let (mut pc, mut func) = (0u32, 0i32);
    while let (Some(d), Some(f), Some(no)) = (num(), num(), num()) {
        pc += d;
        func += (f >> 1) as i32 ^ -((f & 1) as i32);
        v.push(Entry { pc, func: func as u32, no });
    }
    v
}

impl Image {
    fn find(&self, pc: u32) -> Option<Entry> {
        let v = self.index.get_or_init(|| {
            let mut b = vec![0u8; self.list.1 as usize];
            crate::rom(b.as_mut_ptr() as u32, self.list.0, self.list.1);
            decode(&b)
        });
        search(v, pc).map(|e| Entry { func: self.table + e.func, ..e }).or_else(|| self.late.borrow().iter().rev().find_map(|l| search(l, pc)))
    }
    /// Newer translations replace older ones. `v` is sorted by `pc`.
    pub fn add(&self, mut v: Vec<Entry>) {
        if v.is_empty() {
            return;
        }
        let mut late = self.late.borrow_mut();
        while let Some(l) = late.pop_if(|l| l.len() / 2 <= v.len()) {
            v = merge(&l, &v);
        }
        late.push(v);
    }
}

/// Entries of `v` replace those of `l`.
fn merge(l: &[Entry], v: &[Entry]) -> Vec<Entry> {
    let mut out = Vec::with_capacity(l.len() + v.len());
    let (mut i, mut j) = (0, 0);
    while i < v.len() && j < l.len() {
        match v[i].pc.cmp(&l[j].pc) {
            std::cmp::Ordering::Less => {
                out.push(v[i]);
                i += 1;
            }
            std::cmp::Ordering::Equal => {
                out.push(v[i]);
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Greater => {
                out.push(l[j]);
                j += 1;
            }
        }
    }
    out.extend_from_slice(&v[i..]);
    out.extend_from_slice(&l[j..]);
    out
}

fn search(v: &[Entry], pc: u32) -> Option<Entry> {
    v.binary_search_by_key(&pc, |e| e.pc).ok().map(|i| v[i])
}

/// Run-time translations of code that isn't backed by a file, or was changed in memory.
pub struct Late {
    /// Address spaces that have this code: the original one and its forks.
    pub of: Vec<u32>,
    pub start: u32,
    pub end: u32,
    pub entries: Vec<Entry>,
}

/// The translation at an address in the current process.
pub fn lookup(pc: u32) -> Option<Entry> {
    let k = k();
    let mm = k.cur().proc.borrow().mm.clone();
    let mm = mm.borrow();
    let mut found = None;
    if let Some((s, v)) = mm.at(pc) {
        if let Some((n, off)) = &v.file {
            found = n.images.borrow().iter().filter(|i| i.contains(s, *off)).find_map(|i| i.find(pc));
        }
    }
    if found.is_none() {
        found = k.late.iter().rev().filter(|l| pc >= l.start && pc < l.end && l.of.contains(&mm.id)).find_map(|l| search(&l.entries, pc));
    }
    found
}

fn line(pc: u32) -> usize {
    (pc ^ pc >> 4) as usize & 0x3fff
}

/// Pointer calls until the next one is sampled.
#[no_mangle]
pub static mut NOTING: i32 = 0;
static mut NOTED: u32 = 0;
static mut NOTES: BTreeMap<(u32, u32), u32> = BTreeMap::new();

/// Samples a call through a pointer: return address and target.
#[no_mangle]
pub extern "C" fn note(back: u32, pc: u32) {
    unsafe {
        NOTING = 15;
        NOTED += 1;
        let n = &mut *std::ptr::addr_of_mut!(NOTES);
        if n.len() < 1 << 16 {
            *n.entry((back, pc)).or_default() += 1;
        }
    }
}
pub fn notes() -> Vec<u32> {
    unsafe { (*std::ptr::addr_of!(NOTES)).iter().flat_map(|((a, b), n)| [*a, *b, *n]).collect() }
}

#[no_mangle]
pub extern "C" fn noted_calls() -> u32 {
    unsafe { NOTED }
}
#[no_mangle]
pub extern "C" fn forget_calls() {
    unsafe {
        NOTED = 0;
        (*std::ptr::addr_of_mut!(NOTES)).clear();
    }
}

/// Caches an address. Unknown addresses lead to `miss`.
#[no_mangle]
pub extern "C" fn fill(pc: u32) -> u32 {
    let line = unsafe { &mut (*std::ptr::addr_of_mut!(CACHE))[line(pc)] };
    *line = match lookup(pc) {
        Some(e) => [pc, e.func, e.no, 0],
        None => {
            // Not cached: it may be translated in the meantime.
            [pc, unsafe { std::ptr::read_volatile(&raw const crate::GLUE.missed) }, pc, 1]
        }
    };
    0
}

impl Image {
    /// Whether a mapping of file offset `off` at `s` is where the translation expects it. Segments may
    /// be further apart in memory than in the file.
    fn contains(&self, s: u32, off: u64) -> bool {
        self.segs().iter().any(|&(a, o, n)| off >= o as u64 && off < (o + n) as u64 && s == a.wrapping_add(off as u32 - o))
    }
    fn segs(&self) -> &[(u32, u32, u32)] {
        self.layout.get_or_init(|| crate::exec::exec_segments(self))
    }
}

/// Files in the tree, and mapped or open ones that were deleted.
pub fn every_node(f: &mut dyn FnMut(&crate::vfs::Node)) {
    let k = k();
    for t in &k.tasks {
        let p = t.proc.borrow();
        p.mm.borrow().vmas.values().filter_map(|v| v.file.as_ref()).for_each(|x| f(&x.0));
        p.files.borrow().iter().flatten().filter_map(|x| x.0.node.as_ref()).for_each(&mut *f);
    }
    let mut work = vec![k.root.clone()];
    while let Some(n) = work.pop() {
        f(&n);
        if let crate::vfs::Kind::Dir(d) = &n.kind {
            work.extend(d.borrow().values().cloned());
        }
    }
}
/// Forgets what was translated at run time.
pub fn only_built() {
    k().late.clear();
    every_node(&mut |n| {
        let mut l = n.images.borrow_mut();
        l.retain(|i| i.table != 0);
        for i in l.iter() {
            i.late.borrow_mut().clear();
            if i.open.get() != 0 {
                i.open.set(PARTIAL);
            }
        }
    });
    forget();
}

/// The target of calls to untranslated addresses.
#[no_mangle]
pub extern "C" fn miss(pc: u32, _: i32) -> u32 {
    crate::cpu::cpu().pc = pc;
    k().missing = Some(pc);
    empty(line(pc));
    1
}

pub fn forget() {
    unsafe { std::ptr::write_bytes(std::ptr::addr_of_mut!(CACHE), 0, 1) };
    empty(0);
}
fn empty(line: usize) {
    unsafe { (*std::ptr::addr_of_mut!(CACHE))[line][0] = (line == 0) as u32 };
}

/// Invalidates code in this range of an address space.
pub fn unmapped(id: u32, a: u32, b: u32) {
    let k = k();
    for l in k.late.iter_mut().filter(|l| l.end > a && l.start < b) {
        l.of.retain(|&m| m != id);
    }
    k.late.retain(|l| !l.of.is_empty());
    forget();
}
pub fn copied(from: u32, to: u32) {
    k().late.iter_mut().filter(|l| l.of.contains(&from)).for_each(|l| l.of.push(to));
}
