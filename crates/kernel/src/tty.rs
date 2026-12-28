//! Terminals: line editing, echo and control characters. One is the console, others are ptys.

use crate::sys::*;
use crate::vfs::{self, Dev, Kind};
use crate::{k, wasi};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

pub struct Tty {
    /// struct termios as the kernel has it: four flag words, line discipline, 19 characters.
    pub termios: [u8; 60],
    pub size: [u16; 4],
    pub pgrp: u32,
    pub session: u32,
    input: VecDeque<u8>,
    line: Vec<u8>,
    /// EOF positions in `input`.
    eof: u32,
    pub on: bool,
    /// Hung up.
    pub host_eof: bool,
    /// Output for the master. The console's goes to the host.
    out: Option<VecDeque<u8>>,
}

/// A pty.
pub struct Pty {
    pub n: u32,
    pub tty: RefCell<Tty>,
    pub masters: Cell<u32>,
    pub slaves: Cell<u32>,
    used: Cell<bool>,
    /// Counters for typed, written and taken by the master, for edge triggers.
    moved: [Cell<u32>; 3],
}

const ICRNL: u32 = 0x100;
const INLCR: u32 = 0x40;
const IGNCR: u32 = 0x80;
const OPOST: u32 = 1;
const ONLCR: u32 = 4;
const ISIG: u32 = 1;
const ICANON: u32 = 2;
const ECHO: u32 = 8;
const ECHOE: u32 = 0x10;
const ECHOCTL: u32 = 0x200;

impl Tty {
    pub fn new() -> Tty {
        let mut t = Tty {
            termios: [0; 60],
            size: [24, 80, 0, 0],
            pgrp: 1,
            session: 1,
            input: VecDeque::new(),
            line: vec![],
            eof: 0,
            on: false,
            host_eof: false,
            out: None,
        };
        for (i, v) in [0x4500u32, 5, 0xbf, 0x8a3b].into_iter().enumerate() {
            t.termios[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        t.termios[17..36].copy_from_slice(&[3, 0x1c, 0x7f, 0x15, 4, 0, 1, 0, 0x11, 0x13, 0x1a, 0, 0x12, 0x0f, 0x17, 0x16, 0, 0, 0]);
        t
    }
    fn flag(&self, i: usize) -> u32 {
        u32::from_le_bytes(self.termios[4 * i..4 * i + 4].try_into().unwrap())
    }
    fn cc(&self, i: usize) -> u8 {
        self.termios[17 + i]
    }
    fn echo(&mut self, c: u8) {
        if self.flag(3) & ECHO == 0 {
            return;
        }
        if c < 32 && c != b'\n' && c != b'\t' && self.flag(3) & ECHOCTL != 0 {
            let _ = self.put(&[b'^', c + 64]);
        } else {
            let _ = self.put(&[c]);
        }
    }
    fn erase(&mut self) -> bool {
        while let Some(c) = self.line.pop() {
            if c & 0xc0 != 0x80 {
                if self.flag(3) & ECHOE != 0 && self.flag(3) & ECHO != 0 {
                    let _ = self.put(if c < 32 { b"\x08 \x08\x08 \x08" } else { b"\x08 \x08" });
                }
                return true;
            }
        }
        false
    }

    pub fn typed(&mut self, b: &[u8]) {
        for &c in b {
            let (i, l) = (self.flag(0), self.flag(3));
            let mut c = c;
            if c == b'\r' {
                if i & IGNCR != 0 {
                    continue;
                }
                if i & ICRNL != 0 {
                    c = b'\n';
                }
            } else if c == b'\n' && i & INLCR != 0 {
                c = b'\r';
            }
            if l & ISIG != 0 && c != 0 {
                let sig = if c == self.cc(0) {
                    SIGINT
                } else if c == self.cc(1) {
                    SIGQUIT
                } else if c == self.cc(10) {
                    SIGTSTP
                } else {
                    0
                };
                if sig != 0 {
                    self.echo(c);
                    self.line.clear();
                    self.input.clear();
                    crate::task::signal_group(self.pgrp, sig);
                    continue;
                }
            }
            if l & ICANON == 0 {
                self.echo(c);
                self.input.push_back(c);
                continue;
            }
            if c == self.cc(2) || c == 8 {
                self.erase();
            } else if c == self.cc(3) {
                while self.erase() {}
            } else if c == self.cc(14) {
                while self.line.last().is_some_and(|c| c.is_ascii_whitespace()) {
                    self.erase();
                }
                while self.line.last().is_some_and(|c| !c.is_ascii_whitespace()) {
                    self.erase();
                }
            } else if c == self.cc(4) {
                if self.line.is_empty() {
                    self.eof += 1;
                }
                self.input.extend(self.line.drain(..));
            } else {
                self.echo(c);
                self.line.push(c);
                if c == b'\n' {
                    self.input.extend(self.line.drain(..));
                }
            }
        }
    }
    /// Input already edited by the host's terminal.
    pub fn ready_line(&mut self, b: &[u8]) {
        self.input.extend(b);
    }
    pub fn unread(&mut self) -> Vec<u8> {
        self.input.drain(..).chain(self.line.drain(..)).collect()
    }
    pub fn reread(&mut self, b: &[u8]) {
        let n = b.iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1);
        self.input.extend(&b[..n]);
        self.line.extend(&b[n..]);
        if !self.canonical() {
            self.release();
        }
    }
    /// Leaving canonical mode makes a partial line readable.
    pub fn release(&mut self) {
        self.input.extend(self.line.drain(..));
    }
    pub fn flush_input(&mut self) {
        self.input.clear();
        self.line.clear();
    }
    pub fn waiting(&self) -> usize {
        self.input.len()
    }
    fn put(&mut self, b: &[u8]) -> Res<()> {
        let nl = self.flag(1) & OPOST != 0 && self.flag(1) & ONLCR != 0;
        let Some(out) = &mut self.out else {
            return console(b, self.on && nl && k().hosted);
        };
        for &c in b {
            if c == b'\n' && nl {
                out.push_back(b'\r');
            }
            out.push_back(c);
        }
        Ok(())
    }
    pub fn ready(&self) -> bool {
        !self.input.is_empty() || self.eof > 0 || self.host_eof
    }
    pub fn canonical(&self) -> bool {
        self.flag(3) & ICANON != 0
    }
}

pub fn read(t: &mut Tty, dst: u32, n: u32, nonblock: bool) -> Res<u32> {
    let k = k();
    // Background jobs may not read.
    let p = k.cur().proc.clone();
    let (pgid, sid) = (p.borrow().pgid, p.borrow().sid);
    if sid == t.session && pgid != t.pgrp && t.pgrp != 0 {
        crate::task::signal_group(pgid, SIGTTIN);
        return Err(EINTR);
    }
    if n == 0 {
        return Ok(0);
    }
    if t.input.is_empty() {
        if t.eof > 0 {
            t.eof -= 1;
            return Ok(0);
        }
        if t.host_eof {
            return Ok(0);
        }
        // VMIN 0: poll, or wait for VTIME tenths of a second.
        if !t.canonical() && t.cc(6) == 0 {
            if t.cc(5) == 0 {
                return Ok(0);
            }
            let until = wasi::now(1) + t.cc(5) as u64 * 100_000_000;
            let cur = k.cur();
            let d = *cur.deadline.get_or_insert(until);
            if wasi::now(1) >= d {
                return Ok(0);
            }
        }
        return Err(if nonblock { EAGAIN } else { BLOCK });
    }
    let mut i = 0;
    let canon = t.canonical();
    let out = unsafe { bytes_mut(dst, n) };
    while i < n as usize {
        let Some(c) = t.input.pop_front() else { break };
        out[i] = c;
        i += 1;
        if canon && c == b'\n' {
            break;
        }
    }
    Ok(i as u32)
}

fn console(b: &[u8], nl: bool) -> Res<()> {
    if nl && b.contains(&b'\n') {
        let mut v = Vec::with_capacity(b.len() + 16);
        for &c in b {
            if c == b'\n' {
                v.push(b'\r');
            }
            v.push(c);
        }
        wasi::write_all(1, &v)
    } else {
        wasi::write_all(1, b)
    }
}
pub fn write(b: &[u8]) -> Res<u32> {
    k().tty.put(b)?;
    Ok(b.len() as u32)
}

fn count(c: &Cell<u32>) {
    c.set(c.get().wrapping_add(1));
}

impl Pty {
    /// Output buffered for the master.
    const SIZE: usize = 65536;

    /// A new pty, with its name in `/dev/pts`.
    pub fn new() -> Res<Rc<Pty>> {
        let k = k();
        let n = (1..).find(|n| !k.ptys.contains_key(n)).unwrap();
        let tty = Tty {
            size: [0; 4],
            pgrp: 0,
            session: 0,
            out: Some(VecDeque::new()),
            on: true,
            ..Tty::new()
        };
        let p = Rc::new(Pty {
            n,
            tty: RefCell::new(tty),
            masters: Cell::new(0),
            slaves: Cell::new(0),
            used: Cell::new(false),
            moved: Default::default(),
        });
        vfs::lookup(&k.root, b"/dev/pts", true)?.insert(
            n.to_string().as_bytes(),
            vfs::inode(Kind::Dev(Dev::Pts(n)), 0o620),
        )?;
        k.ptys.insert(n, Rc::downgrade(&p));
        Ok(p)
    }
    pub fn find(n: u32) -> Res<Rc<Pty>> {
        k().ptys
            .get(&n)
            .and_then(|p| p.upgrade())
            .filter(|p| p.masters.get() > 0)
            .ok_or(EIO)
    }
    pub fn of(session: u32) -> Option<Rc<Pty>> {
        k().ptys
            .values()
            .filter_map(|p| p.upgrade())
            .find(|p| p.tty.borrow().session == session)
    }
    pub fn open(&self, master: bool) {
        let c = if master { &self.masters } else { &self.slaves };
        c.set(c.get() + 1);
        self.used.set(self.used.get() || !master);
    }
    pub fn close(&self, master: bool) {
        let c = if master { &self.masters } else { &self.slaves };
        c.set(c.get() - 1);
        if master && c.get() == 0 {
            k().hung.push((self.n, self.tty.borrow().pgrp));
            self.tty.borrow_mut().host_eof = true;
        }
    }
    fn left(&self) -> bool {
        self.used.get() && self.slaves.get() == 0
    }

    pub fn read(&self, master: bool, dst: u32, n: u32, nonblock: bool) -> Res<u32> {
        let mut t = self.tty.borrow_mut();
        if !master {
            return read(&mut t, dst, n, nonblock);
        }
        let out = t.out.as_mut().unwrap();
        if out.is_empty() {
            return Err(if self.left() {
                EIO
            } else if nonblock {
                EAGAIN
            } else {
                BLOCK
            });
        }
        let n = out.len().min(n as usize);
        let (x, y) = out.as_slices();
        let k1 = n.min(x.len());
        unsafe {
            std::ptr::copy_nonoverlapping(x.as_ptr(), dst as *mut u8, k1);
            std::ptr::copy_nonoverlapping(y.as_ptr(), (dst as *mut u8).add(k1), n - k1);
        }
        out.drain(..n);
        count(&self.moved[2]);
        Ok(n as u32)
    }
    pub fn write(&self, master: bool, b: &[u8], nonblock: bool) -> Res<u32> {
        let mut t = self.tty.borrow_mut();
        if master {
            t.typed(b);
            count(&self.moved[0]);
            count(&self.moved[1]);
            return Ok(b.len() as u32);
        }
        if self.masters.get() == 0 {
            return Err(EIO);
        }
        let room = Pty::SIZE.saturating_sub(t.out.as_ref().unwrap().len());
        if room == 0 {
            return Err(if nonblock { EAGAIN } else { BLOCK });
        }
        let n = room.min(b.len());
        t.put(&b[..n])?;
        count(&self.moved[1]);
        Ok(n as u32)
    }
    /// (readable, writable, hung up)
    pub fn poll(&self, master: bool) -> (bool, bool, bool) {
        let t = self.tty.borrow();
        let n = self.waiting(&t, true);
        if master {
            (n > 0, true, self.left())
        } else {
            (t.ready(), n < Pty::SIZE, self.masters.get() == 0)
        }
    }
    pub fn waiting(&self, t: &Tty, master: bool) -> usize {
        if master {
            t.out.as_ref().unwrap().len()
        } else {
            t.waiting()
        }
    }
    pub fn moved(&self, master: bool) -> (u32, u32) {
        let m = |i: usize| self.moved[i].get();
        if master {
            (m(1), 0)
        } else {
            (m(0), m(2))
        }
    }
}

/// Closing the master hangs up its terminal's processes.
pub fn hang_up() {
    for (n, pgrp) in std::mem::take(&mut k().hung) {
        k().ptys.remove(&n);
        if let Ok(f) = vfs::lookup(&k().root, b"/dev/pts", true) {
            if let Kind::Dir(d) = &f.kind {
                d.borrow_mut().remove(n.to_string().as_bytes());
            }
        }
        if pgrp != 0 {
            crate::task::signal_group(pgrp, 1);
            crate::task::signal_group(pgrp, 18);
        }
    }
}
