// node tests/disk.mjs: programs in machines of their own, and saved files. Needs `cargo build
// --release` and bash.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const top = path.join(import.meta.dirname, '..'), dir = fs.mkdtempSync(path.join(os.tmpdir(), 'disk-'));
const out = path.join(top, 'target/release/build');
const translator = fs.readdirSync(out).map(d => path.join(out, d, 'out/waself_web.wasm')).filter(f => fs.existsSync(f)).sort((a, b) => fs.statSync(b).mtimeMs - fs.statSync(a).mtimeMs)[0];
const { Machine } = await import('data:text/javascript;base64,' + Buffer.from(fs.readFileSync(path.join(top, 'web/engine.js'), 'utf8') + '\nexport { Machine };').toString('base64'));
const programs = ['bash', 'cat', 'ls', 'ln', 'rm', 'mv', 'chmod', 'stat', 'sleep', 'cp', 'sort', 'uniq', 'seq', 'head', 'tr', 'mkdir'];
const build = (name, text) => {
  const f = path.join(dir, name), t = path.join(dir, name + '.txt');
  fs.writeFileSync(t, text);
  execFileSync(path.join(top, 'target/release/waself'), [...programs.flatMap((p, i) => i ? ['-p', '/usr/bin/' + p] : ['/usr/bin/' + p]), '-a', t + '=/etc/packed', '-a', t + '=/etc/' + name, '-e', 'PS1=', '-e', 'WASELF_APART=head:mine:sleep', '--lazy', '-q', '-o', f]);
  return WebAssembly.compile(fs.readFileSync(f));
};
const [one, two] = await Promise.all([build('one.wasm', 'one\n'), build('two.wasm', 'zwei\n')]);

let said = '';
const start = (module, more = {}) => {
  const m = new Machine({
    module, translator: () => WebAssembly.compile(fs.readFileSync(translator)), tty: true, online: false, ...more,
    write: (_, b) => { said += Buffer.from(b).toString('latin1'); }, exit(s) { m.status = s; },
  });
  return m.start().then(() => m);
};
let n = 0, bad = 0;
// Runs a line and returns its output. `during` runs meanwhile.
const run = async (m, line, during) => {
  const mark = `=${++n}=`, from = said.length;
  const lines = () => said.slice(from).replace(/\x1b\[\?2004[hl]|\r/g, '').split('\n');
  m.input(Buffer.from(`${line}; echo "=${n}"=\r`));
  if (during) {
    while (!m.guest?.ready) await new Promise(r => setTimeout(r, 5));
    await new Promise(r => setTimeout(r, 200));
    during();
  }
  for (const end = Date.now() + 15000; !lines().includes(mark);) {
    if (Date.now() > end) throw new Error(`nothing came of: ${line}\n${said.slice(from)}`);
    await new Promise(r => setTimeout(r, 5));
  }
  const l = lines();
  return l.slice(0, l.indexOf(mark)).filter(l => !l.includes('echo "=')).join('\n').trim();
};
const is = (what, got, want) => {
  if (got === want) return;
  bad++;
  console.log(`${what}:\n  ${JSON.stringify(got)}\n  instead of ${JSON.stringify(want)}`);
};
const next = (m, module, more) => {
  const { bytes, ids } = m.save();
  m.stop();
  return start(module, { disk: { bytes, later: true, ...more }, kept: new Map(ids.map(i => [i, m.kept.get(i)])) });
};

let m = await start(one);
await run(m, `printf '%s\\n' '#!/usr/bin/bash' 'echo "in $PWD: $*, $X, $(umask)"; cat file; echo more >> file; ln file other; rm gone; mkdir -p a/b; echo deep > a/b/c; ln -s a/b l; chmod 700 l/c; exit 7' > mine; chmod +x mine; echo some > file; echo > gone; exec 9<file`);
is('a program apart', await run(m, `umask 27; X=y ./mine 1 '2 3'; echo $?`), 'in /root: 1 2 3, y, 0027\nsome\n7');
is('its files', await run(m, `cat file other l/c; ls gone 2>&1; stat -c '%a %h %F' l/c file l; cat <&9`), `some\nmore\nsome\nmore\ndeep\nls: cannot access 'gone': No such file or directory\n700 1 regular file\n644 2 regular file\n777 1 symbolic link\nsome\nmore`);
is('memory is not kept', m.guest, null);
is('a pipe', await run(m, `head -c 4 file | cat; head -n 1 < file`), 'somesome');
is('a signal', await run(m, `sleep 20 || echo $?`, () => m.input(Buffer.from('\x1c'))), '^\\Quit\n131');
await run(m, `sleep 1`, () => m.input(Buffer.from('echo ahead > typed\r')));
is('type-ahead', await run(m, 'cat typed'), 'ahead');
is('copies', await run(m, `for i in $(seq 3000); do echo $((i * 7919 % 3001)); done | sort -n | uniq -c | sort -rn | sort -n | head -n 3 | tr -s ' \\n' ' '; echo`), '1 1 1 10 1 100');
await run(m, `head -c 300000 /dev/zero | tr '\\0' x > big; rm /usr/bin/cp; echo mine > /etc/hosts; echo t > /tmp/t; mv /etc/one.wasm /etc/moved`);
m = await next(m, one);
is('files the next day', await run(m, `cat file typed l/c /etc/hosts /etc/moved; stat -c '%s %h' big file; ls /usr/bin/cp /tmp 2>&1; ls /dev/null`), `some\nmore\nahead\ndeep\nmine\none\n300000 1\n10 2\nls: cannot access '/usr/bin/cp': No such file or directory\n/tmp:\n/dev/null`);
is('programs still run', await run(m, `./mine; echo $?`), 'in /root: , , 0022\nsome\nmore\nln: failed to create hard link \'other\': File exists\nrm: cannot remove \'gone\': No such file or directory\n7');
m = await next(m, two, { foreign: true });
is('files in a new page', await run(m, `cat file typed l/c /etc/hosts /etc/packed /etc/two.wasm; stat -c '%s %h' big file; chmod +x mine; head -n 1 typed`), `some\nmore\nmore\nahead\ndeep\nmine\nzwei\nzwei\n300000 1\n15 2\nahead`);
m.stop();
fs.rmSync(dir, { recursive: true });
console.log(bad ? `${bad} wrong` : 'all right');
process.exit(bad ? 1 : 0);
