//! Outside connections, made by the host by name (see `Http` in web/engine.js). Names resolve to
//! synthetic addresses.

use crate::sys::{Res, *};
use crate::vfs::{Pipe, Socket};
use crate::{k, wasi, SmallMap};
use std::rc::Rc;

/// Host file for connection messages: connection number, kind (0 open, 1 data, 2 write shutdown, 3
/// close), data.
pub const NET: u32 = 1001;

#[derive(Default)]
pub struct Net {
    pub on: bool,
    names: Vec<String>,
    open: SmallMap<u32, Rc<Pipe>>,
    last: u32,
}

fn tell(id: u32, what: u32, b: &[u8]) {
    let mut v = Vec::with_capacity(8 + b.len());
    v.extend(id.to_le_bytes());
    v.extend(what.to_le_bytes());
    v.extend(b);
    let _ = wasi::write_all(NET, &v);
}

/// Address and port, unless it is one of our own.
fn remote(a: &[u8]) -> Option<([u8; 4], u16)> {
    let ip = match (a.first()?, a.len()) {
        (2, 8..) => &a[4..8],
        (10, 24..) if a[8..20] == [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255] => &a[20..24],
        _ => return None,
    };
    let own = ip[0] == 127 || ip == [0; 4];
    (!own).then(|| (ip.try_into().unwrap(), u16::from_be_bytes([a[2], a[3]])))
}

/// Connects a socket to the outside.
pub fn connect(s: &Socket, a: &[u8]) -> Res<()> {
    let net = &mut k().net;
    let (ip, port) = remote(a).filter(|_| net.on).ok_or(ECONNREFUSED)?;
    let name = match ip {
        [240, 0, h, l] => net.names.get(h as usize * 256 + l as usize).cloned().ok_or(ECONNREFUSED)?,
        [a, b, c, d] => format!("{a}.{b}.{c}.{d}"),
    };
    let (i, o) = (Pipe::new(), Pipe::new());
    i.writers.set(1);
    o.readers.set(1);
    s.connect(i.clone(), o);
    net.last += 1;
    s.remote.set(net.last);
    net.open.insert(net.last, i);
    tell(net.last, 0, format!("{name}:{port}").as_bytes());
    Ok(())
}
pub fn send(id: u32, b: &[u8]) -> Res<u32> {
    if !k().net.open.contains_key(&id) {
        return Err(EPIPE);
    }
    tell(id, 1, b);
    Ok(b.len() as u32)
}
pub fn finish(id: u32) {
    tell(id, 2, &[]);
}
pub fn close(id: u32) {
    k().net.open.remove(&id);
    tell(id, 3, &[]);
}
/// Data from outside; empty at the end of the connection.
pub fn came(id: u32, b: &[u8]) {
    if let Some(p) = k().net.open.get(&id) {
        if b.is_empty() {
            p.writers.set(0);
        }
        p.put(b);
    }
}

pub fn is_dns(to: &[u8]) -> bool {
    k().net.on && matches!(to.first(), Some(2 | 10)) && to.get(2..4) == Some(&[0, 53])
}
/// A DNS server: every name exists and has a synthetic IPv4 address.
pub fn lookup(q: &[u8]) -> Option<Vec<u8>> {
    let (mut i, mut name) = (12, vec![]);
    while *q.get(i)? > 0 {
        let n = q[i] as usize;
        name.push(String::from_utf8_lossy(q.get(i + 1..i + 1 + n)?).to_ascii_lowercase());
        i += 1 + n;
    }
    let end = i + 5;
    let kind = q.get(i + 1..end)?;
    let name = name.join(".");
    let mut r = [&q[..2], &[0x81, 0x80, 0, 1, 0, 0, 0, 0, 0, 0], &q[12..end]].concat();
    if kind == [0, 1, 0, 1] {
        let names = &mut k().net.names;
        let ip = if name == "localhost" {
            [127, 0, 0, 1]
        } else {
            let n = names.iter().position(|n| *n == name).unwrap_or_else(|| {
                names.resize(names.len().max(1), String::new());
                names.push(name);
                names.len() - 1
            });
            [240, 0, (n >> 8) as u8, n as u8]
        };
        r[7] = 1;
        r.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
        r.extend(ip);
    }
    Some(r)
}
