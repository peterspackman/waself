//! Builds the kernel and the translator for wasm32; both are embedded in the binary.

use std::path::Path;
use std::process::Command;

fn main() {
    let out = std::env::var("OUT_DIR").unwrap();
    let root = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("..");
    let ws_target = root.join("../target/wasm");
    for d in [
        "kernel/src",
        "kernel/Cargo.toml",
        "kernel/Cargo.lock",
        "kernel/.cargo/config.toml",
        "web/src",
        "web/Cargo.toml",
        "web/Cargo.lock",
        "web/.cargo/config.toml",
        "lift/src",
        "lift/Cargo.toml",
    ] {
        println!("cargo:rerun-if-changed=../{d}");
    }
    std::thread::scope(|s| {
        s.spawn(|| wasm(&root.join("kernel"), "waself_kernel", &ws_target, &out));
        s.spawn(|| wasm(&root.join("web"), "waself_web", &ws_target, &out));
    });
}

fn wasm(dir: &Path, name: &str, ws_target: &Path, out: &str) {
    let target = ws_target.join(name);
    let mut c = Command::new(std::env::var("CARGO").unwrap());
    for (k, _) in std::env::vars() {
        if k.starts_with("CARGO") && k != "CARGO_HOME" || k.starts_with("RUSTFLAGS") || k == "TARGET" || k == "HOST" {
            c.env_remove(k);
        }
    }
    // Added to the crate's own flags: keeps local paths out of the panic messages.
    let top = dir.join("../..").canonicalize().unwrap();
    let home = std::env::var_os("CARGO_HOME").map(Into::into).or(std::env::home_dir().map(|h| h.join(".cargo"))).unwrap_or_default();
    let flags = [(home, "cargo"), (top, "waself")].map(|(d, n)| format!("{:?}", format!("--remap-path-prefix={}={n}", d.display())));
    c.arg("--config").arg(format!("target.wasm32-unknown-unknown.rustflags=[{}]", flags.join(",")));
    let ok = c.current_dir(dir).args(["build", "--release", "--target-dir"]).arg(&target).status().is_ok_and(|s| s.success());
    assert!(ok, "cannot build {name}: is the target installed? (rustup target add wasm32-unknown-unknown)");
    std::fs::copy(target.join(format!("wasm32-unknown-unknown/release/{name}.wasm")), Path::new(out).join(format!("{name}.wasm"))).unwrap();
}
