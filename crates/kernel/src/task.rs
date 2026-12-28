//! Processes, threads and signals. Scheduling is cooperative on one wasm stack: a blocked task returns
//! out of all its frames, as its state is in guest memory.

use crate::cpu::*;
use crate::mm::MmRef;
use crate::sys::*;
use crate::vfs::{File, Node};
use crate::{k, wasi, SmallMap};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Ready,
    /// Blocked in a system call that is retried when `wait` is over.
    Blocked,
    Stopped,
    Dead,
}

pub enum Wait {
    None,
    Files(Vec<(Rc<File>, u32)>),
    Child,
    Futex { key: (u32, u32), bits: u32, woken: bool },
    /// Until a signal or the deadline.
    Signal,
    /// Until one of these signals is pending.
    Pending(u64),
    Vfork(u32),
    /// Until an edge-triggered `epoll` has news.
    Edge(Rc<File>),
    Poll,
}

pub struct Task {
    pub tid: u32,
    pub proc: ProcRef,
    pub cpu: Cpu,
    pub mask: u64,
    /// Restored after the handler (`sigsuspend`, `ppoll`).
    pub old_mask: Option<u64>,
    pub pending: u64,
    pub state: State,
    pub wait: Wait,
    pub deadline: Option<u64>,
    /// When the system call times out, computed on its first try.
    pub until: Option<Option<u64>>,
    pub progress: u32,
    pub clear_tid: u32,
    pub set_tid: u32,
    pub alt: (u32, u32, u32),
    pub fifo: Option<Rc<File>>,
    pub robust: u32,
}

#[derive(Clone, Copy, Default)]
pub struct Action {
    pub handler: u64,
    pub flags: u64,
    pub restorer: u64,
    pub mask: u64,
}

pub type Files = Vec<Option<(Rc<File>, bool)>>;
pub type ProcRef = Rc<RefCell<Process>>;

pub struct Process {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: u32,
    pub sid: u32,
    pub mm: MmRef,
    pub files: Rc<RefCell<Files>>,
    pub cwd: Node,
    pub umask: u32,
    pub actions: Rc<RefCell<[Action; 65]>>,
    pub pending: u64,
    pub info: SmallMap<u32, Info>,
    pub exe: Vec<u8>,
    pub args: Vec<Vec<u8>>,
    pub comm: Vec<u8>,
    pub threads: u32,
    /// Wait status, once it has ended.
    pub status: Option<u32>,
    pub news: Option<u32>,
    pub stopped: bool,
    pub started: u64,
    pub cpu: u64,
    /// ITIMER_REAL: next, interval.
    pub alarm: (u64, u64),
    /// From `timer_create`.
    pub timers: SmallMap<u32, SignalTimer>,
    pub limits: [(u64, u64); 16],
}

#[derive(Clone, Copy, Default)]
pub struct SignalTimer {
    pub clock: u32,
    pub at: u64,
    pub every: u64,
    pub sig: u32,
    pub tid: Option<u32>,
    pub value: u64,
}

#[derive(Clone, Copy, Default)]
pub struct Info {
    pub code: i32,
    pub pid: u32,
    pub value: u64,
}

pub fn bit(sig: u32) -> u64 {
    1 << (sig - 1)
}

/// Default action.
fn default(sig: u32) -> char {
    match sig {
        SIGCHLD | 18 | 23 | 28 => 'i',
        SIGSTOP | SIGTSTP | SIGTTIN | SIGTTOU => 's',
        _ => 't',
    }
}

impl Task {
    fn deliverable(&self) -> u64 {
        (self.pending | self.proc.borrow().pending) & !(self.mask & !(bit(SIGKILL) | bit(SIGSTOP)))
    }
    pub fn pending_kill(&self) -> bool {
        self.deliverable() & bit(SIGKILL) != 0
    }
    pub fn expired(&self) -> bool {
        self.until.flatten().is_some_and(|d| wasi::now(1) >= d)
    }
    pub fn signalled(&self) -> bool {
        self.deliverable() != 0
    }
    pub fn over(&mut self, now: u64) -> bool {
        self.deadline.is_some_and(|d| now >= d)
            || match &self.wait {
                Wait::Files(f) => f.iter().any(|(f, e)| f.poll() & (e | 0x18) != 0),
                Wait::Child => {
                    let p = self.proc.borrow().pid;
                    let mut any = false;
                    for c in &k().procs {
                        let Ok(c) = c.try_borrow() else { continue };
                        if c.ppid == p {
                            any = true;
                            if c.status.is_some() || c.news.is_some() {
                                return true;
                            }
                        }
                    }
                    !any
                }
                Wait::Futex { woken, .. } => *woken,
                Wait::Signal => false,
                Wait::Pending(s) => (self.pending | self.proc.borrow().pending) & s != 0,
                Wait::Vfork(p) => !k().vforks.contains(p),
                Wait::None | Wait::Poll => true,
                Wait::Edge(f) => {
                    let crate::Io::Epoll(e) = &f.io else { return true };
                    let mut e = e.borrow_mut();
                    let hit = e.values_mut().any(|i| {
                        let Some(f) = i.file.upgrade() else { return false };
                        let r = i.ready(&f);
                        if r == 0 {
                            i.seen &= f.poll();
                        }
                        r != 0
                    });
                    hit
                }
            }
    }
}

/// Sends a signal to a process, or to one of its threads.
pub fn signal(p: &ProcRef, tid: Option<u32>, sig: u32, info: Info) {
    if sig == 0 {
        return;
    }
    let k = k();
    let mut pr = p.borrow_mut();
    if pr.status.is_some() {
        return;
    }
    let act = pr.actions.borrow()[sig as usize].handler;
    if sig == 18 || sig == SIGKILL {
        pr.pending &= !(bit(SIGSTOP) | bit(SIGTSTP) | bit(SIGTTIN) | bit(SIGTTOU));
        if pr.stopped {
            pr.stopped = false;
            pr.news = Some(0xffff);
            for t in k.tasks.iter_mut().filter(|t| Rc::ptr_eq(&t.proc, p) && t.state == State::Stopped) {
                t.state = State::Blocked;
                if matches!(t.wait, Wait::None) {
                    t.state = State::Ready;
                }
            }
        }
    }
    let masked = k.tasks.iter().any(|t| Rc::ptr_eq(&t.proc, p) && t.mask & bit(sig) != 0);
    let ignored = act == 1 || act == 0 && default(sig) == 'i';
    if ignored && !masked && sig != SIGKILL && sig != SIGSTOP {
        return;
    }
    pr.info.insert(sig, info);
    match tid {
        Some(t) => {
            if let Some(t) = k.tasks.iter_mut().find(|x| x.tid == t) {
                t.pending |= bit(sig);
            }
        }
        None => pr.pending |= bit(sig),
    }
}

/// Signals pending for a process or any of its threads.
pub fn pending(p: &ProcRef) -> u64 {
    k().tasks
        .iter()
        .filter(|t| Rc::ptr_eq(&t.proc, p))
        .fold(p.borrow().pending, |a, t| a | t.pending)
}
pub fn take_signal(p: &ProcRef, set: u64) -> Option<(u32, Info)> {
    let got = pending(p) & set;
    if got == 0 {
        return None;
    }
    let s = got.trailing_zeros() + 1;
    for t in k().tasks.iter_mut().filter(|t| Rc::ptr_eq(&t.proc, p)) {
        t.pending &= !bit(s);
    }
    let mut p = p.borrow_mut();
    p.pending &= !bit(s);
    Some((s, p.info.remove(&s).unwrap_or_default()))
}

pub fn signal_group(pgid: u32, sig: u32) {
    let v: Vec<ProcRef> = k().procs.iter().filter(|p| p.borrow().pgid == pgid).cloned().collect();
    for p in v {
        signal(&p, None, sig, Info { code: 0x80, ..Info::default() });
    }
}

const NODEFER: u64 = 0x4000_0000;
const ONSTACK: u64 = 0x0800_0000;
const RESTART: u64 = 0x1000_0000;
const RESETHAND: u64 = 0x8000_0000;

/// System calls restarted by SA_RESTART.
fn restartable(nr: u64) -> bool {
    matches!(nr, 0 | 1 | 2 | 16 | 17 | 18 | 19 | 20 | 42 | 43 | 44 | 45 | 46 | 47 | 61 | 72 | 73 | 202 | 247 | 257 | 288 | 318)
}

/// Delivers pending signals to the current task. Returns false if it can't continue.
pub fn deliver() -> bool {
    let k = k();
    loop {
        let t = k.cur();
        if t.state == State::Dead {
            return false;
        }
        let set = t.deliverable();
        if set == 0 {
            // `sigsuspend` returned without a handler.
            return t.state == State::Ready;
        }
        let sig = set.trailing_zeros() + 1;
        let proc = t.proc.clone();
        let mut p = proc.borrow_mut();
        t.pending &= !bit(sig);
        p.pending &= !bit(sig);
        let info = p.info.remove(&sig).unwrap_or_default();
        let act = p.actions.borrow()[sig as usize];
        if act.handler == 1 {
            continue;
        }
        if act.handler == 0 || sig == SIGKILL || sig == SIGSTOP {
            match default(sig) {
                'i' => continue,
                's' => {
                    p.stopped = true;
                    p.news = Some(sig << 8 | 0x7f);
                    let parent = p.ppid;
                    drop(p);
                    for t in k.tasks.iter_mut().filter(|t| Rc::ptr_eq(&t.proc, &proc)) {
                        t.state = State::Stopped;
                    }
                    if let Some(q) = k.process(parent) {
                        signal(&q, None, SIGCHLD, Info { code: 5, ..Info::default() });
                    }
                    return false;
                }
                _ => {
                    drop(p);
                    exit_group(sig);
                    return false;
                }
            }
        }
        let c = cpu();
        let mut flags = 0u64;
        if t.state == State::Blocked {
            if act.flags & RESTART != 0 && restartable(c.gpr[RAX]) && !matches!(t.wait, Wait::Signal) {
                // The call number is still in rax.
                flags = 1 << 63;
            } else {
                c.gpr[RAX] = -(EINTR as i64) as u64;
                t.deadline = None;
                t.until = None;
                t.progress = 0;
            }
            t.state = State::Ready;
            t.wait = Wait::None;
            t.fifo = None;
        }
        // ---- the signal frame, as glibc expects it
        let mut sp = c.gpr[RSP] as u32 - 128;
        if act.flags & ONSTACK != 0 && t.alt.1 != 0 && t.alt.2 & 2 == 0 && !(sp >= t.alt.0 && sp < t.alt.0 + t.alt.1) {
            sp = t.alt.0 + t.alt.1;
        }
        let fp = (sp - 512 - 256) & !63;
        let siginfo = fp - 128;
        let uc = (siginfo - 304) & !15;
        let frame = uc - 8;
        unsafe {
            bytes_mut(frame, fp + 768 - frame).fill(0);
            let w = |a: u32, v: u64| (a as *mut u64).write_unaligned(v);
            w(frame, act.restorer);
            w(uc, flags);
            w(uc + 16, t.alt.0 as u64);
            w(uc + 24, if t.alt.1 == 0 { 2 } else { 0 });
            w(uc + 32, t.alt.1 as u64);
            let g = &c.gpr;
            let regs = [
                g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15], g[RDI], g[RSI], g[RBP], g[RBX], g[RDX], g[RAX], g[RCX], g[RSP], c.pc as u64, 0x202 | c.flags as u64 | (c.df as u64) << 10,
                0x2b_0000_0000_0033, 0, 0, t.mask, 0, fp as u64,
            ];
            for (i, r) in regs.iter().enumerate() {
                w(uc + 40 + 8 * i as u32, *r);
            }
            w(uc + 296, t.old_mask.take().unwrap_or(t.mask));
            w(siginfo, sig as u64);
            w(siginfo + 8, info.code as u32 as u64);
            w(siginfo + 16, if matches!(sig, SIGSEGV | 7 | 8 | 4) { info.value } else { info.pid as u64 });
            w(siginfo + 24, info.value);
            x87(1000, fp);
            for (i, x) in c.vec.iter().enumerate() {
                let a = if i < 16 { fp + 160 + 16 * i as u32 } else { fp + 512 + 16 * (i as u32 - 16) };
                w(a, x[0]);
                w(a + 8, x[1]);
            }
        }
        c.fpu = crate::x87::Fpu::new();
        crate::fp::set_mxcsr(0x1f80);
        c.gpr[RSP] = frame as u64;
        c.gpr[RDI] = sig as u64;
        c.gpr[RSI] = siginfo as u64;
        c.gpr[RDX] = uc as u64;
        c.gpr[RAX] = 0;
        c.df = 0;
        c.pc = act.handler as u32;
        t.mask |= act.mask | if act.flags & NODEFER == 0 { bit(sig) } else { 0 };
        if act.flags & RESETHAND != 0 {
            p.actions.borrow_mut()[sig as usize].handler = 0;
        }
    }
}

use crate::x87::x87;

pub fn sigreturn() -> Res<u64> {
    let t = k().cur();
    let c = cpu();
    let uc = c.gpr[RSP] as u32;
    let r = |a: u32| unsafe { (a as *const u64).read_unaligned() };
    let g = |i: u32| r(uc + 40 + 8 * i);
    for (i, n) in [8, 9, 10, 11, 12, 13, 14, 15, RDI, RSI, RBP, RBX, RDX, RAX, RCX, RSP].into_iter().enumerate() {
        c.gpr[n] = g(i as u32);
    }
    c.pc = g(16) as u32;
    c.flags = g(17) as u32 & 0x8d5;
    c.df = g(17) as u32 >> 10 & 1;
    t.mask = r(uc + 296) & !(bit(SIGKILL) | bit(SIGSTOP));
    let fp = g(23) as u32;
    if fp != 0 {
        unsafe { x87(1001, fp) };
        for i in 0..32u32 {
            let a = if i < 16 { fp + 160 + 16 * i } else { fp + 512 + 16 * (i - 16) };
            c.vec[i as usize] = [r(a), r(a + 8)];
        }
    }
    if r(uc) >> 63 != 0 {
        t.state = State::Blocked;
        t.wait = Wait::Poll;
    }
    Err(NORETURN)
}

pub fn exit_thread(status: u32) {
    let k = k();
    let t = k.cur();
    let p = t.proc.clone();
    if p.borrow().threads == 1 {
        return exit_group(status);
    }
    t.state = State::Dead;
    p.borrow_mut().threads -= 1;
    if t.clear_tid != 0 {
        let a = t.clear_tid;
        unsafe { (a as *mut u32).write_unaligned(0) };
        let key = futex_key(a);
        futex_wake(key, 1, !0);
    }
}

pub fn exit_group(status: u32) {
    let k = k();
    let p = k.cur().proc.clone();
    end(&p, status);
}

pub fn end(p: &ProcRef, status: u32) {
    let k = k();
    let (pid, ppid) = (p.borrow().pid, p.borrow().ppid);
    for t in k.tasks.iter_mut().filter(|t| Rc::ptr_eq(&t.proc, p)) {
        t.state = State::Dead;
        t.wait = Wait::None;
        t.fifo = None;
    }
    p.borrow().mm.borrow().sync();
    {
        let mut q = p.borrow_mut();
        q.status = Some(status);
        q.alarm = (0, 0);
        q.timers.clear();
        q.threads = 0;
        q.news = None;
        let f = std::mem::take(&mut q.files);
        let m = std::mem::replace(&mut q.mm, k.nowhere.clone());
        drop(q);
        drop(f);
        drop(m);
    }
    k.vforks.retain(|v| *v != pid);
    for c in &k.procs {
        if c.borrow().ppid == pid {
            c.borrow_mut().ppid = 1;
        }
    }
    if pid == 1 {
        k.exited = Some(status);
        return;
    }
    if let Some(q) = k.process(ppid) {
        let auto = {
            let q = q.borrow();
            let a = q.actions.borrow()[SIGCHLD as usize];
            a.handler == 1 || a.flags & 2 != 0
        };
        let code = if status & 0x7f == 0 { 1 } else { 2 };
        signal(&q, None, SIGCHLD, Info { code, pid, value: (status >> 8 & 0xff) as u64 });
        if auto {
            k.procs.retain(|x| !Rc::ptr_eq(x, p));
        }
    } else {
        k.procs.retain(|x| !Rc::ptr_eq(x, p));
    }
}

// ---- futexes

pub fn futex_key(a: u32) -> (u32, u32) {
    let p = k().cur().proc.borrow().mm.clone();
    let m = p.borrow();
    match m.at(a) {
        Some((_, v)) if v.shared => (0, a),
        _ => (m.id, a),
    }
}

pub fn futex_wake(key: (u32, u32), n: u32, bits: u32) -> u32 {
    let mut done = 0;
    for t in k().tasks.iter_mut() {
        if done == n {
            break;
        }
        if let Wait::Futex { key: q, bits: b, woken } = &mut t.wait {
            if *q == key && *b & bits != 0 && !*woken {
                *woken = true;
                done += 1;
            }
        }
    }
    done
}

pub fn futex_requeue(from: (u32, u32), to: (u32, u32), n: u32) -> u32 {
    let mut done = 0;
    for t in k().tasks.iter_mut() {
        if done == n {
            break;
        }
        if let Wait::Futex { key, woken, .. } = &mut t.wait {
            if *key == from && !*woken {
                *key = to;
                done += 1;
            }
        }
    }
    done
}


pub fn clone(flags: u64, stack: u64, ptid: u32, ctid: u32, tls: u64) -> Res<u64> {
    let k = k();
    let t = k.cur();
    let me = t.proc.clone();
    k.next_pid += 1;
    let id = k.next_pid;
    let has = |b: u64| flags & b != 0;
    let c = cpu();
    let mut regs = *c;
    regs.gpr[RAX] = 0;
    regs.gpr[RCX] = c.pc as u64;
    regs.gpr[11] = 0x202;
    if stack != 0 {
        regs.gpr[RSP] = stack;
    }
    if has(0x80000) {
        regs.fs = tls as u32;
    }
    let proc = if has(0x10000) {
        me.borrow_mut().threads += 1;
        me.clone()
    } else {
        let p = me.borrow();
        if k.procs.len() > 4000 {
            return Err(EAGAIN);
        }
        let mm = if has(0x100) { p.mm.clone() } else { k.mem.fork(&p.mm, c.gpr[RSP] as u32) };
        let n = Process {
            pid: id,
            ppid: if has(0x8000) { p.ppid } else { p.pid },
            pgid: p.pgid,
            sid: p.sid,
            mm,
            files: if has(0x400) { p.files.clone() } else { Rc::new(RefCell::new(p.files.borrow().clone())) },
            cwd: p.cwd.clone(),
            umask: p.umask,
            actions: if has(0x800) { p.actions.clone() } else { Rc::new(RefCell::new(*p.actions.borrow())) },
            pending: 0,
            info: SmallMap::new(),
            exe: p.exe.clone(),
            args: p.args.clone(),
            comm: p.comm.clone(),
            threads: 1,
            status: None,
            news: None,
            stopped: false,
            started: wasi::now(1),
            cpu: 0,
            alarm: (0, 0),
            timers: SmallMap::new(),
            limits: p.limits,
        };
        let n = Rc::new(RefCell::new(n));
        k.procs.push(n.clone());
        n
    };
    if has(0x100000) {
        put(ptid, id)?;
    }
    let new = Task {
        tid: id,
        proc,
        cpu: regs,
        mask: t.mask,
        old_mask: None,
        pending: 0,
        state: State::Ready,
        wait: Wait::None,
        deadline: None,
        until: None,
        progress: 0,
        clear_tid: if has(0x200000) { ctid } else { 0 },
        set_tid: if has(0x1000000) { ctid } else { 0 },
        alt: if has(0x100) && !has(0x4000) { (0, 0, 2) } else { t.alt },
        fifo: None,
        robust: 0,
    };
    k.tasks.push(Box::new(new));
    if has(0x4000) {
        k.vforks.push(id);
        t.state = State::Blocked;
        t.wait = Wait::Vfork(id);
        t.deadline = None;
        return Err(NORETURN);
    }
    k.hurry = true;
    Ok(id as u64)
}

pub fn exec(path: &[u8], args: Vec<Vec<u8>>, env: Vec<Vec<u8>>) -> Res<u64> {
    let k = k();
    let t = k.cur();
    let proc = t.proc.clone();
    if crate::disk::leaves(&proc, path, &args, &env) {
        // vfork-like: nobody here continues until the host is done.
        t.state = State::Blocked;
        t.wait = Wait::Signal;
        return Err(NORETURN);
    }
    let old = proc.borrow().mm.clone();
    old.borrow_mut().sp = cpu().gpr[RSP] as u32;
    let cwd = proc.borrow().cwd.clone();
    let n = match crate::exec::prepare(&cwd, path, args, &env) {
        Ok(n) => n,
        Err(e) => {
            k.mem.current = 0;
            k.mem.switch(&old);
            return Err(e);
        }
    };
    for o in k.tasks.iter_mut().filter(|o| Rc::ptr_eq(&o.proc, &proc) && o.tid != t.tid) {
        o.state = State::Dead;
    }
    *cpu() = crate::exec::registers(&n);
    let mut p = proc.borrow_mut();
    p.timers.clear();
    p.comm = n.exe.rsplit(|&c| c == b'/').next().unwrap_or(b"").iter().take(15).copied().collect();
    p.exe = n.exe;
    p.args = n.args;
    p.threads = 1;
    let gone = std::mem::replace(&mut p.mm, n.mm);
    // exec closes CLOEXEC files and resets handlers; ignored signals stay ignored.
    let files: Files = p.files.borrow().iter().map(|f| f.clone().filter(|f| !f.1)).collect();
    let closed = std::mem::replace(&mut p.files, Rc::new(RefCell::new(files)));
    let mut a = *p.actions.borrow();
    for x in a.iter_mut() {
        if x.handler != 1 {
            *x = Action::default();
        }
    }
    p.actions = Rc::new(RefCell::new(a));
    k.vforks.retain(|v| *v != p.pid);
    drop(p);
    drop(closed);
    drop(old);
    drop(gone);
    t.tid = proc.borrow().pid;
    t.clear_tid = 0;
    t.robust = 0;
    t.alt = (0, 0, 2);
    Err(NORETURN)
}
