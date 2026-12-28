//! Translates a file incrementally, as at run time, from the given addresses.
use waself_lift::{elf::Image, link::{Late, More}};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let t = std::time::Instant::now();
    let im = Image::load(&std::fs::read(&a[1]).unwrap(), 0x1000_0000).unwrap();
    println!("read {:?}", t.elapsed());
    let t = std::time::Instant::now();
    let starts = waself_lift::find::functions(&im);
    println!("{} functions {:?}", starts.len(), t.elapsed());
    let t = std::time::Instant::now();
    waself_lift::abi::signatures(&im, &starts);
    println!("signatures {:?}", t.elapsed());
    let t = std::time::Instant::now();
    let mut l = Late::new(im);
    println!("functions found {:?}", t.elapsed());
    for pc in &a[2..] {
        let t = std::time::Instant::now();
        let pc = 0x1000_0000 + u32::from_str_radix(pc, 16).unwrap();
        match l.more(pc, [16, 32, 48], 0) {
            More::Code(m, _, n) => println!("{pc:x}: {} functions, {} bytes, {:?}", n, m.len(), t.elapsed()),
            _ => println!("{pc:x}: nothing, {:?}", t.elapsed()),
        }
    }
}
