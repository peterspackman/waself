//! Memory. All processes share one linear memory with guest addresses used directly. If address ranges
//! overlap (after a fork), the running process has its pages in place and `owner` tells whose the
//! others are. New programs get unused addresses.

use crate::away::Pages;
use crate::sys::*;
use crate::vfs::{Kind, Node};
use crate::{k, SmallMap};
use dlmalloc::{Allocator, Dlmalloc};
use std::alloc::Layout;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::rc::{Rc, Weak};

const PAGE: u32 = 4096;
/// Mappings up to this size are committed at once; glibc reserves this much per thread.
const ROOM: u32 = 128 << 20;
pub fn up(x: u32) -> u32 {
    x.wrapping_add(PAGE - 1) & !(PAGE - 1)
}

// ---- the kernel's own memory

struct Alloc;
#[global_allocator]
static ALLOC: Alloc = Alloc;
static mut HEAP: Dlmalloc<Grow> = Dlmalloc::new_with_allocator(Grow);

/// Address ranges owned by the kernel.
static mut OWN: [(u32, u32); 4096] = [(0, 0); 4096];
static mut OWN_N: usize = 0;
/// Memory between these, there from the start, is used by programs from below and by the kernel from
/// above. Some browsers copy all memory when it grows.
static mut HIGH: u32 = 0;
static mut LOW: u32 = 0;

fn pages() -> u32 {
    core::arch::wasm32::memory_size::<0>() as u32
}
/// Reserves the programs' addresses.
pub fn begin(base: u32) {
    grow_to(base);
    unsafe { LOW = pages() << 16 };
}

/// What the kernel's allocator gets its memory from.
struct Grow;
unsafe impl Allocator for Grow {
    fn alloc(&self, size: usize) -> (*mut u8, usize, u32) {
        const NONE: (*mut u8, usize, u32) = (std::ptr::null_mut(), 0, 0);
        unsafe {
            if FULL {
                return NONE;
            }
            let more = size.max(1 << 20).next_multiple_of(65536) as u32;
            if let Some(a) = LOW.checked_sub(more).filter(|&a| a >= HIGH) {
                LOW = a;
                if OWN_N > 0 && OWN[OWN_N - 1].0 == a + more {
                    OWN[OWN_N - 1].0 = a;
                } else {
                    own_more(a, a + more);
                }
                return (a as *mut u8, more as usize, 0);
            }
            let before = core::arch::wasm32::memory_grow::<0>(size.div_ceil(65536));
            if before == usize::MAX {
                return NONE;
            }
            // The last page of all is left out, so that no address wraps around.
            let (a, b) = ((before as u32) << 16, if pages() == 65536 { 0xffff_0000 } else { pages() << 16 });
            if b <= a || ((b - a) as usize) < size {
                return NONE;
            }
            if OWN_N > 0 && OWN[OWN_N - 1].1 == a {
                OWN[OWN_N - 1].1 = b;
            } else {
                own_more(a, b);
            }
            (a as *mut u8, (b - a) as usize, 0)
        }
    }
    fn remap(&self, _: *mut u8, _: usize, _: usize, _: bool) -> *mut u8 {
        std::ptr::null_mut()
    }
    fn free_part(&self, _: *mut u8, _: usize, _: usize) -> bool {
        false
    }
    fn free(&self, _: *mut u8, _: usize) -> bool {
        false
    }
    fn can_release_part(&self, _: u32) -> bool {
        false
    }
    fn allocates_zeros(&self) -> bool {
        true
    }
    fn page_size(&self) -> usize {
        65536
    }
}
unsafe fn own_more(a: u32, b: u32) {
    assert!(OWN_N < 4096);
    OWN[OWN_N] = (a, b);
    OWN_N += 1;
}
#[allow(static_mut_refs)]
unsafe impl std::alloc::GlobalAlloc for Alloc {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        HEAP.malloc(l.size(), l.align())
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        HEAP.free(p, l.size(), l.align())
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        HEAP.realloc(p, l.size(), l.align(), n)
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        HEAP.calloc(l.size(), l.align())
    }
}
/// No more memory for the kernel.
static mut FULL: bool = false;
/// Clears what is free in the kernel's memory, by taking all of it for a moment.
pub fn scrub_kernel() {
    let mut first: *mut *mut u8 = std::ptr::null_mut();
    unsafe {
        FULL = true;
        // Each block has the address of the previous one and its size in front.
        let mut n = 1 << 30;
        while n >= 64 {
            let p = HEAP.malloc(n, 8) as *mut *mut u8;
            if p.is_null() {
                n /= 2;
                continue;
            }
            std::ptr::write_bytes(p as *mut u8, 0, n);
            (*p, *p.add(1)) = (first as *mut u8, n as *mut u8);
            first = p;
        }
        while !first.is_null() {
            let (next, n) = (*first as *mut *mut u8, *first.add(1) as usize);
            (*first, *first.add(1)) = (std::ptr::null_mut(), std::ptr::null_mut());
            HEAP.free(first as *mut u8, n, 8);
            first = next;
        }
        FULL = false;
    }
}
fn own() -> &'static [(u32, u32)] {
    unsafe { std::slice::from_raw_parts(std::ptr::addr_of!(OWN) as *const (u32, u32), OWN_N) }
}

pub fn grow_to(end: u32) -> bool {
    unsafe { HIGH = HIGH.max(end) };
    let have = (pages() as u64) << 16;
    if end as u64 <= have {
        return true;
    }
    let need = ((end as u64 - have).div_ceil(65536)) as usize;
    let more = need.max(16).min(65536 - pages() as usize);
    core::arch::wasm32::memory_grow::<0>(more) != usize::MAX || core::arch::wasm32::memory_grow::<0>(need) != usize::MAX
}

// ---- mappings

#[derive(Clone)]
pub struct Vma {
    pub end: u32,
    pub prot: u32,
    pub shared: bool,
    /// Never writable so far: can be reloaded from the file.
    pub clean: bool,
    pub file: Option<(Node, u64)>,
    pub name: &'static str,
}

pub struct Mm {
    pub id: u32,
    pub vmas: BTreeMap<u32, Vma>,
    pub brk0: u32,
    pub brk: u32,
    pub brk_max: u32,
    /// Pages displaced by another space that uses the same addresses.
    saved: BTreeMap<u32, Pages>,
    /// Stack pointer at the last switch; below it nothing is kept.
    pub sp: u32,
}

pub type MmRef = Rc<RefCell<Mm>>;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Owner {
    Mm(u32),
    /// Unmodified file mapping: inode and start address.
    File(u64, u32),
    /// Shared mappings, at the same address everywhere.
    Shared,
}

#[derive(Default)]
pub struct Memory {
    /// start -> (end, owner)
    owner: BTreeMap<u32, (u32, Owner)>,
    /// Ranges that may not be zero.
    used: BTreeMap<u32, u32>,
    spaces: SmallMap<u32, Weak<RefCell<Mm>>>,
    /// Heap limit of each space.
    pub windows: SmallMap<u32, (u32, u32)>,
    /// Preferred addresses of files translated for one place.
    pub homes: BTreeMap<u32, u32>,
    next: u32,
    pub current: u32,
    /// Where unhinted mappings start.
    pub base: u32,
}

/// Cuts `[a, b)` out of an interval map; returns what was there.
fn cut<T: Clone>(m: &mut BTreeMap<u32, T>, a: u32, b: u32, end: impl Fn(&T) -> u32, clip: impl Fn(&T, u32, u32, u32) -> T) -> Vec<(u32, T)> {
    let mut out = vec![];
    let first = m.range(..a).next_back().filter(|(_, v)| end(v) > a).map(|(s, _)| *s);
    let keys: Vec<u32> = first.into_iter().chain(m.range(a..b).map(|(s, _)| *s)).collect();
    for s in keys {
        let v = m.remove(&s).unwrap();
        let e = end(&v);
        // clip(value, its start, new start, new end)
        if s < a {
            m.insert(s, clip(&v, s, s, a));
        }
        if e > b {
            m.insert(b, clip(&v, s, b, e));
        }
        let (x, y) = (s.max(a), e.min(b));
        out.push((x, clip(&v, s, x, y)));
    }
    out
}
fn clip_vma(v: &Vma, s: u32, a: u32, b: u32) -> Vma {
    let mut v = v.clone();
    if let Some(f) = &mut v.file {
        f.1 += (a - s) as u64;
    }
    v.end = b;
    v
}
fn cut_saved(m: &mut BTreeMap<u32, Pages>, a: u32, b: u32) -> Vec<(u32, Pages)> {
    let first = m.range(..a).next_back().filter(|(s, v)| *s + v.len() > a).map(|(s, _)| *s);
    let keys: Vec<u32> = first.into_iter().chain(m.range(a..b).map(|(s, _)| *s)).collect();
    let mut out = vec![];
    for s in keys {
        let mut v = m.remove(&s).unwrap();
        let mut s = s;
        if s < a {
            let rest = v.split_off(a - s);
            m.insert(s, v);
            v = rest;
            s = a;
        }
        if s + v.len() > b {
            let rest = v.split_off(b - s);
            m.insert(b, rest);
        }
        out.push((s, v));
    }
    out
}

unsafe fn slice(a: u32, b: u32) -> &'static mut [u8] {
    std::slice::from_raw_parts_mut(a as *mut u8, (b - a) as usize)
}

impl Memory {
    pub fn new(base: u32) -> Memory {
        Memory { base, ..Memory::default() }
    }
    pub fn space(&mut self) -> MmRef {
        self.next += 1;
        let m = Rc::new(RefCell::new(Mm {
            id: self.next,
            vmas: BTreeMap::new(),
            brk0: 0,
            brk: 0,
            brk_max: 0,
            saved: BTreeMap::new(),
            sp: 0,
        }));
        self.spaces.insert(self.next, Rc::downgrade(&m));
        m
    }

    fn owners(&self, a: u32, b: u32) -> Vec<(u32, u32, Option<Owner>)> {
        let mut out = vec![];
        let mut at = a;
        let first = self.owner.range(..=a).next_back().filter(|(_, v)| v.0 > a);
        for (&s, &(e, o)) in first.into_iter().chain(self.owner.range(a.saturating_add(1)..b)) {
            let (s, e) = (s.max(a), e.min(b));
            if s > at {
                out.push((at, s, None));
            }
            out.push((s, e, Some(o)));
            at = e;
        }
        if at < b {
            out.push((at, b, None));
        }
        out
    }
    fn set_owner(&mut self, a: u32, b: u32, o: Option<Owner>) {
        cut(&mut self.owner, a, b, |v| v.0, |v, _, _, e| (e, v.1));
        if let Some(o) = o {
            let (mut s, mut e) = (a, b);
            if let Some((&p, &(pe, po))) = self.owner.range(..a).next_back() {
                if pe == a && po == o {
                    self.owner.remove(&p);
                    s = p;
                }
            }
            if let Some(&(ne, no)) = self.owner.get(&b) {
                if no == o {
                    self.owner.remove(&b);
                    e = ne;
                }
            }
            self.owner.insert(s, (e, o));
        }
    }
    fn mark_used(&mut self, a: u32, b: u32) {
        cut(&mut self.used, a, b, |v| *v, |_, _, _, e| e);
        let mut s = a;
        let mut e = b;
        if let Some((&p, &pe)) = self.used.range(..a).next_back() {
            if pe == a {
                self.used.remove(&p);
                s = p;
            }
        }
        if let Some(&ne) = self.used.get(&b) {
            self.used.remove(&b);
            e = ne;
        }
        self.used.insert(s, e);
    }
    fn zero(&mut self, a: u32, b: u32) {
        for (s, e) in cut(&mut self.used, a, b, |v| *v, |_, _, _, e| e) {
            unsafe { slice(s, e) }.fill(0);
        }
    }

    /// Clears what no program has.
    pub fn scrub(&mut self) {
        let used: Vec<(u32, u32)> = self.used.iter().map(|(&a, &b)| (a, b)).collect();
        for (a, b) in used {
            for (s, e, _) in self.owners(a, b).into_iter().filter(|o| o.2.is_none()) {
                self.zero(s, e);
            }
        }
    }

    /// Displaces the contents of `[a, b)` if they belong to a space other than `not`.
    fn evict(&mut self, a: u32, b: u32, not: u32) {
        for (s, e, o) in self.owners(a, b) {
            if let Some(Owner::Mm(id)) = o {
                if id != not {
                    if let Some(m) = self.spaces.get(&id).and_then(|m| m.upgrade()) {
                        let mut m = m.borrow_mut();
                        let sp = m.sp & !(PAGE - 1);
                        let mut parts = vec![];
                        let first = m.vmas.range(..=s).next_back().filter(|(_, v)| v.end > s);
                        for (&vs, v) in first.into_iter().chain(m.vmas.range(s.saturating_add(1)..e)) {
                            if v.shared || v.clean || v.prot == 0 {
                                continue;
                            }
                            let (mut x, y) = (vs.max(s), v.end.min(e));
                            if v.name == "[stack]" {
                                x = x.max(sp.saturating_sub(PAGE)).min(y);
                            }
                            if x < y {
                                parts.push((x, y));
                            }
                        }
                        for (x, y) in parts {
                            m.saved.insert(x, Pages::new(unsafe { slice(x, y) }));
                        }
                    }
                    self.set_owner(s, e, None);
                }
            }
        }
    }

    pub fn switch(&mut self, m: &MmRef) {
        let mut mm = m.borrow_mut();
        if mm.id == self.current {
            return;
        }
        self.current = mm.id;
        let id = mm.id;
        let vmas: Vec<(u32, Vma)> = mm.vmas.iter().filter(|(_, v)| !v.shared).map(|(s, v)| (*s, v.clone())).collect();
        drop(mm);
        for (s, v) in vmas {
            let want = match (&v.file, v.clean) {
                (Some((n, off)), true) => Owner::File(n.ino, s.wrapping_sub(*off as u32)),
                _ => Owner::Mm(id),
            };
            if self.owner.range(..=s).next_back().is_some_and(|(_, &(e, o))| e >= v.end && o == want) {
                continue;
            }
            for (a, b, o) in self.owners(s, v.end) {
                if o == Some(want) {
                    continue;
                }
                self.evict(a, b, id);
                if v.prot & 4 != 0 {
                    crate::code::forget();
                }
                if let (Owner::File(..), Some((n, off))) = (want, &v.file) {
                    self.zero(a, b);
                    load(n, off + (a - s) as u64, a, b, v.prot);
                    self.mark_used(a, b);
                } else {
                    mm = m.borrow_mut();
                    let back = cut_saved(&mut mm.saved, a, b);
                    drop(mm);
                    for (x, d) in back {
                        d.copy_to(x);
                    }
                    self.mark_used(a, b);
                }
                self.set_owner(a, b, Some(want));
            }
        }
    }

    /// Copies a space for fork. The copy's pages are set aside.
    pub fn fork(&mut self, m: &MmRef, sp: u32) -> MmRef {
        self.switch(m);
        let n = self.space();
        let src = m.borrow();
        let mut d = n.borrow_mut();
        d.vmas = src.vmas.clone();
        (d.brk0, d.brk, d.brk_max, d.sp) = (src.brk0, src.brk, src.brk_max, sp);
        for (&s, v) in &src.vmas {
            if v.shared || v.clean || v.prot == 0 {
                continue;
            }
            let s = if v.name == "[stack]" { s.max((sp & !(PAGE - 1)).saturating_sub(PAGE)) } else { s };
            if s < v.end {
                d.saved.insert(s, Pages::new(unsafe { slice(s, v.end) }));
            }
        }
        crate::code::copied(src.id, d.id);
        drop(d);
        n
    }

    pub fn release(&mut self, m: &mut Mm) {
        for (s, v) in std::mem::take(&mut m.vmas) {
            self.drop_range(m.id, s, &v);
        }
        crate::code::unmapped(m.id, 0, !0);
        m.saved.clear();
        self.spaces.remove(&m.id);
        self.windows.remove(&m.id);
        if self.current == m.id {
            self.current = 0;
        }
    }
    fn drop_range(&mut self, id: u32, s: u32, v: &Vma) {
        write_back(s, v);
        for (a, b, o) in self.owners(s, v.end) {
            let gone = match o {
                Some(Owner::Mm(x)) => x == id,
                Some(Owner::Shared) => !self.others(id).iter().any(|m| m.try_borrow().is_ok_and(|m| m.vmas.range(..b).next_back().is_some_and(|(_, v)| v.shared && v.end > a))),
                _ => false,
            };
            if gone {
                self.set_owner(a, b, None);
            }
        }
    }

    fn others(&self, id: u32) -> Vec<MmRef> {
        self.spaces.iter().filter(|s| *s.0 != id).filter_map(|s| s.1.upgrade()).collect()
    }
    /// An existing shared mapping of this part of a file.
    fn shared(&self, id: u32, n: &Node, off: u64, len: u32) -> Option<u32> {
        let place = |(s, v): (&u32, &Vma)| {
            let (node, at) = v.file.as_ref()?;
            let d = off.checked_sub(*at)?;
            (v.shared && v.prot != 0 && node.ino == n.ino && *s as u64 + d + len as u64 <= v.end as u64).then(|| s + d as u32)
        };
        self.others(id).iter().find_map(|m| m.try_borrow().ok()?.vmas.iter().find_map(place))
    }

    /// Finds addresses free in `m`, and preferably in every other space.
    pub fn find(&self, m: &Mm, len: u32, low: u32) -> Option<u32> {
        for strict in [true, false] {
            let mut a = low.max(self.base) as u64;
            'next: loop {
                let b = a + len as u64;
                if b > 0xfffe_0000 {
                    break;
                }
                let (x, y) = (a as u32, b as u32);
                for &(s, e) in own() {
                    if s < y && e > x {
                        a = e as u64;
                        continue 'next;
                    }
                }
                if let Some((_, v)) = m.vmas.range(..y).next_back().filter(|(_, v)| v.end > x) {
                    a = v.end as u64;
                    continue 'next;
                }
                if m.brk0 < y && m.brk_max > x {
                    a = m.brk_max as u64;
                    continue 'next;
                }
                if strict {
                    if let Some(e) = self.windows.values().filter(|w| w.0 < y && w.1 > x).map(|w| w.1).max() {
                        a = e as u64;
                        continue 'next;
                    }
                    if let Some((_, &e)) = self.homes.range(..y).next_back().filter(|h| *h.1 > x) {
                        a = e as u64;
                        continue 'next;
                    }
                    if let Some((_, v)) = self.owner.range(..y).next_back().filter(|(_, v)| v.0 > x) {
                        a = v.0 as u64;
                        continue 'next;
                    }
                }
                return Some(x);
            }
        }
        None
    }
}

/// Fills memory from a file; memory behind its end must already be zero.
fn load(n: &Node, off: u64, a: u32, b: u32, prot: u32) {
    match &n.kind {
        Kind::File(d) => {
            d.borrow().map(off, a, b - a, prot & 4 != 0);
        }
        Kind::Host(..) => {
            if let Ok(f) = crate::vfs::open_node(n, 0, vec![]) {
                let _ = f.read(Some(off), a, b - a);
            }
        }
        _ => {}
    }
}

/// Writes shared mappings back to their files.
fn write_back(s: u32, v: &Vma) {
    if let (true, Some((n, off)), true) = (v.shared, &v.file, v.prot & 2 != 0) {
        let size = n.stat().size;
        let len = (size.saturating_sub(*off)).min((v.end - s) as u64) as u32;
        if len > 0 {
            if let Ok(f) = crate::vfs::open_node(n, 2, vec![]) {
                let _ = f.write(Some(*off), unsafe { slice(s, s + len) });
            }
        }
    }
}

pub struct Map {
    pub addr: u32,
    pub len: u32,
    pub prot: u32,
    pub fixed: bool,
    pub shared: bool,
    pub file: Option<(Node, u64)>,
    pub name: &'static str,
}

impl Mm {
    pub fn empty() -> Mm {
        Mm { id: 0, vmas: BTreeMap::new(), brk0: 0, brk: 0, brk_max: 0, saved: BTreeMap::new(), sp: 0 }
    }
    pub fn at(&self, a: u32) -> Option<(u32, &Vma)> {
        self.vmas.range(..=a).next_back().filter(|(_, v)| v.end > a).map(|(s, v)| (*s, v))
    }
    pub fn free(&self, a: u32, b: u32) -> bool {
        self.vmas.range(..b).next_back().is_none_or(|(_, v)| v.end <= a)
    }
    pub fn size(&self) -> u64 {
        self.vmas.iter().filter(|(_, v)| v.prot != 0).map(|(s, v)| (v.end - s) as u64).sum()
    }

    pub fn map(&mut self, m: Map) -> Res<u32> {
        let mem = &mut k().mem;
        if m.len == 0 {
            return Err(EINVAL);
        }
        let len = up(m.len);
        if len == 0 || len > 0xf000_0000 {
            return Err(ENOMEM);
        }
        let taken = |a: u32| own().iter().any(|&(s, e)| s < a + len && e > a);
        let addr = if m.fixed {
            if m.addr & (PAGE - 1) != 0 || (m.addr as u64 + len as u64) >> 32 != 0 {
                return Err(EINVAL);
            }
            if taken(m.addr) || m.addr < 0x10000 {
                return Err(ENOMEM);
            }
            m.addr
        } else {
            // Translated programs must be mapped where they were translated for.
            let home = m.file.as_ref().filter(|f| f.1 == 0).and_then(|f| f.0.images.borrow().iter().map(|i| i.lo).find(|&h| h != 0 && self.free(h, h + len)));
            // glibc over-reserves for libraries with a larger alignment: size plus alignment. Match
            // translated ones by that size.
            let home = home.or_else(|| {
                let reserves = m.file.is_none() && m.prot == 0 && len > 1 << 20;
                let fits = |&(&lo, &hi): &(&u32, &u32)| {
                    let more = len.wrapping_sub(hi - lo);
                    more < len && [more, more + PAGE].iter().any(|a| *a > PAGE && a.is_power_of_two() && lo & (a - 1) == 0)
                };
                mem.homes.iter().filter(|_| reserves).find(fits).map(|h| *h.0)
            });
            let hint = m.addr & !(PAGE - 1);
            match home {
                Some(h) if h != 0 && self.free(h, h + len) => h,
                _ if hint >= 0x200000 && (hint as u64 + len as u64) < 0xf000_0000 && self.free(hint, hint + len) && !taken(hint) && hint >= mem.base => hint,
                _ => mem.find(self, len, 0).ok_or(ENOMEM)?,
            }
        };
        if let (true, false, Some((n, off))) = (m.shared, m.fixed, &m.file) {
            if let Some(a) = mem.shared(self.id, n, *off, len).filter(|&a| self.free(a, a + len)) {
                self.vmas.insert(a, Vma { end: a + len, prot: m.prot, shared: true, clean: false, file: m.file, name: m.name });
                return Ok(a);
            }
        }
        let end = addr + len;
        if m.prot != 0 && !grow_to(end) {
            return Err(ENOMEM);
        }
        if m.prot == 0 && m.file.is_none() && len <= ROOM {
            // Keep the kernel's allocator out until it is mapped.
            grow_to(end);
        }
        self.unmap(addr, len)?;
        let clean = !m.shared && m.file.is_some() && m.prot & 2 == 0 && m.prot != 0;
        let id = self.id;
        if m.prot != 0 {
            // May displace another space's pages.
            mem.evict(addr, end, id);
            let owner = match (&m.file, clean) {
                (Some((n, off)), true) => Owner::File(n.ino, addr.wrapping_sub(*off as u32)),
                _ => Owner::Mm(id),
            };
            let there = mem.owners(addr, end);
            if !(clean && there.iter().all(|o| o.2 == Some(owner))) {
                mem.zero(addr, end);
                if let Some((n, off)) = &m.file {
                    load(n, *off, addr, end, m.prot);
                }
                mem.mark_used(addr, end);
                mem.set_owner(addr, end, Some(if m.shared { Owner::Shared } else { owner }));
                if m.prot & 4 != 0 {
                    crate::code::forget();
                }
            }
        }
        self.vmas.insert(addr, Vma { end, prot: m.prot, shared: m.shared, clean, file: m.file, name: m.name });
        Ok(addr)
    }

    pub fn unmap(&mut self, a: u32, len: u32) -> Res<()> {
        let b = a.saturating_add(up(len));
        if a & (PAGE - 1) != 0 {
            return Err(EINVAL);
        }
        for (s, v) in cut(&mut self.vmas, a, b, |v| v.end, clip_vma) {
            if v.prot & 4 != 0 {
                crate::code::unmapped(self.id, s, v.end);
            }
            k().mem.drop_range(self.id, s, &v);
        }
        cut_saved(&mut self.saved, a, b);
        Ok(())
    }

    pub fn protect(&mut self, a: u32, len: u32, prot: u32) -> Res<()> {
        let b = a.saturating_add(up(len));
        if a & (PAGE - 1) != 0 {
            return Err(EINVAL);
        }
        let mem = &mut k().mem;
        if prot != 0 {
            let first = self.vmas.range(..=a).next_back().filter(|(_, v)| v.end > a);
            for (&s, v) in first.into_iter().chain(self.vmas.range(a.saturating_add(1)..b)).filter(|(_, v)| v.prot == 0 && !v.shared) {
                let (x, y) = (s.max(a), v.end.min(b));
                if own().iter().any(|&(s, e)| s < y && e > x) || !grow_to(y) {
                    return Err(ENOMEM);
                }
            }
        }
        let mut at = a;
        for (s, mut v) in cut(&mut self.vmas, a, b, |v| v.end, clip_vma) {
            at = if s == at { v.end } else { at };
            if v.prot == 0 && prot != 0 && !v.shared {
                mem.evict(s, v.end, self.id);
                mem.zero(s, v.end);
                if let Some((n, off)) = &v.file {
                    load(n, *off, s, v.end, prot);
                }
                mem.mark_used(s, v.end);
                mem.set_owner(s, v.end, Some(Owner::Mm(self.id)));
                v.clean = false;
            } else if v.clean && prot & 2 != 0 {
                v.clean = false;
                mem.set_owner(s, v.end, Some(Owner::Mm(self.id)));
            }
            if v.prot & 4 != 0 && prot & 2 != 0 {
                crate::code::unmapped(self.id, s, v.end);
            }
            v.prot = prot;
            self.vmas.insert(s, v);
        }
        if at < b {
            return Err(ENOMEM);
        }
        self.tidy(a, b);
        Ok(())
    }

    fn tidy(&mut self, a: u32, b: u32) {
        let from = self.vmas.range(..a).next_back().map_or(a, |v| *v.0);
        let keys: Vec<u32> = self.vmas.range(from..=b).map(|v| *v.0).collect();
        let mut prev: Option<u32> = None;
        for s in keys {
            if let Some(p) = prev {
                let (x, y) = (&self.vmas[&p], &self.vmas[&s]);
                if x.end == s && x.file.is_none() && y.file.is_none() && x.prot == y.prot && x.shared == y.shared && x.clean == y.clean && x.name == y.name {
                    let e = y.end;
                    self.vmas.remove(&s);
                    self.vmas.get_mut(&p).unwrap().end = e;
                    continue;
                }
            }
            prev = Some(s);
        }
    }

    pub fn set_brk(&mut self, to: u32) -> u32 {
        if to < self.brk0 || to > self.brk_max {
            return self.brk;
        }
        let (a, b) = (up(self.brk), up(to));
        if b > a {
            if !self.free(a, b) {
                return self.brk;
            }
            if self.map(Map { addr: a, len: b - a, prot: 3, fixed: true, shared: false, file: None, name: "[heap]" }).is_err() {
                return self.brk;
            }
            self.tidy(a, b);
        } else if b < a {
            let _ = self.unmap(b, a - b);
        }
        self.brk = to;
        to
    }

    pub fn remap(&mut self, a: u32, old: u32, new: u32, may_move: bool, fixed: Option<u32>) -> Res<u32> {
        let (old, new) = (up(old), up(new));
        if a & (PAGE - 1) != 0 || new == 0 {
            return Err(EINVAL);
        }
        let (s, v) = self.at(a).ok_or(EFAULT)?;
        let (v, s) = (v.clone(), s);
        if fixed.is_none() {
            if new <= old {
                if new < old {
                    self.unmap(a + new, old - new)?;
                }
                return Ok(a);
            }
            let more = |f: &Option<(Node, u64)>| f.as_ref().map(|(n, o)| (n.clone(), o + (a - s) as u64 + old as u64));
            if a + old == v.end && self.free(a + old, a + new) && !own().iter().any(|&(x, y)| x < a + new && y > a + old) {
                self.map(Map { addr: a + old, len: new - old, prot: v.prot, fixed: true, shared: v.shared, file: more(&v.file), name: v.name })?;
                self.tidy(a, a + new);
                return Ok(a);
            }
            if !may_move {
                return Err(ENOMEM);
            }
        }
        let file = v.file.as_ref().map(|(n, o)| (n.clone(), o + (a - s) as u64));
        let to = self.map(Map { addr: fixed.unwrap_or(0), len: new, prot: v.prot, fixed: fixed.is_some(), shared: v.shared, file, name: v.name })?;
        if v.prot != 0 {
            unsafe { std::ptr::copy(a as *const u8, to as *mut u8, old.min(new) as usize) };
        }
        self.unmap(a, old)?;
        Ok(to)
    }

    pub fn sync(&self) {
        for (s, v) in &self.vmas {
            write_back(*s, v);
        }
    }

    pub fn maps(&self) -> Vec<u8> {
        let mut out = String::new();
        for (s, v) in &self.vmas {
            let p = |b: u32, c: char| if v.prot & b != 0 { c } else { '-' };
            let (off, ino) = v.file.as_ref().map_or((0, 0), |f| (f.1, f.0.ino));
            let name = v.file.as_ref().map_or(v.name.to_string(), |f| {
                f.0.images.borrow().first().map_or(String::new(), |i| String::from_utf8_lossy(&i.path).into_owned())
            });
            let _ = writeln!(
                out,
                "{:08x}-{:08x} {}{}{}{} {:08x} 00:01 {:<26} {}",
                s, v.end, p(1, 'r'), p(2, 'w'), p(4, 'x'), if v.shared { 's' } else { 'p' }, off, ino, name
            );
        }
        out.into_bytes()
    }
}

impl Drop for Mm {
    fn drop(&mut self) {
        k().mem.release(self);
    }
}
