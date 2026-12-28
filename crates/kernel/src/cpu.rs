//! The CPU state shared with translated code, and helpers for instructions that are too long to inline.

/// Layout shared with `lift/src/gen.rs`.
#[repr(C, align(16))]
#[derive(Clone, Copy)]
pub struct Cpu {
    pub gpr: [u64; 16],
    pub vec: [[u64; 2]; 32],
    pub fs: u32,
    pub gs: u32,
    pub df: u32,
    pub mxcsr: u32,
    /// All ones if translated code must not do floating point on its own: see `fp`.
    pub slow: [u64; 2],
    /// Results at or above this need `fp`: infinity, or everything when all results are special.
    pub limit: f64,
    pub limitf: f32,
    /// Lower limit, for products and quotients.
    pub tinyf: f32,
    pub tiny: f64,
    _free: u64,
    pub out: [u64; 4],
    pub pc: u32,
    pub flags: u32,
    pub fpu: crate::x87::Fpu,
}

const _: () = {
    use core::mem::offset_of;
    assert!(offset_of!(Cpu, vec) == 128 && offset_of!(Cpu, fs) == 640 && offset_of!(Cpu, mxcsr) == 652);
    assert!(offset_of!(Cpu, slow) == 656 && offset_of!(Cpu, limit) == 672 && offset_of!(Cpu, limitf) == 680);
    assert!(offset_of!(Cpu, tinyf) == 684 && offset_of!(Cpu, tiny) == 688 && offset_of!(Cpu, out) == 704);
    assert!(offset_of!(Cpu, pc) == 736 && offset_of!(Cpu, flags) == 740 && offset_of!(Cpu, fpu) == 744);
};

pub const RAX: usize = 0;
pub const RCX: usize = 1;
pub const RDX: usize = 2;
pub const RBX: usize = 3;
pub const RSP: usize = 4;
pub const RBP: usize = 5;
pub const RSI: usize = 6;
pub const RDI: usize = 7;

impl Cpu {
    pub const fn new() -> Cpu {
        Cpu { gpr: [0; 16], vec: [[0; 2]; 32], fs: 0, gs: 0, df: 0, mxcsr: 0x1f80, slow: [0; 2], limit: f64::INFINITY, limitf: f32::INFINITY, tinyf: f32::MIN_POSITIVE, tiny: f64::MIN_POSITIVE, _free: 0, out: [0; 4], pc: 0, flags: 0, fpu: crate::x87::Fpu::new() }
    }
}

#[no_mangle]
pub static mut CPU: Cpu = Cpu::new();

#[inline(always)]
pub fn cpu() -> &'static mut Cpu {
    unsafe { &mut *core::ptr::addr_of_mut!(CPU) }
}

/// Direct-mapped cache of code addresses: pc, table index, entry number.
#[no_mangle]
pub static mut CACHE: [[u32; 4]; 0x4000] = [[0; 4]; 0x4000];
/// Fuel for loops that contain calls.
#[no_mangle]
pub static mut FUEL: i32 = 1024;

#[no_mangle]
pub extern "C" fn mulhu(a: u64, b: u64) -> u64 {
    let (al, ah, bl, bh) = (a & 0xffff_ffff, a >> 32, b & 0xffff_ffff, b >> 32);
    let t = al * bl;
    let u = ah * bl + (t >> 32);
    let w = al * bh + (u & 0xffff_ffff);
    ah * bh + (u >> 32) + (w >> 32)
}

#[no_mangle]
pub extern "C" fn mulhs(a: i64, b: i64) -> i64 {
    let h = mulhu(a as u64, b as u64) as i64;
    h.wrapping_sub((a >> 63) & b).wrapping_sub((b >> 63) & a)
}

#[no_mangle]
pub extern "C" fn divu(hi: u64, lo: u64, d: u64) -> u64 {
    let n = (hi as u128) << 64 | lo as u128;
    if d == 0 {
        arithmetic(1);
    }
    cpu().out[0] = (n % d as u128) as u64;
    (n / d as u128) as u64
}

#[no_mangle]
pub extern "C" fn divs(hi: i64, lo: u64, d: i64) -> i64 {
    let n = (hi as i128) << 64 | lo as i128;
    if d == 0 {
        arithmetic(1);
    }
    cpu().out[0] = n.wrapping_rem(d as i128) as u64;
    n.wrapping_div(d as i128) as i64
}

#[no_mangle]
pub unsafe extern "C" fn rep_movs(dst: u32, src: u32, count: u32, step: i32) {
    let size = step.unsigned_abs();
    let n = count * size;
    if step > 0 {
        if dst.wrapping_sub(src) >= n {
            core::ptr::copy(src as *const u8, dst as *mut u8, n as usize);
            return;
        }
        if dst - src >= size {
            let period = dst - src;
            let mut done = 0;
            while done < n {
                let k = (n - done).min(done + period);
                core::ptr::copy_nonoverlapping(src as *const u8, (dst + done) as *mut u8, k as usize);
                done += k;
            }
            return;
        }
    }
    let (mut d, mut s) = (dst, src);
    for _ in 0..count {
        core::ptr::copy(s as *const u8, d as *mut u8, size as usize);
        d = d.wrapping_add(step as u32);
        s = s.wrapping_add(step as u32);
    }
}

#[no_mangle]
pub unsafe extern "C" fn rep_stos(dst: u32, value: u64, count: u32, step: i32) {
    let size = step.unsigned_abs();
    let b = value as u8;
    let rep = u64::from_le_bytes([b; 8]);
    let m = if size == 8 { !0 } else { (1u64 << (size * 8)) - 1 };
    if step > 0 && value & m == rep & m {
        core::ptr::write_bytes(dst as *mut u8, b, (count * size) as usize);
        return;
    }
    let mut d = dst;
    for _ in 0..count {
        match size {
            1 => (d as *mut u8).write(b),
            2 => (d as *mut u16).write_unaligned(value as u16),
            4 => (d as *mut u32).write_unaligned(value as u32),
            _ => (d as *mut u64).write_unaligned(value),
        }
        d = d.wrapping_add(step as u32);
    }
}

/// `repe/repne cmps/scas`. Returns the number of elements consumed.
#[no_mangle]
pub unsafe extern "C" fn rep_scan(rdi: u32, rsi: u32, count: u64, step: i32, acc: u64, kind: u32) -> u64 {
    let size = step.unsigned_abs();
    let (until_equal, scas) = (kind & 1 != 0, kind & 2 != 0);
    let load = |a: u32| -> u64 {
        match size {
            1 => *(a as *const u8) as u64,
            2 => (a as *const u16).read_unaligned() as u64,
            4 => (a as *const u32).read_unaligned() as u64,
            _ => (a as *const u64).read_unaligned(),
        }
    };
    let m = if size == 8 { !0 } else { (1u64 << (size * 8)) - 1 };
    let (mut d, mut s, mut n) = (rdi, rsi, 0);
    while n < count {
        let a = if scas { acc & m } else { load(s) };
        n += 1;
        let eq = a == load(d);
        d = d.wrapping_add(step as u32);
        s = s.wrapping_add(step as u32);
        if eq == until_equal {
            break;
        }
    }
    n
}

#[no_mangle]
pub extern "C" fn crc32(crc: u32, value: u64, bytes: u32) -> u32 {
    // 4-bit Castagnoli (0x82f63b78) table: 64 bytes, 4x fewer iterations than bitwise.
    const T: [u32; 16] = [
        0x00000000, 0x105ec76f, 0x20bd8ede, 0x30e349b1, 0x417b1dbc, 0x5125dad3, 0x61c69362, 0x7198540d,
        0x82f63b78, 0x92a8fc17, 0xa24bb5a6, 0xb21572c9, 0xc38d26c4, 0xd3d3e1ab, 0xe330a81a, 0xf36e6f75,
    ];
    let mut c = crc;
    for i in 0..bytes {
        c ^= (value >> (8 * i)) as u8 as u32;
        c = (c >> 4) ^ T[(c & 15) as usize];
        c = (c >> 4) ^ T[(c & 15) as usize];
    }
    c
}

pub static mut FPE: i32 = 0;
#[cold]
pub fn arithmetic(code: i32) -> ! {
    unsafe { FPE = code };
    core::arch::wasm32::unreachable()
}

/// Correctly rounded a * b + c, or with minus signs: see `fp::fma`.
#[no_mangle]
pub extern "C" fn fmadd(a: f64, b: f64, c: f64, how: u32) -> f64 {
    let was = [a, b, c];
    let a = if how & 1 != 0 { -a } else { a };
    let c = if how & 2 != 0 { -c } else { c };
    // Common case: Dekker's exact product and a sum with known rounding error. If the error is zero or
    // the sum isn't near a rounding boundary, one correction suffices.
    let p = a * b;
    let safe = |x: f64| {
        let e = x.to_bits() >> 52 & 0x7ff;
        (200..1800).contains(&e)
    };
    if cpu().slow == [0; 2] && safe(a) && safe(b) && safe(p) && (c == 0.0 || safe(c)) {
        const K: f64 = 134217729.0;
        let (ta, tb) = (K * a, K * b);
        let (ah, bh) = (ta - (ta - a), tb - (tb - b));
        let (al, bl) = (a - ah, b - bh);
        let pe = ((ah * bh - p) + ah * bl + al * bh) + al * bl;
        // p + pe is exact. Add c with round-to-odd in the middle (Boldo and Melquiond).
        let (uh, ul) = two_sum(c, pe);
        let (th, tl) = two_sum(p, uh);
        let (mut v, e) = two_sum(tl, ul);
        if e != 0.0 && v.to_bits() & 1 == 0 {
            // Make it odd, in the direction of the error.
            let up = (e > 0.0) == (v > 0.0);
            v = f64::from_bits(if up { v.to_bits() + 1 } else { v.to_bits() - 1 });
        }
        let r = th + v;
        if r != 0.0 {
            return r;
        }
    }
    crate::fp::fma(was, how)
}

fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let t = s - a;
    (s, (a - (s - t)) + (b - t))
}

#[no_mangle]
pub extern "C" fn fmaddf(a: f32, b: f32, c: f32, how: u32) -> f32 {
    if cpu().slow == [0; 2] {
        let a0 = if how & 1 != 0 { -a } else { a };
        let c0 = if how & 2 != 0 { -c } else { c };
        // Denormal operands set a flag.
        let usual = |x: f32| x == 0.0 || x.is_normal();
        if usual(a0) && usual(b) && usual(c0) {
            // f32 * f32 is exact in f64 (48 <= 53 mantissa bits, exponent in [-298, 254]).
            let (mut s, e) = two_sum((a0 as f64) * (b as f64), c0 as f64);
            let mag = s.abs();
            if mag >= (2.0 * f32::MIN_POSITIVE) as f64 && mag < f32::MAX as f64 {
                if e != 0.0 && s.to_bits() & 1 == 0 {
                    let up = (e > 0.0) == (s > 0.0);
                    s = f64::from_bits(if up { s.to_bits() + 1 } else { s.to_bits() - 1 });
                }
                return s as f32;
            }
        }
    }
    crate::fp::fmaf([a, b, c], how)
}

/// CPUID. AVX2 is only reported if enabled.
pub static mut FEATURES: u32 = 0;

#[no_mangle]
pub extern "C" fn cpuid(leaf: u32, sub: u32) {
    let avx = unsafe { FEATURES } & 1 != 0;
    let s = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let r: [u32; 4] = match leaf {
        0 => {
            let v = b"GenuineIntel";
            [7, s(&v[0..]), s(&v[8..]), s(&v[4..])]
        }
        1 => {
            // sse3, ssse3, cx16, sse4.1, sse4.2, movbe, popcnt
            let mut c = 1 | 1 << 9 | 1 << 13 | 1 << 19 | 1 << 20 | 1 << 22 | 1 << 23;
            if avx {
                c |= 1 << 12 | 1 << 26 | 1 << 27 | 1 << 28;
            }
            // fpu, tsc, cx8, cmov, clflush, mmx, fxsr, sse, sse2
            let d = 1 | 1 << 4 | 1 << 8 | 1 << 15 | 1 << 19 | 1 << 23 | 1 << 24 | 1 << 25 | 1 << 26;
            // Skylake with AVX2, else Silvermont, for which glibc prefers simple loops over `palignr`
            // and `pcmpistri`.
            [if avx { 0x000506e3 } else { 0x00030678 }, 0x00010800, c, d]
        }
        // Cache sizes: see leaf 4.
        2 => [0x00feff01, 0, 0, 0],
        4 => match sub {
            0 | 1 => [0x21 + sub, 63 | 7 << 22, 63, 0],
            2 => [0x43, 63 | 15 << 22, 1023, 0],
            3 => [0x63, 63 | 15 << 22, 8191, 0],
            _ => [0; 4],
        },
        // bmi1, avx2, bmi2, erms (`rep movsb` is one wasm instruction)
        7 if sub == 0 => [0, 1 << 9 | if avx { 1 << 3 | 1 << 5 | 1 << 8 } else { 0 }, 0, 0],
        0x80000000 => [0x80000008, 0, 0, 0],
        // lahf, lzcnt; syscall, nx, long mode
        0x80000001 => [0, 0, 1 | if avx { 1 << 5 } else { 0 }, 1 << 11 | 1 << 20 | 1 << 29],
        0x80000002..=0x80000004 => {
            let mut n = [0u8; 48];
            let t = b"waself: was ELF, now WebAssembly";
            n[..t.len()].copy_from_slice(t);
            let o = (leaf - 0x80000002) as usize * 16;
            [s(&n[o..]), s(&n[o + 4..]), s(&n[o + 8..]), s(&n[o + 12..])]
        }
        0x80000006 => [0, 0, 1024 << 16 | 8 << 12 | 64, 0],
        0x80000008 => [0x3030, 0, 0, 0],
        _ => [0; 4],
    };
    cpu().out = [r[0] as u64 | (r[1] as u64) << 32, r[2] as u64 | (r[3] as u64) << 32, 0, 0];
}

#[no_mangle]
pub extern "C" fn rdtsc() -> u64 {
    crate::wasi::now(1).wrapping_mul(3)
}
