//! `--far`: writes a program as packs and blocks that a page fetches on demand.

use crate::page::json;
use waself_lift::{elf, far};
use waself_lift::link::{Bundle, Kind};
use std::io::Write;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const BLOCK: usize = 128 << 10;

pub fn lzma(b: &[u8]) -> Vec<u8> {
    let mut o = lzma_rust2::LzmaOptions::with_preset(9);
    // The page needs this much memory to unpack it. More makes no big difference.
    o.dict_size = (b.len() as u32).next_power_of_two().clamp(1 << 16, 1 << 22);
    let mut w = lzma_rust2::LzmaWriter::new_use_header(vec![], &o, Some(b.len() as u64)).unwrap();
    w.write_all(b).unwrap();
    w.finish().unwrap()
}

/// Moves the program's contents out of the bundle into files next to the page. Returns their
/// description as JSON.
pub fn split(bundle: &mut Bundle, no: u32, path: &Path, runs: &[(String, PathBuf)], to: &Path, quiet: bool) -> Result<String, String> {
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let real = crate::pack::real(path).ok_or(format!("{name}: no such file"))?;
    let item = bundle.files.iter_mut().find(|f| [path, &real].iter().any(|p| p.as_os_str().as_encoded_bytes() == f.path) && matches!(f.kind, Kind::File(_))).ok_or(format!("{name} is not there"))?;
    let Kind::File(b) = &item.kind else { unreachable!() };
    let mut ran = vec![];
    for (n, f) in runs {
        let s = std::fs::read_to_string(f).map_err(|e| format!("{}: {e}", f.display()))?;
        let mut run = far::Run::default();
        for w in s.split_whitespace() {
            let v = w.split(':').map(|x| x.parse().map_err(|_| format!("{n}: {w} is not an address"))).collect::<Result<Vec<u32>, _>>()?;
            match v[..] {
                [a] => run.at.push(a),
                [a, b, c] => run.calls.push((a, b, c)),
                _ => return Err(format!("{n}: {w}?")),
            }
        }
        ran.push(run);
    }
    let f = far::pack(b, &ran).map_err(|e| format!("{name}: {e}"))?;
    let first = f.code_at;
    let mut parts: Vec<(String, std::borrow::Cow<'_, [u8]>)> = vec![("index".into(), f.index.into())];
    for (k, p) in f.packs.iter().enumerate() {
        let total: usize = p.ranges.iter().map(|&(_, n)| n as usize).sum();
        let mut buf = Vec::with_capacity(total);
        for &(o, n) in &p.ranges {
            buf.extend_from_slice(&b[o as usize..(o + n) as usize]);
        }
        parts.push((k.to_string(), buf.into()));
    }
    let blocks = b[first.0 as usize..(first.0 + first.1) as usize].chunks(BLOCK);
    parts.extend(blocks.enumerate().map(|(i, c)| (format!("c{i}"), std::borrow::Cow::Borrowed(c))));

    // A page must not get parts of another build.
    let mut hash = std::hash::DefaultHasher::new();
    parts.iter().for_each(|p| p.hash(&mut hash));
    let files = format!("{name}-{:08x}", hash.finish() as u32);

    let next = AtomicUsize::new(0);
    let sizes: Vec<AtomicUsize> = parts.iter().map(|_| AtomicUsize::new(0)).collect();
    let failed = std::sync::Mutex::new(None);
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()).min(12) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some((n, b)) = parts.get(i) else { break };
                let v = lzma(b);
                sizes[i].store(v.len(), Ordering::Relaxed);
                let p = to.join(format!("{files}.{n}"));
                if let Err(e) = std::fs::write(&p, v) {
                    *failed.lock().unwrap() = Some(format!("{}: {e}", p.display()));
                }
            });
        }
    });
    if let Some(e) = failed.into_inner().unwrap() {
        return Err(e);
    }
    let size = |i: usize| sizes[i].load(Ordering::Relaxed);
    if !quiet {
        eprintln!("{name}: {:.1} MB, of which {:.1} MB are code; {:.2} MB of that ran, {:.2} MB may be data", b.len() as f64 / 1e6, f.code.0 as f64 / 1e6, f.code.1 as f64 / 1e6, f.code.2 as f64 / 1e6);
        eprintln!("  index {:.0} KB; all blocks {:.1} MB", size(0) as f64 / 1e3, (1 + f.packs.len()..parts.len()).map(size).sum::<usize>() as f64 / 1e6);
        for (k, p) in f.packs.iter().enumerate() {
            let r: Vec<_> = p.runs.iter().map(|&r| &runs[r].0[..]).collect();
            eprintln!("  {k}: {:.0} KB, packed {:.0} KB, {} ranges: {}", parts[k + 1].1.len() as f64 / 1e3, size(k + 1) as f64 / 1e3, p.ranges.len(), if k == 0 { "at the start".into() } else { r.join(" ") });
        }
    }
    let packs: Vec<String> = f
        .packs
        .iter()
        .enumerate()
        .map(|(k, p)| {
            let r: Vec<_> = p.runs.iter().map(|&r| json(&runs[r].0)).collect();
            let mut at = 0;
            let l: Vec<_> = p
                .ranges
                .iter()
                .map(|&(o, n)| {
                    let skip = o - at;
                    at = o + n;
                    format!("[{skip},{n}]")
                })
                .collect();
            format!("{{\"runs\":[{}],\"size\":{},\"ranges\":[{}]}}", r.join(","), size(k + 1), l.join(","))
        })
        .collect();
    let about = format!("{{\"name\":{},\"size\":{},\"index\":{},\"code\":[{},{}],\"base\":{},\"block\":{BLOCK},\"packs\":[{}]}}", json(&files), b.len(), size(0), first.0, first.1, f.base, packs.join(","));
    item.kind = Kind::Far { no, len: b.len() as u32, end: f.end };
    Ok(about)
}

/// Pieces of a file that can be unpacked on their own.
const PIECE: usize = 1 << 20;

/// Moves files that the first program doesn't need out of the bundle, into the directory `to`, numbered
/// from `no`. Returns their descriptions as JSON.
pub fn apart(bundle: &mut Bundle, mut no: u32, to: &Path, quiet: bool) -> Result<Vec<String>, String> {
    /// Smaller ones are not worth a request.
    const LEAST: usize = 64 << 10;
    // Every program that isn't static opens the locale.
    const ALWAYS: &[u8] = b"/usr/lib/locale/";
    let need = waself_lift::link::first(bundle);
    let files: Vec<_> = bundle.files.iter_mut().enumerate().filter(|(i, f)| !need.contains(i) && !f.path.starts_with(ALWAYS) && matches!(&f.kind, Kind::File(b) if b.len() >= LEAST)).collect();
    let packed: Vec<Vec<Vec<u8>>> = {
        let all: Vec<&[u8]> = files.iter().map(|(_, f)| if let Kind::File(b) = &f.kind { &b[..] } else { &[] }).collect();
        let jobs: Vec<&[u8]> = all.iter().flat_map(|b| b.chunks(PIECE)).collect();
        let (next, done) = (AtomicUsize::new(0), std::sync::Mutex::new(vec![vec![]; jobs.len()]));
        std::thread::scope(|s| {
            for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()).min(12) {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(b) = jobs.get(i) else { break };
                    let v = lzma(b);
                    done.lock().unwrap()[i] = v;
                });
            }
        });
        let mut done = done.into_inner().unwrap().into_iter();
        all.iter().map(|b| done.by_ref().take(b.len().div_ceil(PIECE)).collect()).collect()
    };
    let failed = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    std::fs::create_dir_all(to).map_err(|e| failed(to, e))?;
    let (mut out, mut sum, mut small) = (vec![], 0, 0);
    for ((i, f), l) in files.into_iter().zip(packed) {
        let Kind::File(b) = &f.kind else { unreachable!() };
        // Pages must not get files of another build.
        let mut hash = std::hash::DefaultHasher::new();
        l.hash(&mut hash);
        let own = String::from_utf8_lossy(f.path.rsplit(|&c| c == b'/').next().unwrap()).into_owned();
        let own: String = own.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
        let name = format!("{own}-{:08x}", hash.finish() as u32);
        // Some hosts only take files up to 25 MB.
        let (mut cuts, mut part) = (vec![0], 0);
        for (i, p) in l.iter().enumerate() {
            if part + p.len() > 20 << 20 {
                cuts.push(i);
                part = 0;
            }
            part += p.len();
        }
        for (k, &from) in cuts.iter().enumerate() {
            let p = to.join(if k == 0 { name.clone() } else { format!("{name}.{k}") });
            std::fs::write(&p, l[from..cuts.get(k + 1).copied().unwrap_or(l.len())].concat()).map_err(|e| failed(&p, e))?;
        }
        let sizes: Vec<String> = l.iter().map(|p| p.len().to_string()).collect();
        out.push(format!("{{\"name\":{},\"size\":{},\"piece\":{PIECE},\"cuts\":{cuts:?},\"packed\":[{}]}}", json(&format!("{}/{name}", to.file_name().unwrap().to_string_lossy())), b.len(), sizes.join(",")));
        sum += b.len();
        small += l.iter().map(Vec::len).sum::<usize>();
        // Later programs may not get the address of one that can only be there.
        let end = elf::header(b).ok().filter(|h| elf::is_elf(b) && !h.pie).map_or(0, |h| h.hi as u32);
        let len = b.len() as u32;
        let Kind::File(b) = std::mem::replace(&mut f.kind, Kind::Far { no, len, end }) else { unreachable!() };
        if elf::is_elf(&b) && bundle.used.contains_key(&waself_lift::link::file_key(&b)) {
            bundle.away.insert(i, b);
        }
        no += 1;
    }
    if !quiet {
        eprintln!("{}: {} files, {:.1} MB, packed {:.1} MB", to.display(), out.len(), sum as f64 / 1e6, small as f64 / 1e6);
    }
    Ok(out)
}
