//! Files. Everything lives in memory, starting from what was packed into the module; host directories
//! can be mounted.

use crate::away::Away;
use crate::sys::{Res, *};
use crate::task::Process;
use crate::tty::Pty;
use crate::{k, wasi};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::{Rc, Weak};

pub const S_IFIFO: u32 = 0o010000;
pub const S_IFCHR: u32 = 0o020000;
pub const S_IFDIR: u32 = 0o040000;
pub const S_IFREG: u32 = 0o100000;
pub const S_IFLNK: u32 = 0o120000;
pub const S_IFSOCK: u32 = 0o140000;

/// File contents: still in the module, or changed since.
pub enum Data {
    Rom { off: u32, len: u32 },
    Ram(Vec<u8>),
    /// Held by the host.
    Away(Away),
}

impl Data {
    pub fn len(&self) -> u64 {
        match self {
            Data::Rom { len, .. } => *len as u64,
            Data::Ram(v) => v.len() as u64,
            Data::Away(a) => a.len() as u64,
        }
    }
    /// Raw copy to guest memory. Returns the length.
    pub fn read(&self, pos: u64, dst: u32, n: u32) -> u32 {
        let n = (self.len().saturating_sub(pos)).min(n as u64) as u32;
        if n == 0 {
            return 0;
        }
        match self {
            Data::Rom { off, .. } => crate::rom(dst, off + pos as u32, n),
            Data::Ram(v) => unsafe { std::ptr::copy(v.as_ptr().add(pos as usize), dst as *mut u8, n as usize) },
            Data::Away(a) => a.read(pos as u32, dst, n),
        }
        n
    }
    /// The same for a mapping.
    pub fn map(&self, pos: u64, dst: u32, n: u32, code: bool) {
        match self {
            Data::Away(a) if code => a.read_code(pos as u32, dst, (self.len().saturating_sub(pos)).min(n as u64) as u32),
            _ => _ = self.read(pos, dst, n),
        }
    }
    pub fn rest(&mut self) {
        if let Data::Ram(v) = self {
            if let Some(a) = crate::away::keep(v) {
                *self = Data::Away(a);
            }
        }
    }
    /// Whether it came with the page.
    pub fn packed(&self) -> bool {
        match self {
            Data::Rom { .. } => true,
            Data::Away(a) => a.id() >= crate::away::PACKED,
            Data::Ram(_) => false,
        }
    }
    /// Identity, not equality.
    pub fn same(&self, o: &Data) -> bool {
        match (self, o) {
            (Data::Rom { off: a, len: m }, Data::Rom { off: b, len: n }) => a == b && m == n,
            (Data::Away(a), Data::Away(b)) => (a.id(), a.off(), a.len()) == (b.id(), b.off(), b.len()),
            _ => false,
        }
    }
    pub fn ram(&mut self) -> &mut Vec<u8> {
        if !matches!(self, Data::Ram(_)) {
            let len = self.len() as usize;
            let mut v = Vec::with_capacity(len);
            self.read(0, v.as_mut_ptr() as u32, len as u32);
            unsafe { v.set_len(len) };
            *self = Data::Ram(v);
        }
        match self {
            Data::Ram(v) => v,
            _ => unreachable!(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Dev {
    Null,
    Zero,
    Full,
    Random,
    Tty,
    Ptmx,
    Pts(u32),
    Display,
}

/// A path in a host directory.
#[derive(Clone)]
pub struct Host {
    pub dir: u32,
    pub path: Vec<u8>,
}

impl Host {
    fn join(&self, name: &[u8]) -> Host {
        let mut p = self.path.clone();
        if !p.is_empty() {
            p.push(b'/');
        }
        p.extend_from_slice(name);
        Host { dir: self.dir, path: p }
    }
    fn here(&self) -> &[u8] {
        if self.path.is_empty() {
            b"."
        } else {
            &self.path
        }
    }
}

pub enum Kind {
    File(RefCell<Data>),
    Dir(RefCell<BTreeMap<Vec<u8>, Rc<Inode>>>),
    Link(Vec<u8>),
    Dev(Dev),
    Fifo(Rc<Pipe>),
    Host(Host, bool),
    /// Generated when opened.
    Proc(Proc),
    /// A name bound to a socket.
    Socket(RefCell<Weak<Socket>>),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Proc {
    Root,
    /// `/proc/PID`; 0 is `self`.
    Pid(u32),
    FdDir(u32),
    Fd(u32, u32),
    Entry(u32, &'static str),
}

pub struct Inode {
    pub ino: u64,
    pub kind: Kind,
    pub mode: Cell<u32>,
    pub uid: Cell<u32>,
    pub gid: Cell<u32>,
    pub atime: Cell<u64>,
    pub mtime: Cell<u64>,
    pub nlink: Cell<u32>,
    pub images: RefCell<Vec<Rc<crate::code::Image>>>,
}

pub type Node = Rc<Inode>;

static mut INO: u64 = 2;
pub fn last_ino() -> u64 {
    unsafe { INO }
}
pub fn next_ino_after(n: u64) {
    unsafe { INO = INO.max(n) };
}
pub fn inode(kind: Kind, mode: u32) -> Node {
    let ino = unsafe {
        INO += 1;
        INO
    };
    let t = wasi::now(0);
    let dir = matches!(kind, Kind::Dir(_));
    Rc::new(Inode {
        ino,
        kind,
        mode: Cell::new(mode),
        uid: Cell::new(0),
        gid: Cell::new(0),
        atime: Cell::new(t),
        mtime: Cell::new(t),
        nlink: Cell::new(1 + dir as u32),
        images: Default::default(),
    })
}

pub fn new_file() -> Node {
    inode(Kind::File(RefCell::new(Data::Ram(vec![]))), 0o644)
}
pub fn new_dir() -> Node {
    inode(Kind::Dir(Default::default()), 0o755)
}

impl Inode {
    pub fn is_dir(&self) -> bool {
        matches!(self.kind, Kind::Dir(_) | Kind::Host(_, true) | Kind::Proc(Proc::Root | Proc::Pid(_) | Proc::FdDir(_)))
    }
    pub fn fmt(&self) -> u32 {
        match &self.kind {
            Kind::File(_) => S_IFREG,
            Kind::Link(_) | Kind::Proc(Proc::Fd(..)) => S_IFLNK,
            Kind::Proc(Proc::Entry(_, "exe" | "cwd" | "root" | "self")) => S_IFLNK,
            Kind::Dev(_) => S_IFCHR,
            Kind::Fifo(_) => S_IFIFO,
            Kind::Socket(_) => S_IFSOCK,
            _ if self.is_dir() => S_IFDIR,
            _ => S_IFREG,
        }
    }
    pub fn stat(&self) -> Stat {
        let mut s = Stat {
            dev: 1,
            ino: self.ino,
            mode: self.fmt() | self.mode.get(),
            nlink: self.nlink.get(),
            uid: self.uid.get(),
            gid: self.gid.get(),
            rdev: 0,
            size: 0,
            atime: self.atime.get(),
            mtime: self.mtime.get(),
            ctime: self.mtime.get(),
        };
        match &self.kind {
            Kind::File(d) => s.size = d.borrow().len(),
            Kind::Dir(_) => s.size = 4096,
            Kind::Link(t) => s.size = t.len() as u64,
            Kind::Dev(d) => {
                s.rdev = match d {
                    Dev::Null => 0x103,
                    Dev::Zero => 0x105,
                    Dev::Full => 0x107,
                    Dev::Random => 0x109,
                    Dev::Display => 0x1d00,
                    Dev::Tty => 0x8800,
                    Dev::Ptmx => 0x502,
                    Dev::Pts(n) => 0x8800 + *n as u64,
                }
            }
            Kind::Host(h, _) => {
                if let Ok(w) = wasi::stat(h.dir, h.here()) {
                    s.dev = 2;
                    s.ino = if w.ino != 0 { w.ino } else { self.ino };
                    s.size = w.size;
                    s.atime = w.atime;
                    s.mtime = w.mtime;
                    s.ctime = w.ctime;
                    s.nlink = w.nlink.max(1) as u32;
                }
            }
            _ => {}
        }
        s
    }
    pub fn touch(&self) {
        self.mtime.set(wasi::now(0));
        crate::disk::changed();
    }

    pub fn child(self: &Rc<Self>, name: &[u8]) -> Res<Node> {
        match &self.kind {
            Kind::Dir(d) => d.borrow().get(name).cloned().ok_or(ENOENT),
            Kind::Host(h, true) => host(h.join(name)),
            Kind::Proc(p) => proc_child(*p, name),
            _ => Err(ENOTDIR),
        }
    }
    pub fn readlink(&self) -> Res<Vec<u8>> {
        match &self.kind {
            Kind::Link(t) => Ok(t.clone()),
            Kind::Proc(p) => proc_link(*p),
            _ => Err(EINVAL),
        }
    }
    pub fn list(&self) -> Res<Vec<(Vec<u8>, u64, u8)>> {
        let t = |m: u32| (m >> 12) as u8;
        Ok(match &self.kind {
            Kind::Dir(d) => d.borrow().iter().map(|(n, i)| (n.clone(), i.ino, t(i.fmt()))).collect(),
            Kind::Host(h, true) => {
                let fd = wasi::open(h.dir, h.here(), 2, false)?;
                let l = wasi::readdir(fd);
                wasi::close(fd);
                l?.into_iter()
                    .enumerate()
                    .map(|(i, (n, k))| {
                        (n, 1 << 40 | i as u64, match k {
                            3 => 4,
                            7 => 10,
                            4 => 8,
                            _ => 0,
                        })
                    })
                    .collect()
            }
            Kind::Proc(p) => proc_list(*p),
            _ => return Err(ENOTDIR),
        })
    }
    pub fn insert(&self, name: &[u8], n: Node) -> Res<()> {
        match &self.kind {
            Kind::Dir(d) => {
                d.borrow_mut().insert(name.to_vec(), n);
                self.touch();
                Ok(())
            }
            _ => Err(EROFS),
        }
    }
}

fn host(h: Host) -> Res<Node> {
    let s = wasi::stat(h.dir, h.here())?;
    if s.kind == 7 {
        let t = wasi::readlink(h.dir, h.here())?;
        return Ok(inode(Kind::Link(t), 0o777));
    }
    let n = inode(Kind::Host(h, s.kind == 3), 0o755);
    n.mtime.set(s.mtime);
    Ok(n)
}
pub fn mount(dir: u32) -> Node {
    inode(Kind::Host(Host { dir, path: vec![] }, true), 0o755)
}


pub struct Found {
    pub dir: Node,
    pub name: Vec<u8>,
    pub node: Option<Node>,
}

/// Resolves `path` from `at`. The last component may be missing.
pub fn walk(at: &Node, path: &[u8], follow: bool, depth: u32) -> Res<Found> {
    if path.is_empty() {
        return Err(ENOENT);
    }
    if depth > 40 {
        return Err(ELOOP);
    }
    let root = k().root.clone();
    // The ancestor stack is only needed on `..`, or if the walk ends without a child step.
    let mut trail: Option<Vec<(Node, Vec<u8>)>> = (path[0] == b'/').then(Vec::new);
    let mut rel: Vec<(Node, Vec<u8>)> = vec![];
    let mut cur = if path[0] == b'/' { root.clone() } else { at.clone() };
    let mut parts: VecDeque<Vec<u8>> = path.split(|&c| c == b'/').filter(|p| !p.is_empty()).map(|p| p.to_vec()).collect();
    let mut non_dot = parts.iter().filter(|x| *x != b".").count();
    let must_dir = path.ends_with(b"/") || path.ends_with(b"/.");
    let mut hops = 0;
    fn ensure<'a>(at: &Node, trail: &'a mut Option<Vec<(Node, Vec<u8>)>>, rel: &mut Vec<(Node, Vec<u8>)>) -> &'a mut Vec<(Node, Vec<u8>)> {
        trail.get_or_insert_with(|| {
            let mut t = trail_of(at);
            t.append(rel);
            t
        })
    }
    while let Some(p) = parts.pop_front() {
        if !cur.is_dir() {
            return Err(ENOTDIR);
        }
        if p == b"." {
            continue;
        }
        non_dot -= 1;
        if p == b".." {
            let t = ensure(at, &mut trail, &mut rel);
            t.pop();
            cur = t.last().map_or(root.clone(), |t| t.0.clone());
            continue;
        }
        if p.len() > 255 {
            return Err(ENAMETOOLONG);
        }
        let last = non_dot == 0;
        let next = match cur.child(&p) {
            Ok(n) => n,
            Err(ENOENT) if last => return Ok(Found { dir: cur, name: p, node: None }),
            Err(e) => return Err(e),
        };
        if next.fmt() == S_IFLNK && (!last || follow || must_dir) {
            hops += 1;
            if hops + depth > 40 {
                return Err(ELOOP);
            }
            // /proc links may lead to nameless things.
            if let Kind::Proc(Proc::Fd(pid, fd)) = next.kind {
                let f = proc_file(pid, fd)?;
                if last {
                    return Ok(Found { dir: cur, name: p, node: Some(f.node.clone().unwrap_or(next)) });
                }
            }
            let t = next.readlink()?;
            if t.starts_with(b"/") {
                rel.clear();
                trail = Some(vec![]);
                cur = root.clone();
            }
            for q in t.split(|&c| c == b'/').filter(|q| !q.is_empty()).rev() {
                if q != b"." {
                    non_dot += 1;
                }
                parts.push_front(q.to_vec());
            }
            if parts.is_empty() {
                break;
            }
            continue;
        }
        if last {
            if must_dir && !next.is_dir() {
                return Err(ENOTDIR);
            }
            return Ok(Found { dir: cur, name: p, node: Some(next) });
        }
        if let Some(t) = &mut trail {
            t.push((next.clone(), p));
        } else {
            rel.push((next.clone(), p));
        }
        cur = next;
    }
    let t = ensure(at, &mut trail, &mut rel);
    let name = t.last().map_or(vec![], |t| t.1.clone());
    let dir = if t.len() >= 2 { t[t.len() - 2].0.clone() } else { root };
    Ok(Found { dir, name, node: Some(cur) })
}

/// The ancestors of an open directory.
fn trail_of(at: &Node) -> Vec<(Node, Vec<u8>)> {
    let path = path_of(at);
    let mut cur = k().root.clone();
    let mut v = vec![];
    for p in path.split(|&c| c == b'/').filter(|p| !p.is_empty()) {
        match cur.child(p) {
            Ok(n) => cur = n,
            Err(_) => break,
        }
        v.push((cur.clone(), p.to_vec()));
    }
    if v.last().map_or(k().root.ino, |t| t.0.ino) != at.ino && !matches!(at.kind, Kind::Host(..) | Kind::Proc(_)) {
        v.push((at.clone(), vec![]));
    }
    v
}

/// Finds the path of a directory by searching for it.
pub fn path_of(at: &Node) -> Vec<u8> {
    match &at.kind {
        Kind::Host(h, _) => {
            let mut p = k().mounts.iter().find(|m| m.0 == h.dir).map_or(vec![], |m| m.1.clone());
            if !h.path.is_empty() {
                p.push(b'/');
                p.extend_from_slice(&h.path);
            }
            return p;
        }
        Kind::Proc(p) => {
            return match p {
                Proc::Root => b"/proc".to_vec(),
                Proc::Pid(0) => b"/proc/self".to_vec(),
                Proc::Pid(n) => format!("/proc/{n}").into_bytes(),
                Proc::FdDir(n) => format!("/proc/{n}/fd").into_bytes(),
                _ => b"/proc".to_vec(),
            }
        }
        _ => {}
    }
    fn look(d: &Node, want: u64, path: &mut Vec<u8>) -> bool {
        if d.ino == want {
            return true;
        }
        if let Kind::Dir(m) = &d.kind {
            for (n, c) in m.borrow().iter() {
                if matches!(c.kind, Kind::Dir(_)) || c.ino == want {
                    let l = path.len();
                    path.push(b'/');
                    path.extend_from_slice(n);
                    if look(c, want, path) {
                        return true;
                    }
                    path.truncate(l);
                }
            }
        }
        false
    }
    // Usually where it was last time.
    if let Some(p) = k().paths.get(&at.ino).cloned() {
        let walk = p.split(|&c| c == b'/').filter(|n| !n.is_empty()).try_fold(k().root.clone(), |d, n| d.child(n));
        if walk.is_ok_and(|n| n.ino == at.ino) {
            return p;
        }
    }
    let mut p = vec![];
    look(&k().root.clone(), at.ino, &mut p);
    if p.is_empty() {
        p.push(b'/');
    }
    let known = &mut k().paths;
    if known.len() > 64 {
        known.clear();
    }
    known.insert(at.ino, p.clone());
    p
}

pub fn lookup(at: &Node, path: &[u8], follow: bool) -> Res<Node> {
    walk(at, path, follow, 0)?.node.ok_or(ENOENT)
}

/// Creates directories as needed and puts a node there.
pub fn place(path: &[u8], n: Node) {
    let mut cur = k().root.clone();
    let parts: Vec<&[u8]> = path.split(|&c| c == b'/').filter(|p| !p.is_empty()).collect();
    let Some((last, dirs)) = parts.split_last() else { return };
    for p in dirs {
        let next = match cur.child(p) {
            Ok(n) if n.fmt() == S_IFLNK => lookup(&cur, p, true).unwrap_or_else(|_| new_dir()),
            Ok(n) => n,
            Err(_) => {
                let d = new_dir();
                let _ = cur.insert(p, d.clone());
                d
            }
        };
        cur = next;
    }
    if n.is_dir() && matches!(n.kind, Kind::Dir(_)) && cur.child(last).is_ok_and(|c| c.is_dir()) {
        return;
    }
    let _ = cur.insert(last, n);
}


pub struct Pipe {
    pub buf: RefCell<VecDeque<u8>>,
    pub readers: Cell<u32>,
    pub writers: Cell<u32>,
    /// Bytes ever written and read.
    pub moved: (Cell<u32>, Cell<u32>),
    /// File descriptors in flight, attached to a range of the stream.
    pub files: RefCell<VecDeque<(u32, u32, Vec<Rc<File>>)>>,
}

impl Pipe {
    pub fn new() -> Rc<Pipe> {
        Rc::new(Pipe { buf: Default::default(), readers: Cell::new(0), writers: Cell::new(0), moved: Default::default(), files: Default::default() })
    }
    pub const SIZE: usize = 65536;
    fn read(&self, dst: u32, n: u32, nonblock: bool) -> Res<u32> {
        let mut b = self.buf.borrow_mut();
        if b.is_empty() {
            return if self.writers.get() == 0 {
                Ok(0)
            } else if nonblock {
                Err(EAGAIN)
            } else {
                Err(BLOCK)
            };
        }
        let n = (n as usize).min(b.len());
        let (x, y) = b.as_slices();
        let k1 = n.min(x.len());
        unsafe {
            std::ptr::copy_nonoverlapping(x.as_ptr(), dst as *mut u8, k1);
            std::ptr::copy_nonoverlapping(y.as_ptr(), (dst as *mut u8).add(k1), n - k1);
        }
        b.drain(..n);
        if b.is_empty() && b.capacity() > Pipe::SIZE {
            *b = VecDeque::new();
        }
        self.moved.1.set(self.moved.1.get().wrapping_add(n as u32));
        Ok(n as u32)
    }
    fn write(&self, src: &[u8], nonblock: bool) -> Res<u32> {
        if self.readers.get() == 0 {
            return Err(EPIPE);
        }
        let b = self.buf.borrow();
        let room = Pipe::SIZE.saturating_sub(b.len());
        if room == 0 || room < src.len() && src.len() <= 4096 {
            return Err(if nonblock { EAGAIN } else { BLOCK });
        }
        let n = room.min(src.len());
        drop(b);
        self.put(&src[..n]);
        Ok(n as u32)
    }
    pub fn put(&self, b: &[u8]) {
        self.buf.borrow_mut().extend(b);
        self.moved.0.set(self.moved.0.get().wrapping_add(b.len() as u32));
    }
}

/// Sockets between processes in here.
pub struct Socket {
    pub family: u32,
    pub dgram: bool,
    pub addr: RefCell<Vec<u8>>,
    pub peer_addr: RefCell<Vec<u8>>,
    /// Some(backlog) while listening.
    pub pending: RefCell<Option<VecDeque<(Rc<Pipe>, Rc<Pipe>, Vec<u8>)>>>,
    /// (incoming, outgoing)
    pub conn: RefCell<Option<(Rc<Pipe>, Rc<Pipe>)>>,
    pub messages: RefCell<VecDeque<(Vec<u8>, Vec<u8>)>>,
    /// Connection number, if the other end is outside.
    pub remote: Cell<u32>,
}

impl Socket {
    pub fn new(family: u32, dgram: bool) -> Rc<Socket> {
        Rc::new(Socket {
            family,
            dgram,
            addr: Default::default(),
            peer_addr: Default::default(),
            pending: Default::default(),
            conn: Default::default(),
            messages: Default::default(),
            remote: Default::default(),
        })
    }
    pub fn connect(&self, incoming: Rc<Pipe>, outgoing: Rc<Pipe>) {
        incoming.readers.set(incoming.readers.get() + 1);
        outgoing.writers.set(outgoing.writers.get() + 1);
        *self.conn.borrow_mut() = Some((incoming, outgoing));
    }
    pub fn shutdown(&self, read: bool, write: bool) {
        if let Some((i, o)) = &*self.conn.borrow() {
            if read && i.readers.get() > 0 {
                i.readers.set(i.readers.get() - 1);
            }
            if write && o.writers.get() > 0 {
                o.writers.set(o.writers.get() - 1);
                if self.remote.get() > 0 {
                    crate::net::finish(self.remote.get());
                }
            }
        }
    }
}
impl Drop for Socket {
    fn drop(&mut self) {
        self.shutdown(true, true);
        if self.remote.get() > 0 {
            crate::net::close(self.remote.get());
        }
    }
}

#[derive(Clone)]
pub enum Io {
    /// Seekable data of a node.
    Node,
    HostFile(u32),
    /// The host's stdin, stdout or stderr when it isn't a terminal.
    Stream(u32),
    PipeR(Rc<Pipe>),
    PipeW(Rc<Pipe>),
    /// A FIFO opened for both reading and writing.
    PipeRW(Rc<Pipe>),
    Event(Rc<Cell<u64>>, bool),
    Timer(Rc<Timer>),
    Epoll(Rc<RefCell<crate::SmallMap<u32, Interest>>>),
    Socket(Rc<Socket>),
    Tty,
    /// A pty, and whether this is its master.
    Pty(Rc<Pty>, bool),
    Signals(Cell<u64>, Weak<RefCell<Process>>),
}

#[derive(Default)]
pub struct Timer {
    pub at: Cell<u64>,
    pub every: Cell<u64>,
    pub realtime: Cell<bool>,
}
impl Timer {
    fn ticks(&self, take: bool) -> u64 {
        let now = wasi::now(1);
        let at = self.at.get();
        if at == 0 || now < at {
            return 0;
        }
        let e = self.every.get();
        let n = if e == 0 { 1 } else { 1 + (now - at) / e };
        if take {
            self.at.set(if e == 0 { 0 } else { at + n * e });
        }
        n
    }
}

pub struct Interest {
    pub file: Weak<File>,
    pub events: u32,
    pub data: u64,
    pub off: bool,
    /// Last reported events, for edge triggering.
    pub seen: u32,
    pub moved: (u32, u32),
}
impl Interest {
    /// Events to report. If edge triggered, only news since the last time.
    pub fn ready(&self, f: &File) -> u32 {
        if self.off {
            return 0;
        }
        let r = f.poll() & (self.events | 0x18);
        if self.events >> 31 == 0 || r & !self.seen != 0 {
            return r;
        }
        let now = f.moved();
        let more = if now.0 != self.moved.0 { 0x41 } else { 0 } | if now.1 != self.moved.1 { 0x104 } else { 0 };
        if r & more != 0 { r } else { 0 }
    }
}

/// An open file description, shared by dup and fork.
pub struct File {
    pub node: Option<Node>,
    pub io: Io,
    pub pos: Cell<u64>,
    pub flags: Cell<u32>,
    pub path: Vec<u8>,
    /// Directory contents as of the last rewind.
    pub listing: RefCell<Option<Vec<(Vec<u8>, u64, u8)>>>,
}

impl File {
    pub fn new(node: Option<Node>, io: Io, flags: u32, path: Vec<u8>) -> Rc<File> {
        match &io {
            Io::PipeR(p) => p.readers.set(p.readers.get() + 1),
            Io::PipeW(p) => p.writers.set(p.writers.get() + 1),
            Io::PipeRW(p) => {
                p.readers.set(p.readers.get() + 1);
                p.writers.set(p.writers.get() + 1);
            }
            Io::Pty(p, master) => p.open(*master),
            _ => {}
        }
        Rc::new(File { node, io, pos: Cell::new(0), flags: Cell::new(flags), path, listing: RefCell::new(None) })
    }
    pub fn nonblock(&self) -> bool {
        self.flags.get() & O_NONBLOCK != 0
    }
    pub fn readable(&self) -> bool {
        self.flags.get() & 3 != 1
    }
    pub fn writable(&self) -> bool {
        self.flags.get() & 3 != 0
    }

    /// Reads at a position, or from a stream.
    pub fn read(&self, at: Option<u64>, dst: u32, n: u32) -> Res<u32> {
        if !self.readable() {
            return Err(EBADF);
        }
        let pos = at.unwrap_or(self.pos.get());
        let got = match &self.io {
            Io::Node => match &self.node.as_ref().unwrap().kind {
                Kind::File(d) => d.borrow().read(pos, dst, n),
                Kind::Dev(Dev::Null) => 0,
                Kind::Dev(Dev::Display) => {
                    let e = &mut crate::k().events;
                    let n = e.len().min(n as usize);
                    if n == 0 {
                        return Err(EAGAIN);
                    }
                    let (x, y) = e.as_slices();
                    let k1 = n.min(x.len());
                    unsafe {
                        std::ptr::copy_nonoverlapping(x.as_ptr(), dst as *mut u8, k1);
                        std::ptr::copy_nonoverlapping(y.as_ptr(), (dst as *mut u8).add(k1), n - k1);
                    }
                    e.drain(..n);
                    return Ok(n as u32);
                }
                Kind::Dev(Dev::Random) => {
                    wasi::random(unsafe { bytes_mut(dst, n) });
                    n
                }
                Kind::Dev(_) => {
                    unsafe { bytes_mut(dst, n) }.fill(0);
                    n
                }
                _ => return Err(EISDIR),
            },
            Io::HostFile(fd) => wasi::pread(*fd, unsafe { bytes_mut(dst, n) }, pos)? as u32,
            Io::PipeR(p) | Io::PipeRW(p) => return p.read(dst, n, self.nonblock()),
            Io::Tty => return crate::tty::read(&mut crate::k().tty, dst, n, self.nonblock()),
            Io::Pty(p, master) => return p.read(*master, dst, n, self.nonblock()),
            Io::Signals(set, p) => {
                let mut done = 0;
                while done + 128 <= n {
                    let Some((s, i)) = p
                        .upgrade()
                        .and_then(|p| crate::task::take_signal(&p, set.get()))
                    else {
                        break;
                    };
                    let b = unsafe { bytes_mut(dst + done, 128) };
                    b.fill(0);
                    b[..4].copy_from_slice(&s.to_le_bytes());
                    b[8..12].copy_from_slice(&i.code.to_le_bytes());
                    b[12..16].copy_from_slice(&i.pid.to_le_bytes());
                    b[40..44].copy_from_slice(&(i.value as u32).to_le_bytes());
                    b[48..56].copy_from_slice(&i.value.to_le_bytes());
                    done += 128;
                }
                return match done {
                    _ if n < 128 => Err(EINVAL),
                    0 => Err(if self.nonblock() { EAGAIN } else { BLOCK }),
                    _ => Ok(done),
                };
            }
            Io::Stream(fd) => return Ok(wasi::read(*fd, unsafe { bytes_mut(dst, n) })? as u32),
            Io::Event(c, sem) => {
                if n < 8 {
                    return Err(EINVAL);
                }
                let v = c.get();
                if v == 0 {
                    return Err(if self.nonblock() { EAGAIN } else { BLOCK });
                }
                let out = if *sem { 1 } else { v };
                c.set(v - out);
                unsafe { (dst as *mut u64).write_unaligned(out) };
                return Ok(8);
            }
            Io::Timer(t) => {
                let v = t.ticks(true);
                if v == 0 {
                    return Err(if self.nonblock() { EAGAIN } else { BLOCK });
                }
                unsafe { (dst as *mut u64).write_unaligned(v) };
                return Ok(8);
            }
            Io::Socket(s) => {
                if s.dgram && s.conn.borrow().is_none() {
                    let m = s.messages.borrow_mut().pop_front();
                    return match m {
                        Some((_, d)) => {
                            let n = d.len().min(n as usize);
                            unsafe { bytes_mut(dst, n as u32) }.copy_from_slice(&d[..n]);
                            Ok(n as u32)
                        }
                        None => Err(if self.nonblock() { EAGAIN } else { BLOCK }),
                    };
                }
                return match &*s.conn.borrow() {
                    Some((i, _)) => i.read(dst, n, self.nonblock()),
                    None => Err(ENOTCONN),
                };
            }
            _ => return Err(EINVAL),
        };
        if at.is_none() {
            self.pos.set(pos + got as u64);
        }
        Ok(got)
    }

    pub fn write(&self, at: Option<u64>, b: &[u8]) -> Res<u32> {
        if !self.writable() {
            return Err(EBADF);
        }
        let mut pos = at.unwrap_or(self.pos.get());
        match &self.io {
            Io::Node => {
                let node = self.node.as_ref().unwrap();
                match &node.kind {
                    Kind::File(d) => {
                        let mut d = d.borrow_mut();
                        let v = d.ram();
                        if self.flags.get() & O_APPEND != 0 {
                            pos = v.len() as u64;
                        }
                        let end = pos as usize + b.len();
                        if end > 1 << 31 {
                            return Err(EFBIG);
                        }
                        if v.len() < end {
                            if v.capacity() < end && v.try_reserve(end - v.len()).is_err() {
                                return Err(ENOSPC);
                            }
                            v.resize(end, 0);
                        }
                        v[pos as usize..end].copy_from_slice(b);
                        node.touch();
                        // No longer the program that was translated.
                        node.images.borrow_mut().clear();
                    }
                    Kind::Dev(Dev::Full) => return Err(ENOSPC),
                    Kind::Dev(Dev::Display) => {
                        let _ = wasi::write_all(crate::DISPLAY, b);
                        return Ok(b.len() as u32);
                    }
                    Kind::Dev(_) => return Ok(b.len() as u32),
                    _ => return Err(EISDIR),
                }
            }
            Io::HostFile(fd) => {
                if self.flags.get() & O_APPEND != 0 {
                    pos = wasi::fstat(*fd)?.size;
                }
                let n = wasi::pwrite(*fd, b, pos)?;
                if at.is_none() {
                    self.pos.set(pos + n as u64);
                }
                return Ok(n as u32);
            }
            Io::PipeW(p) | Io::PipeRW(p) => return p.write(b, self.nonblock()),
            Io::Tty => return crate::tty::write(b),
            Io::Pty(p, master) => return p.write(*master, b, self.nonblock()),
            Io::Stream(fd) => return Ok(wasi::write(*fd, b)? as u32),
            Io::Event(c, _) => {
                let v = u64::from_le_bytes(b.get(..8).ok_or(EINVAL)?.try_into().unwrap());
                c.set(c.get().saturating_add(v));
                return Ok(8);
            }
            Io::Socket(s) => {
                return match &*s.conn.borrow() {
                    Some((_, o)) if s.remote.get() > 0 && o.writers.get() > 0 => crate::net::send(s.remote.get(), b),
                    Some((_, o)) => o.write(b, self.nonblock()),
                    None => Err(ENOTCONN),
                }
            }
            _ => return Err(EINVAL),
        }
        if at.is_none() {
            self.pos.set(pos + b.len() as u64);
        }
        Ok(b.len() as u32)
    }

    pub fn size(&self) -> u64 {
        match (&self.io, &self.node) {
            (Io::HostFile(fd), _) => wasi::fstat(*fd).map_or(0, |s| s.size),
            (_, Some(n)) => n.stat().size,
            _ => 0,
        }
    }
    pub fn seekable(&self) -> bool {
        matches!(self.io, Io::Node | Io::HostFile(_))
    }
    pub fn truncate(&self, n: u64) -> Res<()> {
        match (&self.io, self.node.as_ref().map(|n| &n.kind)) {
            (Io::HostFile(fd), _) => wasi::set_size(*fd, n),
            (_, Some(Kind::File(d))) => {
                let mut d = d.borrow_mut();
                let n = n as usize;
                if n == 0 {
                    *d = Data::Ram(vec![]);
                } else if !matches!(&*d, Data::Ram(_)) && (n as u64) < d.len() {
                    let mut v = Vec::with_capacity(n);
                    d.read(0, v.as_mut_ptr() as u32, n as u32);
                    unsafe { v.set_len(n) };
                    *d = Data::Ram(v);
                } else {
                    d.ram().resize(n, 0);
                }
                let node = self.node.as_ref().unwrap();
                node.images.borrow_mut().clear();
                node.touch();
                Ok(())
            }
            _ => Err(EINVAL),
        }
    }

    /// Ready events as for `poll`, and a counter that changes with new data or room.
    pub fn moved(&self) -> (u32, u32) {
        let (i, o) = (|p: &Pipe| p.moved.0.get(), |p: &Pipe| p.moved.1.get());
        match &self.io {
            Io::PipeR(p) => (i(p), 0),
            Io::PipeW(p) => (0, o(p)),
            Io::PipeRW(p) => (i(p), o(p)),
            Io::Event(c, _) => (c.get() as u32, 0),
            Io::Pty(p, master) => p.moved(*master),
            Io::Socket(s) => match (&*s.pending.borrow(), &*s.conn.borrow()) {
                (Some(q), _) => (q.len() as u32, 0),
                (_, Some((a, b))) => (i(a), o(b)),
                _ => (s.messages.borrow().len() as u32, 0),
            },
            _ => (0, 0),
        }
    }
    pub fn poll(&self) -> u32 {
        const IN: u32 = 1 | 0x40;
        const OUT: u32 = 4 | 0x100;
        const HUP: u32 = 0x10;
        const RDHUP: u32 = 0x2000;
        let r = |p: &Pipe| (if !p.buf.borrow().is_empty() { IN } else { 0 }) | if p.writers.get() == 0 { HUP } else { 0 };
        let w = |p: &Pipe| {
            if p.readers.get() == 0 {
                OUT | 8
            } else if p.buf.borrow().len() + 4096 <= Pipe::SIZE {
                OUT
            } else {
                0
            }
        };
        match &self.io {
            Io::Node | Io::HostFile(_) | Io::Stream(_) => IN | OUT,
            Io::PipeR(p) => r(p),
            Io::PipeW(p) => w(p),
            Io::PipeRW(p) => r(p) | w(p),
            Io::Tty => OUT | if crate::k().tty.ready() { IN } else { 0 },
            Io::Pty(p, master) => {
                let (i, o, left) = p.poll(*master);
                (if i { IN } else { 0 }) | if o { OUT } else { 0 } | if left { HUP } else { 0 }
            }
            Io::Signals(set, p) => match p.upgrade() {
                Some(p) if crate::task::pending(&p) & set.get() != 0 => IN,
                _ => 0,
            },
            Io::Event(c, _) => OUT | if c.get() > 0 { IN } else { 0 },
            Io::Timer(t) => {
                if t.ticks(false) > 0 {
                    IN
                } else {
                    0
                }
            }
            Io::Epoll(e) => {
                if e.borrow().values().any(|i| !i.off && i.file.upgrade().is_some_and(|f| f.poll() & (i.events | 0x18) != 0)) {
                    IN
                } else {
                    0
                }
            }
            Io::Socket(s) => {
                if let Some(q) = &*s.pending.borrow() {
                    return if q.is_empty() { 0 } else { IN };
                }
                if s.dgram && s.conn.borrow().is_none() {
                    return OUT | if s.messages.borrow().is_empty() { 0 } else { IN };
                }
                match &*s.conn.borrow() {
                    Some((i, o)) => {
                        let x = r(i);
                        // A finished writer reads as end of file.
                        (x & !HUP) | if x & HUP != 0 { IN | RDHUP | if o.readers.get() == 0 { HUP } else { 0 } } else { 0 } | w(o)
                    }
                    None => OUT | HUP,
                }
            }
        }
    }
    /// When this may become ready by itself.
    pub fn alarm(&self) -> Option<u64> {
        match &self.io {
            Io::Timer(t) if t.at.get() != 0 => Some(t.at.get()),
            Io::Epoll(e) => e.borrow().values().filter_map(|i| i.file.upgrade()?.alarm()).min(),
            _ => None,
        }
    }
}

impl Drop for File {
    fn drop(&mut self) {
        match &self.io {
            Io::PipeR(p) => p.readers.set(p.readers.get() - 1),
            Io::PipeW(p) => p.writers.set(p.writers.get() - 1),
            Io::PipeRW(p) => {
                p.readers.set(p.readers.get() - 1);
                p.writers.set(p.writers.get() - 1);
            }
            Io::HostFile(fd) => wasi::close(*fd),
            Io::Node if self.flags.get() & 3 != 0 => {
                if let Some(Kind::File(d)) = self.node.as_ref().map(|n| &n.kind) {
                    if let Ok(mut d) = d.try_borrow_mut() {
                        d.rest();
                    }
                }
            }
            Io::Pty(p, master) => p.close(*master),
            _ => {}
        }
    }
}

pub fn open_node(n: &Node, flags: u32, path: Vec<u8>) -> Res<Rc<File>> {
    let write = flags & 3 != 0;
    let io = match &n.kind {
        Kind::Link(_) => return Err(ELOOP),
        _ if n.is_dir() => {
            if write {
                return Err(EISDIR);
            }
            Io::Node
        }
        _ if flags & O_DIRECTORY != 0 => return Err(ENOTDIR),
        Kind::File(d) => {
            if flags & O_TRUNC != 0 {
                *d.borrow_mut() = Data::Ram(vec![]);
                n.touch();
                n.images.borrow_mut().clear();
            }
            Io::Node
        }
        Kind::Dev(Dev::Tty) => Io::Tty,
        Kind::Dev(Dev::Ptmx) => Io::Pty(Pty::new()?, true),
        Kind::Dev(Dev::Pts(n)) => Io::Pty(Pty::find(*n)?, false),
        Kind::Dev(_) => Io::Node,
        Kind::Fifo(p) => {
            match flags & 3 {
                0 => {
                    if p.writers.get() == 0 && flags & O_NONBLOCK == 0 {
                        return fifo_wait(p, false);
                    }
                    Io::PipeR(p.clone())
                }
                1 => {
                    if p.readers.get() == 0 {
                        return if flags & O_NONBLOCK != 0 { Err(ENXIO) } else { fifo_wait(p, true) };
                    }
                    Io::PipeW(p.clone())
                }
                _ => Io::PipeRW(p.clone()),
            }
        }
        Kind::Host(h, _) => {
            let of = if flags & O_TRUNC != 0 { 8 } else { 0 };
            Io::HostFile(wasi::open(h.dir, h.here(), of, write)?)
        }
        Kind::Proc(Proc::Fd(pid, fd)) => return Ok(proc_file(*pid, *fd)?),
        Kind::Proc(p) => {
            // A snapshot, as an ordinary file.
            let f = inode(Kind::File(RefCell::new(Data::Ram(proc_text(*p)?))), 0o444);
            return Ok(File::new(Some(f), Io::Node, flags, path));
        }
        Kind::Socket(_) => return Err(ENXIO),
        Kind::Dir(_) => unreachable!(),
    };
    Ok(File::new(Some(n.clone()), io, flags & !(O_CREAT | O_EXCL | O_TRUNC | O_CLOEXEC), path))
}

/// Opening one end of a FIFO blocks for the other, and counts as open meanwhile.
fn fifo_wait(p: &Rc<Pipe>, write: bool) -> Res<Rc<File>> {
    let t = k().cur();
    if t.fifo.is_none() {
        t.fifo = Some(File::new(None, if write { Io::PipeW(p.clone()) } else { Io::PipeR(p.clone()) }, write as u32, vec![]));
    }
    Err(BLOCK)
}

pub fn create(f: &Found, mode: u32) -> Res<Node> {
    if let Kind::Host(h, true) = &f.dir.kind {
        let p = h.join(&f.name);
        wasi::close(wasi::open(p.dir, &p.path, 1 | 4, true)?);
        return host(p);
    }
    let n = new_file();
    n.mode.set(mode & 0o7777);
    f.dir.insert(&f.name, n.clone())?;
    Ok(n)
}

pub fn mkdir(f: &Found, mode: u32) -> Res<()> {
    if f.node.is_some() {
        return Err(EEXIST);
    }
    if let Kind::Host(h, true) = &f.dir.kind {
        let p = h.join(&f.name);
        return wasi::mkdir(p.dir, &p.path);
    }
    let d = new_dir();
    d.mode.set(mode & 0o7777);
    f.dir.insert(&f.name, d)
}

pub fn unlink(f: &Found, dir: bool) -> Res<()> {
    let n = f.node.as_ref().ok_or(ENOENT)?;
    if dir != n.is_dir() {
        return Err(if dir { ENOTDIR } else { EISDIR });
    }
    match &f.dir.kind {
        Kind::Host(h, true) => {
            let p = h.join(&f.name);
            if dir {
                wasi::rmdir(p.dir, &p.path)
            } else {
                wasi::unlink(p.dir, &p.path)
            }
        }
        Kind::Dir(d) => {
            if let Kind::Dir(c) = &n.kind {
                if !c.borrow().is_empty() {
                    return Err(ENOTEMPTY);
                }
            }
            if !matches!(n.kind, Kind::Dir(_)) && n.is_dir() {
                return Err(EBUSY);
            }
            d.borrow_mut().remove(&f.name);
            n.nlink.set(n.nlink.get().saturating_sub(1 + dir as u32));
            f.dir.touch();
            Ok(())
        }
        _ => Err(EPERM),
    }
}

pub fn symlink(target: &[u8], f: &Found) -> Res<()> {
    if f.node.is_some() {
        return Err(EEXIST);
    }
    if let Kind::Host(h, true) = &f.dir.kind {
        let p = h.join(&f.name);
        return wasi::symlink(target, p.dir, &p.path);
    }
    f.dir.insert(&f.name, inode(Kind::Link(target.to_vec()), 0o777))
}

pub fn link(n: &Node, f: &Found) -> Res<()> {
    if f.node.is_some() {
        return Err(EEXIST);
    }
    if n.is_dir() {
        return Err(EPERM);
    }
    if matches!(n.kind, Kind::Host(..)) || matches!(f.dir.kind, Kind::Host(..)) {
        return Err(EXDEV);
    }
    f.dir.insert(&f.name, n.clone())?;
    n.nlink.set(n.nlink.get() + 1);
    Ok(())
}

pub fn rename(from: &Found, to: &Found, noreplace: bool) -> Res<()> {
    let n = from.node.as_ref().ok_or(ENOENT)?;
    if noreplace && to.node.is_some() {
        return Err(EEXIST);
    }
    match (&from.dir.kind, &to.dir.kind) {
        (Kind::Host(a, true), Kind::Host(b, true)) => {
            let (p, q) = (a.join(&from.name), b.join(&to.name));
            wasi::rename(p.dir, &p.path, q.dir, &q.path)
        }
        (Kind::Dir(a), Kind::Dir(_)) => {
            if let Some(t) = &to.node {
                if Rc::ptr_eq(t, n) {
                    return Ok(());
                }
                if t.is_dir() != n.is_dir() {
                    return Err(if t.is_dir() { EISDIR } else { ENOTDIR });
                }
                if let Kind::Dir(c) = &t.kind {
                    if !c.borrow().is_empty() {
                        return Err(ENOTEMPTY);
                    }
                }
                t.nlink.set(t.nlink.get().saturating_sub(1));
            }
            if n.is_dir() {
                let (mut p, mut q) = (path_of(n), path_of(&to.dir));
                p.push(b'/');
                q.push(b'/');
                if q.starts_with(&p) {
                    return Err(EINVAL);
                }
            }
            a.borrow_mut().remove(&from.name);
            from.dir.touch();
            to.dir.insert(&to.name, n.clone())
        }
        _ => Err(EXDEV),
    }
}


fn pid_of(p: u32) -> u32 {
    if p == 0 {
        k().cur().proc.borrow().pid
    } else {
        p
    }
}
pub fn proc_file(pid: u32, fd: u32) -> Res<Rc<File>> {
    let p = k().process(pid_of(pid)).ok_or(ESRCH)?;
    let p = p.borrow();
    let f = p.files.borrow();
    f.get(fd as usize).and_then(|f| f.as_ref()).map(|f| f.0.clone()).ok_or(ENOENT)
}
const ENTRIES: [&str; 14] =
    ["exe", "cwd", "root", "cmdline", "environ", "maps", "smaps", "stat", "statm", "status", "comm", "limits", "mounts", "mountinfo"];
const GLOBALS: [&str; 11] =
    ["cpuinfo", "meminfo", "uptime", "loadavg", "version", "mounts", "stat", "filesystems", "self", "cmdline", "vmstat"];

fn proc_child(p: Proc, name: &[u8]) -> Res<Node> {
    let s = std::str::from_utf8(name).map_err(|_| ENOENT)?;
    let make = |p: Proc| Ok(inode(Kind::Proc(p), if matches!(p, Proc::Pid(_) | Proc::FdDir(_)) { 0o555 } else { 0o444 }));
    match p {
        Proc::Root => {
            if s == "thread-self" {
                return make(Proc::Pid(0));
            }
            if let Some(g) = GLOBALS.iter().find(|g| **g == s) {
                return make(Proc::Entry(0, g));
            }
            if s == "sys" || s == "net" || s == "bus" {
                return k().procsys.child(name);
            }
            match s.parse() {
                Ok(n) if k().process(n).is_some() => make(Proc::Pid(n)),
                _ => Err(ENOENT),
            }
        }
        Proc::Pid(n) => {
            if s == "fd" {
                return make(Proc::FdDir(n));
            }
            if s == "task" || s == "fdinfo" {
                return Err(ENOENT);
            }
            ENTRIES.iter().find(|e| **e == s).map_or(Err(ENOENT), |e| make(Proc::Entry(pid_of(n), e)))
        }
        Proc::FdDir(n) => {
            let fd = s.parse().map_err(|_| ENOENT)?;
            proc_file(n, fd)?;
            make(Proc::Fd(n, fd))
        }
        _ => Err(ENOTDIR),
    }
}

fn proc_link(p: Proc) -> Res<Vec<u8>> {
    match p {
        Proc::Entry(0, "self") => Ok(pid_of(0).to_string().into_bytes()),
        Proc::Entry(n, "exe") => Ok(k().process(n).ok_or(ESRCH)?.borrow().exe.clone()),
        Proc::Entry(n, "cwd") => Ok(path_of(&k().process(n).ok_or(ESRCH)?.borrow().cwd)),
        Proc::Entry(_, "root") => Ok(b"/".to_vec()),
        Proc::Fd(n, fd) => {
            let f = proc_file(n, fd)?;
            Ok(match &f.io {
                Io::PipeR(p) | Io::PipeW(p) | Io::PipeRW(p) => format!("pipe:[{}]", Rc::as_ptr(p) as usize).into_bytes(),
                Io::Socket(s) => format!("socket:[{}]", Rc::as_ptr(s) as usize).into_bytes(),
                Io::Event(..) => b"anon_inode:[eventfd]".to_vec(),
                Io::Epoll(..) => b"anon_inode:[eventpoll]".to_vec(),
                Io::Tty => b"/dev/pts/0".to_vec(),
                Io::Pty(p, false) => format!("/dev/pts/{}", p.n).into_bytes(),
                Io::Signals(..) => b"anon_inode:[signalfd]".to_vec(),
                _ => f.path.clone(),
            })
        }
        _ => Err(EINVAL),
    }
}

fn proc_list(p: Proc) -> Vec<(Vec<u8>, u64, u8)> {
    let e = |s: &str, t: u8| (s.as_bytes().to_vec(), 1, t);
    match p {
        Proc::Root => {
            let mut v: Vec<_> = GLOBALS.iter().map(|g| e(g, if *g == "self" { 10 } else { 8 })).collect();
            v.push(e("sys", 4));
            v.extend(k().procs.iter().map(|p| e(&p.borrow().pid.to_string(), 4)));
            v
        }
        Proc::Pid(_) => {
            let mut v: Vec<_> = ENTRIES.iter().map(|g| e(g, if matches!(*g, "exe" | "cwd" | "root") { 10 } else { 8 })).collect();
            v.push(e("fd", 4));
            v
        }
        Proc::FdDir(n) => {
            let Some(p) = k().process(pid_of(n)) else { return vec![] };
            let p = p.borrow();
            let f = p.files.borrow();
            f.iter().enumerate().filter(|(_, f)| f.is_some()).map(|(i, _)| e(&i.to_string(), 10)).collect()
        }
        _ => vec![],
    }
}

fn proc_text(p: Proc) -> Res<Vec<u8>> {
    let Proc::Entry(pid, name) = p else { return Err(EINVAL) };
    let up = wasi::now(1) - k().boot;
    let mem = (core::arch::wasm32::memory_size::<0>() * 64) as u64;
    if pid == 0 {
        return Ok(match name {
            "cpuinfo" => "processor\t: 0\nvendor_id\t: WaselfWaself\ncpu family\t: 6\nmodel\t\t: 94\nmodel name\t: waself: was ELF, now WebAssembly\n\
                stepping\t: 3\ncpu MHz\t\t: 3000.000\ncache size\t: 256 KB\nphysical id\t: 0\nsiblings\t: 1\ncore id\t\t: 0\ncpu cores\t: 1\nfpu\t\t: yes\n\
                flags\t\t: fpu tsc cx8 cmov clflush fxsr sse sse2 syscall nx lm pni ssse3 cx16 sse4_1 movbe popcnt lahf_lm\nbogomips\t: 6000.00\naddress sizes\t: 48 bits physical, 48 bits virtual\n\n"
                .into(),
            "meminfo" => format!(
                "MemTotal:        4194304 kB\nMemFree:         {0} kB\nMemAvailable:    {0} kB\nBuffers:               0 kB\nCached:                0 kB\nSwapTotal:             0 kB\nSwapFree:              0 kB\n",
                4194304 - mem
            )
            .into_bytes(),
            "uptime" => {
                let cs = up / 10_000_000;
                format!("{}.{:02} 0.00\n", cs / 100, cs % 100).into_bytes()
            }
            "loadavg" => b"0.00 0.00 0.00 1/1 1\n".to_vec(),
            "version" => b"Linux version 6.1.0-waself (rustc) #1 WebAssembly\n".to_vec(),
            "mounts" => b"waself / ramfs rw 0 0\nproc /proc proc rw 0 0\n".to_vec(),
            "stat" => format!("cpu  {0} 0 0 0 0 0 0 0 0 0\ncpu0 {0} 0 0 0 0 0 0 0 0 0\nbtime {1}\nprocesses {2}\n", up / 10_000_000, (wasi::now(0) - up) / 1_000_000_000, k().next_pid).into_bytes(),
            "filesystems" => b"nodev\tproc\nnodev\tramfs\n".to_vec(),
            "cmdline" => b"waself\n".to_vec(),
            _ => vec![],
        });
    }
    let p = k().process(pid).ok_or(ESRCH)?;
    let p = p.borrow();
    Ok(match name {
        "cmdline" => p.args.iter().flat_map(|a| a.iter().copied().chain([0])).collect(),
        "environ" => vec![],
        "comm" => [&p.comm[..], b"\n"].concat(),
        "maps" | "smaps" => p.mm.borrow().maps(),
        "stat" => {
            let tty = match Pty::of(p.sid) {
                Some(t) => (0x8800 + t.n, t.tty.borrow().pgrp),
                None if p.sid == k().tty.session => (0x8800, k().tty.pgrp),
                None => (0, u32::MAX),
            };
            format!(
            "{} ({}) {} {} {} {} {} {} 4194304 0 0 0 0 {} 0 0 0 20 0 {} 0 {} {} {} 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n",
            p.pid, String::from_utf8_lossy(&p.comm), k().state_of(pid), p.ppid, p.pgid, p.sid, tty.0, tty.1, p.cpu / 10_000_000, p.threads, (p.started - k().boot) / 10_000_000,
            p.mm.borrow().size(), p.mm.borrow().size() / 4096
        )
        .into_bytes()
        }
        "statm" => format!("{0} {0} 0 0 0 {0} 0\n", p.mm.borrow().size() / 4096).into_bytes(),
        "status" => format!(
            "Name:\t{}\nUmask:\t{:04o}\nState:\t{}\nTgid:\t{pid}\nPid:\t{pid}\nPPid:\t{}\nTracerPid:\t0\nUid:\t0\t0\t0\t0\nGid:\t0\t0\t0\t0\nVmSize:\t{4} kB\nVmRSS:\t{4} kB\nThreads:\t{5}\n",
            String::from_utf8_lossy(&p.comm), p.umask, k().state_of(pid), p.ppid, p.mm.borrow().size() / 1024, p.threads
        )
        .into_bytes(),
        "mounts" => b"waself / ramfs rw 0 0\nproc /proc proc rw 0 0\n".to_vec(),
        "mountinfo" => b"1 0 0:1 / / rw - ramfs waself rw\n".to_vec(),
        "limits" => b"Limit                     Soft Limit           Hard Limit           Units\nMax open files            1024                 4096                 files\n".to_vec(),
        _ => vec![],
    })
}
