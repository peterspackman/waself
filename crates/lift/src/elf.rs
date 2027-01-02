//! Reads an ELF file as the kernel and `ld.so` would, plus what helps to find code: symbols,
//! relocations, unwind tables.

use crate::map::HashMap;
use std::collections::BTreeMap;

fn u16_(b: &[u8], o: usize) -> u16 {
    b.get(o..o + 2).map_or(0, |x| u16::from_le_bytes(x.try_into().unwrap()))
}
fn u32_(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map_or(0, |x| u32::from_le_bytes(x.try_into().unwrap()))
}
fn u64_(b: &[u8], o: usize) -> u64 {
    b.get(o..o.wrapping_add(8)).map_or(0, |x| u64::from_le_bytes(x.try_into().unwrap()))
}

#[derive(Clone, Debug)]
pub struct Seg {
    pub addr: u32,
    pub memsz: u32,
    pub filesz: u32,
    pub off: u32,
    pub exec: bool,
    pub write: bool,
}

/// An FDE of the unwind table.
#[derive(Clone, Debug, Default)]
pub struct Fde {
    pub start: u32,
    pub end: u32,
    /// Landing pads. May lie in another FDE (the `.cold` half).
    pub pads: Vec<u32>,
}

/// An ELF file at its load address.
pub struct Image {
    pub base: u32,
    pub entry: u32,
    pub pie: bool,
    pub interp: Option<String>,
    pub needed: Vec<String>,
    pub runpath: Option<String>,
    pub segs: Vec<Seg>,
    /// Memory from `lo`, relative relocations applied.
    pub lo: u32,
    pub mem: Vec<u8>,
    pub fdes: Vec<Fde>,
    pub funcs: BTreeMap<u32, String>,
    /// Code addresses that appear in data.
    pub pointers: Vec<u32>,
    pub soname: String,
    /// Exported functions; `true` for IFUNCs.
    pub exports: HashMap<String, (u32, bool)>,
    /// Relocated words with the address of a function.
    pub slots: Vec<(u32, String)>,
    /// Subset of `slots` where calls may not follow the C ABI: functions of this file, and profiling hooks
    /// (`mcount`/`fentry`), which preserve registers. With the function, or 0.
    pub odd_slots: HashMap<u32, u32>,
    /// Functions of other files that data points to.
    pub wanted: Vec<String>,
    pub expected: HashMap<u32, u32>,
    /// Functions may not follow the C ABI.
    pub strict: bool,
    /// Null pointers have to fault.
    pub nulls: bool,
    /// JIT code or the like, whose functions may return flags (SBCL).
    pub raw: bool,
    /// Address range of the symbol names.
    pub names: (u32, u32),
    /// Exports under older symbol versions.
    pub old: Vec<(String, u32)>,
    pub part: Option<crate::far::Part>,
}

/// Checks a file without translating it.
pub struct Header {
    pub pie: bool,
    pub lo: u64,
    pub hi: u64,
    /// What the load address must be a multiple of.
    pub align: u64,
}

pub fn is_elf(b: &[u8]) -> bool {
    b.len() > 64 && b.starts_with(b"\x7fELF")
}

pub fn header(b: &[u8]) -> Result<Header, String> {
    if !is_elf(b) {
        return Err("not an ELF file".into());
    }
    if b[4] != 2 || b[5] != 1 {
        return Err("only 64-bit little-endian ELF files are supported".into());
    }
    let m = u16_(b, 18);
    if m != 62 {
        let name = match m {
            3 => "i386",
            40 => "ARM",
            183 => "AArch64",
            243 => "RISC-V",
            _ => "another architecture",
        };
        return Err(format!("this ELF file is for {name}; only x86-64 is supported"));
    }
    let t = u16_(b, 16);
    if t != 2 && t != 3 {
        return Err("not an executable or shared library".into());
    }
    let (mut lo, mut hi, mut align) = (u64::MAX, 0, 4096);
    for p in phdrs(b).filter(|p| p.typ == 1) {
        align = align.max(p.align);
        lo = lo.min(p.vaddr & !4095);
        hi = hi.max(p.vaddr + p.memsz);
    }
    if hi == 0 {
        return Err("nothing to load in this ELF file".into());
    }
    if !align.is_power_of_two() || align > 1 << 30 {
        align = 4096;
    }
    Ok(Header { pie: t == 3, lo, hi, align })
}

struct Ph {
    typ: u32,
    flags: u32,
    off: u64,
    vaddr: u64,
    filesz: u64,
    memsz: u64,
    align: u64,
}

fn phdrs(b: &[u8]) -> impl Iterator<Item = Ph> + '_ {
    let (off, sz, n) = (u64_(b, 32) as usize, u16_(b, 54) as usize, u16_(b, 56) as usize);
    (0..n).map(move |i| {
        let p = off + i * sz;
        Ph {
            typ: u32_(b, p),
            flags: u32_(b, p + 4),
            off: u64_(b, p + 8),
            vaddr: u64_(b, p + 16),
            filesz: u64_(b, p + 32),
            memsz: u64_(b, p + 40),
            align: u64_(b, p + 48),
        }
    })
}

impl Image {
    /// Drops what is only needed to find functions.
    pub fn found(&mut self) {
        (self.funcs, self.exports, self.pointers, self.wanted, self.old) = Default::default();
    }
    pub fn load(b: &[u8], base: u32) -> Result<Image, String> {
        Self::parse(b, base, true)
    }
    /// DT_NEEDED only, without mapping the file.
    pub fn headers(b: &[u8]) -> Result<Image, String> {
        let h = header(b)?;
        let mut im = Image {
            base: 0,
            entry: u64_(b, 24) as u32,
            pie: h.pie,
            interp: None,
            needed: vec![],
            runpath: None,
            segs: vec![],
            lo: h.lo as u32,
            mem: vec![],
            fdes: vec![],
            funcs: BTreeMap::new(),
            pointers: vec![],
            names: (0, 0),
            wanted: vec![],
            old: vec![],
            soname: String::new(),
            exports: HashMap::default(),
            slots: vec![],
            odd_slots: HashMap::default(),
            expected: HashMap::default(),
            strict: false,
            nulls: true,
            raw: false,
            part: None,
        };
        let mut loads: Vec<(u64, u64, u64)> = vec![];
        let mut dyn_off: Option<(usize, usize)> = None;
        for p in phdrs(b) {
            match p.typ {
                1 => loads.push((p.vaddr, p.off, p.filesz)),
                2 => dyn_off = Some((p.off as usize, p.filesz as usize)),
                3 => {
                    let s = b.get(p.off as usize..(p.off + p.filesz) as usize).ok_or("truncated ELF file")?;
                    im.interp = Some(String::from_utf8_lossy(s).trim_end_matches('\0').to_string());
                }
                _ => {}
            }
        }
        let v2f = |v: u64| -> Option<usize> {
            loads.iter().find(|&&(va, _, fs)| v >= va && v - va < fs).map(|&(va, off, _)| (off + (v - va)) as usize)
        };
        let cstr_at = |o: usize| -> String {
            let s = b.get(o..).unwrap_or(&[]);
            let n = s.iter().position(|&c| c == 0).unwrap_or(0);
            String::from_utf8_lossy(&s[..n]).into_owned()
        };
        if let Some((off, sz)) = dyn_off {
            let mut a = off;
            let end = off.saturating_add(sz).min(b.len());
            let mut needed = vec![];
            let (mut strtab, mut soname, mut runpath, mut rpath) = (None, None, None, None);
            while a + 16 <= end {
                let (t, v) = (u64_(b, a), u64_(b, a + 8));
                match t {
                    0 => break,
                    1 => needed.push(v),
                    5 => strtab = Some(v),
                    14 => soname = Some(v),
                    15 => rpath = Some(v),
                    29 => runpath = Some(v),
                    _ => {}
                }
                a += 16;
            }
            if let Some(st) = strtab.and_then(v2f) {
                im.needed = needed.iter().map(|&n| cstr_at(st + n as usize)).collect();
                im.soname = soname.map(|n| cstr_at(st + n as usize)).unwrap_or_default();
                im.runpath = runpath.or(rpath).map(|n| cstr_at(st + n as usize));
            }
        }
        Ok(im)
    }
    fn parse(b: &[u8], base: u32, full: bool) -> Result<Image, String> {
        let h = header(b)?;
        if base as u64 + h.hi > 0xf000_0000 {
            return Err(format!("linked at {:#x}, beyond what 32-bit memory can hold", h.lo));
        }
        let lo = base + h.lo as u32;
        let mut im = Image {
            base,
            entry: base + u64_(b, 24) as u32,
            pie: h.pie,
            interp: None,
            needed: vec![],
            runpath: None,
            segs: vec![],
            lo,
            mem: vec![0; (h.hi - h.lo) as usize],
            fdes: vec![],
            funcs: BTreeMap::new(),
            pointers: vec![],
            names: (0, 0),
            wanted: vec![],
            old: vec![],
            soname: String::new(),
            exports: HashMap::default(),
            slots: vec![],
            odd_slots: HashMap::default(),
            expected: HashMap::default(),
            strict: false,
            nulls: true,
            raw: false,
            part: None,
        };
        let mut dynamic = 0;
        let mut eh = 0;
        for p in phdrs(b) {
            match p.typ {
                1 => {
                    let s = (p.vaddr - h.lo) as usize;
                    let e = (p.off as usize + p.filesz as usize).min(b.len());
                    let src = b.get(p.off as usize..e).ok_or("truncated ELF file")?;
                    im.mem[s..s + src.len()].copy_from_slice(src);
                    im.segs.push(Seg {
                        addr: base + p.vaddr as u32,
                        memsz: p.memsz as u32,
                        filesz: p.filesz as u32,
                        off: p.off as u32,
                        exec: p.flags & 1 != 0,
                        write: p.flags & 2 != 0,
                    });
                }
                2 => dynamic = base + p.vaddr as u32,
                3 => {
                    let s = b.get(p.off as usize..(p.off + p.filesz) as usize).ok_or("truncated ELF file")?;
                    im.interp = Some(String::from_utf8_lossy(s).trim_end_matches('\0').to_string());
                }
                0x6474e550 => eh = base + p.vaddr as u32,
                _ => {}
            }
        }
        if dynamic != 0 {
            im.dynamic(dynamic);
        }
        if !full {
            return Ok(im);
        }
        im.symbols(b);
        if eh != 0 {
            im.unwind(eh);
        }
        if im.fdes.is_empty() {
            im.eh_frame_section(b);
        }
        im.data_pointers();
        // ld.so (thread-local storage), Go, OCaml, Haskell, LuaJIT.
        im.strict = im.funcs.values().any(|n| n == "__tls_get_addr" || n.starts_with("caml_") || n.starts_with("stg_") || n.starts_with("lj_vm"))
            || im.segs.iter().filter(|s| !s.exec && s.filesz >= 14).any(|s| {
                let d = im.at(s.addr);
                d[..d.len().min(s.filesz as usize)].windows(14).any(|w| w == b"\xff Go buildinf:")
            });
        Ok(im)
    }

    /// An image of raw memory: code made at run time.
    pub fn raw(mem: Vec<u8>, lo: u32, entry: u32) -> Image {
        let n = mem.len() as u32;
        Image {
            base: 0,
            entry,
            pie: false,
            interp: None,
            needed: vec![],
            runpath: None,
            segs: vec![Seg { addr: lo, memsz: n, filesz: n, off: 0, exec: true, write: true }],
            lo,
            mem,
            fdes: vec![],
            funcs: BTreeMap::new(),
            pointers: vec![],
            names: (0, 0),
            wanted: vec![],
            old: vec![],
            soname: String::new(),
            exports: HashMap::default(),
            slots: vec![],
            odd_slots: HashMap::default(),
            expected: HashMap::default(),
            strict: true,
            nulls: true,
            raw: true,
            part: None,
        }
    }

    pub fn end(&self) -> u32 {
        self.lo + self.mem.len() as u32
    }
    pub fn at(&self, a: u32) -> &[u8] {
        a.checked_sub(self.lo).and_then(|o| self.mem.get(o as usize..)).unwrap_or(&[])
    }
    /// A 16-byte read-only constant (not for demand-paged images).
    pub fn ro16(&self, a: u32) -> Option<[u64; 2]> {
        if self.part.is_some() {
            return None;
        }
        let end = a.checked_add(16)?;
        if !self.segs.iter().any(|s| !s.write && a >= s.addr && end <= s.addr + s.filesz) {
            return None;
        }
        let b = self.at(a);
        (b.len() >= 16).then(|| [u64_(b, 0), u64_(b, 8)])
    }
    /// Records a decision based on these bytes: they may not have arrived yet.
    pub fn need(&self, a: u32, b: u32) {
        if let Some(p) = &self.part {
            p.need(a, b);
        }
    }
    pub fn u32(&self, a: u32) -> Option<u32> {
        self.need(a, a.saturating_add(4));
        self.at(a).get(..4).map(|x| u32::from_le_bytes(x.try_into().unwrap()))
    }
    pub fn u64(&self, a: u32) -> Option<u64> {
        self.need(a, a.saturating_add(8));
        self.at(a).get(..8).map(|x| u64::from_le_bytes(x.try_into().unwrap()))
    }
    pub fn is_code(&self, a: u32) -> bool {
        self.segs.iter().any(|s| s.exec && a >= s.addr && a - s.addr < s.filesz)
    }
    fn cstr(&self, a: u32) -> String {
        let s = self.at(a);
        let n = s.iter().position(|&c| c == 0).unwrap_or(0);
        String::from_utf8_lossy(&s[..n]).into_owned()
    }

    /// The FDE that covers `a`.
    pub fn fde_at(&self, a: u32) -> Option<&Fde> {
        let i = self.fdes.partition_point(|f| f.start <= a);
        i.checked_sub(1).map(|i| &self.fdes[i]).filter(|f| a < f.end)
    }

    fn dynamic(&mut self, mut a: u32) {
        let mut tags: BTreeMap<u64, u64> = BTreeMap::new();
        let mut needed = vec![];
        while let (Some(t), Some(v)) = (self.u64(a), self.u64(a + 8)) {
            match t {
                0 => break,
                1 => needed.push(v),
                _ => {
                    tags.insert(t, v);
                }
            }
            a += 16;
        }
        let ptr = |t: u64| tags.get(&t).map(|&v| self.base + v as u32);
        if let Some(st) = ptr(5) {
            self.needed = needed.iter().map(|&n| self.cstr(st + n as u32)).collect();
            self.soname = tags.get(&14).map(|&n| self.cstr(st + n as u32)).unwrap_or_default();
            self.runpath = tags.get(&29).or(tags.get(&15)).map(|&n| self.cstr(st + n as u32));
        }
        let mut found = vec![];
        // Exports. The table has no length, but the strings follow it.
        if let (Some(sy), Some(st)) = (ptr(6), ptr(5)) {
            let mut s = sy;
            let (first, versions) = (s, ptr(0x6fff_fff0));
            while s + 24 <= self.end() && (s < st || st < sy) {
                let info = self.at(s)[4];
                let shndx = u16_(self.at(s), 6);
                let v = self.u64(s + 8).unwrap_or(0);
                if self.u32(s).unwrap_or(0) as usize > self.mem.len() {
                    break;
                }
                if shndx != 0 && matches!(info & 15, 2 | 10) {
                    let name = self.cstr(st + self.u32(s).unwrap_or(0));
                    let hidden = versions.is_some_and(|v| u16_(self.at(v + (s - first) / 24 * 2), 0) & 0x8000 != 0);
                    // Old versions of a function stay for old programs.
                    if info >> 4 != 0 && !hidden {
                        self.exports.insert(name.clone(), (self.base + v as u32, info & 15 == 10));
                    } else if hidden {
                        self.old.push((name.clone(), self.base + v as u32));
                    }
                    found.push((self.base + v as u32, name));
                }
                s += 24;
            }
        }
        for (a, n) in found {
            if self.is_code(a) {
                self.funcs.entry(a).or_insert(n);
            }
        }
        let init = |t: u64| tags.get(&t).map(|&v| v as u32);
        for t in [12, 13] {
            if let Some(a) = ptr(t) {
                self.pointers.push(a);
            }
        }
        if let (Some(a), Some(n)) = (ptr(5), init(10)) {
            self.names = (a, a + n);
        }
        // Relocations: RELA (7, 8), JMPREL (23, 2) and the compact RELR (36, 35).
        let mut rel = vec![];
        for (at, sz) in [(ptr(7), init(8)), (ptr(23), init(2))] {
            if let (Some(at), Some(sz)) = (at, sz) {
                for i in 0..sz / 24 {
                    let r = at + i * 24;
                    let (o, i, ad) = (self.u64(r).unwrap_or(0), self.u64(r + 8).unwrap_or(0), self.u64(r + 16).unwrap_or(0));
                    if let (1, Some(st), Some(sy)) = (i as u32, ptr(5), ptr(6)) {
                        self.wanted.push(self.cstr(st + self.u32(sy + 24 * (i >> 32) as u32).unwrap_or(0)));
                    }
                    if let (6 | 7, Some(st), Some(sy)) = (i as u32, ptr(5), ptr(6)) {
                        let slot = self.base.wrapping_add(o as u32);
                        let sym = sy + 24 * (i >> 32) as u32;
                        let name = self.cstr(st + self.u32(sym).unwrap_or(0));
                        // The section is 0 for symbols of other files.
                        let own = self.u32(sym + 4).is_some_and(|v| v >> 16 != 0).then(|| self.base.wrapping_add(self.u32(sym + 8).unwrap_or(0)));
                        if own.is_some() || name.contains("mcount") || name.contains("fentry") {
                            self.odd_slots.insert(slot, own.unwrap_or(0));
                        }
                        self.slots.push((slot, name));
                    }
                    if i as u32 == 7 {
                        // Before binding, the slot leads to the PLT's resolver.
                        if let Some(v) = self.u64(self.base.wrapping_add(o as u32)).filter(|&v| v != 0) {
                            self.pointers.push(self.base.wrapping_add(v as u32));
                        }
                    }
                    // Hand-written functions may have no other trace.
                    if let (1 | 6 | 7, Some(sy)) = (i as u32, ptr(6)) {
                        let sym = sy + 24 * (i >> 32) as u32;
                        if self.u32(sym + 4).is_some_and(|v| v >> 16 != 0 && matches!(v & 15, 0 | 2)) {
                            self.pointers.push(self.base.wrapping_add(self.u32(sym + 8).unwrap_or(0)).wrapping_add(ad as u32));
                        }
                    }
                    // Only known when the program runs. What the file has there may look like an address in
                    // a large file, and this may be a table that code jumps through.
                    if matches!(i as u32, 1 | 6) {
                        let o = self.base.wrapping_add(o as u32).wrapping_sub(self.lo) as usize;
                        if let Some(d) = self.mem.get_mut(o..o + 8) {
                            d.fill(0);
                        }
                    }
                    if matches!(i as u32, 8 | 37) {
                        rel.push((self.base.wrapping_add(o as u32), Some(ad as u32)));
                    }
                }
            }
        }
        if let (Some(at), Some(sz)) = (ptr(36), init(35)) {
            let mut place = 0u32;
            for i in 0..sz / 8 {
                let w = self.u64(at + i * 8).unwrap_or(0);
                if w & 1 == 0 {
                    place = self.base + w as u32;
                    rel.push((place, None));
                    place += 8;
                } else {
                    for j in 0..63 {
                        if w >> (j + 1) & 1 != 0 {
                            rel.push((place + j * 8, None));
                        }
                    }
                    place += 63 * 8;
                }
            }
        }
        for (place, addend) in rel {
            let v = addend.unwrap_or_else(|| self.u64(place).unwrap_or(0) as u32);
            let v = self.base.wrapping_add(v);
            let o = place.wrapping_sub(self.lo) as usize;
            if let Some(d) = self.mem.get_mut(o..o + 8) {
                d.copy_from_slice(&(v as u64).to_le_bytes());
            }
            self.pointers.push(v);
        }
    }

    fn symbols(&mut self, b: &[u8]) {
        let secs: Vec<_> = sections_raw(b).collect();
        for &(_, typ, _, off, size, link) in &secs {
            if typ != 2 {
                continue;
            }
            let strs = secs.get(link as usize).map_or(0, |s| s.3 as usize);
            for i in 0..size as usize / 24 {
                let s = off as usize + i * 24;
                let info = b.get(s + 4).copied().unwrap_or(0);
                if u16_(b, s + 6) != 0 && matches!(info & 15, 2 | 10) {
                    let a = self.base.wrapping_add(u64_(b, s + 8) as u32);
                    if self.is_code(a) {
                        let n = strs + u32_(b, s) as usize;
                        let tail = b.get(n..).unwrap_or(&[]);
                        let end = tail.iter().position(|&c| c == 0).unwrap_or(tail.len());
                        self.funcs.insert(a, String::from_utf8_lossy(&tail[..end]).into_owned());
                    }
                }
            }
        }
    }

    /// Without relocations (non-PIE) any aligned word in the data may be a code address.
    fn data_pointers(&mut self) {
        if !self.pie {
            let has_rodata = self.segs.iter().any(|t| !t.exec && !t.write);
            let mut found = vec![];
            for s in &self.segs {
                if s.exec && self.segs.len() > 1 && !s.write && has_rodata {
                    continue;
                }
                let a0 = (s.addr + 7) & !7;
                let end = s.addr.saturating_add(s.filesz);
                if a0 >= end {
                    continue;
                }
                let slice = self.at(a0);
                let len = ((end - a0) as usize).min(slice.len());
                for c in slice[..len].chunks_exact(8) {
                    let v = u64::from_le_bytes(c.try_into().unwrap());
                    if v != 0 && v >> 32 == 0 && self.is_code(v as u32) {
                        found.push(v as u32);
                    }
                }
            }
            self.pointers.extend(found);
        }
        let mut p = std::mem::take(&mut self.pointers);
        p.retain(|&a| self.is_code(a));
        p.sort_unstable();
        p.dedup();
        self.pointers = p;
    }

    fn unwind(&mut self, hdr: u32) {
        let h = self.at(hdr);
        if h.len() < 12 || h[0] != 1 {
            return;
        }
        let (enc_ptr, enc_cnt, enc_tab) = (h[1], h[2], h[3]);
        let mut p = hdr + 4;
        self.encoded(&mut p, enc_ptr, hdr);
        let n = self.encoded(&mut p, enc_cnt, hdr).unwrap_or(0);
        if enc_tab != 0x3b {
            return;
        }
        let mut cies = HashMap::default();
        for i in 0..n {
            let fde = hdr.wrapping_add(self.u32(p + i * 8 + 4).unwrap_or(0));
            if let Some(f) = self.fde(fde, &mut cies) {
                self.fdes.push(f);
            }
        }
        self.sort_fdes();
    }

    fn sort_fdes(&mut self) {
        self.fdes.sort_by_key(|f| f.start);
        self.fdes.dedup_by_key(|f| f.start);
    }

    /// Static executables may lack `.eh_frame_hdr`; walk the section itself.
    fn eh_frame_section(&mut self, b: &[u8]) {
        let Some(s) = sections_raw(b).find(|s| s.0 == b".eh_frame") else { return };
        let mut a = self.base + s.2 as u32;
        let end = a + s.4 as u32;
        let mut cies = HashMap::default();
        while a + 8 < end {
            let n = self.u32(a).unwrap_or(0);
            if n == 0 || n == !0 {
                break;
            }
            if self.u32(a + 4) != Some(0) {
                if let Some(f) = self.fde(a, &mut cies) {
                    self.fdes.push(f);
                }
            }
            a += n + 4;
        }
        self.sort_fdes();
    }

    fn uleb(&self, p: &mut u32) -> u32 {
        let (mut v, mut s) = (0u64, 0);
        loop {
            let x = self.at(*p).first().copied().unwrap_or(0);
            *p += 1;
            if s < 64 {
                v |= ((x & 0x7f) as u64) << s;
            }
            s += 7;
            if x & 0x80 == 0 {
                return v as u32;
            }
        }
    }

    /// A DWARF encoded pointer. `Some(0)` for null.
    fn encoded(&self, p: &mut u32, enc: u8, datarel: u32) -> Option<u32> {
        if enc == 0xff {
            return None;
        }
        let at = *p;
        let raw = match enc & 15 {
            0 | 4 | 12 => {
                *p += 8;
                self.u64(at)? as u32
            }
            1 | 9 => self.uleb(p),
            2 => {
                *p += 2;
                u16_(self.at(at), 0) as u32
            }
            10 => {
                *p += 2;
                u16_(self.at(at), 0) as i16 as u32
            }
            3 | 11 => {
                *p += 4;
                self.u32(at)?
            }
            _ => return None,
        };
        if raw == 0 {
            return Some(0);
        }
        let v = match enc & 0x70 {
            0x10 => raw.wrapping_add(at),
            0x30 => raw.wrapping_add(datarel),
            _ => raw,
        };
        if enc & 0x80 != 0 {
            return self.u64(v).map(|x| x as u32);
        }
        Some(v)
    }

    fn cie_info(&self, cie: u32) -> Option<(u8, u8, bool)> {
        let mut p = cie + 8;
        let ver = *self.at(p).first()?;
        p += 1;
        let s = self.at(p);
        let aug_len = s.iter().position(|&c| c == 0)?;
        let aug = &s[..aug_len];
        p += aug_len as u32 + 1;
        self.uleb(&mut p);
        self.uleb(&mut p);
        if ver == 1 {
            p += 1;
        } else {
            self.uleb(&mut p);
        }
        let (mut enc, mut lsda) = (0, 0xff);
        let has_z = aug.first() == Some(&b'z');
        if has_z {
            self.uleb(&mut p);
            for &c in &aug[1..] {
                let x = *self.at(p).first()?;
                match c {
                    b'R' => {
                        enc = x;
                        p += 1;
                    }
                    b'L' => {
                        lsda = x;
                        p += 1;
                    }
                    b'P' => {
                        p += 1;
                        self.encoded(&mut p, x, 0);
                    }
                    _ => {}
                }
            }
        }
        Some((enc, lsda, has_z))
    }

    fn fde(&self, at: u32, cies: &mut HashMap<u32, Option<(u8, u8, bool)>>) -> Option<Fde> {
        let cie = (at + 4).wrapping_sub(self.u32(at + 4)?);
        let (enc, lsda, has_z) = (*cies.entry(cie).or_insert_with(|| self.cie_info(cie)))?;
        let mut p = at + 8;
        let start = self.encoded(&mut p, enc, 0)?;
        let len = self.encoded(&mut p, enc & 15, 0)?;
        if !self.is_code(start) || len == 0 || !self.is_code(start + len - 1) {
            return None;
        }
        let mut f = Fde { start, end: start + len, pads: vec![] };
        if has_z {
            self.uleb(&mut p);
            if let Some(t) = self.encoded(&mut p, lsda, 0).filter(|&t| t != 0) {
                self.pads(t, &mut f);
            }
        }
        Some(f)
    }

    fn pads(&self, mut p: u32, f: &mut Fde) -> Option<()> {
        let e = *self.at(p).first()?;
        p += 1;
        let base = self.encoded(&mut p, e, 0).unwrap_or(f.start);
        let e = *self.at(p).first()?;
        p += 1;
        if e != 0xff {
            self.uleb(&mut p);
        }
        let e = *self.at(p).first()?;
        p += 1;
        let end = self.uleb(&mut p);
        let end = end.checked_add(p)?;
        while p < end {
            self.encoded(&mut p, e, 0)?;
            self.encoded(&mut p, e, 0)?;
            let pad = self.encoded(&mut p, e & 15, 0)?;
            self.uleb(&mut p);
            if pad != 0 && self.is_code(base + pad) {
                f.pads.push(base + pad);
            }
        }
        f.pads.sort_unstable();
        f.pads.dedup();
        Some(())
    }
}

type Section<'a> = (&'a [u8], u32, u64, u64, u64, u32);

fn sections_raw(b: &[u8]) -> impl Iterator<Item = Section<'_>> + '_ {
    let (off, sz, n) = (u64_(b, 40) as usize, u16_(b, 58) as usize, u16_(b, 60) as usize);
    let n = if off == 0 || off > b.len() { 0 } else { n };
    let names = u64_(b, off.wrapping_add(u16_(b, 62) as usize * sz).wrapping_add(24)) as usize;
    (0..n).map(move |i| {
        let s = off + i * sz;
        let nm = names.wrapping_add(u32_(b, s) as usize);
        let tail = b.get(nm..).unwrap_or(&[]);
        let end = tail.iter().position(|&c| c == 0).unwrap_or(tail.len());
        (&tail[..end], u32_(b, s + 4), u64_(b, s + 16), u64_(b, s + 24), u64_(b, s + 32), u32_(b, s + 40))
    })
}
