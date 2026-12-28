//! sizes MODULE: sections, function sizes, operators.
use std::collections::HashMap;
use wasmparser::*;
fn main() {
    let b = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    let (mut ops, mut fs): (HashMap<String, (usize, usize)>, Vec<usize>) = Default::default();
    let mut locals = 0;
    for p in Parser::new(0).parse_all(&b) {
        let p = p.unwrap();
        if let Some((id, r)) = p.as_section() {
            println!("section {id:2} {:>11}", r.len());
        }
        if let Payload::CodeSectionEntry(f) = p {
            fs.push(f.range().len());
            let mut r = f.get_operators_reader().unwrap();
            locals += r.original_position() - f.range().start;
            while !r.eof() {
                let (op, at) = r.read_with_offset().unwrap();
                let n = r.original_position() - at;
                let s = format!("{op:?}");
                let e = ops.entry(s.split([' ', '{', '(']).next().unwrap().to_string()).or_default();
                *e = (e.0 + 1, e.1 + n);
            }
        }
    }
    fs.sort_unstable();
    let total: usize = fs.iter().sum();
    println!("{} functions, {total} bytes, declarations of locals {locals}", fs.len());
    for k in [100, 1000, 10000, 100000] {
        let n = fs.iter().filter(|&&f| f >= k);
        println!("  >= {k}: {} functions, {:.1}%", n.clone().count(), n.sum::<usize>() as f64 / total as f64 * 100.0);
    }
    let mut l: Vec<_> = ops.into_iter().collect();
    l.sort_by_key(|x| std::cmp::Reverse(x.1 .1));
    for (n, (c, s)) in l.iter().take(28) {
        println!("{n:22} {c:>10} {s:>11} {:5.1}%  {:.2}", *s as f64 / total as f64 * 100.0, *s as f64 / *c as f64);
    }
}
