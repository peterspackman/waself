//! phases FILE: single-threaded timing of the steps before a file's first translation.
use waself_lift::{abi, elf::Image, find};
use std::time::Instant;
fn main() {
    let b = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    let t = Instant::now();
    let mut im = Image::load(&b, 0).unwrap();
    println!("load {:?}: {} frames, {} pointers", t.elapsed(), im.fdes.len(), im.pointers.len());
    let t = Instant::now();
    let starts = find::functions(&im);
    println!("functions {:?}: {}", t.elapsed(), starts.len());
    let t = Instant::now();
    im.found();
    println!("found {:?}", t.elapsed());
    let t = Instant::now();
    let s = abi::signatures(&im, &starts);
    println!("signatures {:?}: {}", t.elapsed(), s.len());
}
