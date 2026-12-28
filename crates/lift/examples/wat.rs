//! Prints the instructions of one function: wat FILE.wasm NUMBER|NAME
use wasmparser::*;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let b = std::fs::read(&a[1]).unwrap();
    let mut names = std::collections::HashMap::new();
    for p in Parser::new(0).parse_all(&b).flatten() {
        if let Payload::CustomSection(c) = p {
            if let KnownCustom::Name(r) = c.as_known() {
                for s in r.into_iter().flatten() {
                    if let Name::Function(m) = s {
                        names.extend(m.into_iter().flatten().map(|n| (n.index, n.name.to_string())));
                    }
                }
            }
        }
    }
    let (mut at, mut depth) = (0, 1);
    for p in Parser::new(0).parse_all(&b).flatten() {
        match p {
            Payload::ImportSection(s) => at += s.into_iter().filter(|i| matches!(i, Ok(i) if matches!(i.ty, TypeRef::Func(_)))).count() as u32,
            Payload::CodeSectionEntry(f) => {
                if a[2] == at.to_string() || names.get(&at) == Some(&a[2]) {
                    for l in f.get_locals_reader().unwrap().into_iter().flatten() {
                        println!("locals {l:?}");
                    }
                    for o in f.get_operators_reader().unwrap().into_iter().flatten() {
                        let s = format!("{o:?}");
                        if s.starts_with("End") || s.starts_with("Else") {
                            depth -= 1;
                        }
                        println!("{}{s}", "  ".repeat(depth));
                        if s.starts_with("Block") || s.starts_with("Loop") || s.starts_with("If") || s.starts_with("Else") {
                            depth += 1;
                        }
                    }
                }
                at += 1;
            }
            _ => {}
        }
    }
}
