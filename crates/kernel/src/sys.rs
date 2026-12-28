
use crate::cpu::*;
use crate::mm::Map;
use crate::task::*;
use crate::tty::Pty;
use crate::vfs::{self, *};
use crate::{k, wasi};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

pub type Res<T> = Result<T, i32>;
macro_rules! consts { ($t:ty: $($n:ident = $v:expr),* $(,)?) => { $(#[allow(dead_code)] pub const $n: $t = $v;)* } }
consts!(i32: EPERM = 1, ENOENT = 2, ESRCH = 3, EINTR = 4, EIO = 5, ENXIO = 6, E2BIG = 7, ENOEXEC = 8, EBADF = 9, ECHILD = 10, EAGAIN = 11,
    ENOMEM = 12, EACCES = 13, EFAULT = 14, EBUSY = 16, EEXIST = 17, EXDEV = 18, ENODEV = 19, ENOTDIR = 20, EISDIR = 21, EINVAL = 22, EMFILE = 24,
    ENOTTY = 25, EFBIG = 27, ENOSPC = 28, ESPIPE = 29, EROFS = 30, EPIPE = 32, ERANGE = 34, ENAMETOOLONG = 36, ENOSYS = 38, ENOTEMPTY = 39,
    ELOOP = 40, ENODATA = 61, ENOTSOCK = 88, EOPNOTSUPP = 95, EAFNOSUPPORT = 97, EADDRINUSE = 98, ENOTCONN = 107, EISCONN = 106,
    ETIMEDOUT = 110, ECONNREFUSED = 111,
    // Not errors: the call blocks, or registers are already set.
    BLOCK = 10000, NORETURN = 10001);
consts!(u32: SIGHUP = 1, SIGINT = 2, SIGQUIT = 3, SIGKILL = 9, SIGSEGV = 11, SIGPIPE = 13, SIGALRM = 14, SIGCHLD = 17, SIGSTOP = 19,
    SIGTSTP = 20, SIGTTIN = 21, SIGTTOU = 22, O_CREAT = 0o100, O_EXCL = 0o200, O_NOCTTY = 0o400, O_TRUNC = 0o1000, O_APPEND = 0o2000, O_NONBLOCK = 0o4000,
    O_DIRECTORY = 0o200000, O_NOFOLLOW = 0o400000, O_CLOEXEC = 0o2000000, O_PATH = 0o10000000, O_TMPFILE = 0o20000000);


fn check(a: u32, n: u32) -> Res<()> {
    let top = (core::arch::wasm32::memory_size::<0>() as u64) << 16;
    if n > 0 && (a < 0x1000 || a as u64 + n as u64 > top) {
        return Err(EFAULT);
    }
    Ok(())
}
pub unsafe fn bytes_mut(a: u32, n: u32) -> &'static mut [u8] {
    if n == 0 {
        return &mut [];
    }
    std::slice::from_raw_parts_mut(a as *mut u8, n as usize)
}
fn bytes(a: u32, n: u32) -> Res<&'static mut [u8]> {
    check(a, n)?;
    Ok(unsafe { bytes_mut(a, n) })
}
pub fn get<T: Copy>(a: u32) -> Res<T> {
    check(a, size_of::<T>() as u32)?;
    Ok(unsafe { (a as *const T).read_unaligned() })
}
pub fn put<T: Copy>(a: u32, v: T) -> Res<()> {
    check(a, size_of::<T>() as u32)?;
    unsafe { (a as *mut T).write_unaligned(v) };
    Ok(())
}
fn string(a: u32) -> Res<Vec<u8>> {
    let top = (core::arch::wasm32::memory_size::<0>() as u64) << 16;
    if a < 0x1000 || a as u64 >= top {
        return Err(EFAULT);
    }
    let avail = (top - a as u64).min((1 << 20) + 1) as usize;
    let s = unsafe { std::slice::from_raw_parts(a as *const u8, avail) };
    match s.iter().position(|&c| c == 0) {
        Some(len) => Ok(s[..len].to_vec()),
        None if avail <= (1 << 20) => Err(EFAULT),
        None => Err(ENAMETOOLONG),
    }
}
fn path(a: u32) -> Res<Vec<u8>> {
    let p = string(a)?;
    if p.len() >= 4096 {
        return Err(ENAMETOOLONG);
    }
    Ok(p)
}
fn strings(a: u32) -> Res<Vec<Vec<u8>>> {
    let mut v = vec![];
    if a == 0 {
        return Ok(v);
    }
    loop {
        let p: u64 = get(a + 8 * v.len() as u32)?;
        if p == 0 {
            return Ok(v);
        }
        v.push(string(p as u32)?);
    }
}
fn iov(a: u32, n: u32) -> Res<Vec<(u32, u32)>> {
    if n > 1024 {
        return Err(EINVAL);
    }
    (0..n)
        .map(|i| {
            let (p, l): (u64, u64) = (get(a + 16 * i)?, get(a + 16 * i + 8)?);
            check(p as u32, l as u32)?;
            Ok((p as u32, l as u32))
        })
        .collect()
}
fn timespec(a: u32) -> Res<u64> {
    let (s, n): (i64, i64) = (get(a)?, get(a + 8)?);
    if s < 0 || !(0..1_000_000_000).contains(&n) {
        return Err(EINVAL);
    }
    Ok((s as u64).saturating_mul(1_000_000_000).saturating_add(n as u64))
}
fn put_timespec(a: u32, t: u64) -> Res<()> {
    put(a, t / 1_000_000_000)?;
    put(a + 8, t % 1_000_000_000)
}
fn put_timeval(a: u32, t: u64) -> Res<()> {
    put(a, t / 1_000_000_000)?;
    put(a + 8, t % 1_000_000_000 / 1000)
}

pub struct Stat {
    pub dev: u64,
    pub ino: u64,
    pub mode: u32,
    pub nlink: u32,
    pub uid: u32,
    pub gid: u32,
    pub rdev: u64,
    pub size: u64,
    pub atime: u64,
    pub mtime: u64,
    pub ctime: u64,
}

fn put_stat(a: u32, s: &Stat) -> Res<()> {
    bytes(a, 144)?.fill(0);
    put(a, s.dev)?;
    put(a + 8, s.ino)?;
    put(a + 16, s.nlink as u64)?;
    put(a + 24, s.mode)?;
    put(a + 28, s.uid)?;
    put(a + 32, s.gid)?;
    put(a + 40, s.rdev)?;
    put(a + 48, s.size)?;
    put(a + 56, 4096u64)?;
    put(a + 64, s.size.div_ceil(512))?;
    put_timespec(a + 72, s.atime)?;
    put_timespec(a + 88, s.mtime)?;
    put_timespec(a + 104, s.ctime)
}


fn proc() -> ProcRef {
    k().cur().proc.clone()
}
fn file(fd: u32) -> Res<Rc<File>> {
    let p = proc();
    let p = p.borrow();
    let f = p.files.borrow();
    f.get(fd as usize).and_then(|f| f.as_ref()).map(|f| f.0.clone()).ok_or(EBADF)
}
fn install(f: Rc<File>, cloexec: bool, from: u32) -> Res<u64> {
    let p = proc();
    let p = p.borrow();
    let max = p.limits[7].0.min(1 << 20) as usize;
    let mut v = p.files.borrow_mut();
    let i = (from as usize..).find(|&i| i >= v.len() || v[i].is_none()).unwrap();
    if i >= max {
        return Err(EMFILE);
    }
    if i >= v.len() {
        v.resize(i + 1, None);
    }
    v[i] = Some((f, cloexec));
    Ok(i as u64)
}
fn close(fd: u32) -> Res<u64> {
    let p = proc();
    let p = p.borrow();
    let mut v = p.files.borrow_mut();
    let old = v.get_mut(fd as usize).and_then(|f| f.take());
    while v.last().is_some_and(|x| x.is_none()) {
        v.pop();
    }
    old.map(|_| 0).ok_or(EBADF)
}
fn dup_to(old: u32, new: u32, cloexec: bool) -> Res<u64> {
    let f = file(old)?;
    let p = proc();
    let p = p.borrow();
    if new as u64 >= p.limits[7].0 {
        return Err(EBADF);
    }
    let mut v = p.files.borrow_mut();
    if new as usize >= v.len() {
        v.resize(new as usize + 1, None);
    }
    let was = v[new as usize].replace((f, cloexec));
    drop(v);
    drop(was);
    Ok(new as u64)
}
const AT_FDCWD: i32 = -100;
fn dir(fd: u32) -> Res<Node> {
    if fd as i32 == AT_FDCWD {
        return Ok(proc().borrow().cwd.clone());
    }
    file(fd)?.node.clone().ok_or(ENOTDIR)
}
fn find(at: u32, p: &[u8], follow: bool) -> Res<Found> {
    let d = if p.starts_with(b"/") { k().root.clone() } else { dir(at)? };
    vfs::walk(&d, p, follow, 0)
}
fn node(at: u32, p: &[u8], follow: bool) -> Res<Node> {
    find(at, p, follow)?.node.ok_or(ENOENT)
}
fn full_path(at: u32, p: &[u8]) -> Vec<u8> {
    let mut v = if p.starts_with(b"/") { vec![] } else { dir(at).map(|d| vfs::path_of(&d)).unwrap_or_default() };
    for c in p.split(|&c| c == b'/') {
        match c {
            b"" | b"." => {}
            b".." => {
                let n = v.iter().rposition(|&c| c == b'/').unwrap_or(0);
                v.truncate(n);
            }
            _ => {
                if v.last() != Some(&b'/') {
                    v.push(b'/');
                }
                v.extend_from_slice(c);
            }
        }
    }
    if v.is_empty() {
        v.push(b'/');
    }
    v
}

fn open(at: u32, p: u32, flags: u32, mode: u32) -> Res<u64> {
    let p = path(p)?;
    let cloexec = flags & O_CLOEXEC != 0;
    if flags & O_TMPFILE == O_TMPFILE {
        let f = File::new(Some(vfs::new_file()), Io::Node, flags & (3 | O_APPEND), b"/tmp/#1 (deleted)".to_vec());
        return install(f, cloexec, 0);
    }
    let t = k().cur();
    let sid = t.proc.borrow().sid;
    if p == b"/dev/tty" {
        if let Some(y) = Pty::of(sid) {
            return install(File::new(node(at, &p, true).ok(), Io::Pty(y, false), flags & !O_CLOEXEC, p), cloexec, 0);
        }
        return install(File::new(node(at, &p, true).ok(), Io::Tty, flags & !O_CLOEXEC, p), cloexec, 0);
    }
    let excl = flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL;
    let f = find(at, &p, flags & O_NOFOLLOW == 0 && !excl)?;
    let n = match &f.node {
        Some(_) if excl => return Err(EEXIST),
        Some(n) => {
            if flags & O_CREAT != 0 && n.is_dir() {
                return Err(EISDIR);
            }
            n.clone()
        }
        None if flags & O_CREAT != 0 => {
            if p.ends_with(b"/") {
                return Err(EISDIR);
            }
            let um = t.proc.borrow().umask;
            vfs::create(&f, mode & !um)?
        }
        None => return Err(ENOENT),
    };
    let name = full_path(at, &p);
    if flags & O_PATH != 0 {
        if flags & O_DIRECTORY != 0 && !n.is_dir() {
            return Err(ENOTDIR);
        }
        return install(File::new(Some(n), Io::Node, 0, name), cloexec, 0);
    }
    let r = vfs::open_node(&n, flags, name)?;
    if let (Io::Pty(y, false), 0) = (&r.io, flags & O_NOCTTY) {
        // The first terminal opened by a session leader becomes the session's.
        let p = t.proc.borrow();
        if p.pid == sid
            && k().tty.session != sid
            && Pty::of(sid).is_none()
            && y.tty.borrow().session == 0
        {
            (y.tty.borrow_mut().session, y.tty.borrow_mut().pgrp) = (sid, p.pgid);
        }
    }
    t.fifo = None;
    install(r, cloexec, 0)
}

/// Blocks on a file, or on what the caller has set up.
fn wait(w: Wait, deadline: Option<u64>) -> Res<u64> {
    let t = k().cur();
    t.wait = w;
    if t.deadline.is_none() {
        t.deadline = deadline;
    }
    Err(BLOCK)
}
fn wait_on(f: &Rc<File>, ev: u32, r: Res<u32>) -> Res<u64> {
    match r {
        Err(BLOCK) => {
            // Terminal reads with a timeout set their own deadline.
            let d = k().cur().deadline;
            wait(Wait::Files(vec![(f.clone(), ev)]), d)
        }
        r => r.map(|n| n as u64),
    }
}

fn read(fd: u32, a: u32, n: u32, at: Option<u64>) -> Res<u64> {
    let f = file(fd)?;
    let n = n.min(0x7fff_f000);
    check(a, n)?;
    if at.is_some() && !f.seekable() {
        return Err(ESPIPE);
    }
    if f.node.as_ref().is_some_and(|n| n.is_dir()) {
        return Err(EISDIR);
    }
    let r = f.read(at, a, n);
    wait_on(&f, 1, r)
}
fn write(fd: u32, a: u32, n: u32, at: Option<u64>) -> Res<u64> {
    let f = file(fd)?;
    let b = bytes(a, n.min(0x7fff_f000))?;
    if at.is_some() && !f.seekable() {
        return Err(ESPIPE);
    }
    let r = write_some(&f, b, at);
    wait_on(&f, 4, r)
}
/// Blocking pipe writes are complete; progress is remembered across waits.
fn write_some(f: &Rc<File>, b: &[u8], at: Option<u64>) -> Res<u32> {
    let done = std::mem::take(&mut k().cur().progress);
    let mut n = done as usize;
    loop {
        match f.write(at, &b[n..]) {
            Ok(m) => {
                n += m as usize;
                if n >= b.len() || f.nonblock() || !matches!(f.io, Io::PipeW(_) | Io::PipeRW(_) | Io::Socket(_)) {
                    return Ok(n as u32);
                }
            }
            Err(BLOCK) => {
                k().cur().progress = n as u32;
                return Err(BLOCK);
            }
            Err(EPIPE) => {
                signal(&proc(), None, SIGPIPE, Info::default());
                return Err(EPIPE);
            }
            Err(e) => return if n > 0 { Ok(n as u32) } else { Err(e) },
        }
    }
}
fn readv(fd: u32, v: u32, n: u32, at: Option<u64>) -> Res<u64> {
    let mut total = 0;
    for (p, l) in iov(v, n)? {
        if l == 0 {
            continue;
        }
        if total > 0 && at.is_none() && file(fd)?.poll() & 1 == 0 {
            break;
        }
        match read(fd, p, l, at.map(|a| a + total)) {
            Ok(m) => {
                total += m;
                if m < l as u64 {
                    break;
                }
            }
            Err(_) if total > 0 => break,
            e => return e,
        }
    }
    Ok(total)
}
fn writev(fd: u32, v: u32, n: u32, at: Option<u64>) -> Res<u64> {
    // Gather first, so that parts stay together and a wait can resume in the middle.
    let v = iov(v, n)?;
    if let [(p, l)] = v[..] {
        return write(fd, p, l, at);
    }
    let total: usize = v.iter().map(|&(_, l)| l as usize).sum();
    let mut b = Vec::with_capacity(total);
    for (p, l) in v {
        b.extend_from_slice(bytes(p, l)?);
    }
    let f = file(fd)?;
    let r = write_some(&f, &b, at);
    wait_on(&f, 4, r)
}

fn seek(fd: u32, off: i64, whence: u32) -> Res<u64> {
    let f = file(fd)?;
    if !f.seekable() {
        return Err(ESPIPE);
    }
    let base = match whence {
        0 => 0,
        1 => f.pos.get() as i64,
        2 => f.size() as i64,
        3 => return if off as u64 >= f.size() { Err(ENXIO) } else { Ok(off as u64) },
        4 => return if off as u64 >= f.size() { Err(ENXIO) } else { Ok(f.size()) },
        _ => return Err(EINVAL),
    };
    let p = base.checked_add(off).filter(|p| *p >= 0).ok_or(EINVAL)? as u64;
    f.pos.set(p);
    if p == 0 {
        *f.listing.borrow_mut() = None;
    }
    Ok(p)
}

fn getdents(fd: u32, a: u32, n: u32) -> Res<u64> {
    let f = file(fd)?;
    let d = f.node.as_ref().filter(|n| n.is_dir()).ok_or(ENOTDIR)?;
    let mut l = f.listing.borrow_mut();
    if l.is_none() {
        let mut v = vec![(b".".to_vec(), d.ino, 4), (b"..".to_vec(), 1, 4)];
        v.extend(d.list()?);
        *l = Some(v);
    }
    let l = l.as_ref().unwrap();
    let mut p = 0;
    let mut i = f.pos.get() as usize;
    while let Some((name, ino, t)) = l.get(i) {
        let len = (19 + name.len() as u32 + 1 + 7) & !7;
        if p + len > n {
            if p == 0 {
                return Err(EINVAL);
            }
            break;
        }
        bytes(a + p, len)?.fill(0);
        put(a + p, *ino)?;
        put(a + p + 8, i as u64 + 1)?;
        put(a + p + 16, len as u16)?;
        put(a + p + 18, *t)?;
        bytes(a + p + 19, name.len() as u32)?.copy_from_slice(name);
        p += len;
        i += 1;
    }
    f.pos.set(i as u64);
    Ok(p as u64)
}

fn stat_at(at: u32, p: u32, a: u32, flags: u32) -> Res<u64> {
    let s = stat_of(at, p, flags)?;
    put_stat(a, &s)?;
    Ok(0)
}
fn stat_of(at: u32, p: u32, flags: u32) -> Res<Stat> {
    let p = if p == 0 { vec![] } else { path(p)? };
    if p.is_empty() {
        if flags & 0x1000 == 0 {
            return Err(ENOENT);
        }
        if at as i32 == AT_FDCWD {
            return Ok(dir(at)?.stat());
        }
        return fstat(&*file(at)?);
    }
    let n = node(at, &p, flags & 0x100 == 0)?;
    if let (Kind::Proc(Proc::Fd(pid, fd)), 0) = (&n.kind, flags & 0x100) {
        return fstat(&*vfs::proc_file(*pid, *fd)?);
    }
    Ok(n.stat())
}
fn fstat(f: &File) -> Res<Stat> {
    let special = |mode| Stat { dev: 3, ino: f as *const File as u64, mode, nlink: 1, uid: 0, gid: 0, rdev: 0, size: 0, atime: 0, mtime: 0, ctime: 0 };
    Ok(match (&f.io, &f.node) {
        (Io::Tty, _) => Stat { rdev: 0x8800, ..special(vfs::S_IFCHR | 0o620) },
        (_, Some(n)) => n.stat(),
        (Io::PipeR(_) | Io::PipeW(_) | Io::PipeRW(_) | Io::Stream(_), _) => special(vfs::S_IFIFO | 0o600),
        (Io::Socket(_), _) => special(vfs::S_IFSOCK | 0o777),
        _ => special(0o600),
    })
}

fn statx(at: u32, p: u32, flags: u32, a: u32) -> Res<u64> {
    let s = stat_of(at, p, flags)?;
    bytes(a, 256)?.fill(0);
    put(a, 0x7ffu32)?;
    put(a + 4, 4096u32)?;
    put(a + 16, s.nlink)?;
    put(a + 20, s.uid)?;
    put(a + 24, s.gid)?;
    put(a + 28, s.mode as u16)?;
    put(a + 32, s.ino)?;
    put(a + 40, s.size)?;
    put(a + 48, s.size.div_ceil(512))?;
    for (o, t) in [(64, s.atime), (96, s.ctime), (112, s.mtime)] {
        put_timespec(a + o, t)?;
    }
    put(a + 128, (s.rdev >> 8) as u32)?;
    put(a + 132, (s.rdev & 255) as u32)?;
    put(a + 140, s.dev as u32)?;
    Ok(0)
}

fn access(at: u32, p: u32, mode: u32) -> Res<u64> {
    let n = node(at, &path(p)?, true)?;
    // We are root: only execution needs a permission.
    if mode & 1 != 0 && !n.is_dir() && n.mode.get() & 0o111 == 0 {
        return Err(EACCES);
    }
    Ok(0)
}

fn ioctl(fd: u32, req: u32, a: u32) -> Res<u64> {
    let f = file(fd)?;
    match req {
        0x5421 => {
            let on: u32 = get(a)?;
            f.flags.set(if on != 0 { f.flags.get() | O_NONBLOCK } else { f.flags.get() & !O_NONBLOCK });
            return Ok(0);
        }
        0x5450 | 0x5451 => {
            let p = proc();
            let p = p.borrow();
            if let Some(Some(x)) = p.files.borrow_mut().get_mut(fd as usize) {
                x.1 = req == 0x5451;
            }
            return Ok(0);
        }
        0x541b => {
            let n = match &f.io {
                Io::PipeR(p) | Io::PipeRW(p) => p.buf.borrow().len(),
                Io::Tty => k().tty.waiting(),
                Io::Pty(p, master) => p.waiting(&p.tty.borrow(), *master),
                Io::Socket(s) if s.conn.borrow().is_none() => s.messages.borrow().front().map_or(0, |m| m.1.len()),
                Io::Socket(s) => s.conn.borrow().as_ref().map_or(0, |c| c.0.buf.borrow().len()),
                Io::Node | Io::HostFile(_) => f.size().saturating_sub(f.pos.get()) as usize,
                _ => 0,
            };
            put(a, n as u32)?;
            return Ok(0);
        }
        _ => {}
    }
    let mut other;
    let t = match &f.io {
        Io::Tty => &mut k().tty,
        Io::Pty(p, master) => {
            match req {
                0x8004_5430 if *master => return put(a, p.n).map(|_| 0),
                0x4004_5431 if *master => return Ok(0),
                _ => {}
            }
            other = p.tty.borrow_mut();
            &mut *other
        }
        _ => return Err(ENOTTY),
    };
    match req {
        0x5401 => bytes(a, 36)?.copy_from_slice(&t.termios[..36]),
        0x5402..=0x5404 => {
            let lines = t.canonical();
            t.termios[..36].copy_from_slice(bytes(a, 36)?);
            if lines && !t.canonical() {
                t.release();
            }
            if req == 0x5404 {
                t.flush_input();
            }
        }
        0x540b => {
            if a != 1 {
                t.flush_input();
            }
        }
        0x5409 | 0x540a | 0x5425 => {}
        0x540e => {
            let p = proc();
            t.session = p.borrow().sid;
            t.pgrp = p.borrow().pgid;
        }
        0x540f => put(a, t.pgrp)?,
        0x5410 => t.pgrp = get(a)?,
        0x5413 => put(a, t.size)?,
        0x5414 => {
            t.size = get(a)?;
            let g = t.pgrp;
            signal_group(g, 28);
        }
        0x5422 => {}
        0x5429 => put(a, t.session)?,
        _ => return Err(ENOTTY),
    }
    Ok(0)
}

fn fcntl(fd: u32, cmd: u32, a: u64) -> Res<u64> {
    let f = file(fd)?;
    match cmd {
        0 => install(f, false, a as u32),
        1030 => install(f, true, a as u32),
        1 | 2 => {
            let p = proc();
            let p = p.borrow();
            let mut v = p.files.borrow_mut();
            let x = v[fd as usize].as_mut().unwrap();
            if cmd == 2 {
                x.1 = a & 1 != 0;
                return Ok(0);
            }
            Ok(x.1 as u64)
        }
        3 => Ok((f.flags.get() | 0o100000) as u64),
        4 => {
            let m = O_APPEND | O_NONBLOCK | 0o40000;
            f.flags.set(f.flags.get() & !m | a as u32 & m);
            Ok(0)
        }
        // Locks always succeed.
        5 | 36 => {
            put(a as u32, 2u16)?;
            Ok(0)
        }
        6 | 7 | 37 | 38 => Ok(0),
        8 | 10 | 1033 => Ok(0),
        9 | 11 | 1034 => Ok(0),
        1031 | 1032 => Ok(65536),
        _ => Err(EINVAL),
    }
}


fn poll(a: u32, n: u32, timeout: Option<u64>) -> Res<u64> {
    let mut found = 0;
    let mut alarm = None;
    for i in 0..n {
        let p = a + 8 * i;
        let (fd, ev): (i32, u16) = (get(p)?, get(p + 4)?);
        let mut r = 0;
        if fd >= 0 {
            match file(fd as u32) {
                Ok(f) => {
                    r = f.poll() as u16 & (ev | 0x18);
                    alarm = alarm.into_iter().chain(f.alarm()).min();
                }
                Err(_) => r = 0x20,
            }
        }
        put(p + 6, r)?;
        found += (r != 0) as u64;
    }
    let t = k().cur();
    if found > 0 || timeout == Some(0) || t.expired() {
        return Ok(found);
    }
    let mut w = Vec::with_capacity(n as usize);
    for i in 0..n {
        let p = a + 8 * i;
        let (fd, ev): (i32, u16) = (get(p)?, get(p + 4)?);
        if fd >= 0 {
            if let Ok(f) = file(fd as u32) {
                w.push((f, ev as u32));
            }
        }
    }
    wait_until(Wait::Files(w), timeout, alarm)
}
/// Sets the deadline on the first try; `alarm` may wake it earlier.
fn wait_until(w: Wait, timeout: Option<u64>, alarm: Option<u64>) -> Res<u64> {
    let t = k().cur();
    if t.until.is_none() {
        t.until = Some(timeout.map(|x| wasi::now(1).saturating_add(x)));
    }
    t.deadline = t.until.unwrap().into_iter().chain(alarm).min();
    t.wait = w;
    Err(BLOCK)
}

fn select(n: u32, sets: [u32; 3], timeout: Option<u64>) -> Res<u64> {
    let words = n.div_ceil(64) as usize;
    let mut out = [vec![0u64; words], vec![0u64; words], vec![0u64; words]];
    let (mut found, mut alarm) = (0, None);
    let specs = [(0, 1u32, 0x18u32), (1, 4, 8), (2, 2, 0)];
    for w_idx in 0..words {
        let rem = n - 64 * w_idx as u32;
        let mask = if rem >= 64 { !0u64 } else { (1u64 << rem) - 1 };
        for (s, ev, hup) in specs {
            if sets[s] == 0 {
                continue;
            }
            let mut bits = get::<u64>(sets[s] + 8 * w_idx as u32)? & mask;
            while bits != 0 {
                let b = bits.trailing_zeros();
                bits &= bits - 1;
                let fd = 64 * w_idx as u32 + b;
                let f = file(fd)?;
                if f.poll() & (ev | hup) != 0 {
                    out[s][w_idx] |= 1 << b;
                    found += 1;
                }
                alarm = alarm.into_iter().chain(f.alarm()).min();
            }
        }
    }
    let t = k().cur();
    if found > 0 || timeout == Some(0) || t.expired() {
        for s in 0..3 {
            if sets[s] != 0 {
                for (i, x) in out[s].iter().enumerate() {
                    put(sets[s] + 8 * i as u32, *x)?;
                }
            }
        }
        return Ok(found);
    }
    let mut w = vec![];
    for w_idx in 0..words {
        let rem = n - 64 * w_idx as u32;
        let mask = if rem >= 64 { !0u64 } else { (1u64 << rem) - 1 };
        for (s, ev, _) in specs {
            if sets[s] == 0 {
                continue;
            }
            let mut bits = get::<u64>(sets[s] + 8 * w_idx as u32)? & mask;
            while bits != 0 {
                let b = bits.trailing_zeros();
                bits &= bits - 1;
                w.push((file(64 * w_idx as u32 + b)?, ev));
            }
        }
    }
    wait_until(Wait::Files(w), timeout, alarm)
}

/// `ppoll`, `pselect` and `epoll_pwait` replace the signal mask while waiting.
fn with_mask(a: u32, f: impl FnOnce() -> Res<u64>) -> Res<u64> {
    let t = k().cur();
    if a != 0 && t.old_mask.is_none() {
        t.old_mask = Some(t.mask);
        t.mask = get(a)?;
    }
    let r = f();
    if r != Err(BLOCK) {
        if let Some(m) = t.old_mask.take() {
            t.mask = m;
        }
    }
    r
}

fn epoll_ctl(ep: u32, op: u32, fd: u32, ev: u32) -> Res<u64> {
    let e = file(ep)?;
    let f = file(fd)?;
    let Io::Epoll(e) = &e.io else { return Err(EINVAL) };
    let mut e = e.borrow_mut();
    if matches!(f.io, Io::Node | Io::HostFile(_)) {
        return Err(EPERM);
    }
    let live = e.get(&fd).is_some_and(|i| i.file.upgrade().is_some());
    if !live {
        e.remove(&fd);
    }
    if op == 2 {
        return if live {
            e.remove(&fd);
            Ok(0)
        } else {
            Err(ENOENT)
        };
    }
    let i = Interest { file: Rc::downgrade(&f), events: get(ev)?, data: get(ev + 4)?, off: false, seen: 0, moved: (0, 0) };
    if live != (op == 3) {
        return Err(if op == 3 { ENOENT } else { EEXIST });
    }
    e.insert(fd, i);
    Ok(0)
}
fn epoll_wait(ep: u32, a: u32, n: u32, timeout: Option<u64>) -> Res<u64> {
    let f = file(ep)?;
    let Io::Epoll(e) = &f.io else { return Err(EINVAL) };
    let mut out = 0;
    let mut alarm = None;
    let mut dead = false;
    let mut edge = false;
    for i in e.borrow_mut().values_mut() {
        let Some(f) = i.file.upgrade() else {
            dead = true;
            continue;
        };
        if i.events >> 31 != 0 {
            edge = true;
        }
        if i.off {
            continue;
        }
        alarm = alarm.into_iter().chain(f.alarm()).min();
        let r = i.ready(&f);
        if r != 0 && out < n {
            put(a + 12 * out, r)?;
            put(a + 12 * out + 4, i.data)?;
            out += 1;
            i.off = i.events >> 30 & 1 != 0;
            (i.seen, i.moved) = (r, f.moved());
        } else if r == 0 {
            i.seen &= f.poll();
        }
    }
    if dead {
        e.borrow_mut().retain(|_, i| i.file.upgrade().is_some());
    }
    let t = k().cur();
    if out > 0 || timeout == Some(0) || t.expired() {
        return Ok(out as u64);
    }
    let wait = if edge {
        Wait::Edge(f.clone())
    } else {
        let w = e.borrow().values().filter(|i| !i.off).filter_map(|i| Some((i.file.upgrade()?, i.events))).collect();
        Wait::Files(w)
    };
    wait_until(wait, timeout, alarm)
}

fn wait4(pid: i32, status: u32, opt: u32, usage: u32) -> Res<u64> {
    let me = proc();
    let (mypid, mygrp) = (me.borrow().pid, me.borrow().pgid);
    let mut any = false;
    for c in k().procs.clone() {
        let mut p = c.borrow_mut();
        let fits = match pid {
            -1 => true,
            0 => p.pgid == mygrp,
            x if x < 0 => p.pgid == -x as u32,
            x => p.pid == x as u32,
        };
        if p.ppid != mypid || !fits {
            continue;
        }
        any = true;
        let st = match (p.status, p.news) {
            (Some(s), _) => s,
            (_, Some(n)) if n & 0xff == 0x7f && opt & 2 != 0 || n == 0xffff && opt & 8 != 0 => {
                p.news = None;
                n
            }
            _ => continue,
        };
        let id = p.pid;
        let done = p.status.is_some();
        drop(p);
        if status != 0 {
            put(status, st)?;
        }
        if usage != 0 {
            bytes(usage, 144)?.fill(0);
        }
        if done && opt & 0x0100_0000 == 0 {
            k().procs.retain(|x| !Rc::ptr_eq(x, &c));
        }
        return Ok(id as u64);
    }
    if !any {
        return Err(ECHILD);
    }
    if opt & 1 != 0 {
        return Ok(0);
    }
    wait(Wait::Child, None)
}

fn futex(a: u32, op: u32, val: u32, timeout: u64, a2: u32, val3: u32) -> Res<u64> {
    let t = k().cur();
    match op & 0x7f {
        0 | 9 => {
            if let Wait::Futex { woken: true, .. } = t.wait {
                return Ok(0);
            }
            if t.expired() {
                return Err(ETIMEDOUT);
            }
            let waiting = matches!(t.wait, Wait::Futex { .. });
            if !waiting && get::<u32>(a)? != val {
                return Err(EAGAIN);
            }
            if !waiting {
                let bits = if op & 0x7f == 9 { val3 } else { !0 };
                t.wait = Wait::Futex { key: futex_key(a), bits, woken: false };
                if timeout != 0 {
                    let d = timespec(timeout as u32)?;
                    // WAIT is relative, WAIT_BITSET absolute.
                    let d = if op & 0x7f == 0 {
                        wasi::now(1).saturating_add(d)
                    } else if op & 256 != 0 {
                        wasi::now(1).saturating_add(d.saturating_sub(wasi::now(0)))
                    } else {
                        d
                    };
                    t.until = Some(Some(d));
                    t.deadline = Some(d);
                }
            }
            Err(BLOCK)
        }
        1 => Ok(futex_wake(futex_key(a), val, !0) as u64),
        10 => Ok(futex_wake(futex_key(a), val, val3) as u64),
        3 | 4 => {
            if op & 0x7f == 4 && get::<u32>(a)? != val3 {
                return Err(EAGAIN);
            }
            let n = futex_wake(futex_key(a), val, !0);
            Ok((n + futex_requeue(futex_key(a), futex_key(a2), timeout as u32)) as u64)
        }
        5 => {
            let old: i32 = get(a2)?;
            let (o, cmp, mut x, y) = (val3 >> 28, val3 >> 24 & 15, (val3 >> 12 & 0xfff) as i32, (val3 & 0xfff) as i32);
            if o & 8 != 0 {
                x = 1 << x;
            }
            put(a2, match o & 7 {
                0 => x,
                1 => old.wrapping_add(x),
                2 => old | x,
                3 => old & !x,
                _ => old ^ x,
            })?;
            let mut n = futex_wake(futex_key(a), val, !0);
            if [old == y, old != y, old < y, old <= y, old > y, old >= y][cmp.min(5) as usize] {
                n += futex_wake(futex_key(a2), timeout as u32, !0);
            }
            Ok(n as u64)
        }
        _ => Err(ENOSYS),
    }
}

fn sleep(ns: Option<u64>, abs: bool, rem: u32) -> Res<u64> {
    let t = k().cur();
    if t.until.is_some() {
        if t.expired() {
            return Ok(0);
        }
    } else {
        let ns = ns.unwrap_or(0);
        t.until = Some(Some(if abs { ns } else { wasi::now(1).saturating_add(ns) }));
        if t.expired() {
            return Ok(0);
        }
    }
    if rem != 0 && !abs {
        put_timespec(rem, t.until.unwrap().unwrap().saturating_sub(wasi::now(1)))?;
    }
    t.deadline = t.until.unwrap();
    t.wait = Wait::Signal;
    Err(BLOCK)
}

// ---- sockets, between processes in here

fn sock(fd: u32) -> Res<(Rc<File>, Rc<Socket>)> {
    let f = file(fd)?;
    match &f.io {
        Io::Socket(s) => Ok((f.clone(), s.clone())),
        _ => Err(ENOTSOCK),
    }
}
fn address(a: u32, n: u32) -> Res<Vec<u8>> {
    let mut b = bytes(a, n.min(128))?.to_vec();
    if b.len() < 2 || matches!(b[0], 2 | 10) && b.len() < 4 {
        return Err(EINVAL);
    }
    if b[0] == 1 && b.len() > 2 && b[2] != 0 {
        // A path, cut at NUL.
        let e = b[2..].iter().position(|&c| c == 0).map_or(b.len(), |p| p + 2);
        b.truncate(e);
    }
    Ok(b)
}
fn endpoint(b: &[u8]) -> Vec<u8> {
    match b.first() {
        Some(2 | 10) if b.len() >= 4 => vec![2, 0, b[2], b[3]],
        _ => b.to_vec(),
    }
}
fn put_address(a: u32, len: u32, addr: &[u8], family: u32) -> Res<()> {
    if a == 0 {
        return Ok(());
    }
    let mut v = addr.to_vec();
    if v.is_empty() {
        v = (family as u16).to_le_bytes().to_vec();
        if family == 2 {
            v.resize(16, 0);
        } else if family == 10 {
            v.resize(28, 0);
        }
    }
    let n = (get::<u32>(len)? as usize).min(v.len());
    bytes(a, n as u32)?.copy_from_slice(&v[..n]);
    put(len, v.len() as u32)
}
fn listener(e: &[u8], dgram: bool) -> Option<Rc<Socket>> {
    let k = k();
    k.sockets.retain(|s| s.1.upgrade().is_some());
    k.sockets.iter().filter_map(|s| if s.0 == e { s.1.upgrade() } else { None }).find(|s| s.dgram == dgram)
}
fn connect(fd: u32, a: u32, n: u32) -> Res<u64> {
    let (_, s) = sock(fd)?;
    let addr = address(a, n)?;
    if s.dgram {
        *s.peer_addr.borrow_mut() = addr;
        return Ok(0);
    }
    if s.conn.borrow().is_some() {
        return Err(EISCONN);
    }
    let l = listener(&endpoint(&addr), false);
    let Some(l) = l else {
        if addr[0] != 1 {
            crate::net::connect(&s, &addr)?;
            *s.peer_addr.borrow_mut() = addr;
            return Ok(0);
        }
        return Err(ENOENT);
    };
    let mut q = l.pending.borrow_mut();
    let q = q.as_mut().ok_or(ECONNREFUSED)?;
    let (x, y) = (Pipe::new(), Pipe::new());
    s.connect(x.clone(), y.clone());
    // Until accepted, the other ends count as open.
    x.writers.set(1);
    y.readers.set(1);
    if s.addr.borrow().is_empty() && addr[0] != 1 {
        let mut me = addr.clone();
        k().port += 1;
        me[2..4].copy_from_slice(&k().port.to_be_bytes());
        *s.addr.borrow_mut() = me;
    }
    *s.peer_addr.borrow_mut() = addr;
    q.push_back((y, x, s.addr.borrow().clone()));
    Ok(0)
}
fn accept(fd: u32, a: u32, len: u32, flags: u32) -> Res<u64> {
    let (f, s) = sock(fd)?;
    let c = s.pending.borrow_mut().as_mut().ok_or(EINVAL)?.pop_front();
    let Some((i, o, peer)) = c else {
        return wait_on(&f, 1, Err(if f.nonblock() { EAGAIN } else { BLOCK }));
    };
    let n = Socket::new(s.family, false);
    i.readers.set(0);
    o.writers.set(0);
    n.connect(i, o);
    *n.addr.borrow_mut() = s.addr.borrow().clone();
    *n.peer_addr.borrow_mut() = peer.clone();
    if a != 0 {
        put_address(a, len, &peer, s.family)?;
    }
    install(File::new(None, Io::Socket(n), 2 | flags & O_NONBLOCK, vec![]), flags & O_CLOEXEC != 0, 0)
}
fn sendto(fd: u32, b: &[u8], a: u32, n: u32, flags: u32) -> Res<u64> {
    let (f, s) = sock(fd)?;
    if s.dgram && s.conn.borrow().is_none() {
        let to = if a != 0 { address(a, n)? } else { s.peer_addr.borrow().clone() };
        if to.is_empty() {
            return Err(ENOTCONN);
        }
        if crate::net::is_dns(&to) {
            if let Some(r) = crate::net::lookup(b) {
                s.messages.borrow_mut().push_back((to, r));
            }
            return Ok(b.len() as u64);
        }
        let d = listener(&endpoint(&to), true).ok_or(ECONNREFUSED)?;
        d.messages.borrow_mut().push_back((s.addr.borrow().clone(), b.to_vec()));
        return Ok(b.len() as u64);
    }
    if flags & 0x40 != 0 && !f.nonblock() {
        return match f.write(None, b) {
            Err(BLOCK) => Err(EAGAIN),
            r => r.map(|n| n as u64),
        };
    }
    if flags & 0x4000 != 0 && f.poll() & 8 != 0 {
        return Err(EPIPE);
    }
    let r = write_some(&f, b, None);
    wait_on(&f, 4, r)
}
fn recvfrom(fd: u32, a: u32, n: u32, flags: u32, from: u32, len: u32) -> Res<u64> {
    let (f, s) = sock(fd)?;
    check(a, n)?;
    let nb = f.nonblock() || flags & 0x40 != 0;
    if f.poll() & 1 == 0 && s.conn.borrow().is_none() && !s.dgram {
        return Err(ENOTCONN);
    }
    if f.poll() & 1 == 0 {
        return if nb { Err(EAGAIN) } else { wait_on(&f, 1, Err(BLOCK)) };
    }
    if flags & 2 != 0 {
        // MSG_PEEK: put it back.
        if let Some((i, _)) = &*s.conn.borrow() {
            let b = i.buf.borrow();
            let m = (n as usize).min(b.len());
            let (x, y) = b.as_slices();
            let k1 = m.min(x.len());
            unsafe {
                std::ptr::copy_nonoverlapping(x.as_ptr(), a as *mut u8, k1);
                std::ptr::copy_nonoverlapping(y.as_ptr(), (a as *mut u8).add(k1), m - k1);
            }
            return Ok(m as u64);
        }
    }
    if from != 0 {
        let p = match s.messages.borrow().front() {
            Some((p, _)) if s.dgram => p.clone(),
            _ => s.peer_addr.borrow().clone(),
        };
        put_address(from, len, &p, s.family)?;
    }
    f.read(None, a, n).map(|n| n as u64)
}

fn sendmsg(fd: u32, m: u32, flags: u32) -> Res<u64> {
    let (name, nlen, v, n): (u64, u32, u64, u64) = (get(m)?, get(m + 8)?, get(m + 16)?, get(m + 24)?);
    let mut b = vec![];
    for (p, l) in iov(v as u32, n as u32)? {
        b.extend_from_slice(bytes(p, l)?);
    }
    let mut files = vec![];
    let (at, len): (u64, u64) = (get(m + 32)?, get(m + 40)?);
    let (mut c, end) = (at as u32, (at + len) as u32);
    while at != 0 && c + 16 <= end {
        let (l, kind): (u64, [u32; 2]) = (get(c)?, get(c + 8)?);
        if l < 16 || c as u64 + l > end as u64 {
            return Err(EINVAL);
        }
        if kind == [1, 1] {
            for i in 0..(l as u32 - 16) / 4 {
                files.push(file(get(c + 16 + 4 * i)?)?);
            }
        }
        c += (l as u32).next_multiple_of(8);
    }
    let to = sock(fd)?.1.conn.borrow().as_ref().map(|c| c.1.clone());
    let from = to.as_ref().map_or(0, |p| p.moved.0.get());
    let n = sendto(fd, &b, name as u32, nlen, flags)?;
    if let (Some(p), true, false) = (to, n > 0, files.is_empty()) {
        p.files
            .borrow_mut()
            .push_back((from, from.wrapping_add(n as u32), files));
    }
    Ok(n)
}
fn recvmsg(fd: u32, m: u32, flags: u32) -> Res<u64> {
    let (name, v, n): (u64, u64, u64) = (get(m)?, get(m + 16)?, get(m + 24)?);
    let v = iov(v as u32, n as u32)?;
    let mut total = 0;
    let i = sock(fd)?.1.conn.borrow().as_ref().map(|c| c.0.clone());
    let before = i.as_ref().map_or(0, |i| i.moved.1.get());
    let mut most = u32::MAX;
    if let Some(i) = &i {
        let mut q = i.files.borrow_mut();
        q.retain(|f| f.0.wrapping_sub(before) as i32 >= 0);
        most = q.front().map_or(most, |f| f.1.wrapping_sub(before));
    }
    for (p, l) in v {
        let l = l.min(most - total as u32);
        if l == 0 && total > 0 {
            break;
        }
        if total > 0 && file(fd)?.poll() & 1 == 0 {
            break;
        }
        let r = recvfrom(fd, p, l, flags, if total == 0 { name as u32 } else { 0 }, m + 8)?;
        total += r;
        if r < l as u64 {
            break;
        }
    }
    let (c, room): (u64, u64) = (get(m + 32)?, get(m + 40)?);
    let (mut used, mut lost) = (0, 0);
    if let (Some(i), 0, true) = (&i, flags & 2, total > 0) {
        let mut q = i.files.borrow_mut();
        if q.front()
            .is_some_and(|f| f.0.wrapping_sub(before) < total as u32)
        {
            let files = q.pop_front().unwrap().2;
            drop(q);
            let fits = if c == 0 {
                0
            } else {
                (room.saturating_sub(16) / 4) as usize
            };
            // MSG_CTRUNC
            lost = if files.len() > fits { 8 } else { 0 };
            let files = &files[..files.len().min(fits)];
            for (j, f) in files.iter().enumerate() {
                put(
                    c as u32 + 16 + 4 * j as u32,
                    install(f.clone(), flags & 0x4000_0000 != 0, 0)? as u32,
                )?;
            }
            if !files.is_empty() {
                let l = 16 + 4 * files.len() as u64;
                put(c as u32, l)?;
                put(c as u32 + 8, [1u32, 1])?;
                used = l.next_multiple_of(8).min(room);
            }
        }
    }
    put(m + 40, used)?;
    put(m + 48, lost as u32)?;
    Ok(total)
}


fn cstr_pair(a: u32, b: u32) -> Res<(Vec<u8>, Vec<u8>)> {
    Ok((path(a)?, path(b)?))
}
fn rename(a: u32, p: u32, b: u32, q: u32, flags: u32) -> Res<u64> {
    let (p, q) = cstr_pair(p, q)?;
    vfs::rename(&find(a, &p, false)?, &find(b, &q, false)?, flags & 1 != 0).map(|_| 0)
}
fn chmod(at: u32, p: u32, mode: u32) -> Res<u64> {
    node(at, &path(p)?, true)?.mode.set(mode & 0o7777);
    crate::disk::changed();
    Ok(0)
}
fn chown(n: Node, u: u32, g: u32) -> Res<u64> {
    if u != !0 {
        n.uid.set(u);
    }
    if g != !0 {
        n.gid.set(g);
    }
    Ok(0)
}
fn utimes(n: &Node, a: u32, nano: bool) -> Res<u64> {
    let now = wasi::now(0);
    let mut t = [now, now];
    if a != 0 {
        for (i, t) in t.iter_mut().enumerate() {
            let p = a + 16 * i as u32;
            let (s, n): (u64, u64) = (get(p)?, get(p + 8)?);
            *t = match n {
                0x3fff_ffff if nano => now,
                0x3fff_fffe if nano => u64::MAX,
                _ => s * 1_000_000_000 + if nano { n } else { n * 1000 },
            };
        }
    }
    if t[0] != u64::MAX {
        n.atime.set(t[0]);
    }
    if t[1] != u64::MAX {
        n.mtime.set(t[1]);
        crate::disk::changed();
    }
    Ok(0)
}
fn statfs(a: u32) -> Res<u64> {
    bytes(a, 120)?.fill(0);
    for (i, v) in [0x858458f6u64, 4096, 1 << 20, 1 << 19, 1 << 19, 1 << 20, 1 << 19, 0, 255, 4096].into_iter().enumerate() {
        put(a + 8 * i as u32, v)?;
    }
    Ok(0)
}
fn pipe(a: u32, flags: u32) -> Res<u64> {
    let p = Pipe::new();
    let r = File::new(None, Io::PipeR(p.clone()), flags & O_NONBLOCK, vec![]);
    let w = File::new(None, Io::PipeW(p), 1 | flags & O_NONBLOCK, vec![]);
    let (r, w) = (install(r, flags & O_CLOEXEC != 0, 0)?, install(w, flags & O_CLOEXEC != 0, 0)?);
    put(a, [r as u32, w as u32])?;
    Ok(0)
}
fn clock(id: u32) -> u64 {
    match id {
        0 | 5 | 8 | 11 => wasi::now(0),
        2 | 3 => {
            let p = proc();
            let c = p.borrow().cpu;
            c + wasi::now(1) - k().slice
        }
        _ => wasi::now(1),
    }
}
fn anon(io: Io, flags: u32, cloexec: bool) -> Res<u64> {
    install(File::new(None, io, 2 | flags & O_NONBLOCK, vec![]), cloexec, 0)
}
fn kill(pid: i32, sig: u32) -> Res<u64> {
    if sig > 64 {
        return Err(EINVAL);
    }
    let me = proc();
    let (mypid, grp) = (me.borrow().pid, me.borrow().pgid);
    let v: Vec<ProcRef> = k()
        .procs
        .iter()
        .filter(|p| {
            let p = p.borrow();
            match pid {
                0 => p.pgid == grp,
                -1 => p.pid != 1 && p.pid != mypid,
                x if x < 0 => p.pgid == -x as u32,
                x => p.pid == x as u32 || k().tasks.iter().any(|t| t.tid == x as u32 && t.proc.as_ptr() as usize == me.as_ptr() as usize && p.pid == mypid),
            }
        })
        .cloned()
        .collect();
    if v.is_empty() {
        return Err(ESRCH);
    }
    for p in v {
        signal(&p, None, sig, Info { code: 0, pid: mypid, value: 0 });
    }
    Ok(0)
}
fn mmap(a: u64, len: u64, prot: u32, flags: u32, fd: u32, off: u64) -> Res<u64> {
    if len >> 32 != 0 {
        return Err(ENOMEM);
    }
    let shared = flags & 15 == 1 || flags & 15 == 3;
    let mut file = None;
    if flags & 0x20 == 0 {
        let f = self::file(fd)?;
        let n = f.node.clone().ok_or(ENODEV)?;
        if n.is_dir() {
            return Err(ENODEV);
        }
        if !matches!(n.kind, Kind::Dev(_)) {
            file = Some((n, off));
        }
    }
    let fixed = flags & 0x10 != 0 || flags & 0x100000 != 0;
    if fixed && a >> 32 != 0 {
        return Err(ENOMEM);
    }
    let addr = if a >> 32 != 0 { 0 } else { a as u32 };
    let mm = proc().borrow().mm.clone();
    let mut mm = mm.borrow_mut();
    if flags & 0x100000 != 0 && !mm.free(addr, addr.saturating_add(crate::mm::up(len as u32))) {
        return Err(EEXIST);
    }
    let r = mm.map(Map { addr, len: len as u32, prot: prot & 7, fixed, shared, file, name: "" })?;
    Ok(r as u64)
}
fn limits(which: u32, new: u32, old: u32) -> Res<u64> {
    let p = proc();
    let mut p = p.borrow_mut();
    let l = p.limits.get_mut(which as usize).ok_or(EINVAL)?;
    if old != 0 {
        put(old, *l)?;
    }
    if new != 0 {
        *l = get(new)?;
    }
    Ok(0)
}

pub fn call(nr: u64, a: [u64; 6]) -> Res<u64> {
    let kn = k();
    let t = kn.cur();
    let u = |i: usize| a[i] as u32;
    const CWD: u32 = AT_FDCWD as u32;
    match nr {
        0 => read(u(0), u(1), u(2), None),
        1 => write(u(0), u(1), u(2), None),
        2 => open(CWD, u(0), u(1), u(2)),
        3 => close(u(0)),
        4 => stat_at(CWD, u(0), u(1), 0),
        5 => {
            let s = fstat(&*file(u(0))?)?;
            put_stat(u(1), &s)?;
            Ok(0)
        }
        6 => stat_at(CWD, u(0), u(1), 0x100),
        7 => poll(u(0), u(1), if (a[2] as i32) < 0 { None } else { Some(a[2] as u32 as u64 * 1_000_000) }),
        8 => seek(u(0), a[1] as i64, u(2)),
        9 => mmap(a[0], a[1], u(2), u(3), u(4), a[5]),
        10 => {
            let mm = proc().borrow().mm.clone();
            let r = mm.borrow_mut().protect(u(0), u(1), u(2) & 7);
            r.map(|_| 0)
        }
        11 => {
            let mm = proc().borrow().mm.clone();
            let r = mm.borrow_mut().unmap(u(0), u(1));
            r.map(|_| 0)
        }
        12 => {
            let mm = proc().borrow().mm.clone();
            let r = mm.borrow_mut().set_brk(if a[0] >> 32 != 0 { 0 } else { u(0) });
            Ok(r as u64)
        }
        13 => {
            let s = u(0) as usize;
            if s == 0 || s > 64 || u(3) != 8 {
                return Err(EINVAL);
            }
            let p = proc();
            let p = p.borrow();
            let mut ac = p.actions.borrow_mut();
            if u(2) != 0 {
                let x = ac[s];
                put(u(2), [x.handler, x.flags, x.restorer, x.mask])?;
            }
            if u(1) != 0 {
                if s == SIGKILL as usize || s == SIGSTOP as usize {
                    return Err(EINVAL);
                }
                let [handler, flags, restorer, mask]: [u64; 4] = get(u(1))?;
                ac[s] = Action { handler, flags, restorer, mask };
            }
            Ok(0)
        }
        14 => {
            let old = t.mask;
            if u(1) != 0 {
                let s: u64 = get(u(1))?;
                t.mask = match u(0) {
                    0 => t.mask | s,
                    1 => t.mask & !s,
                    2 => s,
                    _ => return Err(EINVAL),
                };
            }
            if u(2) != 0 {
                put(u(2), old)?;
            }
            Ok(0)
        }
        15 => sigreturn(),
        16 => ioctl(u(0), u(1), u(2)),
        17 => read(u(0), u(1), u(2), Some(a[3])),
        18 => write(u(0), u(1), u(2), Some(a[3])),
        19 => readv(u(0), u(1), u(2), None),
        20 => writev(u(0), u(1), u(2), None),
        295 | 327 => readv(u(0), u(1), u(2), if a[3] as i64 == -1 { None } else { Some(a[3]) }),
        296 | 328 => writev(u(0), u(1), u(2), if a[3] as i64 == -1 { None } else { Some(a[3]) }),
        21 => access(CWD, u(0), u(1)),
        22 => pipe(u(0), 0),
        293 => pipe(u(0), u(1)),
        23 => {
            let to = if u(4) != 0 { Some(get::<u64>(u(4))? * 1_000_000_000 + get::<u64>(u(4) + 8)? * 1000) } else { None };
            select(u(0), [u(1), u(2), u(3)], to)
        }
        24 => {
            kn.hurry = true;
            Ok(0)
        }
        25 => {
            let mm = proc().borrow().mm.clone();
            let r = mm.borrow_mut().remap(u(0), u(1), u(2), u(3) & 1 != 0, if u(3) & 2 != 0 { Some(u(4)) } else { None });
            r.map(|x| x as u64)
        }
        26 => {
            proc().borrow().mm.borrow().sync();
            Ok(0)
        }
        27 => {
            bytes(u(2), u(1).div_ceil(4096))?.fill(1);
            Ok(0)
        }
        28 => {
            // MADV_DONTNEED: private memory reads as zeros afterwards.
            if u(2) == 4 {
                let mm = proc().borrow().mm.clone();
                let mm = mm.borrow();
                let (mut x, end) = (u(0), u(0).saturating_add(u(1)));
                while x < end {
                    let Some((_, v)) = mm.at(x) else { break };
                    let e = v.end.min(end);
                    if !v.shared && v.file.is_none() && v.prot & 2 != 0 {
                        bytes(x, e - x)?.fill(0);
                    }
                    x = e;
                }
            }
            Ok(0)
        }
        32 => install(file(u(0))?, false, 0),
        33 => {
            if u(0) == u(1) {
                return file(u(0)).map(|_| a[0]);
            }
            dup_to(u(0), u(1), false)
        }
        292 => {
            if u(0) == u(1) {
                return Err(EINVAL);
            }
            dup_to(u(0), u(1), u(2) & O_CLOEXEC != 0)
        }
        34 => wait(Wait::Signal, None),
        35 => sleep(if t.until.is_none() { Some(timespec(u(0))?) } else { None }, false, u(1)),
        230 => {
            let abs = u(1) & 1 != 0;
            let mut ns = timespec(u(2))?;
            if abs && u(0) == 0 {
                ns = wasi::now(1).saturating_add(ns.saturating_sub(wasi::now(0)));
            }
            sleep(Some(ns), abs, u(3))
        }
        36 | 37 | 38 => {
            let p = proc();
            let mut p = p.borrow_mut();
            let now = wasi::now(1);
            let old = p.alarm;
            let left = if old.0 == 0 { 0 } else { old.0.saturating_sub(now).max(1) };
            if nr == 37 {
                k().wake = Some(0);
                p.alarm = if u(0) == 0 { (0, 0) } else { (now + a[0] * 1_000_000_000, 0) };
                return Ok(left.div_ceil(1_000_000_000));
            }
            let out = if nr == 36 { u(1) } else { u(2) };
            if u(0) != 0 {
                return if out != 0 { bytes(out, 32).map(|b| b.fill(0)).map(|_| 0) } else { Ok(0) };
            }
            if out != 0 {
                put_timeval(out, old.1)?;
                put_timeval(out + 16, left)?;
            }
            if nr == 38 && u(1) != 0 {
                let tv = |a: u32| -> Res<u64> { Ok(get::<u64>(a)? * 1_000_000_000 + get::<u64>(a + 8)? * 1000) };
                let (every, first) = (tv(u(1))?, tv(u(1) + 16)?);
                k().wake = Some(0);
                p.alarm = if first == 0 { (0, 0) } else { (now + first, every) };
            }
            Ok(0)
        }
        222 => {
            // timer_create(clock, event, id)
            let mut p = t.proc.borrow_mut();
            let id = (0..).find(|i| !p.timers.contains_key(i)).unwrap();
            let mut n = SignalTimer { clock: u(0), sig: SIGALRM, value: id as u64, ..SignalTimer::default() };
            if u(1) != 0 {
                let [value, how, tid]: [u64; 3] = get(u(1))?;
                n.value = value;
                n.sig = how as u32;
                match how >> 32 {
                    0 | 2 => {}
                    1 => n.sig = 0,
                    4 => n.tid = Some(tid as u32),
                    _ => return Err(EINVAL),
                }
                if n.sig > 64 {
                    return Err(EINVAL);
                }
            }
            put(u(2), id)?;
            p.timers.insert(id, n);
            Ok(0)
        }
        223 | 224 => {
            // timer_settime(id, flags, new, old), timer_gettime(id, current)
            let mut p = t.proc.borrow_mut();
            let t = p.timers.get_mut(&u(0)).ok_or(EINVAL)?;
            let now = wasi::now(1);
            let old = if nr == 223 { u(3) } else { u(1) };
            if old != 0 {
                put_timespec(old, t.every)?;
                put_timespec(old + 16, if t.at == 0 { 0 } else { t.at.saturating_sub(now).max(1) })?;
            }
            if nr == 223 {
                let (every, first) = (timespec(u(2))?, timespec(u(2) + 16)?);
                t.every = every;
                t.at = match first {
                    0 => 0,
                    f if u(1) & 1 == 0 => now + f,
                    f if t.clock == 0 => now + f.saturating_sub(wasi::now(0)),
                    f => f,
                };
                k().wake = Some(0);
            }
            Ok(0)
        }
        225 => t.proc.borrow().timers.get(&u(0)).map(|_| 0).ok_or(EINVAL),
        226 => t.proc.borrow_mut().timers.remove(&u(0)).map(|_| 0).ok_or(EINVAL),
        39 => Ok(t.proc.borrow().pid as u64),
        40 => {
            // sendfile(out, in, offset, count)
            let (o, i) = (file(u(0))?, file(u(1))?);
            let mut pos = if u(2) != 0 { Some(get::<u64>(u(2))?) } else { None };
            let mut b = vec![0u8; u(3).min(32768) as usize];
            if o.poll() & 4 == 0 {
                return wait_on(&o, 4, Err(BLOCK));
            }
            let n = i.read(pos, b.as_mut_ptr() as u32, b.len() as u32)?;
            b.truncate(n as usize);
            let w = match o.write(None, &b) {
                Err(BLOCK) => return wait_on(&o, 4, Err(BLOCK)),
                r => r?,
            };
            if let Some(p) = &mut pos {
                put(u(2), *p + w as u64)?;
            }
            Ok(w as u64)
        }
        41 => {
            let (family, ty) = (u(0), u(1));
            if !matches!(family, 1 | 2 | 10) {
                return Err(EAFNOSUPPORT);
            }
            anon(Io::Socket(Socket::new(family, ty & 15 == 2)), ty, ty & O_CLOEXEC != 0)
        }
        42 => connect(u(0), u(1), u(2)),
        43 => accept(u(0), u(1), u(2), 0),
        288 => accept(u(0), u(1), u(2), u(3)),
        44 => sendto(u(0), bytes(u(1), u(2))?, u(4), u(5), u(3)),
        45 => recvfrom(u(0), u(1), u(2), u(3), u(4), u(5)),
        46 => sendmsg(u(0), u(1), u(2)),
        47 => recvmsg(u(0), u(1), u(2)),
        48 => {
            let (_, s) = sock(u(0))?;
            s.shutdown(u(1) != 1, u(1) != 0);
            Ok(0)
        }
        49 => {
            let (_, s) = sock(u(0))?;
            let mut ad = address(u(1), u(2))?;
            if ad[0] != 1 && ad.len() >= 4 && ad[2..4] == [0, 0] {
                kn.port += 1;
                ad[2..4].copy_from_slice(&kn.port.to_be_bytes());
            }
            let e = endpoint(&ad);
            if listener(&e, s.dgram).is_some() {
                return Err(EADDRINUSE);
            }
            if ad[0] == 1 && ad.len() > 2 && ad[2] != 0 {
                let f = find(CWD, &ad[2..], false)?;
                if f.node.is_some() {
                    return Err(EADDRINUSE);
                }
                f.dir.insert(&f.name, vfs::inode(Kind::Socket(RefCell::new(Rc::downgrade(&s))), 0o755))?;
            }
            *s.addr.borrow_mut() = ad;
            kn.sockets.push((e, Rc::downgrade(&s)));
            Ok(0)
        }
        50 => {
            let (_, s) = sock(u(0))?;
            let mut q = s.pending.borrow_mut();
            if q.is_none() {
                *q = Some(VecDeque::new());
            }
            Ok(0)
        }
        51 => {
            let (_, s) = sock(u(0))?;
            let r = put_address(u(1), u(2), &s.addr.borrow(), s.family);
            r.map(|_| 0)
        }
        52 => {
            let (_, s) = sock(u(0))?;
            if s.conn.borrow().is_none() {
                return Err(ENOTCONN);
            }
            let r = put_address(u(1), u(2), &s.peer_addr.borrow(), s.family);
            r.map(|_| 0)
        }
        53 => {
            let ty = u(1);
            let (x, y) = (Pipe::new(), Pipe::new());
            let (s, r) = (Socket::new(1, ty & 15 == 2), Socket::new(1, ty & 15 == 2));
            s.connect(x.clone(), y.clone());
            r.connect(y, x);
            let f = anon(Io::Socket(s), ty, ty & O_CLOEXEC != 0)?;
            let g = anon(Io::Socket(r), ty, ty & O_CLOEXEC != 0)?;
            put(u(3), [f as u32, g as u32])?;
            Ok(0)
        }
        54 => sock(u(0)).map(|_| 0),
        55 => {
            let (_, s) = sock(u(0))?;
            let v = match (u(1), u(2)) {
                (1, 3) => {
                    if s.dgram {
                        2
                    } else {
                        1
                    }
                }
                (1, 7 | 8) => 65536,
                _ => 0u32,
            };
            put(u(3), v)?;
            put(u(4), 4u32)?;
            Ok(0)
        }
        56 => task_clone(a[0], a[1], u(2), u(3), a[4]),
        57 => task_clone(17, 0, 0, 0, 0),
        58 => task_clone(0x4111, 0, 0, 0, 0),
        59 => {
            let (p, av, ev) = (path(u(0))?, strings(u(1))?, strings(u(2))?);
            crate::task::exec(&p, av, ev)
        }
        322 => {
            let p = path(u(1))?;
            let (av, ev) = (strings(u(2))?, strings(u(3))?);
            let p = if p.is_empty() { file(u(0))?.path.clone() } else { full_path(u(0), &p) };
            crate::task::exec(&p, av, ev)
        }
        60 => {
            exit_thread((u(0) & 255) << 8);
            Err(NORETURN)
        }
        231 => {
            exit_group((u(0) & 255) << 8);
            Err(NORETURN)
        }
        61 => wait4(a[0] as i32, u(1), u(2), u(3)),
        247 => {
            let pid = match u(0) {
                0 => -1,
                1 => a[1] as i32,
                _ => -(a[1] as i32),
            };
            let mut st = 0u32;
            let opt = u(3) & 1 | if u(3) & 2 != 0 { 2 } else { 0 } | u(3) & 8 | u(3) & 0x0100_0000;
            let r = wait4(pid, &mut st as *mut u32 as u32, opt, 0)?;
            if u(2) != 0 {
                bytes(u(2), 128)?.fill(0);
                if r != 0 {
                    put(u(2), SIGCHLD)?;
                    let (code, v) = match st & 0x7f {
                        0 => (1, st >> 8 & 255),
                        0x7f => (5, st >> 8 & 255),
                        s => (2, s),
                    };
                    put(u(2) + 8, code as u32)?;
                    put(u(2) + 16, r as u32)?;
                    put(u(2) + 24, v)?;
                }
            }
            Ok(0)
        }
        62 => kill(a[0] as i32, u(1)),
        200 | 234 => {
            let (tid, sig) = if nr == 200 { (u(0), u(1)) } else { (u(1), u(2)) };
            let p = kn.tasks.iter().find(|x| x.tid == tid && x.state != State::Dead).map(|x| x.proc.clone()).ok_or(ESRCH)?;
            let pid = t.proc.borrow().pid;
            signal(&p, Some(tid), sig, Info { code: -6, pid, value: 0 });
            Ok(0)
        }
        63 => {
            let b = bytes(u(0), 390)?;
            b.fill(0);
            for (i, s) in ["Linux", "waself", "6.1.0-waself", "#1 WebAssembly", "x86_64", "(none)"].iter().enumerate() {
                b[65 * i..65 * i + s.len()].copy_from_slice(s.as_bytes());
            }
            Ok(0)
        }
        72 => fcntl(u(0), u(1), a[2]),
        73..=75 | 162 | 306 | 277 => Ok(0),
        76 => {
            let n = node(CWD, &path(u(0))?, true)?;
            vfs::open_node(&n, 2, vec![])?.truncate(a[1]).map(|_| 0)
        }
        77 => file(u(0))?.truncate(a[1]).map(|_| 0),
        285 => {
            let f = file(u(0))?;
            if u(1) & 1 == 0 && f.size() < a[2] + a[3] {
                f.truncate(a[2] + a[3])?;
            }
            Ok(0)
        }
        217 => getdents(u(0), u(1), u(2)),
        79 => {
            let d = t.proc.borrow().cwd.clone();
            let mut p = vfs::path_of(&d);
            p.push(0);
            if p.len() > u(1) as usize {
                return Err(ERANGE);
            }
            bytes(u(0), p.len() as u32)?.copy_from_slice(&p);
            Ok(p.len() as u64)
        }
        80 | 81 => {
            let n = if nr == 80 { node(CWD, &path(u(0))?, true)? } else { file(u(0))?.node.clone().ok_or(ENOTDIR)? };
            if !n.is_dir() {
                return Err(ENOTDIR);
            }
            t.proc.borrow_mut().cwd = n;
            Ok(0)
        }
        82 => rename(CWD, u(0), CWD, u(1), 0),
        264 => rename(u(0), u(1), u(2), u(3), 0),
        316 => rename(u(0), u(1), u(2), u(3), u(4)),
        83 | 258 => {
            let (d, p, m) = if nr == 83 { (CWD, u(0), u(1)) } else { (u(0), u(1), u(2)) };
            let um = t.proc.borrow().umask;
            vfs::mkdir(&find(d, &path(p)?, false)?, m & !um).map(|_| 0)
        }
        84 => vfs::unlink(&find(CWD, &path(u(0))?, false)?, true).map(|_| 0),
        85 => open(CWD, u(0), O_CREAT | O_TRUNC | 1, u(1)),
        86 => vfs::link(&node(CWD, &path(u(0))?, false)?, &find(CWD, &path(u(1))?, false)?).map(|_| 0),
        265 => {
            let p = path(u(1))?;
            let n = if p.is_empty() { file(u(0))?.node.clone().ok_or(ENOENT)? } else { node(u(0), &p, u(4) & 0x400 != 0)? };
            vfs::link(&n, &find(u(2), &path(u(3))?, false)?).map(|_| 0)
        }
        87 => vfs::unlink(&find(CWD, &path(u(0))?, false)?, false).map(|_| 0),
        263 => vfs::unlink(&find(u(0), &path(u(1))?, false)?, u(2) & 0x200 != 0).map(|_| 0),
        88 => vfs::symlink(&path(u(0))?, &find(CWD, &path(u(1))?, false)?).map(|_| 0),
        266 => vfs::symlink(&path(u(0))?, &find(u(1), &path(u(2))?, false)?).map(|_| 0),
        89 | 267 => {
            let (d, p, b, n) = if nr == 89 { (CWD, u(0), u(1), u(2)) } else { (u(0), u(1), u(2), u(3)) };
            let p = path(p)?;
            let node = if p.is_empty() && nr == 267 { file(d)?.node.clone().ok_or(ENOENT)? } else { node(d, &p, false)? };
            let l = node.readlink()?;
            let n = (n as usize).min(l.len());
            bytes(b, n as u32)?.copy_from_slice(&l[..n]);
            Ok(n as u64)
        }
        90 => chmod(CWD, u(0), u(1)),
        268 | 452 => chmod(u(0), u(1), u(2)),
        91 => {
            if let Some(n) = &file(u(0))?.node {
                n.mode.set(u(1) & 0o7777);
                crate::disk::changed();
            }
            Ok(0)
        }
        92 => chown(node(CWD, &path(u(0))?, true)?, u(1), u(2)),
        94 => chown(node(CWD, &path(u(0))?, false)?, u(1), u(2)),
        93 => file(u(0))?.node.clone().map_or(Ok(0), |n| chown(n, u(1), u(2))),
        260 => {
            let p = path(u(1))?;
            let n = if p.is_empty() { file(u(0))?.node.clone().ok_or(ENOENT)? } else { node(u(0), &p, u(4) & 0x100 == 0)? };
            chown(n, u(2), u(3))
        }
        95 => {
            let mut p = t.proc.borrow_mut();
            let old = p.umask;
            p.umask = u(0) & 0o777;
            Ok(old as u64)
        }
        96 => {
            if u(0) != 0 {
                put_timeval(u(0), wasi::now(0))?;
            }
            if u(1) != 0 {
                put(u(1), 0u64)?;
            }
            Ok(0)
        }
        97 => limits(u(0), 0, u(1)),
        160 => limits(u(0), u(1), 0),
        302 => limits(u(1), u(2), u(3)),
        98 => {
            bytes(u(1), 144)?.fill(0);
            put_timeval(u(1), clock(2))?;
            put(u(1) + 32, 65536u64)?;
            Ok(0)
        }
        99 => {
            bytes(u(0), 112)?.fill(0);
            put(u(0), (wasi::now(1) - kn.boot) / 1_000_000_000)?;
            put(u(0) + 32, 4u64 << 30)?;
            put(u(0) + 40, 3u64 << 30)?;
            put(u(0) + 80, kn.procs.len() as u16)?;
            put(u(0) + 104, 1u32)?;
            Ok(0)
        }
        100 => {
            let c = clock(2) / 10_000_000;
            if u(0) != 0 {
                put(u(0), [c, 0, 0, 0])?;
            }
            Ok((wasi::now(1) - kn.boot) / 10_000_000)
        }
        102 | 104 | 107 | 108 => Ok(0),
        105 | 106 | 113 | 114 | 116 | 117 | 119 | 122 | 123 | 126 => Ok(0),
        115 => Ok(0),
        118 | 120 => {
            for i in 0..3 {
                put(u(i), 0u32)?;
            }
            Ok(0)
        }
        109 => {
            let me = t.proc.borrow().pid;
            let pid = if u(0) == 0 { me } else { u(0) };
            let p = kn.process(pid).ok_or(ESRCH)?;
            if (a[1] as i32) < 0 {
                return Err(EINVAL);
            }
            p.borrow_mut().pgid = if u(1) == 0 { pid } else { u(1) };
            Ok(0)
        }
        110 => Ok(t.proc.borrow().ppid as u64),
        111 => Ok(t.proc.borrow().pgid as u64),
        112 => {
            let mut p = t.proc.borrow_mut();
            if p.pgid == p.pid && p.pid != 1 {
                return Err(EPERM);
            }
            p.pgid = p.pid;
            p.sid = p.pid;
            Ok(p.pid as u64)
        }
        121 | 124 => {
            let p = if u(0) == 0 { proc() } else { kn.process(u(0)).ok_or(ESRCH)? };
            let p = p.borrow();
            Ok(if nr == 121 { p.pgid } else { p.sid } as u64)
        }
        125 => {
            if u(1) != 0 {
                put(u(1), [!0u32, !0, 0, 0x1ff, 0x1ff, 0])?;
            }
            Ok(0)
        }
        127 => {
            put(u(0), t.pending | t.proc.borrow().pending)?;
            Ok(0)
        }
        128 => {
            // rt_sigtimedwait
            let set: u64 = get(u(0))?;
            let mut p = t.proc.borrow_mut();
            let got = (t.pending | p.pending) & set;
            if got != 0 {
                let s = got.trailing_zeros() + 1;
                t.pending &= !bit(s);
                p.pending &= !bit(s);
                if u(1) != 0 {
                    let i = p.info.remove(&s).unwrap_or_default();
                    bytes(u(1), 128)?.fill(0);
                    put(u(1), s)?;
                    put(u(1) + 8, i.code)?;
                    put(u(1) + 16, i.pid as u64)?;
                    put(u(1) + 24, i.value)?;
                }
                return Ok(s as u64);
            }
            drop(p);
            if t.expired() {
                return Err(EAGAIN);
            }
            let to = if u(2) != 0 { Some(timespec(u(2))?) } else { None };
            if to == Some(0) {
                return Err(EAGAIN);
            }
            wait_until(Wait::Pending(set), to, None)
        }
        130 => {
            if t.old_mask.is_none() {
                t.old_mask = Some(t.mask);
            }
            t.mask = get(u(0))?;
            wait(Wait::Signal, None)
        }
        131 => {
            if u(1) != 0 {
                put(u(1), [t.alt.0 as u64, t.alt.2 as u64, t.alt.1 as u64])?;
            }
            if u(0) != 0 {
                let [sp, fl, sz]: [u64; 3] = get(u(0))?;
                t.alt = if fl & 2 != 0 { (0, 0, 2) } else { (sp as u32, sz as u32, 0) };
            }
            Ok(0)
        }
        132 | 235 => {
            let n = node(CWD, &path(u(0))?, true)?;
            if nr == 235 {
                return utimes(&n, u(1), false);
            }
            Ok(0)
        }
        280 => {
            let n = if u(1) == 0 { file(u(0))?.node.clone().ok_or(EBADF)? } else { node(u(0), &path(u(1))?, u(3) & 0x100 == 0)? };
            utimes(&n, u(2), true)
        }
        133 | 259 => {
            let (d, p, m) = if nr == 133 { (CWD, u(0), u(1)) } else { (u(0), u(1), u(2)) };
            let f = find(d, &path(p)?, false)?;
            if f.node.is_some() {
                return Err(EEXIST);
            }
            let n = match m & 0o170000 {
                S_IFIFO => vfs::inode(Kind::Fifo(Pipe::new()), m & 0o777),
                0 | S_IFREG => vfs::new_file(),
                _ => return Err(EPERM),
            };
            f.dir.insert(&f.name, n)?;
            Ok(0)
        }
        135 => Ok(0),
        137 => {
            node(CWD, &path(u(0))?, true)?;
            statfs(u(1))
        }
        138 => {
            file(u(0))?;
            statfs(u(1))
        }
        140 | 141 => Ok(if nr == 140 { 20 } else { 0 }),
        142..=145 => Ok(0),
        146 => Ok(99),
        147 => Ok(1),
        149..=152 | 325 => Ok(0),
        157 => match u(0) {
            15 => {
                t.proc.borrow_mut().comm = string(u(1))?.into_iter().take(15).collect();
                Ok(0)
            }
            16 => {
                let mut c = t.proc.borrow().comm.clone();
                c.resize(16, 0);
                bytes(u(1), 16)?.copy_from_slice(&c);
                Ok(0)
            }
            3 => Ok(1),
            1 | 4 | 38 | 36 => Ok(0),
            39 => Ok(0),
            23 | 24 => Ok(0),
            _ => Err(EINVAL),
        },
        158 => match u(0) {
            0x1002 => {
                cpu().fs = u(1);
                Ok(0)
            }
            0x1001 => {
                cpu().gs = u(1);
                Ok(0)
            }
            0x1003 => put(u(1), cpu().fs as u64).map(|_| 0),
            0x1004 => put(u(1), cpu().gs as u64).map(|_| 0),
            _ => Err(EINVAL),
        },
        161 => Ok(0),
        170 => Err(EPERM),
        186 => Ok(t.tid as u64),
        187 | 221 | 251 | 252 => Ok(0),
        188..=199 => Err(if (191..=193).contains(&nr) { ENODATA } else { EOPNOTSUPP }),
        201 => {
            let s = wasi::now(0) / 1_000_000_000;
            if u(0) != 0 {
                put(u(0), s)?;
            }
            Ok(s)
        }
        202 => futex(u(0), u(1), u(2), a[3], u(4), u(5)),
        203 => Ok(0),
        204 => {
            if u(1) < 8 {
                return Err(EINVAL);
            }
            put(u(2), 1u64)?;
            Ok(8)
        }
        213 | 291 => anon(Io::Epoll(Default::default()), 0, nr == 291 && u(0) & O_CLOEXEC != 0),
        233 => epoll_ctl(u(0), u(1), u(2), u(3)),
        232 | 281 => {
            let to = if (a[3] as i32) < 0 { None } else { Some(a[3] as u32 as u64 * 1_000_000) };
            with_mask(if nr == 281 { u(4) } else { 0 }, || epoll_wait(u(0), u(1), u(2), to))
        }
        441 => {
            let to = if u(3) != 0 { Some(timespec(u(3))?) } else { None };
            with_mask(u(4), || epoll_wait(u(0), u(1), u(2), to))
        }
        218 => {
            t.clear_tid = u(0);
            Ok(t.tid as u64)
        }
        228 => put_timespec(u(1), clock(u(0))).map(|_| 0),
        229 => {
            if u(1) != 0 {
                put_timespec(u(1), 1)?;
            }
            Ok(0)
        }
        257 => open(u(0), u(1), u(2), u(3)),
        261 => {
            let n = if u(1) == 0 { file(u(0))?.node.clone().ok_or(EBADF)? } else { node(u(0), &path(u(1))?, true)? };
            utimes(&n, u(2), false)
        }
        262 => stat_at(u(0), u(1), u(2), u(3)),
        269 | 439 => {
            if nr == 439 && u(3) & 0x1000 != 0 && string(u(1))?.is_empty() {
                return Ok(0);
            }
            access(u(0), u(1), u(2))
        }
        270 => {
            let to = if u(4) != 0 { Some(timespec(u(4))?) } else { None };
            let m = if u(5) != 0 { get::<u64>(u(5))? as u32 } else { 0 };
            with_mask(m, || select(u(0), [u(1), u(2), u(3)], to))
        }
        271 => {
            let to = if u(2) != 0 { Some(timespec(u(2))?) } else { None };
            with_mask(u(3), || poll(u(0), u(1), to))
        }
        273 => {
            t.robust = u(0);
            Ok(0)
        }
        274 => Err(ENOSYS),
        282 | 289 => {
            let set: u64 = get(u(1))?;
            let set = set & !(bit(SIGKILL) | bit(SIGSTOP));
            if u(0) != u32::MAX {
                let f = file(u(0))?;
                let Io::Signals(s, _) = &f.io else { return Err(EINVAL) };
                s.set(set);
                return Ok(u(0) as u64);
            }
            let flags = if nr == 289 { u(3) } else { 0 };
            anon(Io::Signals(Cell::new(set), Rc::downgrade(&t.proc)), flags, flags & O_CLOEXEC != 0)
        }
        283 => anon(Io::Timer(Rc::new(Timer { realtime: Cell::new(u(0) == 0), ..Timer::default() })), u(1), u(1) & O_CLOEXEC != 0),
        286 | 287 => {
            let f = file(u(0))?;
            let Io::Timer(tm) = &f.io else { return Err(EINVAL) };
            let out = if nr == 286 { u(3) } else { u(1) };
            if out != 0 {
                put_timespec(out, tm.every.get())?;
                put_timespec(out + 16, if tm.at.get() == 0 { 0 } else { tm.at.get().saturating_sub(wasi::now(1)).max(1) })?;
            }
            if nr == 286 {
                let (every, first) = (timespec(u(2))?, timespec(u(2) + 16)?);
                tm.every.set(every);
                tm.at.set(if first == 0 {
                    0
                } else if u(1) & 1 == 0 {
                    wasi::now(1) + first
                } else if tm.realtime.get() {
                    (wasi::now(1) + first).saturating_sub(wasi::now(0)).max(1)
                } else {
                    first
                });
            }
            Ok(0)
        }
        284 | 290 => {
            let fl = if nr == 290 { u(1) } else { 0 };
            anon(Io::Event(Rc::new(Cell::new(u(0) as u64)), fl & 1 != 0), fl, fl & O_CLOEXEC != 0)
        }
        299 => Err(ENOSYS),
        307 => {
            // sendmmsg
            for i in 0..u(2) {
                let m = u(1) + 64 * i;
                match sendmsg(u(0), m, u(3)) {
                    Ok(n) => put(m + 56, n as u32)?,
                    Err(e) if i == 0 => return Err(e),
                    Err(_) => return Ok(i as u64),
                }
            }
            Ok(u(2) as u64)
        }
        317 => Err(EINVAL),
        318 => {
            wasi::random(bytes(u(0), u(1))?);
            Ok(a[1])
        }
        319 => {
            let f = File::new(Some(vfs::new_file()), Io::Node, 2, [b"/memfd:", &string(u(0))?[..]].concat());
            install(f, u(1) & 1 != 0, 0)
        }
        326 => {
            // copy_file_range
            let (i, o) = (file(u(0))?, file(u(2))?);
            let pi = if u(1) != 0 { Some(get::<u64>(u(1))?) } else { None };
            let po = if u(3) != 0 { Some(get::<u64>(u(3))?) } else { None };
            let mut b = vec![0u8; u(4).min(32768) as usize];
            let n = i.read(pi, b.as_mut_ptr() as u32, b.len() as u32)?;
            let w = o.write(po, &b[..n as usize])? as u64;
            if let Some(p) = pi {
                put(u(1), p + w)?;
            }
            if let Some(p) = po {
                put(u(3), p + w)?;
            }
            Ok(w)
        }
        332 => statx(u(0), u(1), u(2), u(4)),
        436 => {
            let p = proc();
            let p = p.borrow();
            let mut v = p.files.borrow_mut();
            let end = (u(1) as usize).saturating_add(1).min(v.len());
            let mut gone = vec![];
            for i in (u(0) as usize).min(end)..end {
                if u(2) & 4 != 0 {
                    if let Some(x) = &mut v[i] {
                        x.1 = true;
                    }
                } else {
                    gone.push(v[i].take());
                }
            }
            drop(v);
            drop(gone);
            Ok(0)
        }
        // Callers have a fallback for these.
        334 | 435 | 424..=434 | 437 | 438 | 440 | 442..=451 | 253..=255 | 294 | 206..=212 | 175 | 176 | 101 | 321 | 298 => Err(ENOSYS),
        _ => {
            if kn.trace {
                crate::say(&format!("[unknown system call {nr}]\n"));
            }
            Err(ENOSYS)
        }
    }
}

fn task_clone(flags: u64, stack: u64, ptid: u32, ctid: u32, tls: u64) -> Res<u64> {
    crate::task::clone(flags, stack, ptid, ctid, tls)
}
