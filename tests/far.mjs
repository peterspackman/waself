// Programs that pages get in parts (`--far`): do they do the same as natively? Tried without knowing
// anything about them, then with what that has shown, each twice in the same page; and with functions
// translated for the second time as soon as there is anything to learn.
//   node tests/far.mjs       needs waself, built, gcc and g++
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { inflateRawSync } from 'node:zlib';
import { tails } from './tails.mjs';

// Every module on the way.
const compile = WebAssembly.compile, leaving = new Set();
let modules = 0;
WebAssembly.compile = b => { modules++; tails(b).bad.forEach(x => leaving.add(x)); return compile(b); };

const top = path.join(import.meta.dirname, '..'), dir = fs.mkdtempSync(path.join(os.tmpdir(), 'far-')), tool = top + '/target/release/waself';
const engine = dir + '/engine.mjs';
fs.writeFileSync(engine, fs.readFileSync(top + '/web/engine.js') + '\nexport { Machine, Far, FAR, loadTranslator };\n');
const { Machine, Far, FAR, loadTranslator } = await import(engine);
const PROGRAMS = {
  calls: ['gcc', '-O2', 'calls.c'], 'calls-O0': ['gcc', '-O0', 'calls.c'], rounding: ['gcc', '-O2', 'rounding.c', '-lm'],
  byhand: ['gcc', '-O2', 'byhand.c'], tails: ['gcc', '-O2', 'tails.c'], exceptions: ['g++', '-std=c++20', '-O2', 'exc.cpp'],
};

async function open(page) {
  const html = fs.readFileSync(page, 'latin1'), config = JSON.parse(/<script id="config" type="application\/json">(.*?)<\/script>/.exec(html)[1]);
  const from = html.indexOf('id="program">') + 13, raw = html.slice(from, html.indexOf('<', from)), all = Buffer.alloc(raw.length);
  for (let i = 0, k = 0; i < raw.length; i++) all[k++] = raw.charCodeAt(i) === 61 ? raw.charCodeAt(++i) - 64 : raw.charCodeAt(i);
  let at = 0;
  const part = l => WebAssembly.compile(Buffer.concat(l.map(n => inflateRawSync(all.subarray(at, at += n)))));
  return { module: await part(config.parts), translator: await part(config.translator), about: config.far };
}
// Runs it `times` times. `ran` collects what was needed and called.
async function runs(page, times, ran, enough) {
  const { module, translator, about } = await open(page), tr = await loadTranslator(translator), got = new Set(), out = [];
  const get = n => { got.add(n); return new Uint8Array(fs.readFileSync(path.join(path.dirname(page), n))); };
  const far = await Promise.all(about.map(a => new Far(a, tr, async n => get(n), get).start())), kept = new Map(far.map((f, i) => [FAR + i, f]));
  for (let i = 0; i < times; i++) {
    out.push(await new Promise(done => {
      let said = '';
      const m = new Machine({
        module, tr, kept, translator: () => translator, tty: false, args: [], enough, write(_, b) { said += Buffer.from(b).toString('latin1'); },
        exit(status, e) {
          if (ran) { const v = m.noted(); for (let i = 0; i < v.length; i += 3) ran.push(v.slice(i, i + 3).join(':')); }
          done(`${said}status ${status}${e ? ' ' + e.stack : ''}`);
        },
      });
      if (ran) m.training = pc => ran.push(pc);
      m.start();
    }));
  }
  return { out, got: [...got].reduce((n, f) => n + fs.statSync(path.join(path.dirname(page), f)).size, 0) };
}

let bad = 0;
for (const [name, [cc, ...args]] of Object.entries(PROGRAMS)) {
  const at = `${dir}/${name}`, elf = `${at}/${name}`;
  fs.mkdirSync(at + '/trained', { recursive: true });
  execFileSync(cc, [...args.map(a => /\.c(pp)?$/.test(a) ? `${top}/tests/programs/${a}` : a), '-static', '-no-pie', '-o', elf]);
  const n = spawnSync(elf, { encoding: 'latin1' }), want = `${n.stdout}status ${n.status}`, ran = [];
  const make = (to, ...more) => { execFileSync(tool, [elf, '--far', elf, '-q', ...(name === 'rounding' ? ['--exact'] : []), ...more, '-o', to + '/index.html']); return to + '/index.html'; };
  const plain = make(at), results = [await runs(plain, 2)];
  results.push(await runs(plain, 1, ran), await runs(plain, 4, null, 50));
  fs.writeFileSync(at + '/ran', ran.join('\n'));
  results.push(await runs(make(at + '/trained', '--ran', `it=${at}/ran`), 2));
  const all = results.flatMap(r => r.out), wrong = all.findIndex(o => o !== want);
  if (wrong >= 0) {
    bad++;
    const [a, b] = [want.split('\n'), all[wrong].split('\n')], k = a.findIndex((l, i) => l !== b[i]);
    console.log(`${name}: run ${wrong} is DIFFERENT at line ${k + 1}:\n  ${a[k]}\n  ${b[k]}`);
  } else console.log(`${name}: same, ${all.length} times; ${fs.statSync(elf).size >> 10} KB, of which ${results[0].got >> 10} KB came, ${ran.length} notes`);
}
if (leaving.size) { bad++; console.log('tail calls between modules:', [...leaving].slice(0, 5)); }
if (!bad) fs.rmSync(dir, { recursive: true });
console.log(bad ? `${bad} DIFFERENT, see ${dir}` : `all right, ${modules} modules`);
process.exit(bad ? 1 : 0);
