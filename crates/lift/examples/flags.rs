//! flags FILE...: lists calls after which flags set by the callee are read, and tail jumps to functions
//! that read flags.
use waself_lift::{elf::Image, find, func};
use iced_x86::{Decoder, DecoderOptions, FlowControl, Mnemonic};
fn main() {
    for f in std::env::args().skip(1) {
        let Ok(im) = Image::load(&std::fs::read(&f).unwrap(), 0x1000_0000) else { continue };
        let starts: std::collections::BTreeSet<u32> = find::functions(&im).iter().map(|s| s.pc).collect();
        let (mut calls, mut jumps) = (0, 0);
        for &s in &starts {
            let end = starts.range(s + 1..).next().copied().unwrap_or(im.end()).min(im.fde_at(s).map_or(!0, |f| f.end));
            let code = im.at(s);
            let mut d = Decoder::with_ip(64, &code[..code.len().min((end - s) as usize)], s as u64, DecoderOptions::NONE);
            while d.can_decode() {
                let i = d.decode();
                if i.is_invalid() || i.mnemonic() == Mnemonic::Int3 {
                    break;
                }
                let next = i.next_ip() as u32;
                let (what, to) = match i.flow_control() {
                    FlowControl::Call | FlowControl::IndirectCall => ("call", next),
                    FlowControl::UnconditionalBranch | FlowControl::ConditionalBranch if i.near_branch_target() as u32 != s && starts.contains(&(i.near_branch_target() as u32)) => ("jump", i.near_branch_target() as u32),
                    FlowControl::Next if next == end && starts.contains(&end) && !matches!(i.mnemonic(), Mnemonic::Nop) => ("fall", end),
                    _ => continue,
                };
                let w = func::flags_wanted(&im, to);
                if w != 0 {
                    if what == "call" { calls += 1 } else { jumps += 1 }
                    if calls + jumps < 6 {
                        println!("  {f} {:x}: {i:?} -> {what} {:x} wants {w:x}", i.ip() - 0x1000_0000, to - 0x1000_0000);
                    }
                }
            }
        }
        if calls + jumps > 0 {
            println!("{f}: {calls} calls, {jumps} jumps");
        }
    }
}
