// freeze.mjs PAGE ROOT OUT ARGS...: runs the program of PAGE (made with --split) until it waits for input,
// and writes a page to the directory OUT that goes on from there. ROOT has the libraries. Appended to
// web/engine.js.
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import { execFile, execFileSync } from 'node:child_process';
import { inflateRawSync, deflateRawSync } from 'node:zlib';

const [, , page, root, out, ...args] = process.argv;
const html = fs.readFileSync(page, 'latin1');
const config = JSON.parse(/<script id="config" type="application\/json">(.*?)<\/script>/.exec(html)[1]);
const from = html.indexOf('id="program">') + 13, to = html.indexOf('<', from), all = Buffer.alloc(to - from);
for (let i = from, k = 0; i < to; i++) { const c = html.charCodeAt(i); all[k++] = c === 61 ? html.charCodeAt(++i) - 64 : c; }
const sum = l => l.reduce((a, b) => a + b, 0);
const raw = out + '.raw', about = out + '.json';
// Another process runs the program, as that takes gigabytes, and leaves the state in files.
if (process.env.PART) {
let at = 0;
const program = Buffer.concat(config.parts.map(n => inflateRawSync(all.subarray(at, at += n))));
const translator = await WebAssembly.compile(Buffer.concat(config.translator.map(n => inflateRawSync(all.subarray(at, at += n)))));
const get = n => new Uint8Array(fs.readFileSync(path.join(path.dirname(page), n)));
const tr = await loadTranslator(translator), files = config.apart.map(a => new Whole(a, tr, async n => get(n), get));
let said = '';
const m = new Machine({
  module: await WebAssembly.compile(program), translator: () => translator, kept: new Map(files.map((f, i) => [FAR + i, f])),
  tty: false, args, online: false,
  write(_, b) { said += Buffer.from(b).toString(); },
  exit(s, e) { console.error(said, s, e); process.exit(1); },
});
m.start();
await new Promise(yes => { m.idle = () => m.x.wake_in() < 0 && !m.learning && yes(); });
if (said) console.error(said);

// Files that are gone are still in the module's data, in the largest segment.
const { scratch } = m;
m.x.packed(scratch);
const live = new Uint32Array(m.taken().buffer), state = m.freeze(), memory = Buffer.from(m.x.memory.buffer);
const uleb = p => { let r = 0, s = 0, c; do { c = program[p++]; r += (c & 127) * 2 ** s; s += 7; } while (c > 127); return [r, p]; };
let data = null;
for (let p = 8; p < program.length;) { const id = program[p]; const [n, q] = uleb(p + 1); if (id === 11) data = [q, q + n]; p = q + n; }
let [count, p] = uleb(data[0]), last = null;
while (count--) {
  const kind = program[p++];
  if (kind === 2) [, p] = uleb(p);
  if (kind !== 1) { while (program[p++] !== 0x0b); }
  const [n, q] = uleb(p);
  if (!last || n > last[1] - last[0]) last = [q, q + n];
  p = q + n;
}
// The rom is at the start of it.
const rom = program.subarray(...last), used = Array.from({ length: live.length / 2 }, (_, i) => [live[2 * i], live[2 * i] + live[2 * i + 1]]).sort((a, b) => a[0] - b[0]);
let free = 0;
for (const [a, b] of used) { if (a > free) rom.fill(0, free, a); free = Math.max(free, b); }
rom.fill(0, free);

// Machine code isn't needed for what is translated, and the rest gets it from the files, if they are
// apart. What no unwind information covers stays: it may be data.
let dropped = 0;
const walk = d => fs.readdirSync(d, { withFileTypes: true }).flatMap(e => e.isDirectory() ? walk(path.join(d, e.name)) : e.isFile() ? [path.join(d, e.name)] : []);
const again = new Set(config.apart.map(a => path.basename(a.name).replace(/-[0-9a-f]{8}$/, '') + ' ' + a.size));
for (const f of walk(root)) {
  if (!again.has(path.basename(f).replace(/[^A-Za-z0-9._-]/g, '_') + ' ' + fs.statSync(f).size)) continue;
  // In windows, as files are large.
  const fd = fs.openSync(f), size = fs.fstatSync(fd).size, WINDOW = 4 << 20;
  const reader = () => {
    let b = Buffer.alloc(0), from = 0;
    return (off, n) => {
      if (off < from || off + n > from + b.length) {
        b = Buffer.alloc(Math.min(Math.max(n, WINDOW), Math.max(0, size - off)));
        from = off;
        fs.readSync(fd, b, 0, b.length, off);
      }
      return b.subarray(off - from, off - from + n);
    };
  };
  const [head, table, entry, text] = [reader(), reader(), reader(), reader()];
  const erase = () => {
    if (head(0, 4).toString('latin1') !== '\x7fELF') return;
    const n64 = a => Number(head(a, 8).readBigUInt64LE()), n32 = a => head(a, 4).readUInt32LE(), n16 = a => head(a, 2).readUInt16LE(), ph = n64(32), segs = [];
    for (let i = 0; i < n16(56); i++) { const a = ph + i * n16(54); segs.push({ type: n32(a), flags: n32(a + 4), off: n64(a + 8), addr: n64(a + 16), size: n64(a + 32) }); }
    const code = segs.filter(s => s.type === 1 && s.flags & 1).sort((a, b) => b.size - a.size)[0], eh = segs.find(s => s.type === 0x6474e550);
    if (!code || !eh || code.size < 8192) return;
    const skip = Math.ceil(code.off / 4096) * 4096 - code.off + 4096 * Math.floor(code.size / 8192), pattern = text(code.off + skip, 256);
    let pos = -1, base = -1;
    while ((pos = memory.indexOf(pattern, pos + 1)) >= 0) if ((pos - skip - code.addr) % 4096 === 0) { base = pos - skip - code.addr; break; }
    if (base < 0) return;
    // .eh_frame_hdr: a table of functions, each with its entry in .eh_frame, where the length is.
    const h = eh.off, kind = table(h, 12);
    if (kind[1] !== 0x1b || kind[2] !== 3 || kind[3] !== 0x3b) return console.error('no table of functions in', f);
    for (let i = 0, n = kind.readUInt32LE(8); i < n; i++) {
      const t = table(h + 12 + 8 * i, 8), start = eh.addr + t.readInt32LE(0), fde = eh.off + t.readInt32LE(4), size = entry(fde + 12, 4).readUInt32LE();
      if (start < code.addr || start + size > code.addr + code.size) continue;
      if (memory.compare(text(start - code.addr + code.off, size), 0, size, base + start, base + start + size)) continue;
      memory.fill(0, base + start, base + start + size);
      dropped += size;
    }
  };
  erase();
  fs.closeSync(fd);
}

const parts = [];
for (let a = 0, run = -1; a <= memory.length; a += 4096) {
  const some = a < memory.length && !memory.subarray(a, a + 4096).equals(Buffer.alloc(4096));
  if (some && run < 0) run = a;
  if (!some && run >= 0) { parts.push([run, a - run]); run = -1; }
}
const to = fs.openSync(raw, 'w');
for (const b of [program, ...parts.map(([a, n]) => memory.subarray(a, a + n))]) for (let i = 0; i < b.length; i += 1 << 26) fs.writeSync(to, b.subarray(i, i + (1 << 26)));
fs.closeSync(to);
fs.writeFileSync(about, JSON.stringify({ size: state.size, scratch, program: program.length, parts, dropped }));
process.exit();
}
execFileSync(process.execPath, [...process.execArgv, ...process.argv.slice(1)], { env: { ...process.env, PART: '1' }, stdio: 'inherit' });
const state = JSON.parse(fs.readFileSync(about)), { parts, dropped } = state, total = fs.statSync(raw).size, fd = fs.openSync(raw);
// The pieces, with what comes with the program first: everything is needed before it goes on.
const PIECE = 8 << 20, FILE = 20 << 20, count = Math.ceil(total / PIECE), trPacked = all.subarray(sum(config.parts), sum(config.parts) + sum(config.translator));
const block = i => { const b = Buffer.alloc(Math.min(PIECE, total - i * PIECE)); fs.readSync(fd, b, 0, b.length, i * PIECE); return b; };
const packed = new Array(count);
let next = 0;
await Promise.all(Array.from({ length: Math.min(8, os.availableParallelism()) }, async () => {
  while (next < count) {
    const i = next++;
    packed[i] = await new Promise((yes, no) => {
      const c = execFile('xz', ['--format=lzma', `--lzma1=preset=${process.env.QUICK ? '0' : '9e'},dict=8MiB`, '-c'], { encoding: 'buffer', maxBuffer: 1 << 30 }, (e, o) => e ? no(e) : yes(o));
      c.stdin.end(block(i));
    });
  }
}));
fs.closeSync(fd);
fs.rmSync(raw);
fs.rmSync(about);
fs.mkdirSync(out, { recursive: true });
const name = path.basename(page, '.html'), groups = [[]];
for (const b of packed) {
  if (sum(groups.at(-1).map(x => x.length)) + b.length > FILE) groups.push([]);
  groups.at(-1).push(b);
}
let hash = 0xcbf29ce484222325n;
for (const b of packed) for (let i = 0; i < b.length; i += 64) hash = (hash ^ BigInt(b[i])) * 0x100000001b3n & 0xffffffffffffffffn;
const id = hash.toString(16).padStart(16, '0').slice(0, 8);
config.state = {
  size: state.size, scratch: state.scratch, program: state.program, parts, piece: PIECE, total,
  files: groups.map((g, i) => ({ name: `state-${id}.${i}`, packed: g.map(b => b.length) })),
};
groups.forEach((g, i) => fs.writeFileSync(path.join(out, `state-${id}.${i}`), Buffer.concat(g)));
config.parts = [];
const esc = b => { const o = []; for (const c of b) if (c === 0 || c === 13 || c === 60 || c === 61) o.push(61, c + 64); else o.push(c); return Buffer.from(o).toString('latin1'); };
fs.writeFileSync(path.join(out, 'index.html'), (html.slice(0, from).replace(/(<script id="config" type="application\/json">).*?(<\/script>)/, (_, a, b) => a + JSON.stringify(config) + b) + esc(trPacked) + html.slice(to)), 'latin1');
for (const a of config.apart) a.cuts.forEach((_, k) => {
  const n = a.name + (k ? '.' + k : ''), t = path.join(out, n);
  fs.mkdirSync(path.dirname(t), { recursive: true });
  fs.copyFileSync(path.join(path.dirname(page), n), t);
});
console.log(`program ${(state.program / 1e6).toFixed(1)} MB, memory ${(sum(parts.map(x => x[1])) / 1e6).toFixed(1)} MB without ${(dropped / 1e6).toFixed(1)} MB of machine code; packed ${groups.map(g => (sum(g.map(b => b.length)) / 1e6).toFixed(1)).join(' + ')} MB`);
process.exit();
