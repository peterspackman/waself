//! The translator for JavaScript hosts: for code that appears at run time and programs dropped on a
//! page.

use std::alloc::{GlobalAlloc, Layout, System};
use waself_lift::elf::Image;
use waself_lift::link::{self, Bundle, Item, Kind};

static mut RESULT: [u32; 8] = [0; 8];

/// Room for one large zeroed buffer, such as a program with most parts absent. Untouched pages of it
/// take no memory, unlike those of an allocation that has to be cleared.
const ROOM: usize = 128 << 20;
#[repr(align(65536))]
struct Room([u8; ROOM]);
static mut SPARE: Room = Room([0; ROOM]);
static mut TAKEN: bool = false;

struct Alloc;
#[global_allocator]
static ALLOC: Alloc = Alloc;
fn spare() -> *mut u8 {
    &raw mut SPARE as *mut u8
}
unsafe impl GlobalAlloc for Alloc {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        System.alloc(l)
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if TAKEN || l.size() < 16 << 20 || l.size() > ROOM || l.align() > 65536 {
            return System.alloc_zeroed(l);
        }
        TAKEN = true;
        spare()
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if p != spare() {
            return System.dealloc(p, l);
        }
        p.write_bytes(0, l.size());
        TAKEN = false;
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        if p != spare() {
            return System.realloc(p, l, n);
        }
        let q = System.alloc(Layout::from_size_align_unchecked(n, l.align()));
        if !q.is_null() {
            std::ptr::copy_nonoverlapping(p, q, l.size().min(n));
            self.dealloc(p, l);
        }
        q
    }
}

#[link(wasm_import_module = "host")]
extern "C" {
    fn progress(done: u32, total: u32);
    fn failed(p: *const u8, n: u32);
}

fn fail(s: &str) {
    unsafe { failed(s.as_ptr(), s.len() as u32) }
}

#[no_mangle]
pub extern "C" fn start() {
    std::panic::set_hook(Box::new(|i| fail(&i.to_string())));
}
/// Buffers owned here until JS calls `free`.
static mut OUT: [Vec<u8>; 2] = [Vec::new(), Vec::new()];

#[no_mangle]
pub extern "C" fn alloc(n: u32) -> *mut u8 {
    if n == 0 {
        return std::ptr::NonNull::<u8>::dangling().as_ptr();
    }
    // Uninitialised: JS overwrites all `n` bytes.
    unsafe { std::alloc::alloc(std::alloc::Layout::from_size_align_unchecked(n as usize, 1)) }
}
#[no_mangle]
pub unsafe extern "C" fn free(p: *mut u8, n: u32) {
    let out = &mut *&raw mut OUT;
    for slot in out.iter_mut() {
        if !slot.is_empty() && slot.as_ptr() == p {
            *slot = Vec::new();
            return;
        }
    }
    if n > 0 {
        std::alloc::dealloc(p, std::alloc::Layout::from_size_align_unchecked(n as usize, 1));
    }
}
unsafe fn take(p: *mut u8, n: u32) -> Vec<u8> {
    if n == 0 {
        return Vec::new();
    }
    Vec::from_raw_parts(p, n as usize, n as usize)
}
fn give(i: usize, v: Vec<u8>) {
    unsafe {
        RESULT[i] = v.as_ptr() as u32;
        RESULT[i + 1] = v.len() as u32;
        (*&raw mut OUT)[i / 2] = v;
    }
}

/// Files with more to translate.
static mut OPEN: Vec<Option<link::Late>> = vec![];

/// Translates memory (`elf` = 0, at `lo`) or a file (to be loaded at `lo`), which is consumed. Returns
/// the module, the kernel's entry list, the number of functions, and a handle for `more`, or 0.
#[no_mangle]
pub unsafe extern "C" fn late(p: *mut u8, n: u32, elf: u32, lo: u32, pc: u32, cpu: u32, cache: u32, fuel: u32, table: u32) -> *const u32 {
    let mut mem = take(p, n);
    let im = if elf != 0 {
        match Image::load(&mem, lo) {
            Ok(im) => im,
            Err(e) => {
                fail(&e);
                return std::ptr::null();
            }
        }
    } else {
        Image::raw(std::mem::take(&mut mem), lo, pc)
    };
    drop(mem);
    let open = &mut *&raw mut OPEN;
    open.push(Some(link::Late::new(im)));
    let r = more(open.len() as u32, pc, cpu, cache, fuel, table);
    if elf == 0 {
        open.pop();
    }
    r
}
/// A file fetched in parts: see `far`. Returns the handle for `more`.
#[no_mangle]
pub unsafe extern "C" fn far(p: *mut u8, n: u32) -> *const u32 {
    let Some(l) = waself_lift::far::open(&take(p, n)) else { return std::ptr::null() };
    let open = &mut *&raw mut OPEN;
    open.push(Some(l));
    RESULT[5] = open.len() as u32;
    &raw const RESULT as *const u32
}
/// Parts of it: offsets and lengths.
#[no_mangle]
pub unsafe extern "C" fn supply(p: *mut u8, n: u32, r: *mut u8, m: u32, which: u32) {
    let (b, r) = (take(p, n), take(r, m));
    let word = |i: usize| u32::from_le_bytes(r[i..i + 4].try_into().unwrap());
    let r: Vec<(u32, u32)> = (0..r.len() / 8).map(|i| (word(8 * i), word(8 * i + 4))).collect();
    if let Some(l) = &mut (&mut *&raw mut OPEN)[which as usize - 1] {
        l.supply(&b, &r);
    }
}
#[no_mangle]
pub unsafe extern "C" fn again(which: u32) {
    if let Some(l) = &mut (&mut *&raw mut OPEN)[which as usize - 1] {
        l.again();
    }
}
/// Unpacks `.lzma`, zstd and bzip2.
#[no_mangle]
pub unsafe extern "C" fn unpack(p: *mut u8, n: u32) -> *const u32 {
    let b = take(p, n);
    let hint = if b.len() >= 13 {
        let s = u64::from_le_bytes(b[5..13].try_into().unwrap());
        if s != u64::MAX && s <= 256 << 20 { s as usize } else { 0 }
    } else {
        0
    };
    let mut v = Vec::with_capacity(hint);
    let r = lzma_rust2::LzmaReader::new_mem_limit(&b[..], u32::MAX, None);
    if r.and_then(|mut r| std::io::Read::read_to_end(&mut r, &mut v)).is_err() {
        return std::ptr::null();
    }
    give(0, v);
    &raw const RESULT as *const u32
}
#[no_mangle]
pub unsafe extern "C" fn unzstd(p: *mut u8, n: u32) -> *const u32 {
    let b = take(p, n);
    let (mut v, mut rest) = (vec![], &b[..]);
    while !rest.is_empty() {
        let r = ruzstd::decoding::StreamingDecoder::new(&mut rest);
        if !r.is_ok_and(|mut r| std::io::Read::read_to_end(&mut r, &mut v).is_ok()) {
            return std::ptr::null();
        }
    }
    give(0, v);
    &raw const RESULT as *const u32
}
#[no_mangle]
pub unsafe extern "C" fn unbzip2(p: *mut u8, n: u32) -> *const u32 {
    let (b, mut v) = (take(p, n), vec![]);
    if std::io::Read::read_to_end(&mut bzip2_rs::DecoderReader::new(&b[..]), &mut v).is_err() {
        return std::ptr::null();
    }
    give(0, v);
    &raw const RESULT as *const u32
}
/// Relaxed SIMD behaviour: see `gen::HOST`.
#[no_mangle]
pub extern "C" fn host(bits: u32) {
    waself_lift::gen::HOST.store(bits, std::sync::atomic::Ordering::Relaxed);
}
#[no_mangle]
pub unsafe extern "C" fn tune(piece: u32) {
    link::PIECE = piece;
}
#[no_mangle]
pub unsafe extern "C" fn more(which: u32, pc: u32, cpu: u32, cache: u32, fuel: u32, table: u32) -> *const u32 {
    let open = &mut *&raw mut OPEN;
    let slot = &mut open[which as usize - 1];
    let Some(l) = slot else { return std::ptr::null() };
    let r = l.more(pc, [cpu, cache, fuel], table);
    RESULT[6] = 0;
    if let link::More::Need(v) = &r {
        give(0, v.iter().flat_map(|r| [r.0.to_le_bytes(), r.1.to_le_bytes()]).flatten().collect());
        RESULT[5] = which;
        RESULT[6] = 1;
        return &raw const RESULT as *const u32;
    }
    let left = !l.finished();
    if !left {
        *slot = None;
    }
    let link::More::Code(m, l, n) = r else { return std::ptr::null() };
    give(0, m);
    give(2, l);
    RESULT[4] = n;
    RESULT[5] = if left { which } else { 0 };
    &raw const RESULT as *const u32
}

/// Second tier: see `Late::learn`. `calls` are triples of numbers. Returns the same as `late`, but
/// whether everything was redone instead of the handle.
#[no_mangle]
pub unsafe extern "C" fn learn(calls: *mut u8, n: u32, which: u32, least: u32, cpu: u32, cache: u32, fuel: u32, table: u32) -> *const u32 {
    let b = take(calls, n);
    let word = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    let calls: Vec<_> = (0..b.len() / 12).map(|i| (word(12 * i), word(12 * i + 4), word(12 * i + 8))).collect();
    let Some(Some(l)) = (&mut *&raw mut OPEN).get_mut(which as usize - 1) else { return std::ptr::null() };
    let link::More::Code(m, list, n) = l.learn(&calls, least, [cpu, cache, fuel], table) else { return std::ptr::null() };
    give(0, m);
    give(2, list);
    RESULT[4] = n;
    RESULT[5] = l.whole_again() as u32;
    RESULT[6] = 0;
    &raw const RESULT as *const u32
}

struct Reader(Vec<u8>, usize);
impl Reader {
    fn num(&mut self) -> u32 {
        self.1 += 4;
        u32::from_le_bytes(self.0[self.1 - 4..self.1].try_into().unwrap())
    }
    fn bytes(&mut self) -> Vec<u8> {
        let n = self.num() as usize;
        self.1 += n;
        self.0[self.1 - n..self.1].to_vec()
    }
    fn list(&mut self) -> Vec<Vec<u8>> {
        (0..self.num()).map(|_| self.bytes()).collect()
    }
}

/// An ELF file's interpreter, if any, and its libraries, one per line.
#[no_mangle]
pub unsafe extern "C" fn needs(p: *mut u8, n: u32) -> *const u32 {
    match Image::headers(&take(p, n)) {
        Ok(h) => {
            let mut s = h.interp.unwrap_or_default();
            h.needed.iter().for_each(|n| {
                s.push('\n');
                s.push_str(n);
            });
            give(0, s.into_bytes());
            &raw const RESULT as *const u32
        }
        Err(e) => {
            fail(&e);
            std::ptr::null()
        }
    }
}

/// Links a program. Input: kernel, features, program, directory, arguments, environment, and files
/// (kind, mode, time, path, contents or target).
#[no_mangle]
pub unsafe extern "C" fn convert(p: *mut u8, n: u32) -> *const u32 {
    let mut r = Reader(take(p, n), 0);
    let kernel = r.bytes();
    let features = r.num();
    let (program, cwd, args, env) = (r.bytes(), r.bytes(), r.list(), r.list());
    let files = (0..r.num())
        .map(|_| {
            let (kind, mode, mtime, path, data) = (r.num(), r.num(), r.num(), r.bytes(), r.bytes());
            let kind = match kind {
                0 => Kind::File(data),
                1 => Kind::Dir,
                _ => Kind::Link(data),
            };
            Item { path, mode, mtime, kind }
        })
        .collect();
    drop(r);
    let b = Bundle { files, program, args, env, cwd, replace_args: true, everything: false, names: false, features, used: Default::default(), away: Default::default() };
    match link::build(&kernel, &b, &|i, n| progress(i as u32, n as u32)) {
        Ok((m, rep)) => {
            give(0, m);
            RESULT[2] = rep.functions;
            RESULT[3] = rep.instructions as u32;
            RESULT[4] = rep.machine as u32;
            RESULT[5] = rep.wasm as u32;
            &raw const RESULT as *const u32
        }
        Err(e) => {
            fail(&e);
            std::ptr::null()
        }
    }
}
