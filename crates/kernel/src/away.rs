//! Memory kept by the host, since ours ends at 4 GB: unmodified file contents, and displaced pages of
//! processes.

use crate::{wasi, SmallMap};
use std::rc::{Rc, Weak};

/// File descriptor known only to our own hosts.
const STORE: u32 = 1002;
const LEAST: usize = 1 << 16;
/// From here on: files that the host has from the start.
pub const PACKED: u32 = 1 << 31;

pub struct Held(u32);
static mut ALL: SmallMap<u32, Weak<Held>> = SmallMap::new();
static mut LAST: u32 = 0;

impl Drop for Held {
    fn drop(&mut self) {
        unsafe { ALL.remove(&self.0) };
        wasi::tell(STORE, &[self.0, 1]);
    }
}

/// A range of something the host has.
pub struct Away {
    held: Rc<Held>,
    off: u32,
    len: u32,
}

/// Hands a copy to the host, if it wants one.
pub fn keep(b: &[u8]) -> Option<Away> {
    if b.len() < LEAST { None } else { store(b) }
}
pub fn store(b: &[u8]) -> Option<Away> {
    if !crate::k().stores {
        return None;
    }
    let id = unsafe {
        LAST += 1;
        LAST
    };
    wasi::tell(STORE, &[id, 0, b.as_ptr() as u32, b.len() as u32]);
    Some(Away { held: held(id), off: 0, len: b.len() as u32 })
}
/// The host's object with this number.
pub fn held(id: u32) -> Rc<Held> {
    let h = Rc::new(Held(id));
    unsafe { ALL.insert(id, Rc::downgrade(&h)) };
    h
}
pub fn all() -> SmallMap<u32, Rc<Held>> {
    SmallMap::from_sorted(unsafe { ALL.iter().filter_map(|(id, h)| Some((*id, h.upgrade()?))).collect() })
}
pub fn last() -> u32 {
    unsafe { LAST }
}
pub fn next_after(id: u32) {
    unsafe { LAST = LAST.max(id) };
}

impl Away {
    pub fn new(held: Rc<Held>, off: u32, len: u32) -> Away {
        Away { held, off, len }
    }
    pub fn part(&self, off: u32, len: u32) -> Away {
        Away { held: self.held.clone(), off: self.off + off, len }
    }
    pub fn off(&self) -> u32 {
        self.off
    }
    pub fn len(&self) -> u32 {
        self.len
    }
    pub fn read(&self, pos: u32, dst: u32, n: u32) {
        wasi::pread_raw(STORE, dst, n, (self.held.0 as u64) << 32 | (self.off + pos) as u64, 1);
    }
    /// The same for code, which only the translator reads; the host may leave gaps.
    pub fn read_code(&self, pos: u32, dst: u32, n: u32) {
        wasi::pread_raw(STORE, dst, n, (self.held.0 as u64) << 32 | (self.off + pos) as u64, 2);
    }
    /// The host's number of the containing object.
    pub fn id(&self) -> u32 {
        self.held.0
    }
    fn split_off(&mut self, at: u32) -> Away {
        let rest = Away { held: self.held.clone(), off: self.off + at, len: self.len - at };
        self.len = at;
        rest
    }
}

pub enum Pages {
    Here(Vec<u8>),
    There(Away),
}

impl Pages {
    pub fn new(b: &[u8]) -> Pages {
        keep(b).map_or_else(|| Pages::Here(b.to_vec()), Pages::There)
    }
    pub fn len(&self) -> u32 {
        match self {
            Pages::Here(v) => v.len() as u32,
            Pages::There(a) => a.len(),
        }
    }
    pub fn split_off(&mut self, at: u32) -> Pages {
        match self {
            Pages::Here(v) => Pages::Here(v.split_off(at as usize)),
            Pages::There(a) => Pages::There(a.split_off(at)),
        }
    }
    pub fn copy_to(&self, dst: u32) {
        match self {
            Pages::Here(v) => unsafe { std::ptr::copy_nonoverlapping(v.as_ptr(), dst as *mut u8, v.len()) },
            Pages::There(a) => a.read(0, dst, a.len()),
        }
    }
}
