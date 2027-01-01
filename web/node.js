// Runs a converted program in node or bun: `node run.mjs PROGRAM.wasm TRANSLATOR.wasm -- ARGS`.
import fs from 'node:fs';
import v8 from 'node:v8';
import { WASI } from 'node:wasi';

// Branch hints are behind a flag in V8 12 and 13. Newer versions reject the flag.
if (/^1[23]\./.test(process.versions.v8) && !process.versions.bun) v8.setFlagsFromString('--experimental-wasm-branch-hinting');

const [, , file, translator, , ...args] = process.argv;
const inp = process.stdin, out = process.stdout;
const tty = !!(inp.isTTY && out.isTTY);
const wasi = new WASI({ version: 'preview1', args: ['', ...args], env: {}, preopens: { '.': '.' }, returnOnExit: true });
// WASELF_RECORD=FILE: what was translated at run time, for `--used`.
const record = process.env.WASELF_RECORD, used = record ? { files: new Map(), at: [] } : null;
const recorded = () => {
  const by = new Map();
  for (const [bias, a] of used.at) if (used.files.has(bias)) by.set(used.files.get(bias), (by.get(used.files.get(bias)) || new Set()).add(a));
  fs.writeFileSync(record, [...by].map(([k, l]) => [k, ...[...l].sort((a, b) => a - b)].join(' ')).join('\n') + '\n');
};
// WASELF_FREEZE=FILE: writes the state there when the program first waits for input; WASELF_THAW=FILE
// goes on from it, with the same program.
const { WASELF_FREEZE: freeze, WASELF_THAW: thaw } = process.env;
const frozen = f => {
  const b = fs.readFileSync(f), n = b.readUInt32LE(0), { size, scratch, parts } = JSON.parse(b.subarray(4, 4 + n));
  let at = 4 + n;
  return { size, scratch, parts: parts.map(([a, n]) => [a, b.subarray(at, at += n)]) };
};
const m = new Machine({
  frozen: thaw && frozen(thaw),
  idle() {
    if (!freeze || this.x.wake_in() >= 0 || this.learning) return;
    const { size, scratch, parts } = this.freeze(), about = Buffer.from(JSON.stringify({ size, scratch, parts: parts.map(([a, b]) => [a, b.length]) }));
    const n = Buffer.alloc(4), fd = fs.openSync(freeze, 'w');
    n.writeUInt32LE(about.length);
    for (const b of [n, about, ...parts.map(p => p[1])]) for (let at = 0; at < b.length;) at += fs.writeSync(fd, b, at, Math.min(b.length - at, 1 << 30));
    fs.closeSync(fd);
    if (used) recorded();
    process.exit(0);
  },
  used,
  module: await WebAssembly.compile(fs.readFileSync(file)),
  translator: () => WebAssembly.compile(fs.readFileSync(translator)),
  tty, args, rows: out.rows || 24, cols: out.columns || 80,
  debug: !!process.env.WASELF_DEBUG,
  wasi: wasi.wasiImport,
  exit(s, e) {
    if (e) console.error('waself:', e);
    if (tty) inp.setRawMode(false);
    if (used) recorded();
    process.exit(s);
  },
  attached: i => wasi.initialize({ exports: { memory: i.exports.memory } }),
});
if (tty) {
  inp.setRawMode(true);
  out.on('resize', () => m.resize(out.rows, out.columns));
}
await m.start();
inp.on('data', b => m.input(b));
inp.on('end', () => m.input(new Uint8Array(0)));
