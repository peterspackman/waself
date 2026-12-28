//! ops MODULE [INDEX]: operator counts of the largest functions.
use std::collections::BTreeMap;
use wasmparser::*;
fn main() {
    let b = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    let want: Option<usize> = std::env::args().nth(2).map(|x| x.parse().unwrap());
    let mut imports = 0;
    let mut f = vec![];
    for p in Parser::new(0).parse_all(&b) {
        match p.unwrap() {
            Payload::ImportSection(i) => imports = i.into_iter().count(),
            Payload::CodeSectionEntry(b) => f.push(b),
            _ => {}
        }
    }
    let mut order: Vec<usize> = (0..f.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(f[i].range().len()));
    println!("{} functions; largest: {:?}", f.len(), order[..12].iter().map(|&i| (i + imports, f[i].range().len())).collect::<Vec<_>>());
    let x = &f[want.map_or(order[0], |w| w - imports)];
    println!("locals: {:?}", x.get_locals_reader().unwrap().into_iter().map(|l| l.unwrap()).fold(BTreeMap::<String, u32>::new(), |mut m, l| { *m.entry(format!("{:?}", l.1)).or_default() += l.0; m }));
    let mut h: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut r = x.get_operators_reader().unwrap();
    while !r.eof() {
        let at = r.original_position();
        let o = r.read().unwrap();
        let n = r.original_position() - at;
        let mut s = format!("{o:?}");
        s.truncate(s.find([' ', '{', '(']).unwrap_or(s.len()));
        let e = h.entry(s).or_default();
        e.0 += 1;
        e.1 += n;
    }
    let mut v: Vec<_> = h.into_iter().collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.1 .1));
    for (n, (c, b)) in v.iter().take(25) {
        println!("{b:9} bytes {c:8} {n}");
    }
}
