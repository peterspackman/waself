//! Finds out whether a program can read floating-point exception flags. If not, they needn't be
//! tracked.

use crate::elf::Image;
use crate::func::Start;
use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic as M, OpKind, Register};

/// libc functions that read the flags.
const TELL: [&str; 4] = ["fetestexcept", "fegetexceptflag", "fegetenv", "feholdexcept"];

/// libc functions that only work with `link::EXACT`.
const CONTROL: [&str; 6] = ["fesetround", "fesetenv", "feupdateenv", "feenableexcept", "fetestexcept", "fegetexceptflag"];
/// The file and function that first wants one of them.
pub fn controls(im: &Image) -> Option<&str> {
    if ["libc.so.6", "libm.so.6", "libstdc++.so.6"].contains(&&im.soname[..]) {
        return None;
    }
    im.slots.iter().map(|s| &s.1).chain(&im.wanted).map(|n| &n[..]).find(|n| CONTROL.contains(n))
}

/// Who reads the flags, if anybody. Conservative.
pub fn asked(images: &[(usize, Image)], starts: &[Vec<Start>]) -> Option<String> {
    images.iter().zip(starts).find_map(|((_, im), s)| {
        // libc itself only saves and restores them.
        let c = ["libc.so.6", "libm.so.6", "libmvec.so.1", "ld-linux-x86-64.so.2"].contains(&&im.soname[..]);
        if c {
            return None;
        }
        let by_name = im.slots.iter().map(|s| &s.1).chain(&im.wanted).find(|n| TELL.contains(&&n[..]));
        by_name.cloned().or_else(|| readers(im, s).first().map(|&a| name(im, a)))
    })
}

fn name(im: &Image, a: u32) -> String {
    im.funcs.range(..=a).next_back().map_or_else(|| format!("{a:#x}"), |f| f.1.clone())
}

pub fn readers(im: &Image, starts: &[Start]) -> Vec<u32> {
    let mut pcs: Vec<u32> = starts.iter().map(|s| s.pc).collect();
    pcs.sort_unstable();
    let mut out = vec![];
    for s in im.segs.iter().filter(|s| s.exec) {
        let code = im.at(s.addr).get(..s.filesz as usize).unwrap_or(&[]);
        let mut done = 0;
        for (i, w) in code.windows(3).enumerate() {
            // stmxcsr and fxsave; the first with another prefix; xsave, xsavec
            let mem = w[2] < 0xc0;
            let found = mem && match (w[0], w[1], w[2] >> 3 & 7) {
                (0x0f, 0xae, 0 | 3 | 4 | 6) | (0x0f, 0xc7, 4) => true,
                (0x78 | 0xf8, 0xae, 3) => true,
                _ => false,
            };
            if !found {
                continue;
            }
            let at = s.addr + i as u32;
            let idx = pcs.partition_point(|&p| p <= at);
            let Some(&f) = idx.checked_sub(1).map(|k| &pcs[k]).filter(|&&f| f >= done) else { continue };
            let end = pcs.get(idx).copied().unwrap_or(s.addr + s.filesz);
            let end = im.fde_at(f).map_or(end, |x| x.end);
            if at < end && looks(im, f, end) {
                out.push(f);
                done = f + 1;
            }
        }
    }
    out
}

/// Whether the function from `a` to `end` uses MXCSR for more than the rounding mode or restoring it.
fn looks(im: &Image, a: u32, end: u32) -> bool {
    let code = im.at(a);
    let mut d = Decoder::with_ip(64, &code[..code.len().min((end - a) as usize)], a as u64, DecoderOptions::NONE);
    let ins: Vec<Instruction> = d.iter().collect();
    ins.iter().enumerate().any(|(k, i)| match i.mnemonic() {
        M::Fxsave | M::Fxsave64 | M::Xsave | M::Xsave64 | M::Xsavec | M::Xsavec64 | M::Xsaveopt | M::Xsaveopt64 => true,
        M::Stmxcsr | M::Vstmxcsr => {
            if i.memory_index() != Register::None || !matches!(i.memory_base(), Register::RSP | Register::RBP) {
                return true;
            }
            let mut used = false;
            for (n, j) in ins.iter().enumerate().skip(k + 1) {
                if j.memory_base() != i.memory_base() || !(0..j.op_count()).any(|o| j.op_kind(o) == OpKind::Memory) {
                    continue;
                }
                let byte = j.memory_displacement64().wrapping_sub(i.memory_displacement64());
                if byte >= 4 {
                    continue;
                }
                used = true;
                let bits = |i: &Instruction| (i.op_count() == 2 && !matches!(i.op1_kind(), OpKind::Register | OpKind::Memory)).then(|| i.immediate(1) << (8 * byte));
                let fine = match j.mnemonic() {
                    M::Ldmxcsr | M::Vldmxcsr | M::Stmxcsr | M::Vstmxcsr => true,
                    _ if byte > 0 => true,
                    M::And | M::Test => bits(j).is_some_and(|b| b & 0x3f == 0),
                    M::Mov if j.op0_kind() == OpKind::Memory => true,
                    M::Mov => ins[n + 1..].iter().take(8).find(|x| x.op0_kind() == OpKind::Register && x.op0_register().full_register() == j.op0_register().full_register()).is_some_and(|x| {
                        matches!(x.mnemonic(), M::And | M::Test) && bits(x).is_some_and(|b| b >> (8 * byte) & 0x3f == 0)
                            || x.mnemonic() == M::Shr && bits(x).is_some_and(|b| (b >> (8 * byte)) >= 6)
                    }),
                    _ => false,
                };
                if !fine {
                    return true;
                }
            }
            !used
        }
        _ => false,
    })
}
