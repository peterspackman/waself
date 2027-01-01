//! The host interface: WASI preview 1. Pages provide the same functions.

#[link(wasm_import_module = "wasi_snapshot_preview1")]
extern "C" {
    fn fd_write(fd: u32, iov: *const IoVec, n: u32, out: *mut u32) -> u32;
    fn fd_read(fd: u32, iov: *const IoVec, n: u32, out: *mut u32) -> u32;
    fn fd_pread(fd: u32, iov: *const IoVec, n: u32, off: u64, out: *mut u32) -> u32;
    fn fd_pwrite(fd: u32, iov: *const IoVec, n: u32, off: u64, out: *mut u32) -> u32;
    fn fd_close(fd: u32) -> u32;
    fn fd_readdir(fd: u32, buf: *mut u8, len: u32, cookie: u64, out: *mut u32) -> u32;
    fn fd_prestat_get(fd: u32, out: *mut [u32; 2]) -> u32;
    fn fd_prestat_dir_name(fd: u32, p: *mut u8, len: u32) -> u32;
    fn fd_fdstat_get(fd: u32, out: *mut [u64; 3]) -> u32;
    fn fd_filestat_get(fd: u32, out: *mut Stat) -> u32;
    fn fd_filestat_set_size(fd: u32, size: u64) -> u32;
    fn path_open(dir: u32, look: u32, p: *const u8, n: u32, oflags: u32, rights: u64, inherit: u64, fdflags: u32, out: *mut u32) -> u32;
    fn path_filestat_get(dir: u32, look: u32, p: *const u8, n: u32, out: *mut Stat) -> u32;
    fn path_create_directory(dir: u32, p: *const u8, n: u32) -> u32;
    fn path_remove_directory(dir: u32, p: *const u8, n: u32) -> u32;
    fn path_unlink_file(dir: u32, p: *const u8, n: u32) -> u32;
    fn path_rename(dir: u32, p: *const u8, n: u32, dir2: u32, p2: *const u8, n2: u32) -> u32;
    fn path_symlink(p: *const u8, n: u32, dir: u32, p2: *const u8, n2: u32) -> u32;
    fn path_readlink(dir: u32, p: *const u8, n: u32, buf: *mut u8, len: u32, out: *mut u32) -> u32;
    fn clock_time_get(id: u32, precision: u64, out: *mut u64) -> u32;
    fn random_get(p: *mut u8, n: u32) -> u32;
    fn args_sizes_get(n: *mut u32, bytes: *mut u32) -> u32;
    fn args_get(argv: *mut *mut u8, buf: *mut u8) -> u32;
    fn environ_sizes_get(n: *mut u32, bytes: *mut u32) -> u32;
    fn environ_get(argv: *mut *mut u8, buf: *mut u8) -> u32;
    fn poll_oneoff(subs: *const Sub, events: *mut Event, n: u32, out: *mut u32) -> u32;
    fn proc_exit(code: u32) -> !;
}

#[repr(C)]
struct IoVec {
    p: *const u8,
    n: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Stat {
    pub dev: u64,
    pub ino: u64,
    /// 3 directory, 4 file, 7 symbolic link
    pub kind: u8,
    pub nlink: u64,
    pub size: u64,
    pub atime: u64,
    pub mtime: u64,
    pub ctime: u64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Sub {
    user: u64,
    tag: u8,
    pad: [u8; 7],
    a: u32,
    timeout: u64,
    precision: u64,
    flags: u16,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Event {
    user: u64,
    err: u16,
    kind: u8,
    bytes: u64,
    flags: u16,
}

/// WASI error numbers to Linux ones.
fn errno(e: u32) -> i32 {
    const T: [u8; 77] = [
        0, 7, 13, 98, 99, 97, 11, 114, 9, 74, 16, 125, 10, 103, 111, 104, 35, 89, 33, 122, 17, 14, 27, 113, 43, 84, 115, 4, 22, 5, 106, 21, 40,
        24, 31, 90, 72, 36, 100, 102, 101, 23, 105, 19, 2, 8, 37, 67, 12, 42, 92, 28, 38, 107, 20, 39, 131, 88, 95, 25, 6, 75, 130, 1, 32, 71, 93, 91,
        34, 30, 29, 3, 116, 110, 26, 18, 1,
    ];
    T.get(e as usize).copied().unwrap_or(5) as i32
}

pub type Res<T> = Result<T, i32>;
fn ok(e: u32) -> Res<()> {
    if e == 0 {
        Ok(())
    } else {
        Err(errno(e))
    }
}

/// What to add to the host's monotonic clock: it goes on from where a snapshot was taken.
static mut SHIFT: u64 = 0;
static mut STOPPED: u64 = 0;
pub fn now(clock: u32) -> u64 {
    let mut t = 0;
    unsafe { clock_time_get(clock, 1000, &mut t) };
    if clock == 1 { t.wrapping_add(unsafe { SHIFT }) } else { t }
}
pub fn stop_clock() {
    unsafe { STOPPED = now(1) };
}
pub fn start_clock() {
    unsafe {
        SHIFT = 0;
        SHIFT = STOPPED.wrapping_sub(now(1));
    }
}
pub fn random(b: &mut [u8]) {
    for c in b.chunks_mut(65536) {
        unsafe { random_get(c.as_mut_ptr(), c.len() as u32) };
    }
}
pub fn write(fd: u32, b: &[u8]) -> Res<usize> {
    let mut n = 0;
    ok(unsafe { fd_write(fd, &IoVec { p: b.as_ptr(), n: b.len() as u32 }, 1, &mut n) })?;
    Ok(n as usize)
}
pub fn write_all(fd: u32, mut b: &[u8]) -> Res<()> {
    while !b.is_empty() {
        let n = write(fd, b)?;
        if n == 0 {
            return Err(5);
        }
        b = &b[n..];
    }
    Ok(())
}
pub fn read(fd: u32, b: &mut [u8]) -> Res<usize> {
    let mut n = 0;
    ok(unsafe { fd_read(fd, &IoVec { p: b.as_ptr(), n: b.len() as u32 }, 1, &mut n) })?;
    Ok(n as usize)
}
pub fn pread(fd: u32, b: &mut [u8], off: u64) -> Res<usize> {
    let mut n = 0;
    ok(unsafe { fd_pread(fd, &IoVec { p: b.as_ptr(), n: b.len() as u32 }, 1, off, &mut n) })?;
    Ok(n as usize)
}
pub fn pread_raw(fd: u32, dst: u32, n: u32, off: u64, how: u32) {
    let mut got = 0;
    unsafe { fd_pread(fd, &IoVec { p: dst as *const u8, n }, how, off, &mut got) };
}
/// Message to one of our own hosts.
pub fn tell(fd: u32, what: &[u32]) {
    let _ = write(fd, unsafe { std::slice::from_raw_parts(what.as_ptr() as *const u8, 4 * what.len()) });
}
pub fn pwrite(fd: u32, b: &[u8], off: u64) -> Res<usize> {
    let mut n = 0;
    ok(unsafe { fd_pwrite(fd, &IoVec { p: b.as_ptr(), n: b.len() as u32 }, 1, off, &mut n) })?;
    Ok(n as usize)
}
pub fn close(fd: u32) {
    unsafe { fd_close(fd) };
}
pub fn is_tty(fd: u32) -> bool {
    let mut s = [0; 3];
    unsafe { fd_fdstat_get(fd, &mut s) == 0 && s[0] as u8 == 2 }
}
pub fn fstat(fd: u32) -> Res<Stat> {
    let mut s = Stat::default();
    ok(unsafe { fd_filestat_get(fd, &mut s) })?;
    Ok(s)
}
pub fn set_size(fd: u32, n: u64) -> Res<()> {
    ok(unsafe { fd_filestat_set_size(fd, n) })
}
pub fn preopens() -> Vec<(u32, Vec<u8>)> {
    let mut v = vec![];
    for fd in 3..64 {
        let mut p = [0u32; 2];
        if unsafe { fd_prestat_get(fd, &mut p) } != 0 {
            break;
        }
        let mut n = vec![0; p[1] as usize];
        unsafe { fd_prestat_dir_name(fd, n.as_mut_ptr(), n.len() as u32) };
        while n.last() == Some(&0) {
            n.pop();
        }
        v.push((fd, n));
    }
    v
}
const FILE_RIGHTS: u64 = 1 << 1 | 1 << 2 | 1 << 5 | 1 << 6 | 1 << 21 | 1 << 22 | 1 << 23 | 1 << 27;
/// `oflags`: 1 create, 2 directory, 4 exclusive, 8 truncate.
pub fn open(dir: u32, p: &[u8], oflags: u32, write: bool) -> Res<u32> {
    let mut fd = 0;
    // Directories are opened for listing only; asking for more rights than granted fails.
    let rights = if oflags & 2 != 0 { 1 << 14 } else { FILE_RIGHTS & if write { !0 } else { !(1 << 6 | 1 << 22) } };
    ok(unsafe { path_open(dir, 0, p.as_ptr(), p.len() as u32, oflags, rights, 0, 0, &mut fd) })?;
    Ok(fd)
}
pub fn stat(dir: u32, p: &[u8]) -> Res<Stat> {
    let mut s = Stat::default();
    ok(unsafe { path_filestat_get(dir, 0, p.as_ptr(), p.len() as u32, &mut s) })?;
    Ok(s)
}
pub fn mkdir(dir: u32, p: &[u8]) -> Res<()> {
    ok(unsafe { path_create_directory(dir, p.as_ptr(), p.len() as u32) })
}
pub fn rmdir(dir: u32, p: &[u8]) -> Res<()> {
    ok(unsafe { path_remove_directory(dir, p.as_ptr(), p.len() as u32) })
}
pub fn unlink(dir: u32, p: &[u8]) -> Res<()> {
    ok(unsafe { path_unlink_file(dir, p.as_ptr(), p.len() as u32) })
}
pub fn rename(dir: u32, p: &[u8], dir2: u32, q: &[u8]) -> Res<()> {
    ok(unsafe { path_rename(dir, p.as_ptr(), p.len() as u32, dir2, q.as_ptr(), q.len() as u32) })
}
pub fn symlink(target: &[u8], dir: u32, p: &[u8]) -> Res<()> {
    ok(unsafe { path_symlink(target.as_ptr(), target.len() as u32, dir, p.as_ptr(), p.len() as u32) })
}
pub fn readlink(dir: u32, p: &[u8]) -> Res<Vec<u8>> {
    let mut b = vec![0; 4096];
    let mut n = 0;
    ok(unsafe { path_readlink(dir, p.as_ptr(), p.len() as u32, b.as_mut_ptr(), 4096, &mut n) })?;
    b.truncate(n as usize);
    Ok(b)
}
pub fn readdir(fd: u32) -> Res<Vec<(Vec<u8>, u8)>> {
    let mut out = vec![];
    let mut cookie = 0;
    let mut b = vec![0u8; 16384];
    loop {
        let mut n = 0;
        ok(unsafe { fd_readdir(fd, b.as_mut_ptr(), b.len() as u32, cookie, &mut n) })?;
        let got = &b[..n as usize];
        let mut p = 0;
        while p + 24 <= got.len() {
            let next = u64::from_le_bytes(got[p..p + 8].try_into().unwrap());
            let len = u32::from_le_bytes(got[p + 16..p + 20].try_into().unwrap()) as usize;
            let Some(name) = got.get(p + 24..p + 24 + len) else { break };
            if name != b"." && name != b".." {
                out.push((name.to_vec(), got[p + 20]));
            }
            cookie = next;
            p += 24 + len;
        }
        if (n as usize) < b.len() {
            return Ok(out);
        }
        if p == 0 {
            b.resize(b.len() * 2, 0);
        }
    }
}
fn strings(sizes: unsafe extern "C" fn(*mut u32, *mut u32) -> u32, get: unsafe extern "C" fn(*mut *mut u8, *mut u8) -> u32) -> Vec<Vec<u8>> {
    let (mut n, mut bytes) = (0, 0);
    unsafe { sizes(&mut n, &mut bytes) };
    let mut p = vec![core::ptr::null_mut(); n as usize + 1];
    let mut b = vec![0u8; bytes as usize + 1];
    unsafe { get(p.as_mut_ptr(), b.as_mut_ptr()) };
    b.truncate(bytes as usize);
    b.split(|&c| c == 0).take(n as usize).map(|s| s.to_vec()).collect()
}
pub fn args() -> Vec<Vec<u8>> {
    strings(args_sizes_get, args_get)
}
pub fn environ() -> Vec<Vec<u8>> {
    strings(environ_sizes_get, environ_get)
}
/// Sleeps until `deadline` (monotonic ns) or optionally until there is input.
pub fn wait(deadline: Option<u64>, input: Option<u32>) -> bool {
    let mut s = [Sub::default(); 2];
    let mut n = 0;
    if let Some(d) = deadline {
        s[n] = Sub { user: 1, tag: 0, pad: [0; 7], a: 1, timeout: d.saturating_sub(now(1)), precision: 0, flags: 0 };
        n += 1;
    }
    if let Some(fd) = input {
        s[n] = Sub { user: 2, tag: 1, a: fd, ..Sub::default() };
        n += 1;
    }
    if n == 0 {
        return false;
    }
    let mut ev = [Event::default(); 2];
    let mut got = 0;
    if unsafe { poll_oneoff(s.as_ptr(), ev.as_mut_ptr(), n as u32, &mut got) } != 0 {
        // Without poll support, the blocking read does the waiting.
        return input.is_some();
    }
    ev[..got as usize].iter().any(|e| e.user == 2)
}
pub fn exit(code: u32) -> ! {
    unsafe { proc_exit(code) }
}
