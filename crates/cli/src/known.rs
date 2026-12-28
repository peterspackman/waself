//! Extra files that well-known programs need besides their libraries.

use crate::pack::{host, real, Pack};
use std::path::{Path, PathBuf};

pub fn add(p: &mut Pack) -> Result<(), String> {
    let names: Vec<String> = p.elves().iter().map(|e| String::from_utf8_lossy(e.rsplit(|&c| c == b'/').next().unwrap()).into_owned()).collect();
    let dir = |d: &str| host(Path::new(d)).is_dir().then(|| PathBuf::from(d));
    let sh_name = real(Path::new("/bin/sh")).and_then(|s| s.file_name().map(|f| f.to_string_lossy().into_owned()));
    let mut done_py = std::collections::HashSet::new();
    let (mut done_term, mut done_gcc, mut done_vim, mut done_perl, mut done_sh) = (false, false, false, false, false);
    for n in &names {
        let python = n.strip_prefix("python3.").or_else(|| n.strip_prefix("libpython3.").and_then(|v| v.split(".so").next()));
        if let Some(v) = python.filter(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit())) {
            if done_py.insert(v.to_string()) {
                for d in ["/usr/lib", "/usr/local/lib"] {
                    if let Some(d) = dir(&format!("{d}/python3.{v}")) {
                        p.tree(&d, &["test", "tests", "idlelib", "tkinter", "turtledemo", "ensurepip", "lib2to3", "pydoc_data", "config-3."])?;
                    }
                }
            }
        }
        for (program, d) in [("gdb", "/usr/share/gdb"), ("file", "/usr/lib/file"), ("file", "/usr/share/misc/magic.mgc")] {
            if n == program && host(Path::new(d)).exists() {
                p.copy(Path::new(d), Path::new(d), &[])?;
            }
        }
        if n == "cmake" {
            for e in std::fs::read_dir(host(Path::new("/usr/share"))).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("cmake-")) {
                p.tree(&Path::new("/usr/share").join(e.file_name()), &["Help"])?;
            }
        }
        if !done_perl && (n == "perl" || n.starts_with("perl5")) {
            done_perl = true;
            if let Some(d) = dir("/usr/lib/x86_64-linux-gnu/perl-base") {
                p.tree(&d, &[])?;
            }
        }
        if !done_vim && (n == "vim" || n.starts_with("vim.")) {
            done_vim = true;
            for d in ["/etc/vim", "/usr/share/vim"] {
                if let Some(d) = dir(d) {
                    p.tree(&d, &["doc", "spell", "tutor", "lang", "keymap", "print", "macros", "compiler", "indent", "ftplugin", "pack"])?;
                }
            }
        }
        if !done_term && (n.starts_with("libtinfo") || n.starts_with("libncurses")) {
            done_term = true;
            for t in ["x/xterm-256color", "x/xterm", "l/linux", "v/vt100", "d/dumb", "s/screen-256color"] {
                for d in ["/etc/terminfo", "/lib/terminfo", "/usr/lib/terminfo", "/usr/share/terminfo"] {
                    let f = Path::new(d).join(t);
                    if host(&f).exists() {
                        p.same(&f)?;
                        break;
                    }
                }
            }
        }
        if !done_sh && sh_name.as_deref() == Some(n.as_str()) {
            done_sh = true;
            p.same(Path::new("/bin/sh"))?;
        }
        if !done_gcc && n.split('-').any(|w| w == "gcc") {
            done_gcc = true;
            gcc(p, &names)?;
        }
        if n == "bash" && host(Path::new("/etc/inputrc")).exists() {
            p.same(Path::new("/etc/inputrc"))?;
        }
    }
    Ok(())
}

/// gcc's cc1, as, ld, headers and startup files.
fn gcc(p: &mut Pack, have: &[String]) -> Result<(), String> {
    let mut prog_dirs = vec![];
    let mut lib_dirs = vec![];
    if let Ok(o) = std::process::Command::new("gcc").arg("-print-search-dirs").output() {
        for line in String::from_utf8_lossy(&o.stdout).lines() {
            let (dst, rest) = if let Some(r) = line.strip_prefix("programs:") {
                (&mut prog_dirs, r)
            } else if let Some(r) = line.strip_prefix("libraries:") {
                (&mut lib_dirs, r)
            } else {
                continue;
            };
            let rest = rest.trim().trim_start_matches('=');
            dst.extend(rest.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
        }
    }
    let ask = |what: &str, name: &str| -> Option<PathBuf> {
        let dirs = if what == "prog-name" { &prog_dirs } else { &lib_dirs };
        if let Some(f) = dirs.iter().map(|d| d.join(name)).find(|f| f.exists()) {
            return Some(f);
        }
        if what == "prog-name" {
            if let Some(f) = crate::pack::which(name) {
                return Some(f);
            }
        }
        let o = std::process::Command::new("gcc").arg(format!("-print-{what}={name}")).output().ok()?;
        let f = PathBuf::from(String::from_utf8(o.stdout).ok()?.trim());
        if f.is_absolute() { Some(f) } else { crate::pack::which(f.to_str()?) }.filter(|f| f.exists())
    };
    for n in ["cc1", "collect2", "as", "ld"] {
        if let Some(f) = ask("prog-name", n) {
            p.same(&f)?;
        }
    }
    let mut libs = vec!["crt1.o", "Scrt1.o", "crti.o", "crtn.o", "crtbegin.o", "crtbeginS.o", "crtend.o", "crtendS.o", "libgcc.a", "libgcc_s.so", "libgcc_s.so.1", "liblto_plugin.so", "libc.so", "libc.so.6", "libc_nonshared.a", "libm.so", "libm.so.6", "libmvec.so.1"];
    let plus = have.iter().any(|n| n.split('-').any(|w| w == "g++"));
    if plus {
        libs.extend(["libstdc++.so", "libstdc++.so.6"]);
        if let Some(f) = ask("prog-name", "cc1plus") {
            p.same(&f)?;
        }
    }
    for l in libs {
        if let Some(f) = ask("file-name", l) {
            p.same(&f)?;
            p.same(&std::fs::canonicalize(&f).map_err(|e| e.to_string())?)?;
        }
    }
    if let Some(d) = ask("file-name", "include") {
        p.tree(&d, &[])?;
    }
    // libc and kernel headers.
    let known = ["arpa", "asm-generic", "finclude", "linux", "misc", "mtd", "net", "netash", "netatalk", "netax25", "neteconet", "netinet", "netipx", "netiucv", "netpacket", "netrom", "netrose", "nfs", "protocols", "rdma", "rpc", "rpcsvc", "scsi", "sound", "video", "x86_64-linux-gnu"];
    for e in std::fs::read_dir("/usr/include").map_err(|e| format!("/usr/include: {e}"))?.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if !e.path().is_dir() {
            p.same(&e.path())?;
        } else if known.contains(&&n[..]) || plus && n == "c++" {
            p.tree(&e.path(), &["openssl", "python3.", "mpi", "qt"])?;
        }
    }
    Ok(())
}
