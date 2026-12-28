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
const m = new Machine({
  module: await WebAssembly.compile(fs.readFileSync(file)),
  translator: () => WebAssembly.compile(fs.readFileSync(translator)),
  tty, args, rows: out.rows || 24, cols: out.columns || 80,
  debug: !!process.env.WASELF_DEBUG,
  wasi: wasi.wasiImport,
  exit(s, e) {
    if (e) console.error('waself:', e);
    if (tty) inp.setRawMode(false);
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
