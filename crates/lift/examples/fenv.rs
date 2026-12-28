//! Prints who may read floating-point exception flags in these files.
use waself_lift::{elf::Image, fenv, find};
fn main() {
    for p in std::env::args().skip(1) {
        let Ok(b) = std::fs::read(&p) else { continue };
        let Ok(im) = Image::load(&b, 0x40_0000) else { continue };
        let s = vec![find::functions(&im)];
        let names: Vec<String> = fenv::readers(&im, &s[0]).iter().map(|a| im.funcs.get(a).cloned().unwrap_or(format!("{:x}", a - im.base))).collect();
        println!("{p}: asks {:?}; {} read it: {}", fenv::asked(&[(0, im)], &s), names.len(), names.iter().take(6).cloned().collect::<Vec<_>>().join(" "));
    }
}
