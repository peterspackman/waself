//! Serialises the file system. Contents stay with the host; devices are not included.

use crate::away::{self, Away, Held};
use crate::task::ProcRef;
use crate::vfs::{self, Data, Inode, Io, Kind, Node};
use crate::{k, Reader, SmallMap};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

const FILE: u32 = 0;
const DIR: u32 = 1;
const LINK: u32 = 2;
const SAME: u32 = 3;

fn put(v: &mut Vec<u8>, n: u32) {
    v.extend(n.to_le_bytes());
}
fn put64(v: &mut Vec<u8>, n: u64) {
    v.extend(n.to_le_bytes());
}
fn put_bytes(v: &mut Vec<u8>, b: &[u8]) {
    put(v, b.len() as u32);
    v.extend_from_slice(b);
}
fn put_list(v: &mut Vec<u8>, l: &[Vec<u8>]) {
    put(v, l.len() as u32);
    l.iter().for_each(|b| put_bytes(v, b));
}

fn each(d: &Node, f: &mut dyn FnMut(&Node)) {
    f(d);
    if let Kind::Dir(l) = &d.kind {
        l.borrow().values().for_each(|n| each(n, f));
    }
}

/// Hands the contents of all files to the host, small ones together.
fn pack() {
    const BATCH: usize = 1 << 20;
    let mut batch: Vec<u8> = vec![];
    let mut waiting: Vec<(Node, u32, u32)> = vec![];
    fn send(batch: &mut Vec<u8>, waiting: &mut Vec<(Node, u32, u32)>) {
        if let Some(all) = away::store(batch) {
            for (n, off, len) in waiting.drain(..) {
                if let Kind::File(d) = &n.kind {
                    *d.borrow_mut() = Data::Away(all.part(off, len));
                }
            }
        }
        waiting.clear();
        batch.clear();
    }
    let mut seen = BTreeSet::new();
    each(&k().root.clone(), &mut |n| {
        let Kind::File(d) = &n.kind else { return };
        let Ok(mut d) = d.try_borrow_mut() else { return };
        d.rest();
        if let Data::Ram(v) = &*d {
            if !v.is_empty() && seen.insert(n.ino) {
                waiting.push((n.clone(), batch.len() as u32, v.len() as u32));
                batch.extend_from_slice(v);
            }
        }
        drop(d);
        if batch.len() >= BATCH {
            send(&mut batch, &mut waiting);
        }
    });
    if !batch.is_empty() {
        send(&mut batch, &mut waiting);
    }
}

/// First the host's object numbers in use.
pub fn save() -> Vec<u8> {
    fn node(n: &Node, v: &mut Vec<u8>, seen: &mut BTreeSet<u64>, held: &mut BTreeSet<u32>) {
        put64(v, n.ino);
        if !seen.insert(n.ino) {
            return put(v, SAME);
        }
        put(v, match &n.kind {
            Kind::File(_) => FILE,
            Kind::Dir(_) => DIR,
            _ => LINK,
        });
        [&n.mode, &n.uid, &n.gid].iter().for_each(|c| put(v, c.get()));
        [&n.atime, &n.mtime].iter().for_each(|c| put64(v, c.get()));
        match &n.kind {
            Kind::File(d) => match &*d.borrow() {
                Data::Rom { off, len } => [0, *off, *len].iter().for_each(|x| put(v, *x)),
                Data::Ram(b) => {
                    put(v, 1);
                    put_bytes(v, b);
                }
                Data::Away(a) => {
                    held.insert(a.id());
                    [2, a.id(), a.off(), a.len()].iter().for_each(|x| put(v, *x));
                }
            },
            Kind::Dir(l) => {
                let l = l.borrow();
                let l: Vec<_> = l.iter().filter(|(_, n)| matches!(n.kind, Kind::File(_) | Kind::Dir(_) | Kind::Link(_))).collect();
                put(v, l.len() as u32);
                for (name, n) in l {
                    put_bytes(v, name);
                    node(n, v, seen, held);
                }
            }
            Kind::Link(t) => put_bytes(v, t),
            _ => unreachable!(),
        }
    }
    pack();
    let (mut tree, mut held) = (vec![], BTreeSet::new());
    node(&k().root, &mut tree, &mut BTreeSet::new(), &mut held);
    let mut v = vec![];
    put(&mut v, held.len() as u32);
    held.iter().for_each(|h| put(&mut v, *h));
    put(&mut v, away::last());
    put64(&mut v, vfs::last_ino());
    v.extend(tree);
    v
}

struct Loader {
    /// Saved by a different build of the page: packed offsets and host numbers don't match.
    foreign: bool,
    known: BTreeMap<u64, Node>,
    done: BTreeMap<u64, Option<Node>>,
    held: SmallMap<u32, Rc<Held>>,
}

impl Loader {
    fn data(&mut self, r: &mut Reader) -> Data {
        match r.u32() {
            0 => Data::Rom { off: r.u32(), len: r.u32() },
            1 => Data::Ram(r.bytes().to_vec()),
            _ => {
                let id = r.u32();
                let held = self.held.get_or_insert_with(id, || away::held(id)).clone();
                Data::Away(Away::new(held, r.u32(), r.u32()))
            }
        }
    }
    /// `here`: what has that name now.
    fn node(&mut self, r: &mut Reader, here: Option<&Node>) -> Option<Node> {
        let ino = r.u64();
        let kind = r.u32();
        if kind == SAME {
            return self.done.get(&ino).cloned().flatten();
        }
        let meta = (r.u32(), r.u32(), r.u32(), r.u64(), r.u64());
        let old = if self.foreign { here.cloned() } else { self.known.get(&ino).cloned() };
        let new = |kind| {
            let n = vfs::inode(kind, 0);
            if self.foreign { n } else { Rc::new(Inode { ino, ..Rc::into_inner(n).unwrap() }) }
        };
        let n = match kind {
            FILE => {
                let n = old.filter(|n| matches!(n.kind, Kind::File(_))).unwrap_or_else(|| new(Kind::File(RefCell::new(Data::Ram(vec![])))));
                let d = self.data(r);
                if self.foreign && matches!(d, Data::Rom { .. }) {
                    let there = matches!(&n.kind, Kind::File(d) if matches!(*d.borrow(), Data::Rom { .. })).then_some(n);
                    self.done.insert(ino, there.clone());
                    return there;
                }
                let Kind::File(c) = &n.kind else { unreachable!() };
                if !c.borrow().same(&d) {
                    *c.borrow_mut() = d;
                    n.images.borrow_mut().clear();
                }
                n
            }
            DIR => {
                let n = old.filter(|n| matches!(n.kind, Kind::Dir(_))).unwrap_or_else(|| new(Kind::Dir(Default::default())));
                let Kind::Dir(l) = &n.kind else { unreachable!() };
                let before = std::mem::take(&mut *l.borrow_mut());
                let mut now = BTreeMap::new();
                for _ in 0..r.u32() {
                    let name = r.bytes().to_vec();
                    if let Some(c) = self.node(r, before.get(&name)) {
                        now.insert(name, c);
                    }
                }
                for (name, c) in before {
                    if self.foreign || !matches!(c.kind, Kind::File(_) | Kind::Dir(_) | Kind::Link(_)) {
                        now.entry(name).or_insert(c);
                    }
                }
                *l.borrow_mut() = now;
                n
            }
            _ => {
                let t = r.bytes();
                old.filter(|n| matches!(&n.kind, Kind::Link(o) if self.foreign || o == t)).unwrap_or_else(|| new(Kind::Link(t.to_vec())))
            }
        };
        n.mode.set(meta.0);
        n.uid.set(meta.1);
        n.gid.set(meta.2);
        n.atime.set(meta.3);
        n.mtime.set(meta.4);
        self.done.insert(ino, Some(n.clone()));
        Some(n)
    }
}

/// Restores saved files. The host has their contents.
pub fn load(b: &[u8], foreign: bool) {
    let mut r = Reader(b);
    for _ in 0..r.u32() {
        r.u32();
    }
    let (last, ino) = (r.u32(), r.u64());
    away::next_after(last);
    if !foreign {
        vfs::next_ino_after(ino);
    }
    let root = k().root.clone();
    let mut known = BTreeMap::new();
    if !foreign {
        each(&root, &mut |n| {
            known.insert(n.ino, n.clone());
        });
    }
    // Release nothing to the host until everything is resolved.
    let mut l = Loader { foreign, known, done: BTreeMap::new(), held: away::all() };
    l.node(&mut r, Some(&root));
    let mut names: BTreeMap<u64, u32> = BTreeMap::new();
    each(&root, &mut |n| *names.entry(n.ino).or_default() += 1);
    each(&root, &mut |n| {
        if !n.is_dir() {
            n.nlink.set(names[&n.ino]);
        }
    });
    k().paths.clear();
}

/// Doesn't survive a restart.
pub fn morning() {
    for d in [&b"/tmp"[..], b"/dev/shm"] {
        if let Ok(n) = vfs::lookup(&k().root.clone(), d, true) {
            if let Kind::Dir(l) = &n.kind {
                l.borrow_mut().clear();
            }
        }
    }
}

// ---- programs in a machine of their own

/// A program to run in another machine, and the process that waits for it.
pub struct Trip {
    proc: ProcRef,
    path: Vec<u8>,
    args: Vec<Vec<u8>>,
    env: Vec<Vec<u8>>,
}

/// Whether `WASELF_APART` names this program and it has the terminal to itself.
pub fn leaves(p: &ProcRef, path: &[u8], args: &[Vec<u8>], env: &[Vec<u8>]) -> bool {
    let k = k();
    let name = path.rsplit(|&c| c == b'/').next().unwrap();
    let Some(l) = env.iter().find_map(|e| e.strip_prefix(b"WASELF_APART=")) else { return false };
    if !k.hosted || !k.stores || k.apart || !l.split(|&c| c == b':').any(|n| n == name) {
        return false;
    }
    let q = p.borrow();
    let files = q.files.borrow();
    let tty = (0..3).all(|i| files.get(i).and_then(|f| f.as_ref()).is_some_and(|f| matches!(f.0.io, Io::Tty)));
    let there = vfs::lookup(&q.cwd, path, true).is_ok_and(|n| matches!(n.kind, Kind::File(_)) && n.mode.get() & 0o111 != 0);
    if !tty || !there || q.pid == 1 || q.pgid != k.tty.pgrp {
        return false;
    }
    drop(files);
    drop(q);
    k.trip = Some(Trip { proc: p.clone(), path: path.to_vec(), args: args.to_vec(), env: env.to_vec() });
    true
}

/// State the other machine needs.
pub fn depart() -> Vec<u8> {
    let mut v = vec![];
    let Some(t) = &k().trip else { return v };
    let p = t.proc.borrow();
    put_bytes(&mut v, &vfs::path_of(&p.cwd));
    put(&mut v, p.umask);
    put_bytes(&mut v, &t.path);
    put_list(&mut v, &t.args);
    put_list(&mut v, &t.env);
    v
}
pub fn arrive(b: &[u8]) {
    let k = k();
    k.apart = true;
    let mut r = Reader(b);
    let p = k.cur().proc.clone();
    if let Ok(d) = vfs::lookup(&k.root.clone(), r.bytes(), true) {
        p.borrow_mut().cwd = d;
    }
    p.borrow_mut().umask = r.u32();
    let path = r.bytes().to_vec();
    let (args, env) = (r.list(), r.list());
    if let Err(e) = crate::task::exec(&path, args, env) {
        if e != crate::sys::NORETURN {
            crate::say(&format!("waself: cannot start {}: error {e}\n", String::from_utf8_lossy(&path)));
            k.exited = Some(126 << 8);
        }
    }
}
/// The other machine is done: the process here ends with its status.
pub fn back(status: u32) {
    if let Some(t) = k().trip.take() {
        crate::task::end(&t.proc, status);
    }
}

static mut CHANGES: u32 = 0;
pub fn changed() {
    unsafe { CHANGES = CHANGES.wrapping_add(1) };
}
pub fn changes() -> u32 {
    unsafe { CHANGES }
}
