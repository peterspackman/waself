// node tests/split.mjs: pages whose files are fetched when they are read (`--split`), and files saved by
// another build of such a page. Needs `cargo build --release`, bash, gawk or mawk, and file.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { inflateRawSync } from 'node:zlib';

const top = path.join(import.meta.dirname, '..'), dir = fs.mkdtempSync(path.join(os.tmpdir(), 'split-'));
fs.writeFileSync(dir + '/engine.mjs', fs.readFileSync(top + '/web/engine.js') + '\nexport { Machine, Whole, FAR, loadTranslator };\n');
const { Machine, Whole, FAR, loadTranslator } = await import(dir + '/engine.mjs');
// Several pieces, that don't compress to nothing.
const big = n => { const b = Buffer.alloc(3_300_001); for (let i = 0, x = n; i < b.length; i++) { x = Math.imul(x, 1103515245) + 12345 | 0; b[i] = 32 + (x >>> 16 & 15); } return b; };

async function build(name, seed, more = []) {
  fs.mkdirSync(dir + '/' + name);
  fs.writeFileSync(`${dir}/${name}/data`, big(seed));
  const page = `${dir}/${name}/page.html`;
  execFileSync(top + '/target/release/waself', ['/usr/bin/bash', ...['cat', 'awk', 'file', 'sort', 'cmp', 'tail', 'head', 'cp', 'mv', 'rm', 'wc'].flatMap(p => ['-p', '/usr/bin/' + p]), ...more, '-a', `${dir}/${name}/data=/etc/data`, '-e', 'PS1=', '--lazy', '--split', '--keep', 'x', '-q', '-o', page]);
  const html = fs.readFileSync(page, 'latin1'), config = JSON.parse(/<script id="config" type="application\/json">(.*?)<\/script>/.exec(html)[1]);
  const from = html.indexOf('id="program">') + 13, raw = html.slice(from, html.indexOf('<', from)), all = Buffer.alloc(raw.length);
  for (let i = 0, k = 0; i < raw.length; i++) all[k++] = raw.charCodeAt(i) === 61 ? raw.charCodeAt(++i) - 64 : raw.charCodeAt(i);
  let at = 0;
  const part = l => WebAssembly.compile(Buffer.concat(l.map(n => inflateRawSync(all.subarray(at, at += n)))));
  const module = await part(config.parts), translator = await part(config.translator), tr = await loadTranslator(translator), got = new Set();
  const now = n => { got.add(n); return new Uint8Array(fs.readFileSync(`${dir}/${name}/${n}`)); };
  return { module, translator, build: config.build, got, about: config.apart, kept: config.apart.map((a, i) => [FAR + i, new Whole(a, tr, async n => now(n), now)]) };
}
// Runs a script, with the files of an earlier run.
function run(page, script, old) {
  return new Promise(done => {
    let said = '';
    const m = new Machine({
      module: page.module, translator: () => page.translator, tty: false, online: false, args: ['-c', script], env: [], kept: new Map([...old ? old.kept : [], ...page.kept]),
      ...old && { disk: { bytes: old.bytes, later: true, foreign: old.build !== page.build } },
      write(_, b) { said += Buffer.from(b).toString('latin1'); },
      exit(status, error) { done({ said, status, error, build: page.build, kept: [...m.kept].filter(k => k[0] < FAR), ...error ? {} : { bytes: m.save().bytes } }); },
    });
    m.start();
  });
}
let bad = 0;
const is = (what, r, want) => {
  if (!r.error && r.said === want) return;
  bad++;
  console.log(`${what}: ${r.error?.stack || ''}\n  ${JSON.stringify(r.said.slice(0, 600))}\n  instead of ${JSON.stringify(want.slice(0, 600))}`);
};

const one = await build('one', 1), two = await build('two', 2, ['-p', '/usr/bin/seq']);
const native = (s, d) => execFileSync('/usr/bin/bash', ['-c', s.replaceAll('/etc/data', d)], { encoding: 'latin1', env: { PATH: '/usr/bin', LANG: 'C.UTF-8' } });
is('nothing', await run(one, 'echo hi'), 'hi\n');
if (one.got.size) { bad++; console.log('fetched for nothing:', ...one.got); }
const uses = `cat /etc/data | cmp - /etc/data && echo same; tail -c 40 /etc/data; echo; head -c 1048600 /etc/data | tail -c 50; echo; awk 'BEGIN { print 6 * 7 }'; file -b /usr/bin/cat | head -c 30; printf 'b\\na\\n' | sort; wc -c < /etc/data`;
is('programs and data', await run(one, uses), native(uses, `${dir}/one/data`));
if (one.got.size >= one.about.length) { bad++; console.log('everything was fetched'); }

const first = await run(one, 'cd /root; cp /etc/data mine; echo x >> mine; mv /etc/data /etc/moved; rm /usr/bin/wc; echo ok');
is('changes', first, 'ok\n');
is('the same page again', await run(one, 'cd /root; tail -c 2 mine; wc=/usr/bin/wc; [ -e $wc ] || echo gone; cmp /etc/moved mine 2>&1 | head -c 3; [ -e /etc/data ] || echo moved', first), 'x\ngone\ncmpmoved\n');
// The page's own files are those of the new build; others stay.
is('another build', await run(two, 'cd /root; head -c 3300001 mine | tail -c 20; echo; tail -c 20 /etc/data; echo; wc -c < mine; seq 2', first), `${big(1).subarray(-20)}\n${big(2).subarray(-20)}\n3300003\n1\n2\n`);
fs.rmSync(dir, { recursive: true });
console.log(bad ? `${bad} wrong` : 'all right');
process.exit(bad ? 1 : 0);
