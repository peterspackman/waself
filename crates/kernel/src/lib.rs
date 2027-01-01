//! A small Linux, compiled to WebAssembly and linked with translated programs.

#![allow(static_mut_refs)]

mod away;
mod code;
mod cpu;
mod disk;
mod exec;
mod exotic;
mod fp;
mod mm;
mod net;
mod sys;
mod task;
mod tty;
mod vfs;
mod wasi;
mod wide;
mod x87;

use cpu::*;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};
use sys::*;
use task::*;
use vfs::*;

#[repr(C)]
pub struct Glue {
    /// Table slot of `(dst, offset, length)`, which copies from the packed files.
    copy: u32,
    /// Table slot of `(pc, stack budget) -> pc`, which runs translated code.
    enter: u32,
    manifest: u32,
    manifest_len: u32,
    /// Table slot of the entry that calls `miss`.
    pub missed: u32,
}
#[no_mangle]
pub static mut GLUE: Glue = Glue { copy: 0, enter: 0, manifest: 0, manifest_len: 0, missed: 0 };

pub fn rom(dst: u32, off: u32, len: u32) {
    if len > 0 {
        let f: extern "C" fn(u32, u32, u32) = unsafe { std::mem::transmute(std::ptr::read_volatile(&raw const GLUE.copy) as usize) };
        f(dst, off, len)
    }
}

pub struct SmallMap<K, V>(Vec<(K, V)>);

impl<K, V> Default for SmallMap<K, V> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<K: Ord, V> SmallMap<K, V> {
    pub const fn new() -> Self {
        Self(Vec::new())
    }
    pub fn from_sorted(v: Vec<(K, V)>) -> Self {
        Self(v)
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
    pub fn contains_key(&self, k: &K) -> bool {
        self.0.binary_search_by(|(x, _)| x.cmp(k)).is_ok()
    }
    pub fn get(&self, k: &K) -> Option<&V> {
        let i = self.0.binary_search_by(|(x, _)| x.cmp(k)).ok()?;
        Some(&self.0[i].1)
    }
    pub fn get_mut(&mut self, k: &K) -> Option<&mut V> {
        let i = self.0.binary_search_by(|(x, _)| x.cmp(k)).ok()?;
        Some(&mut self.0[i].1)
    }
    pub fn insert(&mut self, k: K, v: V) -> Option<V> {
        match self.0.binary_search_by(|(x, _)| x.cmp(&k)) {
            Ok(i) => Some(std::mem::replace(&mut self.0[i].1, v)),
            Err(i) => {
                self.0.insert(i, (k, v));
                None
            }
        }
    }
    pub fn remove(&mut self, k: &K) -> Option<V> {
        let i = self.0.binary_search_by(|(x, _)| x.cmp(k)).ok()?;
        Some(self.0.remove(i).1)
    }
    pub fn retain(&mut self, mut f: impl FnMut(&K, &mut V) -> bool) {
        self.0.retain_mut(|(k, v)| f(k, v));
    }
    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.0.iter().map(|(k, v)| (k, v))
    }
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&K, &mut V)> {
        self.0.iter_mut().map(|(k, v)| (&*k, v))
    }
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.0.iter().map(|(_, v)| v)
    }
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.0.iter_mut().map(|(_, v)| v)
    }
    pub fn get_or_insert_with(&mut self, k: K, f: impl FnOnce() -> V) -> &mut V {
        match self.0.binary_search_by(|(x, _)| x.cmp(&k)) {
            Ok(i) => &mut self.0[i].1,
            Err(i) => {
                self.0.insert(i, (k, f()));
                &mut self.0[i].1
            }
        }
    }
}

pub struct Kernel {
    pub root: Node,
    pub procsys: Node,
    pub mounts: Vec<(u32, Vec<u8>)>,
    pub mem: mm::Memory,
    pub nowhere: mm::MmRef,
    pub tasks: Vec<Box<Task>>,
    pub procs: Vec<ProcRef>,
    current: *mut Task,
    pub late: Vec<code::Late>,
    pub missing: Option<u32>,
    pub events: std::collections::VecDeque<u8>,
    pub program: Option<(vfs::Node, u32)>,
    pub net: net::Net,
    /// The host keeps memory for us: see `away`.
    pub stores: bool,
    /// Host input that isn't a terminal.
    pub typed: Option<(Rc<vfs::File>, Rc<vfs::Pipe>)>,
    /// This machine runs a single program: see `disk`.
    pub apart: bool,
    pub trip: Option<disk::Trip>,
    /// Cache for `getcwd`: where directories were found, by inode.
    pub paths: SmallMap<u64, Vec<u8>>,
    pub tty: tty::Tty,
    pub ptys: SmallMap<u32, std::rc::Weak<tty::Pty>>,
    /// Ptys whose master is gone, with the process group to signal.
    pub hung: Vec<(u32, u32)>,
    /// Driven by callbacks (page or script) instead of `_start`.
    pub hosted: bool,
    /// Working directory of the first program.
    pub home: Vec<u8>,
    pub trace: bool,
    pub boot: u64,
    pub slice: u64,
    pub next_pid: u32,
    pub vforks: Vec<u32>,
    pub exited: Option<u32>,
    /// Yield soon.
    pub hurry: bool,
    pub sockets: Vec<(Vec<u8>, Weak<Socket>)>,
    pub port: u16,
    turn: usize,
    wake: Option<u64>,
}

static mut K: Option<Kernel> = None;
pub fn k() -> &'static mut Kernel {
    unsafe { K.as_mut().unwrap() }
}

impl Kernel {
    pub fn cur(&self) -> &'static mut Task {
        unsafe { &mut *self.current }
    }
    pub fn process(&self, pid: u32) -> Option<ProcRef> {
        self.procs.iter().find(|p| p.try_borrow().map_or(self.cur().tid == pid, |p| p.pid == pid)).cloned()
    }
    pub fn state_of(&self, pid: u32) -> char {
        match self.tasks.iter().find(|t| t.tid == pid).map(|t| t.state) {
            Some(State::Ready) => 'R',
            Some(State::Blocked) => 'S',
            Some(State::Stopped) => 'T',
            _ => 'Z',
        }
    }
}

/// A message from the kernel itself.
pub fn say(s: &str) {
    let _ = wasi::write_all(2, s.as_bytes());
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn u32(&mut self) -> u32 {
        let (a, b) = self.0.split_at(4);
        self.0 = b;
        u32::from_le_bytes(a.try_into().unwrap())
    }
    fn u64(&mut self) -> u64 {
        self.u32() as u64 | (self.u32() as u64) << 32
    }
    fn bytes(&mut self) -> &'a [u8] {
        let n = self.u32() as usize;
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        a
    }
    fn list(&mut self) -> Vec<Vec<u8>> {
        (0..self.u32()).map(|_| self.bytes().to_vec()).collect()
    }
}

fn boot(hosted: bool) {
    std::panic::set_hook(Box::new(|i| say(&format!("waself: internal error: {i}\n"))));
    let g = unsafe { &*std::ptr::addr_of!(GLUE) };
    let mut m = vec![0u8; g.manifest_len as usize];
    // Grow memory past the programs' fixed addresses before the first allocation. `manifest` is read
    // below.
    rom(m.as_mut_ptr() as u32, g.manifest, g.manifest_len);
    let mut r = Reader(&m);
    let base = r.u32();
    let features = r.u32();
    unsafe { FEATURES = features };
    code::forget();

    let dummy = Rc::new(RefCell::new(mm::Mm::empty()));
    let root = new_dir();
    let kernel = Kernel {
        root,
        procsys: new_dir(),
        mounts: vec![],
        mem: mm::Memory::new(base),
        nowhere: dummy,
        tasks: vec![],
        procs: vec![],
        current: std::ptr::null_mut(),
        late: vec![],
        missing: None,
        events: Default::default(),
        program: None,
        net: Default::default(),
        stores: false,
        typed: None,
        apart: false,
        trip: None,
        paths: Default::default(),
        tty: tty::Tty::new(),
        ptys: Default::default(),
        hung: vec![],
        hosted,
        home: vec![],
        trace: features & 2 != 0,
        boot: wasi::now(1),
        slice: wasi::now(1),
        next_pid: 1,
        vforks: vec![],
        exited: None,
        hurry: false,
        sockets: vec![],
        port: 40000,
        turn: 0,
        wake: None,
    };
    unsafe { K = Some(kernel) };
    let k = k();

    for d in ["/dev", "/proc", "/tmp", "/root", "/etc", "/dev/shm", "/dev/pts", "/var/tmp"] {
        vfs::place(d.as_bytes(), new_dir());
    }
    let _ = vfs::lookup(&k.root, b"/tmp", true).map(|t| t.mode.set(0o1777));
    vfs::place(b"/proc", inode(Kind::Proc(Proc::Root), 0o555));
    let dev = vfs::lookup(&k.root, b"/dev", true).unwrap();
    for (n, d) in [("null", Dev::Null), ("zero", Dev::Zero), ("full", Dev::Full), ("random", Dev::Random), ("urandom", Dev::Random), ("tty", Dev::Tty), ("pts/0", Dev::Tty), ("ptmx", Dev::Ptmx), ("display", Dev::Display)] {
        vfs::place(format!("/dev/{n}").as_bytes(), inode(Kind::Dev(d), 0o666));
    }
    for (n, t) in [("fd", "/proc/self/fd"), ("stdin", "/proc/self/fd/0"), ("stdout", "/proc/self/fd/1"), ("stderr", "/proc/self/fd/2")] {
        let _ = dev.insert(n.as_bytes(), inode(Kind::Link(t.into()), 0o777));
    }
    for (p, t) in [
        ("sys/kernel/ngroups_max", "65536\n"),
        ("sys/kernel/pid_max", "32768\n"),
        ("sys/kernel/osrelease", "6.1.0-waself\n"),
        ("sys/kernel/random/boot_id", "00000000-0000-4000-8000-000000000000\n"),
        ("sys/vm/overcommit_memory", "0\n"),
        ("sys/vm/max_map_count", "65530\n"),
        ("sys/fs/pipe-max-size", "1048576\n"),
        ("sys/net/core/somaxconn", "4096\n"),
    ] {
        let mut d = k.procsys.clone();
        let parts: Vec<&str> = p.split('/').collect();
        for q in &parts[..parts.len() - 1] {
            let n = d.child(q.as_bytes()).unwrap_or_else(|_| {
                let n = new_dir();
                let _ = d.insert(q.as_bytes(), n.clone());
                n
            });
            d = n;
        }
        let _ = d.insert(parts[parts.len() - 1].as_bytes(), inode(Kind::File(RefCell::new(Data::Ram(t.into()))), 0o444));
    }
    for _ in 0..r.u32() {
        let path = r.bytes().to_vec();
        let (kind, mode) = (r.u32(), r.u32());
        let mtime = r.u32();
        let n = match kind {
            0 | 3 | 5 => {
                let (off, len) = (r.u32(), r.u32());
                inode(Kind::File(RefCell::new(Data::Rom { off, len })), mode)
            }
            1 => inode(Kind::Dir(Default::default()), mode),
            // Held or known by the host.
            4 | 6 => {
                let (id, len) = (r.u32(), r.u32());
                inode(Kind::File(RefCell::new(Data::Away(crate::away::Away::new(crate::away::held(id), 0, len)))), mode)
            }
            _ => inode(Kind::Link(r.bytes().to_vec()), 0o777),
        };
        n.mtime.set(mtime as u64 * 1_000_000_000);
        if kind == 3 || kind >= 5 {
            let (lo, bias, entry, table) = (r.u32(), r.u32(), r.u32(), r.u32());
            let list = (r.u32(), r.u32());
            let im = code::Image { path: path.clone(), lo, bias, entry, table, list, index: OnceCell::new(), layout: OnceCell::new(), late: Default::default(), open: Cell::new(if kind >= 5 { code::PARTIAL } else { 0 }) };
            n.images.borrow_mut().push(Rc::new(im));
            if bias != 0 {
                let (lo, hi) = exec::info(&n, bias).0;
                k.mem.homes.insert(lo, hi);
            }
        }
        vfs::place(&path, n);
    }
    let program = r.bytes().to_vec();
    let mut args = r.list();
    let mut env = r.list();
    let mut cwd = r.bytes().to_vec();

    let given = wasi::args();
    let replace = r.u32() != 0;
    if given.len() > 1 || args.is_empty() {
        if replace {
            args.truncate(1);
        }
        if args.is_empty() {
            args.push(program.clone());
        }
        args.extend(given.into_iter().skip(1));
    }
    for e in wasi::environ() {
        let name = |e: &[u8]| e.split(|&c| c == b'=').next().unwrap().to_vec();
        if e == b"WASELF_TRACE=1" {
            k.trace = true;
        }
        env.retain(|x| name(x) != name(&e));
        env.push(e);
    }
    for (fd, n) in wasi::preopens() {
        let n = match &n[..] {
            b"." | b"" => b"/host".to_vec(),
            b"/" => b"/host".to_vec(),
            n if n.starts_with(b"/") => n.to_vec(),
            n => [b"/host/", n].concat(),
        };
        if n == b"/host" {
            cwd = n.clone();
        }
        vfs::place(&n, vfs::mount(fd));
        k.mounts.push((fd, n));
    }

    let interactive = hosted || (wasi::is_tty(0) && wasi::is_tty(1));
    k.tty.on = interactive;
    let std = |fd: u32| {
        if hosted && k.tty.on || !hosted && wasi::is_tty(fd) {
            File::new(vfs::lookup(&k.root, b"/dev/tty", true).ok(), Io::Tty, 2, b"/dev/pts/0".to_vec())
        } else {
            File::new(None, Io::Stream(fd), if fd == 0 { 0 } else { 1 }, vec![])
        }
    };
    let files: Files = (0..3).map(|fd| Some((std(fd), false))).collect();
    let mut limits = [(!0, !0); 16];
    limits[3] = (8 << 20, !0);
    limits[4] = (0, !0);
    limits[7] = (1024, 4096);
    k.home = cwd.clone();
    let cwd = vfs::lookup(&k.root, &cwd, true).unwrap_or(k.root.clone());
    let p = Process {
        pid: 1,
        ppid: 0,
        pgid: 1,
        sid: 1,
        mm: k.nowhere.clone(),
        files: Rc::new(RefCell::new(files)),
        cwd: cwd.clone(),
        umask: 0o022,
        actions: Rc::new(RefCell::new([Action::default(); 65])),
        pending: 0,
        info: SmallMap::new(),
        exe: vec![],
        args: vec![],
        comm: vec![],
        threads: 1,
        status: None,
        news: None,
        stopped: false,
        started: k.boot,
        cpu: 0,
        alarm: (0, 0),
        timers: Default::default(),
        limits,
    };
    let proc = Rc::new(RefCell::new(p));
    k.procs.push(proc.clone());
    k.tasks.push(Box::new(Task {
        tid: 1,
        proc: proc.clone(),
        cpu: Cpu::new(),
        mask: 0,
        old_mask: None,
        pending: 0,
        state: State::Ready,
        wait: Wait::None,
        deadline: None,
        until: None,
        progress: 0,
        clear_tid: 0,
        set_tid: 0,
        alt: (0, 0, 2),
        fifo: None,
        robust: 0,
    }));
    k.current = &mut *k.tasks[0];
    match exec::prepare(&cwd, &program, args, &env) {
        Ok(n) => {
            k.tasks[0].cpu = exec::registers(&n);
            let mut p = proc.borrow_mut();
            p.comm = n.exe.rsplit(|&c| c == b'/').next().unwrap_or(b"").iter().take(15).copied().collect();
            p.exe = n.exe;
            p.args = n.args;
            p.mm = n.mm;
        }
        Err(e) => {
            say(&format!("waself: cannot start {}: error {e}\n", String::from_utf8_lossy(&program)));
            k.exited = Some(127 << 8);
        }
    }
}


/// Why `run` returned.
const AGAIN: u32 = 0;
const IDLE: u32 = 1;
const EXITED: u32 = 2;
const MISSING: u32 = 3;
const AWAY: u32 = 4;

/// Wasm stack budget for translated code, by its own estimate.
static mut STACK: i32 = 300_000;

const SLICE: u64 = 8_000_000;

#[no_mangle]
pub extern "C" fn tick() -> u32 {
    // Reading the clock is slow: aim for about four times per slice.
    static mut STEP: i32 = 256;
    static mut LAST: u64 = 0;
    let k = k();
    if unsafe { FEATURES } & 4 != 0 {
        // Stress mode: interrupt nearly always, now and then after a longer run.
        static mut SEED: u32 = 1;
        unsafe {
            SEED = SEED.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let r = SEED >> 16;
            FUEL = if r % 4 != 0 { 2 } else { 2 + (r >> 2) as i32 % 60 };
        }
        return 1;
    }
    let now = wasi::now(1);
    unsafe {
        let gone = now - LAST;
        LAST = now;
        if gone < SLICE / 8 {
            STEP = (STEP * 2).min(1 << 16);
        } else if gone > SLICE / 2 {
            STEP = (STEP / 4).max(16);
        }
        FUEL = STEP;
    }
    if now < k.wake.unwrap_or(!0) && now - k.slice < SLICE {
        return 0;
    }
    // Yield even without other tasks: re-entering lets a long loop switch to optimised code, as V8 has
    // no OSR for wasm.
    1
}

/// Ends a system call: stores the result, returns where to continue.
fn finish(r: Res<u64>) -> u32 {
    let k = k();
    let t = k.cur();
    let c = cpu();
    let v = match r {
        Err(BLOCK) => {
            t.state = State::Blocked;
            return 1;
        }
        Err(NORETURN) => return 1,
        Ok(v) => v,
        Err(e) => -(e as i64) as u64,
    };
    if k.trace {
        say(&format!(" = {:#x}\n", v));
    }
    c.gpr[RAX] = v;
    c.gpr[RCX] = c.pc as u64;
    c.gpr[11] = 0x202;
    t.deadline = None;
    t.until = None;
    t.wait = Wait::None;
    t.progress = 0;
    t.state = State::Ready;
    if k.hurry || t.signalled() || k.exited.is_some() {
        k.hurry = false;
        return 1;
    }
    c.pc
}

fn call_current() -> Res<u64> {
    let g = &cpu().gpr;
    let a = [g[RDI], g[RSI], g[RDX], g[10], g[8], g[9]];
    if k().trace {
        say(&format!("[{}] {}({:#x}, {:#x}, {:#x}, {:#x}, {:#x}, {:#x})", k().cur().tid, g[RAX], a[0], a[1], a[2], a[3], a[4], a[5]));
    }
    sys::call(g[RAX], a)
}

#[no_mangle]
pub extern "C" fn syscall(ret: u32) -> u32 {
    cpu().pc = ret;
    finish(call_current())
}

/// A faulting instruction. For accesses near address 0, `sig` also has the address.
#[no_mangle]
pub extern "C" fn trap(sig: u32, pc: u32) -> u32 {
    cpu().pc = pc;
    let t = k().cur();
    let (sig, code, value) = if sig & 0xff == 11 { (11, 1, (sig as i32 >> 8) as u64) } else { (sig, 128, pc as u64) };
    if sig == 11 {
        // Forced signal: kills the process unless a handler can run now.
        let a = t.proc.borrow().actions.clone();
        let h = &mut a.borrow_mut()[11];
        if h.handler == 1 || t.mask & bit(11) != 0 {
            h.handler = 0;
        }
    }
    signal(&t.proc.clone(), Some(t.tid), sig, Info { code, pid: 0, value });
    t.mask &= !bit(sig);
    1
}

#[no_mangle]
pub extern "C" fn unsupported(pc: u32) {
    let b: Vec<String> = unsafe { bytes_mut(pc, 12) }.iter().map(|b| format!("{b:02x}")).collect();
    say(&format!("waself: instruction at {pc:#x} is not supported: {}\n", b.join(" ")));
    core::arch::wasm32::unreachable()
}

/// Switches to a task: its registers and memory are in place afterwards.
fn resume(i: usize) {
    let k = k();
    let t: *mut Task = &mut *k.tasks[i];
    k.current = t;
    let t = k.cur();
    *cpu() = t.cpu;
    let mm = t.proc.borrow().mm.clone();
    k.mem.switch(&mm);
    if t.set_tid != 0 {
        let _ = put(t.set_tid, t.tid);
        t.set_tid = 0;
    }
}

fn leave() {
    let t = k().cur();
    t.cpu = *cpu();
    if let Ok(p) = t.proc.try_borrow() {
        if let Ok(mut m) = p.mm.try_borrow_mut() {
            m.sp = if p.threads == 1 { t.cpu.gpr[RSP] as u32 } else { 0 };
        };
    };
}

fn alarms(now: u64) -> Option<u64> {
    let kn = k();
    if !kn.procs.iter().any(|p| {
        let p = p.borrow();
        p.alarm.0 != 0 || !p.timers.is_empty()
    }) {
        return None;
    }
    let mut next = None;
    for p in kn.procs.clone() {
        let mut due = vec![];
        for (&id, t) in p.borrow_mut().timers.iter_mut().filter(|t| t.1.at != 0) {
            if now >= t.at {
                due.push((id, *t));
                t.at = if t.every > 0 { now + t.every } else { 0 };
            }
            if t.at != 0 {
                next = next.into_iter().chain([t.at]).min();
            }
        }
        for (id, t) in due {
            signal(&p, t.tid, t.sig, Info { code: -2, pid: id, value: t.value });
            next = Some(now);
        }
        let (at, every) = p.borrow().alarm;
        if at == 0 {
            continue;
        }
        if now >= at {
            p.borrow_mut().alarm = if every > 0 { (now + every, every) } else { (0, 0) };
            signal(&p, None, SIGALRM, Info::default());
            next = Some(now);
        } else {
            next = next.into_iter().chain([at]).min();
        }
    }
    next
}

fn enter(pc: u32) -> u32 {
    let f: extern "C" fn(u32, i32) -> u32 = unsafe { std::mem::transmute(std::ptr::read_volatile(&raw const GLUE.enter) as usize) };
    f(pc, unsafe { STACK })
}

fn schedule() -> u32 {
    let k = k();
    let start = wasi::now(1);
    let mut now = start;
    loop {
        if k.exited.is_some() {
            return EXITED;
        }
        k.tasks.retain(|t| t.state != State::Dead);
        tty::hang_up();
        k.wake = alarms(now);
        if k.hosted && now - start > SLICE {
            return AGAIN;
        }
        let n = k.tasks.len();
        let mut next = None;
        for j in 1..=n {
            let i = (k.turn + j) % n;
            let t = &mut k.tasks[i];
            let vfork = matches!(t.wait, Wait::Vfork(_));
            if t.state == State::Ready || t.state == State::Blocked && (t.over(now) || !vfork && t.signalled()) || t.state == State::Stopped && t.pending_kill() {
                next = Some(i);
                break;
            }
        }
        for t in &k.tasks {
            if t.state == State::Blocked {
                k.wake = k.wake.into_iter().chain(t.deadline).min();
            }
        }
        let Some(i) = next else { return IDLE };
        k.turn = i;
        resume(i);
        let t = k.cur();
        k.slice = now;
        k.hurry = false;
        if t.state == State::Blocked {
            if let Wait::Vfork(id) = t.wait {
                finish(Ok(id as u64));
            } else if t.over(now) {
                let r = call_current();
                finish(r);
            }
        }
        if t.state == State::Dead || !deliver() {
            if t.state != State::Dead {
                leave();
            }
            now = wasi::now(1);
            continue;
        }
        let mut pc = cpu().pc;
        loop {
            pc = enter(pc);
            if pc == 1 {
                break;
            }
        }
        let t = k.cur();
        now = wasi::now(1);
        let used = now - k.slice;
        if let Ok(mut p) = t.proc.try_borrow_mut() {
            p.cpu += used;
        }
        if t.state != State::Dead {
            leave();
        }
        if let Some(pc) = k.missing {
            t.cpu.pc = pc;
            return MISSING;
        }
        if k.trip.is_some() {
            return AWAY;
        }
    }
}


/// For callback hosts: boots without running.
#[no_mangle]
pub extern "C" fn init(tty: u32, stack: i32) {
    unsafe { STACK = stack };
    boot_as(true);
    let k = k();
    k.tty.on = tty != 0;
    if tty == 0 {
        // stdin and stdout aren't terminals.
        let p = vfs::Pipe::new();
        let of = |io, flags| Some((File::new(None, io, flags, vec![]), false));
        k.typed = Some((of(Io::PipeW(p.clone()), 1).unwrap().0, p.clone()));
        let first = k.cur().proc.clone();
        let first = first.borrow();
        let mut files = first.files.borrow_mut();
        (files[0], files[1], files[2]) = (of(Io::PipeR(p), 0), of(Io::Stream(1), 1), of(Io::Stream(2), 1));
    }
}

fn boot_as(hosted: bool) {
    unsafe {
        // See `boot`: reserve the programs' addresses first.
        let g = &*std::ptr::addr_of!(GLUE);
        let f: extern "C" fn(u32, u32, u32) = std::mem::transmute(std::ptr::read_volatile(&g.copy) as usize);
        let mut b = [0u8; 4];
        f(b.as_mut_ptr() as u32, g.manifest, 4);
        mm::begin(u32::from_le_bytes(b));
    }
    boot(hosted)
}

/// Runs for a while. Returns why it stopped.
#[no_mangle]
pub extern "C" fn run() -> u32 {
    schedule()
}
/// Between calls of `run`, memory is the whole state, but for code that came at run time: before it is
/// copied. The copy is for an instance of the same module.
#[no_mangle]
pub extern "C" fn freeze() {
    code::only_built();
    k().mem.scrub();
    mm::scrub_kernel();
    wasi::stop_clock();
}
/// Which parts of the packed files the copy can still ask for: pairs of offset and length.
#[no_mangle]
pub unsafe extern "C" fn packed(out: *mut u32) {
    let mut v = vec![];
    code::every_node(&mut |n| {
        if let vfs::Kind::File(d) = &n.kind {
            // Programs and libraries that are loaded and translated as a whole aren't read again.
            let whole = n.images.borrow().iter().any(|i| i.open.get() == 0);
            if let (vfs::Data::Rom { off, len }, false) = (&*d.borrow(), whole) {
                v.push((*off, *len));
            }
        }
        v.extend(n.images.borrow().iter().map(|i| i.list));
    });
    v.sort();
    v.dedup();
    hand(v.iter().flat_map(|x| [x.0.to_le_bytes(), x.1.to_le_bytes()]).flatten().collect(), out);
}
/// Once the copy is in place, instead of `init`.
#[no_mangle]
pub extern "C" fn thaw() {
    wasi::start_clock();
}
/// What the program was converted with: see `Bundle::features`.
#[no_mangle]
pub extern "C" fn features() -> u32 {
    unsafe { FEATURES }
}
#[no_mangle]
pub extern "C" fn exit_status() -> u32 {
    let s = k().exited.unwrap_or(0);
    if s & 0x7f != 0 {
        128 + (s & 0x7f)
    } else {
        s >> 8 & 255
    }
}
/// Milliseconds until the next timer, or -1.
#[no_mangle]
pub extern "C" fn wake_in() -> f64 {
    k().wake.map_or(-1.0, |w| w.saturating_sub(wasi::now(1)) as f64 / 1e6)
}
#[no_mangle]
pub extern "C" fn alloc(n: u32) -> *mut u8 {
    Box::leak(vec![0u8; n as usize].into_boxed_slice()).as_mut_ptr()
}
#[no_mangle]
pub unsafe extern "C" fn free(p: *mut u8, n: u32) {
    drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, n as usize)));
}
unsafe fn from_home(p: *const u8, n: u32) -> Vec<u8> {
    let p = std::slice::from_raw_parts(p, n as usize);
    if p.first() == Some(&b'/') { p.to_vec() } else { [&k().home[..], b"/", p].concat() }
}
/// Sampled pointer calls: see `code::note`.
#[no_mangle]
pub unsafe extern "C" fn noted(out: *mut u32) {
    hand(code::notes().into_iter().flat_map(u32::to_le_bytes).collect(), out);
}
unsafe fn taken(p: *mut u8, n: u32) -> Vec<u8> {
    Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, n as usize)).into_vec()
}
/// Hands bytes to the host, which frees them.
unsafe fn hand(v: Vec<u8>, out: *mut u32) {
    *out.add(1) = v.len() as u32;
    *out = Box::leak(v.into_boxed_slice()).as_mut_ptr() as u32;
}
#[no_mangle]
pub unsafe extern "C" fn file_put(p: *const u8, n: u32, data: *mut u8, len: u32, mode: u32, mtime: u32) {
    let f = inode(Kind::File(RefCell::new(Data::Ram(taken(data, len)))), mode);
    f.mtime.set(mtime as u64 * 1_000_000_000);
    vfs::place(&from_home(p, n), f);
}
#[no_mangle]
pub unsafe extern "C" fn file_get(p: *const u8, n: u32, out: *mut u32) -> u32 {
    let Ok(f) = vfs::lookup(&k().root, &from_home(p, n), true) else { return 0 };
    let Kind::File(d) = &f.kind else { return 0 };
    let d = d.borrow();
    let mut v = vec![0; d.len() as usize];
    d.read(0, v.as_mut_ptr() as u32, v.len() as u32);
    hand(v, out);
    1
}
/// Files below the first program's directory: size, mode, time and path of each.
#[no_mangle]
pub unsafe extern "C" fn file_list(out: *mut u32) {
    fn walk(d: &vfs::Node, at: &[u8], v: &mut Vec<u8>) {
        let Kind::Dir(l) = &d.kind else { return };
        for (n, f) in l.borrow().iter() {
            let p = [at, n].concat();
            match &f.kind {
                Kind::Dir(_) => walk(f, &[&p[..], b"/"].concat(), v),
                Kind::File(c) => {
                    let c = c.borrow();
                    if !matches!(*c, Data::Rom { .. }) {
                        for x in [c.len() as u32, f.mode.get(), (f.mtime.get() / 1_000_000_000) as u32, p.len() as u32] {
                            v.extend(x.to_le_bytes());
                        }
                        v.extend(&p);
                    }
                }
                _ => {}
            }
        }
    }
    let mut v = vec![];
    if let Ok(d) = vfs::lookup(&k().root, &k().home, true) {
        walk(&d, b"", &mut v);
    }
    hand(v, out);
}
/// Before the start: stdin is these bytes (from `alloc`), or with `file` the file of that name.
#[no_mangle]
pub unsafe extern "C" fn redirect(p: *mut u8, n: u32, file: u32) -> u32 {
    let data = taken(p, n);
    let node = if file != 0 {
        let Ok(f) = vfs::lookup(&k().root, &from_home(data.as_ptr(), n), true) else { return 0 };
        f
    } else {
        inode(Kind::File(RefCell::new(Data::Ram(data))), 0o600)
    };
    let Ok(f) = vfs::open_node(&node, 0, b"/dev/stdin".to_vec()) else { return 0 };
    let p = k().cur().proc.clone();
    p.borrow().files.borrow_mut()[0] = Some((f, false));
    1
}
pub const DISPLAY: u32 = 1000;
#[no_mangle]
pub extern "C" fn online() {
    k().net.on = true;
}
/// The host has room: see `away`.
#[no_mangle]
pub extern "C" fn stores() {
    k().stores = true;
}
/// Serialises all files for `disk_load`. Contents stay with the host.
#[no_mangle]
pub unsafe extern "C" fn disk_save(out: *mut u32) {
    hand(disk::save(), out);
}
/// `how`: 1 if saved by another build, 2 if not from just now.
#[no_mangle]
pub unsafe extern "C" fn disk_load(p: *mut u8, n: u32, how: u32) {
    disk::load(&taken(p, n), how & 1 != 0);
    if how & 2 != 0 {
        disk::morning();
    }
}
/// Changes whenever files have changed.
#[no_mangle]
pub extern "C" fn changes() -> u32 {
    disk::changes()
}
/// The state for `arrive`, after `run` stopped with `AWAY`.
#[no_mangle]
pub unsafe extern "C" fn depart(out: *mut u32) {
    hand(disk::depart(), out);
}
/// Before the start: runs that program instead.
#[no_mangle]
pub unsafe extern "C" fn arrive(p: *mut u8, n: u32) {
    let b = taken(p, n);
    resume(0);
    disk::arrive(&b);
    leave();
}
#[no_mangle]
pub extern "C" fn wait_status() -> u32 {
    k().exited.unwrap_or(0)
}
#[no_mangle]
pub extern "C" fn back(status: u32) {
    disk::back(status);
}
#[no_mangle]
pub unsafe extern "C" fn unread(out: *mut u32) {
    hand(k().tty.unread(), out);
}
#[no_mangle]
pub unsafe extern "C" fn reread(p: *mut u8, n: u32) {
    k().tty.reread(&taken(p, n));
}
#[no_mangle]
pub unsafe extern "C" fn came(id: u32, p: *const u8, n: u32) {
    net::came(id, if n == 0 { &[] } else { std::slice::from_raw_parts(p, n as usize) });
}
#[no_mangle]
pub unsafe extern "C" fn event(p: *const u8, n: u32) {
    k().events.extend(std::slice::from_raw_parts(p, n as usize));
}

#[no_mangle]
pub unsafe extern "C" fn input(b: *const u8, n: u32) {
    if let Some((_, p)) = &k().typed {
        if n == 0 {
            k().typed = None;
        } else {
            p.put(std::slice::from_raw_parts(b, n as usize));
        }
        return;
    }
    if n == 0 {
        k().tty.host_eof = true;
    } else {
        let b = std::slice::from_raw_parts(b, n as usize);
        if k().tty.on {
            k().tty.typed(b);
        } else {
            k().tty.ready_line(b);
        }
    }
}
#[no_mangle]
pub extern "C" fn resize(rows: u32, cols: u32) {
    let t = &mut k().tty;
    let new = [rows as u16, cols as u16, 0, 0];
    if t.size != new {
        t.size = new;
        let g = t.pgrp;
        signal_group(g, 28);
    }
}
/// The host caught a wasm trap.
#[no_mangle]
pub extern "C" fn fault(sig: u32) {
    if k().cur().proc.try_borrow_mut().is_err() {
        say("waself: internal error\n");
        k().exited = Some(134 << 8);
        return;
    }
    match std::mem::take(unsafe { &mut cpu::FPE }) {
        0 => force(sig, 1, 0),
        code => force(8, code, 0),
    }
}
/// Forced signal: kills the process unless a handler can run now.
fn force(sig: u32, code: i32, addr: u32) {
    let t = k().cur();
    let p = t.proc.clone();
    let handler = p.borrow().actions.borrow()[sig as usize].handler;
    if handler <= 1 || t.mask & bit(sig) != 0 {
        k().slice = wasi::now(1);
        exit_group(sig);
        return;
    }
    leave();
    signal(&p, Some(t.tid), sig, Info { code, pid: 0, value: addr as u64 });
}
/// Replaces existing translations of the file with handle `open`.
#[no_mangle]
pub unsafe extern "C" fn renewed(p: *const u8, n: u32, table: u32, open: u32) {
    let mut v = code::decode(std::slice::from_raw_parts(p, n as usize));
    v.iter_mut().for_each(|e| e.func += table);
    let mut had = vec![];
    for t in &k().tasks {
        let mm = t.proc.borrow().mm.clone();
        for (n, _) in mm.borrow().vmas.values().filter_map(|v| v.file.as_ref()) {
            for i in n.images.borrow().iter().filter(|i| i.open.get() == open) {
                if !had.iter().any(|h| Rc::ptr_eq(h, i)) {
                    i.add(v.clone());
                    had.push(i.clone());
                }
            }
        }
    }
    code::forget();
}
/// Describes missing code: the address, surrounding memory, and for ELF files a copy (freed by the
/// host) and its load bias. If the host or the translator has the file already, its number instead.
#[no_mangle]
pub extern "C" fn missing(out: *mut u32) {
    let k = k();
    let pc = k.missing.unwrap_or(0);
    let mm = k.cur().proc.borrow().mm.clone();
    let mm = mm.borrow();
    let mut r = [pc, 0, 0, 0, 0, 0, 0, 0, 0];
    k.program = None;
    if let Some((s, v)) = mm.at(pc).filter(|(_, v)| v.prot & 4 != 0) {
        (r[1], r[2]) = (s, v.end);
        if let Some((n, off)) = &v.file {
            if let (Some(bias), vfs::Kind::File(d)) = (exec::bias_of(n, s, *off), &n.kind) {
                let open = n.images.borrow().iter().find(|i| i.bias == bias).map(|i| i.open.get()).filter(|&o| o != code::PARTIAL);
                if let Some(o) = open {
                    if o > 0 {
                        (r[5], r[6]) = (bias, o);
                    }
                    if v.clean || o > 0 {
                        k.program = Some((n.clone(), bias));
                    }
                } else {
                    let d = d.borrow();
                    if let Data::Away(a) = &*d {
                        (r[4], r[5], r[7], r[8]) = (a.len(), bias, a.id(), a.off());
                    } else {
                        let p = alloc(d.len() as u32);
                        d.read(0, p as u32, d.len() as u32);
                        (r[3], r[4], r[5]) = (p as u32, d.len() as u32, bias);
                    }
                    k.program = Some((n.clone(), bias));
                }
            }
        }
    }
    unsafe { std::ptr::copy_nonoverlapping(r.as_ptr(), out, r.len()) };
}
/// Cached translations of the file that `missing` asked for. A final call without any tells whether the
/// missing address is there now.
#[no_mangle]
pub unsafe extern "C" fn known(p: *const u8, n: u32, table: u32, open: u32) -> u32 {
    let k = k();
    let Some(Some(pc)) = k.program.is_some().then_some(k.missing) else { return 0 };
    if n > 0 {
        let program = k.program.clone();
        translated(p, n, table, open as i32);
        (k.missing, k.program) = (Some(pc), program);
        return 0;
    }
    let found = code::lookup(pc).is_some();
    if found {
        (k.missing, k.program) = (None, None);
    }
    found as u32
}
/// New translations, or none. `open`: the translator's handle for the rest of the file, 0 for none, -1
/// if the code came from memory.
#[no_mangle]
pub unsafe extern "C" fn translated(p: *const u8, n: u32, table: u32, open: i32) {
    let k = k();
    let pc = k.missing.take().unwrap_or(0);
    let none = || {
        if pc != 0 {
            say(&format!("waself: no translation for the code at {pc:#x}\n"));
        }
        crate::k().cur().state = State::Ready;
        force(SIGSEGV, 1, pc);
    };
    if n == 0 {
        return none();
    }
    code::forget();
    let mut v = code::decode(std::slice::from_raw_parts(p, n as usize));
    for e in &mut v {
        e.func += table;
    }
    if let Some((n, bias)) = &k.program.take() {
        let mut l = n.images.borrow_mut();
        if !l.iter().any(|i| i.bias == *bias) {
            let ((lo, hi), layout) = exec::info(n, *bias);
            k.mem.homes.insert(lo, hi);
            l.push(Rc::new(code::Image {
                path: vec![],
                lo: *bias,
                bias: *bias,
                entry: 0,
                table: 0,
                list: (0, 0),
                index: vec![].into(),
                layout: layout.into(),
                late: Default::default(),
                open: Default::default(),
            }));
        }
        let im = l.iter().find(|i| i.bias == *bias).unwrap();
        if open >= 0 {
            im.open.set(open as u32);
        }
        im.add(v);
    } else {
        let (start, end) = (v[0].pc, v[v.len() - 1].pc + 1);
        let of = vec![k.cur().proc.borrow().mm.borrow().id];
        k.late.push(code::Late { of, start, end, entries: v });
    }
    // Not in the file: try the code in memory next, then give up.
    if open < 0 && code::lookup(pc).is_none() {
        none();
    }
}

/// For WASI runtimes: runs to the end.
#[no_mangle]
pub extern "C" fn _start() {
    boot_as(false);
    loop {
        match schedule() {
            EXITED => wasi::exit(exit_status()),
            MISSING => unsafe { translated(std::ptr::null(), 0, 0, 0) },
            IDLE => {
                let k = k();
                // Only the terminal or a timer can wake us.
                let reads = k.tasks.iter().any(|t| matches!(&t.wait, Wait::Files(f) if f.iter().any(|(f, _)| matches!(f.io, Io::Tty))) || matches!(t.wait, Wait::Poll | Wait::Edge(_)));
                if !reads && k.wake.is_none() {
                    say("waself: every process is waiting for another one\n");
                    wasi::exit(1);
                }
                if wasi::wait(k.wake, if reads { Some(0) } else { None }) && reads {
                    let mut b = [0u8; 4096];
                    match wasi::read(0, &mut b) {
                        Ok(0) | Err(_) => k.tty.host_eof = true,
                        // The host's terminal has already edited and echoed the line.
                        Ok(n) => k.tty.ready_line(&b[..n]),
                    }
                }
            }
            _ => {}
        }
    }
}
