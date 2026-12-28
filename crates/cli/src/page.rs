
use waself_lift::link::{Bundle, Item, Kind};
use flate2::write::DeflateEncoder;
use flate2::Compression;
use std::io::Write;

pub(crate) const ENGINE: &str = include_str!("../../../web/engine.js");
const WORKER: &str = include_str!("../../../web/worker.js");
const TERM: &str = include_str!("../../../web/term.js");
const SHELL: &str = include_str!("../../../web/shell.js");
const DROP: &str = concat!(include_str!("../../../web/conda.js"), include_str!("../../../web/drop.js"));
const DROP_HTML: &str = include_str!("../../../web/drop.html");
const DROP_CSS: &str = include_str!("../../../web/drop.css");
const PAGE: &str = include_str!("../../../web/page.js");
const CSS: &str = include_str!("../../../web/page.css");

/// Compresses in chunks that can be inflated in parallel.
fn deflate(b: &[u8]) -> Vec<Vec<u8>> {
    let parts: Vec<&[u8]> = b.chunks(1 << 20).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done = std::sync::Mutex::new(vec![vec![]; parts.len()]);
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()).min(parts.len()) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(p) = parts.get(i) else { break };
                let mut e = DeflateEncoder::new(Vec::with_capacity(p.len() / 3), Compression::best());
                e.write_all(p).unwrap();
                let v = e.finish().unwrap();
                done.lock().unwrap()[i] = v;
            });
        }
    });
    done.into_inner().unwrap()
}

fn base64(b: &[u8], out: &mut Vec<u8>) {
    const D: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { D[(n >> (18 - 6 * i) & 63) as usize] } else { b'=' });
        }
    }
}

fn text(s: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '%' => out.push_str("&#37;"),
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            c if c.is_ascii() => out.push(c),
            c => {
                let _ = write!(out, "&#{};", c as u32);
            }
        }
    }
    out
}
pub fn json(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.encode_utf16() {
        match char::from_u32(c as u32) {
            Some(c) if (' '..='~').contains(&c) && !matches!(c, '"' | '\\' | '<') => o.push(c),
            _ => o.push_str(&format!("\\u{c:04x}")),
        }
    }
    o + "\""
}

const ICON: &str = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 16 16'%3E%3Crect width='16' height='16' rx='3' fill='%2314161b'/%3E%3Cpath d='M4 5l3 3-3 3M8.5 11.5h4' fill='none' stroke='%238fbf6a' stroke-width='1.6'/%3E%3C/svg%3E";

fn frame(title: &str, config: &str, css: &str, body: &str, main: &str, plain: bool) -> (String, String) {
    let charset = if plain { "utf-8" } else { "windows-1252" };
    let script = |id: &str, s: &str| format!("<script{}>\n{s}</script>\n", if id.is_empty() { String::new() } else { format!(" id=\"{id}\"") });
    let head = format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<meta charset=\"{charset}\">\n<title>{title}</title>\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<meta name=\"generator\" content=\"waself\">\n<link rel=\"icon\" href=\"{ICON}\">\n<style id=\"page-css\">\n{css}</style>\n<body>\n{body}<script id=\"config\" type=\"application/json\">{config}</script>\n{}{}{}<script type=\"application/octet-stream\" id=\"program\">",
        script("engine", ENGINE),
        script("worker", WORKER),
        script("term-js", TERM),
    );
    let tail = format!("</script>\n{}{}", script("shell-js", SHELL), script("", main));
    assert!(head.is_ascii() && tail.is_ascii(), "page sources must be plain ASCII");
    (head, tail)
}

fn data(parts: &[&Vec<Vec<u8>>], plain: bool, out: &mut Vec<u8>) {
    let raw: usize = parts.iter().flat_map(|p| p.iter()).map(|p| p.len()).sum();
    out.reserve(if plain { raw * 4 / 3 + 64 } else { raw + raw / 32 + 64 });
    for p in parts.iter().flat_map(|p| p.iter()) {
        if plain {
            base64(p, out);
            out.push(b'\n');
            continue;
        }
        for &c in p {
            // Escapes what HTML parsers change (NUL, CR), `<`, and the escape itself.
            if matches!(c, 0 | b'\r' | b'<' | b'=') {
                out.extend([b'=', c + 64]);
            } else {
                out.push(c);
            }
        }
    }
}

fn sizes(p: &[Vec<u8>]) -> String {
    let l: Vec<String> = p.iter().map(|p| p.len().to_string()).collect();
    format!("[{}]", l.join(","))
}

const PLACE: &str = "<div id=\"term\"></div>\n<div id=\"bar\"><i></i></div>\n";

/// The page. `plain`: encoding-independent characters only. `small`: `wasm` is input for the translator
/// instead of a module. `fetch`: URL replacements. `keep`: persist files under that name.
pub fn page(title: &str, wasm: &[u8], translator: &[u8], plain: bool, small: bool, fetch: &[(String, String)], keep: Option<&str>, far: &[String], apart: &[String], front: Option<&str>) -> Result<Vec<u8>, String> {
    let (parts, late) = (deflate(wasm), deflate(translator));
    let fetch: Vec<String> = fetch.iter().map(|(a, b)| format!("[{},{}]", json(a), json(b))).collect();
    // Saved files refer to offsets in the module they were saved from.
    let keep = keep.map_or(String::new(), |k| {
        let build = wasm.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3));
        format!("\"keep\":{},\"build\":\"{build:016x}\",", json(k))
    });
    let config = format!("{{\"title\":{},{keep}\"base64\":{plain},\"small\":{small},\"fetch\":[{}],\"parts\":{},\"translator\":{},\"far\":[{}],\"apart\":[{}]}}", json(title), fetch.join(","), sizes(&parts), sizes(&late), far.join(","), apart.join(","));
    let (head, tail) = match front {
        None => frame(&text(title), &config, CSS, PLACE, PAGE, plain),
        Some(f) => {
            let (body, rest) = f.rsplit_once("<script>").ok_or("the front has no <script>")?;
            let (main, _) = rest.split_once("</script>").ok_or("the script of the front has no end")?;
            if let Some(c) = f.chars().find(|c| !c.is_ascii()) {
                return Err(format!("the front has a `{c}`: pages can only have ASCII, so write &#{}; or \\u{:04x}", c as u32, c as u32));
            }
            frame(&text(title), &config, "", body, main, plain)
        }
    };
    let mut out = head.into_bytes();
    data(&[&parts, &late], plain, &mut out);
    out.extend_from_slice(tail.as_bytes());
    Ok(out)
}

/// The inputs of the translator's `convert`.
pub fn job(kernel: &[u8], b: &Bundle) -> Vec<u8> {
    fn bytes(v: &mut Vec<u8>, b: &[u8]) {
        v.extend((b.len() as u32).to_le_bytes());
        v.extend_from_slice(b);
    }
    let mut v = vec![];
    bytes(&mut v, kernel);
    v.extend(b.features.to_le_bytes());
    bytes(&mut v, &b.program);
    bytes(&mut v, &b.cwd);
    for l in [&b.args, &b.env] {
        v.extend((l.len() as u32).to_le_bytes());
        l.iter().for_each(|s| bytes(&mut v, s));
    }
    v.extend((b.files.len() as u32).to_le_bytes());
    v.extend(list(&b.files));
    v
}

fn list(l: &[Item]) -> Vec<u8> {
    let mut v = vec![];
    for i in l {
        let (kind, data): (u32, &[u8]) = match &i.kind {
            Kind::File(d) => (0, d),
            Kind::Dir => (1, &[]),
            Kind::Link(d) => (2, d),
            Kind::Far { .. } => unreachable!("not in pages that are translated later"),
        };
        for n in [kind, i.mode, i.mtime] {
            v.extend(n.to_le_bytes());
        }
        for b in [&i.path[..], data] {
            v.extend((b.len() as u32).to_le_bytes());
            v.extend_from_slice(b);
        }
    }
    v
}

/// The page that converts dropped programs. `base`: files that programs may need; `samples`: programs
/// to offer.
pub fn drop_page(kernel: &[u8], translator: &[u8], base: &[Item], samples: &[Item], env: &[String], plain: bool) -> Vec<u8> {
    let parts = [deflate(kernel), deflate(translator), deflate(&list(base)), deflate(&list(samples))];
    let strings = |l: Vec<String>| format!("[{}]", l.iter().map(|s| json(s)).collect::<Vec<_>>().join(","));
    // Saved pages reuse this page's scripts and CSS.
    let config = format!(
        "{{\"base64\":{plain},\"kernel\":{},\"translator\":{},\"base\":{},\"samples\":{},\"names\":{},\"env\":{},\"page\":{},\"css\":{}}}",
        sizes(&parts[0]),
        sizes(&parts[1]),
        sizes(&parts[2]),
        sizes(&parts[3]),
        strings(samples.iter().map(|s| String::from_utf8_lossy(&s.path).into_owned()).collect()),
        strings(env.to_vec()),
        json(PAGE),
        json(CSS),
    );
    let (head, tail) = frame("waself", &config, &format!("{CSS}{DROP_CSS}"), DROP_HTML, DROP, plain);
    let mut out = head.into_bytes();
    data(&[&parts[0], &parts[1], &parts[2], &parts[3]], plain, &mut out);
    out.extend_from_slice(tail.as_bytes());
    out
}

/// A file that is both a Linux program and a page. Browsers see an element or comment that starts in
/// unused bytes of the ELF header and ends behind the program.
pub fn chimera(elf: &[u8], page: &[u8]) -> Result<Vec<u8>, String> {
    if !elf.starts_with(b"\x7fELF") || elf.len() < 64 {
        return Err("only ELF files can be pages, too".into());
    }
    let has = |s: &str| elf.windows(s.len()).any(|w| w.eq_ignore_ascii_case(s.as_bytes()));
    let (open, close): (&[u8], &str) = if !has("-->") && !has("--!>") {
        (b"<!--", "-->")
    } else if !has("</style") {
        (b"<style>", "</style>")
    } else if !has("</title") {
        (b"<title>", "</title>")
    } else {
        return Ok(ahead(elf, page));
    };
    let mut v = Vec::with_capacity(elf.len() + close.len() + 2 + page.len());
    v.extend_from_slice(elf);
    v[9..16].fill(0);
    v[9..9 + open.len()].copy_from_slice(open);
    v.extend_from_slice(b"\n");
    v.extend_from_slice(close.as_bytes());
    v.extend_from_slice(b"\n");
    v.extend_from_slice(page);
    Ok(v)
}

/// As above for programs that contain HTML: the page goes between the ELF header and the program, so
/// file offsets move. The page's last script stops loading before the program.
fn ahead(elf: &[u8], page: &[u8]) -> Vec<u8> {
    let last = page.windows(8).rposition(|w| w == b"<script>").map_or(page.len(), |i| i + 8);
    let mut v = elf[..64].to_vec();
    v[9..16].fill(0);
    v[9..13].copy_from_slice(b"<!--");
    for part in [&b"-->"[..], &page[..last], b"stop();", &page[last..]] {
        v.extend_from_slice(part);
    }
    let by = v.len().next_multiple_of(1 << 16);
    v.resize(by, 0);
    v.extend_from_slice(elf);
    let num = |v: &[u8], a: usize, n: usize| v[a..a + n].iter().rev().fold(0usize, |x, &b| x << 8 | b as usize);
    let mut fields = vec![];
    for (table, size, count, field) in [(32, 54, 56, 8), (40, 58, 60, 24)] {
        let at = num(elf, table, 8);
        if at != 0 {
            fields.push(table);
            fields.extend((0..num(elf, count, 2)).map(|i| by + at + i * num(elf, size, 2) + field));
        }
    }
    let len = v.len();
    for f in fields.into_iter().filter(|f| f + 8 <= len) {
        let to = num(&v, f, 8) + by;
        v[f..f + 8].copy_from_slice(&(to as u64).to_le_bytes());
    }
    v
}
