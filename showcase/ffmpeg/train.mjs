// train.mjs PAGE DIR NAME: does one run of runs.txt and records in DIR/NAME which functions ran and
// where calls went. Appended to web/engine.js.
import fs from 'node:fs';
import path from 'node:path';
import { inflateRawSync } from 'node:zlib';

const [, , page, dir, name] = process.argv, here = process.env.HERE;
const html = fs.readFileSync(page, 'latin1');
const config = JSON.parse(/<script id="config" type="application\/json">(.*?)<\/script>/.exec(html)[1]);
const from = html.indexOf('id="program">') + 13, raw = html.slice(from, html.indexOf('<', from)), all = Buffer.alloc(raw.length);
for (let i = 0, k = 0; i < raw.length; i++) all[k++] = raw.charCodeAt(i) === 61 ? raw.charCodeAt(++i) - 64 : raw.charCodeAt(i);
let at = 0;
const part = l => WebAssembly.compile(Buffer.concat(l.map(n => inflateRawSync(all.subarray(at, at += n)))));
const module = await part(config.parts), translator = await part(config.translator);
const get = n => new Uint8Array(fs.readFileSync(path.join(path.dirname(page), n)));
const lines = fs.readFileSync(here + '/runs.txt', 'latin1').split('\n').filter(l => l.startsWith(name + ': ')).map(l => l.slice(name.length + 2).split(' '));
const ran = new Set(), calls = new Map();
for (const args of lines) {
  // A new translator each time, so that everything is recorded.
  const tr = await loadTranslator(translator), far = await Promise.all(config.far.map(a => new Far(a, tr, async n => get(n), get).start()));
  const files = args.filter((a, i) => args[i - 1] === '-i' && a.startsWith('clips/')).map(a => ({ name: a, data: new Uint8Array(fs.readFileSync(dir + '/' + a)) }));
  files.push({ name: 'clips/.here', data: new Uint8Array(0) });
  let said = '';
  const began = performance.now();
  await new Promise(done => {
    const m = new Machine({
      module, tr, translator: () => translator, kept: new Map(far.map((f, i) => [FAR + i, f])), tty: false, files,
      args: ['-hide_banner', '-nostdin', '-y', ...args],
      write(_, b) { said += Buffer.from(b).toString('latin1'); },
      exit(s, e) {
        for (const f of m.list().filter(f => f.name.includes('clips/') && !f.name.endsWith('.here') && !files.some(x => f.name.endsWith(x.name)))) {
          fs.writeFileSync(`${dir}/clips/${path.basename(f.name)}`, m.get(f.name));
        }
        const v = m.noted();
        for (let i = 0; i < v.length; i += 3) calls.set(v[i] + ':' + v[i + 1], (calls.get(v[i] + ':' + v[i + 1]) || 0) + v[i + 2]);
        const last = said.trim().split(/[\r\n]+/).filter(l => l.startsWith('frame=') || /rror|size=/.test(l)).pop() || '';
        console.log(`${name}: ${((performance.now() - began) / 1000).toFixed(1)} s, exit ${s}${e ? ' ' + (e.stack || e) : ''} ${last.slice(0, 160)}`);
        if (s && args.length > 3) console.log(args.join(' ') + '\n' + said.slice(-1500));
        done();
      },
    });
    m.training = pc => ran.add(pc);
    m.start();
  });
}
if (!name.startsWith('clip-')) fs.writeFileSync(`${dir}/ran/${name}`, [...ran, ...[...calls].map(([k, n]) => k + ':' + n)].join('\n'));
process.exit();
