//! validate MODULE: lists invalid functions by name.
use wasmparser::*;
fn main() {
    let b = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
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
    let mut v = Validator::new_with_features(WasmFeatures::all());
    let mut bad = 0;
    for p in Parser::new(0).parse_all(&b) {
        match v.payload(&p.unwrap()) {
            Ok(ValidPayload::Func(f, body)) => {
                let mut f = f.into_validator(Default::default());
                let i = f.index();
                if let Err(e) = f.validate(&body) {
                    println!("{}: {} @+{}", names.get(&i).cloned().unwrap_or(i.to_string()), e.message(), e.offset() - body.range().start);
                    bad += 1;
                }
            }
            Ok(_) => {}
            Err(e) => {
                println!("module: {e}");
                bad += 1;
            }
        }
    }
    std::process::exit((bad > 0) as i32)
}
