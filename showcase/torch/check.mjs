// check.mjs PAGE FILE...: what programs print in a page made by freeze.mjs. RECORD: writes what was
// translated at run time there, for --used. Appended to web/engine.js.
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { inflateRawSync } from 'node:zlib';

const [, , page, ...programs] = process.argv, record = process.env.RECORD, used = record ? { files: new Map(), at: [] } : null, dir = path.dirname(page), html = fs.readFileSync(page, 'latin1');
const config = JSON.parse(/<script id="config" type="application\/json">(.*?)<\/script>/.exec(html)[1]), st = config.state;
const from = html.indexOf('id="program">') + 13, to = html.indexOf('<', from), all = Buffer.alloc(to - from);
for (let i = from, k = 0; i < to; i++) { const c = html.charCodeAt(i); all[k++] = c === 61 ? html.charCodeAt(++i) - 64 : c; }
let at = 0;
const translator = await WebAssembly.compile(Buffer.concat(config.translator.map(n => inflateRawSync(all.subarray(at, at += n)))));
const whole = Buffer.concat(st.files.flatMap(f => { const b = fs.readFileSync(path.join(dir, f.name)); let p = 0; return f.packed.map(n => execFileSync('xz', ['--format=lzma', '-dc'], { input: b.subarray(p, p += n), maxBuffer: 1 << 30 })); }));
at = st.program;
const parts = st.parts.map(([a, n]) => [a, whole.subarray(at, at += n)]);
const get = n => { console.error('fetched', n); return new Uint8Array(fs.readFileSync(path.join(dir, n))); };
const tr = await loadTranslator(translator), files = config.apart.map(a => new Whole(a, tr, async n => get(n), get));
const began = performance.now();
const end = () => {
  if (used) {
    const by = new Map();
    for (const [bias, a] of used.at) if (used.files.has(bias)) { const k = used.files.get(bias); by.set(k, (by.get(k) || new Set()).add(a)); }
    fs.writeFileSync(record, [...by].map(([k, l]) => [k, ...l].join(' ')).join('\n') + '\n');
  }
  process.exit();
};
let left = programs.length;
const m = new Machine({
  used,
  module: await WebAssembly.compile(whole.subarray(0, st.program)), translator: () => translator, kept: new Map(files.map((f, i) => [FAR + i, f])),
  frozen: { size: st.size, scratch: st.scratch, parts }, tty: false, args: [], online: false, debug: true,
  timing: s => { if (process.env.TIMING) console.error(((performance.now() - began) / 1000).toFixed(2), s); },
  write(_, b) {
    const s = Buffer.from(b).toString();
    process.stdout.write(s);
    left -= s.split('\x1e').length - 1;
    if (!left) end();
  },
  exit(s, e) { console.error('ended with', s, e || ''); process.exit(1); },
});
await m.start();
for (const f of programs) {
  const b = fs.readFileSync(f);
  m.input(new Uint8Array(Buffer.from(b.length + '\n')));
  m.input(new Uint8Array(b));
}
