mod far;
mod known;
mod pack;
mod page;

use waself_lift::link::{self, Bundle, Kind};
use pack::Pack;
use std::path::{Path, PathBuf};

const KERNEL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/waself_kernel.wasm"));

const TRANSLATOR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/waself_web.wasm"));
const ENGINE: &str = page::ENGINE;
const NODE: &str = include_str!("../../../web/node.js");

const USAGE: &str = "\
Turns x86-64 Linux programs into WebAssembly.

  waself PROGRAM [PROGRAM...] [-o OUTPUT] [-- ARGUMENT...]
  waself page [PROGRAM...] [-o OUTPUT]             a page that converts what is dropped on it
  waself run [OPTION...] PROGRAM [ARGUMENT...]     convert and run with node

The first program is the one that starts; the others can be started by it.

  -o FILE              .wasm: a module for any WASI runtime
                       .html: a web page with a terminal, in one file
      --chimera        make a page that is still the original program for Linux
      --small          make a page that is translated when it is opened
      --lazy           only translate the first program; the page translates others when used
      --base64         make a page that survives being treated as text
  -p, --program NAME   another program to pack
  -a, --add PATH[=AS]  also pack this file or directory
  -e, --env NAME=VALUE
  -C, --cwd DIR        directory to start in
      --title TEXT     what the page is called
      --fetch A=B      when a program in the page asks the network for a URL with A in it, get the
                       one with B instead
      --keep NAME      the page keeps files in the browser, for the next visit
      --far PROGRAM    a static program that the page gets in parts, as it runs, from files next to
                       the output
      --ran NAME=FILE  what of it ran once: with that name, the page gets this at once
      --used FILE      with --lazy, translate what an earlier run needed ahead of time. WASELF_RECORD=FILE
                       writes this file when a program runs with web/node.js
      --split          files that the first program doesn't need go into a directory named like the
                       output, and the page gets them when they are used; needs --lazy
      --avx            offer AVX2 and FMA to programs that ask
      --exact          floating point with rounding modes and exception flags; slower and larger
      --all            also translate library functions that nothing seems to use
      --names          keep function names, for stack traces
      --root DIR       take /usr, /etc, /bin and /lib from DIR
      --list FILE      write the names of all packed files to FILE
      --map            print where files are loaded
      --trace          print system calls
  -q, --quiet
";

struct Options {
    programs: Vec<String>,
    out: Option<PathBuf>,
    add: Vec<String>,
    env: Vec<String>,
    cwd: Option<String>,
    args: Vec<String>,
    features: u32,
    chimera: bool,
    base64: bool,
    quiet: bool,
    names: bool,
    everything: bool,
    small: bool,
    map: bool,
    title: Option<String>,
    fetch: Vec<(String, String)>,
    keep: Option<String>,
    front: Option<String>,
    far: Vec<String>,
    split: bool,
    runs: Vec<(String, PathBuf)>,
    list: Option<PathBuf>,
    used: Vec<PathBuf>,
}

fn options(mut a: std::vec::IntoIter<String>) -> Result<Options, String> {
    let mut o = Options { programs: vec![], out: None, add: vec![], env: vec![], cwd: None, args: vec![], front: None, features: 0, everything: false, small: false, chimera: false, base64: false, quiet: false, names: false, map: false, title: None, fetch: vec![], keep: None, far: vec![], split: false, runs: vec![], list: None, used: vec![] };
    while let Some(x) = a.next() {
        let mut value = || a.next().ok_or(format!("{x} needs a value"));
        match &x[..] {
            "-o" | "--output" => o.out = Some(value()?.into()),
            "-p" | "--program" => o.programs.push(value()?),
            "-a" | "--add" => o.add.push(value()?),
            "-e" | "--env" => o.env.push(value()?),
            "-C" | "--cwd" => o.cwd = Some(value()?),
            "--chimera" => o.chimera = true,
            "--small" => o.small = true,
            "--lazy" => o.features |= link::LAZY,
            "--title" => o.title = Some(value()?),
            "--keep" => o.keep = Some(value()?),
            "--front" => o.front = Some(value()?),
            "--far" => {
                let v = value()?;
                o.programs.push(v.clone());
                o.far.push(v);
            }
            "--split" => o.split = true,
            "--used" => o.used.push(value()?.into()),
            "--ran" => {
                let v = value()?;
                let (a, b) = v.split_once('=').ok_or(format!("--ran {v}: no `=`"))?;
                o.runs.push((a.into(), b.into()));
            }
            "--fetch" => {
                let v = value()?;
                let (a, b) = v.split_once('=').ok_or(format!("--fetch {v}: no `=`"))?;
                o.fetch.push((a.into(), b.into()));
            }
            "--base64" => o.base64 = true,
            "--avx" => o.features |= 1,
            "--exact" => {
                o.features |= link::EXACT;
                waself_lift::gen::HOST.fetch_or(link::EXACT, std::sync::atomic::Ordering::Relaxed);
            }
            "--trace" => o.features |= 2,
            // Testing: interrupt the program wherever possible.
            "--stress" => {
                o.features |= 4;
                waself_lift::func::FUEL.store(2, std::sync::atomic::Ordering::Relaxed);
            }
            // Testing: force `gen::HOST`.
            "--habits" => {
                waself_lift::gen::HOST.fetch_or(value()?.parse().map_err(|_| "--habits takes a number")?, std::sync::atomic::Ordering::Relaxed);
            }
            "--root" => {
                let d = std::fs::canonicalize(value()?).map_err(|e| format!("--root: {e}"))?;
                let _ = pack::ROOT.set(d);
            }
            "--list" => o.list = Some(value()?.into()),
            "--map" => o.map = true,
            "--names" => o.names = true,
            "--all" => o.everything = true,
            "-q" | "--quiet" => o.quiet = true,
            "-h" | "--help" => return Err(String::new()),
            "--" => o.args.extend(a.by_ref()),
            _ if x.starts_with('-') && x.len() > 1 => return Err(format!("unknown option {x}")),
            _ => o.programs.push(x),
        }
    }
    if o.programs.is_empty() {
        return Err(String::new());
    }
    Ok(o)
}

fn run(mut args: Vec<String>) -> Result<i32, String> {
    let takes = ["-a", "--add", "-e", "--env", "-C", "--cwd", "-p", "--program", "--title", "--fetch", "--keep", "--far", "--ran", "--habits", "--front", "--list", "--root", "--used"];
    let mut n = 0;
    while n < args.len() && args[n].starts_with('-') {
        n += if takes.contains(&&args[n][..]) { 2 } else { 1 };
    }
    if n >= args.len() {
        return Err("run what?".into());
    }
    let js = pack::which("node").ok_or("this needs node")?;
    let rest = args.split_off(n + 1);
    let program = args.pop().unwrap();
    args.insert(0, program);
    let mut o = options(args.into_iter())?;
    o.quiet = true;
    let dir = std::env::temp_dir().join(format!("waself-{}", std::process::id()));
    let put = |n: &str, d: &[u8]| {
        let p = dir.join(n);
        std::fs::write(&p, d).map_err(|e| format!("{}: {e}", p.display())).map(|_| p)
    };
    std::fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let r = (|| {
        o.out = Some(dir.join("program.wasm"));
        convert(&o)?;
        let js_file = put("run.mjs", format!("{ENGINE}\n{NODE}").as_bytes())?;
        let t = put("translator.wasm", TRANSLATOR)?;
        let mut c = std::process::Command::new(js);
        c.arg("--no-warnings").arg(js_file).arg(o.out.as_ref().unwrap()).arg(t).arg("--").args(rest);
        let s = c.status().map_err(|e| e.to_string())?;
        Ok(s.code().unwrap_or(1))
    })();
    let _ = std::fs::remove_dir_all(&dir);
    r
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "run") {
        match run(args[1..].to_vec()) {
            Ok(s) => std::process::exit(s),
            Err(e) => fail(&e),
        }
    }
    if args.first().is_some_and(|a| a == "page") {
        return site(args[1..].to_vec()).unwrap_or_else(|e| fail(&e));
    }
    let o = match options(args.into_iter()) {
        Ok(o) => o,
        Err(e) if e.is_empty() => {
            print!("{USAGE}");
            return;
        }
        Err(e) => fail(&e),
    };
    if let Err(e) = convert(&o) {
        fail(&e);
    }
}

/// Libraries that command-line programs often `dlopen`.
const COMMON: [&str; 41] = [
    "libcrypto.so.3",
    "libc.so.6", "libm.so.6", "libpthread.so.0", "libdl.so.2", "librt.so.1", "libutil.so.1", "libresolv.so.2", "libcrypt.so.1", "libgcc_s.so.1", "libstdc++.so.6", "libtinfo.so.6", "libncursesw.so.6",
    "libncurses.so.6", "libreadline.so.8", "libz.so.1", "libbz2.so.1.0", "liblzma.so.5", "libzstd.so.1", "liblz4.so.1", "libexpat.so.1", "libffi.so.8", "libgmp.so.10", "libmpfr.so.6", "libmpc.so.3",
    "libpcre2-8.so.0", "libselinux.so.1", "libcap.so.2", "libacl.so.1", "libattr.so.1", "libuuid.so.1", "libblkid.so.1", "libmount.so.1", "libgpm.so.2", "libmagic.so.1", "libsqlite3.so.0",
    "libonig.so.5", "libjq.so.1", "liblua5.4.so.0", "libsmartcols.so.1", "libproc2.so.0",
];

/// `waself page PROGRAM...`: the programs are offered as samples.
fn site(args: Vec<String>) -> Result<(), String> {
    let o = options([args, vec!["-".into()]].concat().into_iter())?;
    let mut p = Pack::default();
    let mut samples = vec![];
    for n in o.programs.iter().filter(|n| *n != "-") {
        let f = pack::which(n).ok_or(format!("{n}: no such program"))?;
        let d = std::fs::read(pack::host(&f)).map_err(|e| format!("{}: {e}", f.display()))?;
        samples.push(link::Item { path: f.file_name().unwrap().to_string_lossy().into_owned().into_bytes(), mode: 0o755, mtime: 0, kind: Kind::File(d) });
    }
    p.same(Path::new("/lib64/ld-linux-x86-64.so.2"))?;
    for l in COMMON {
        let f = Path::new("/usr/lib/x86_64-linux-gnu").join(l);
        if pack::host(&f).exists() {
            p.same(&f)?;
        }
    }
    known::add(&mut p)?;
    system(&mut p)?;
    p.at(Path::new("/usr/lib/locale/C.utf8"), Path::new("/usr/lib/locale/C.utf8"))?;
    list(&o, &p, &samples)?;
    let base: Vec<link::Item> = p.files.into_values().collect();
    let out = o.out.clone().unwrap_or("waself.html".into());
    let page = page::drop_page(KERNEL, TRANSLATOR, &base, &samples, &ENV.map(String::from), o.base64);
    std::fs::write(&out, &page).map_err(|e| format!("{}: {e}", out.display()))?;
    if !o.quiet {
        eprintln!("{}: {:.1} MB", out.display(), page.len() as f64 / 1e6);
    }
    Ok(())
}

const ENV: [&str; 5] = ["PATH=/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin", "HOME=/root", "TERM=xterm-256color", "LANG=C.UTF-8", "USER=root"];

fn list(o: &Options, p: &Pack, more: &[link::Item]) -> Result<(), String> {
    let Some(f) = &o.list else { return Ok(()) };
    let l: String = p.files.values().chain(more).filter(|i| matches!(i.kind, Kind::File(_))).map(|i| String::from_utf8_lossy(&i.path).into_owned() + "\n").collect();
    std::fs::write(f, l).map_err(|e| format!("{}: {e}", f.display()))
}

fn system(p: &mut Pack) -> Result<(), String> {
    for d in ["/bin", "/sbin", "/lib", "/lib64"] {
        if pack::host(Path::new(d)).is_symlink() {
            p.same(Path::new(d))?;
        }
    }
    for (f, s) in [
        ("/etc/passwd", "root:x:0:0:root:/root:/bin/sh\nnobody:x:65534:65534:nobody:/nonexistent:/bin/false\n"),
        ("/etc/group", "root:x:0:\nnogroup:x:65534:\n"),
        ("/etc/nsswitch.conf", "passwd: files\ngroup: files\nhosts: files dns\n"),
        ("/etc/hosts", "127.0.0.1 localhost\n"),
        ("/etc/hostname", "waself\n"),
    ] {
        if !p.files.contains_key(f.as_bytes()) {
            p.text(f, s);
        }
    }
    Ok(())
}

fn fail(e: &str) -> ! {
    eprintln!("waself: {e}");
    std::process::exit(1)
}

fn collect(o: &Options) -> Result<Bundle, String> {
    let mut p = Pack::default();
    let mut first = None;
    for name in &o.programs {
        let path = pack::which(name).ok_or(format!("{name}: no such program"))?;
        let mut cur = p.same(&path)?;
        while let Some(l) = p.data(&cur).and_then(|d| d.strip_prefix(b"#!")) {
            let l = String::from_utf8_lossy(l.split(|&c| c == b'\n').next().unwrap()).into_owned();
            let mut w = l.split_whitespace();
            let i = p.same(Path::new(w.next().unwrap_or("")))?;
            if i.ends_with("env") {
                if let Some(q) = w.next().and_then(pack::which) {
                    p.same(&q)?;
                }
            }
            cur = i;
        }
        first.get_or_insert(path);
    }
    for a in &o.add {
        let (from, to) = a.split_once('=').unwrap_or((a, a));
        let abs = std::path::absolute(from).map_err(|e| e.to_string())?;
        if from == to {
            if pack::host(&abs).is_dir() {
                p.tree(&abs, &[])?;
            } else {
                p.same(&abs)?;
            }
            continue;
        }
        p.at(&abs, &std::path::absolute(to).map_err(|e| e.to_string())?)?;
    }
    if pack::host(Path::new("/usr/lib/locale/C.utf8")).is_dir() && p.has_dynamic() {
        p.at(Path::new("/usr/lib/locale/C.utf8"), Path::new("/usr/lib/locale/C.utf8"))?;
    }
    let mut lost = p.libraries()?;
    known::add(&mut p)?;
    lost.extend(p.libraries()?);
    lost.sort();
    lost.dedup();
    for m in lost {
        eprintln!("waself: not found: {m}");
    }
    system(&mut p)?;
    list(o, &p, &[])?;
    let program = first.unwrap();
    let mut env: Vec<String> = ENV.map(String::from).to_vec();
    if !p.extra_dirs.is_empty() {
        let d: Vec<String> = p.extra_dirs.iter().map(|d| d.display().to_string()).collect();
        env.push(format!("LD_LIBRARY_PATH={}", d.join(":")));
    }
    for e in &o.env {
        let n = e.split('=').next().unwrap();
        env.retain(|x| x.split('=').next().unwrap() != n);
        env.push(e.clone());
    }
    let mut args = vec![o.programs[0].clone()];
    args.extend(o.args.iter().cloned());
    let bytes = |v: Vec<String>| v.into_iter().map(String::into_bytes).collect();
    Ok(Bundle {
        files: p.files.into_values().collect(),
        program: program.to_string_lossy().into_owned().into_bytes(),
        args: bytes(args),
        env: bytes(env),
        cwd: o.cwd.clone().unwrap_or("/root".into()).into_bytes(),
        replace_args: true,
        everything: o.everything,
        names: o.names,
        features: o.features,
        used: used(&o.used)?, away: Default::default(),
    })
}

/// Files that WASELF_RECORD made: a line for each file with its `file_key`, then addresses.
fn used(l: &[PathBuf]) -> Result<waself_lift::map::HashMap<(u32, u32), Vec<u32>>, String> {
    let mut out = waself_lift::map::HashMap::default();
    for f in l {
        let bad = || format!("{}: not a recording", f.display());
        for line in std::fs::read_to_string(f).map_err(|e| format!("{}: {e}", f.display()))?.lines().filter(|l| !l.is_empty()) {
            let n = line.split(' ').map(|x| x.parse().map_err(|_| bad())).collect::<Result<Vec<u32>, _>>()?;
            let [len, hash, at @ ..] = &n[..] else { return Err(bad()) };
            out.entry((*len, *hash)).or_insert_with(Vec::new).extend(at);
        }
    }
    Ok(out)
}

fn convert(o: &Options) -> Result<(), String> {
    let t = std::time::Instant::now();
    let mut b = collect(o)?;
    let n: usize = b.files.iter().map(|f| if let Kind::File(d) = &f.kind { d.len() } else { 0 }).sum();
    let name = o.programs[0].rsplit('/').next().unwrap();
    let out = o.out.clone().unwrap_or_else(|| Path::new(name).with_extension(if o.chimera { "html" } else { "wasm" }));
    let is_html = o.chimera || out.extension().is_some_and(|e| e == "html" || e == "htm");
    if o.split && (!is_html || o.chimera || o.small || o.features & link::LAZY == 0) {
        return Err("--split is for pages made with --lazy, without --small or --chimera".into());
    }
    let mut far = vec![];
    for f in &o.far {
        far.push(far::split(&mut b, far.len() as u32, &pack::which(f).ok_or(format!("{f}: no such program"))?, &o.runs, out.parent().unwrap_or(Path::new("")), o.quiet)?);
        b.features |= link::LAZY;
    }
    let apart = if o.split { far::apart(&mut b, far.len() as u32, &out.with_extension(""), o.quiet)? } else { vec![] };
    let skip_build = is_html && o.small && !o.map;
    let (wasm, r) = if skip_build { (vec![], link::Report::default()) } else { link::build(KERNEL, &b, &|_, _| {})? };
    let failed = |e: std::io::Error| format!("{}: {e}", out.display());
    let mut size = wasm.len();
    if is_html {
        let job = if o.small { page::job(KERNEL, &b) } else { wasm };
        let front = o.front.as_ref().map(|f| std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))).transpose()?;
        let mut p = page::page(o.title.as_deref().unwrap_or(name), &job, TRANSLATOR, o.base64 || o.chimera, o.small, &o.fetch, o.keep.as_deref(), &far, &apart, front.as_deref())?;
        if o.chimera {
            let prog = pack::which(&o.programs[0]).unwrap();
            let real = pack::real(&prog).unwrap_or(prog);
            let cached = b.files.iter().find_map(|f| match &f.kind {
                Kind::File(d) if f.path == real.as_os_str().as_encoded_bytes() || f.path == b.program => Some(d.as_slice()),
                _ => None,
            });
            p = match cached {
                Some(elf) => page::chimera(elf, &p)?,
                None => page::chimera(&std::fs::read(pack::host(&real)).map_err(|e| format!("{}: {e}", o.programs[0]))?, &p)?,
            };
        }
        size = p.len();
        std::fs::write(&out, &p).map_err(failed)?;
        if o.chimera {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755)).map_err(failed)?;
        }
    } else {
        std::fs::write(&out, &wasm).map_err(failed)?;
    }
    if o.map {
        for (p, a) in &r.bases {
            println!("{a:#010x} {}", String::from_utf8_lossy(p));
        }
        for a in &r.lookups {
            println!("{a:#010x} jump");
        }
    }
    if !o.quiet {
        if skip_build {
            eprintln!("{}: {} files ({:.1} MB), {:.1} MB page (translated on open), {:.2} s", out.display(), b.files.len(), n as f64 / 1e6, size as f64 / 1e6, t.elapsed().as_secs_f64());
        } else {
            eprintln!(
                "{}: {} files ({:.1} MB), {} ELF images, {} functions, {} instructions; {:.1} MB machine code became {:.1} MB wasm; {:.1} MB in all, {:.2} s",
                out.display(),
                b.files.len(),
                n as f64 / 1e6,
                r.images,
                r.functions,
                r.instructions,
                r.machine as f64 / 1e6,
                r.wasm as f64 / 1e6,
                size as f64 / 1e6,
                t.elapsed().as_secs_f64()
            );
        }
        for (p, e) in &r.skipped {
            eprintln!("  not translated: {}: {e}", String::from_utf8_lossy(p));
        }
        if let Some((p, f)) = r.controls.first() {
            let more = if r.controls.len() > 1 { format!(" and {} more", r.controls.len() - 1) } else { String::new() };
            eprintln!("  {}{more}: {f} does nothing without --exact", String::from_utf8_lossy(p));
        }
        if !r.unsupported.is_empty() {
            let mut v: Vec<_> = r.unsupported.iter().collect();
            v.sort_by_key(|x| std::cmp::Reverse(x.1));
            let l: Vec<String> = v.iter().take(12).map(|(n, c)| format!("{n} ({c})")).collect();
            eprintln!("  unsupported instructions, which stop the program if it gets there: {}", l.join(", "));
        }
    }
    Ok(())
}
