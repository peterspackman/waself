//! sigs FILE ADDRESS...: prints function signatures.
use waself_lift::{abi, elf::Image, find};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let b = std::fs::read(&a[1]).unwrap();
    let im = Image::load(&b, if a[1].ends_with(".so") { 0x1000_0000 } else { 0 }).unwrap();
    let starts = find::functions(&im);
    let sigs = abi::signatures(&im, &starts);
    for x in &a[2..] {
        let pc = u32::from_str_radix(x, 16).unwrap();
        let i = starts.partition_point(|s| s.pc <= pc) - 1;
        let s = sigs[i];
        println!("{:x} hand {}: args {:x} reads {:x} needs {:x} rets {:x} writes {:x} breaks {:x} gives {:x} spare {:x} roots {:x?}", starts[i].pc, abi::by_hand(&im, pc), s.args, s.reads, s.needs, s.rets, s.writes, s.breaks, s.gives, s.spare, starts[i].roots);
    }
}
