
(async () => {
  const config = JSON.parse($('config').textContent), kinds = { file: 0, dir: 1, link: 2 };
  const enc = new TextEncoder(), dec = new TextDecoder(), hex = b => b.toString(16).padStart(2, '0');
  const status = (s, bad) => { $('status').textContent = s; $('status').classList.toggle('bad', !!bad); };

  const cells = [...Array(32)].map(() => $('bytes').appendChild(document.createElement('span')));
  const chars = [...Array(32)].map(() => $('chars').appendChild(document.createElement('span')));
  const show = (i, b, done) => {
    cells[i].textContent = hex(b);
    chars[i].textContent = b > 32 && b < 127 ? String.fromCharCode(b) : '\u00b7';
    cells[i].className = chars[i].className = done ? 'done' : '';
  };
  const first = [0x7f, 0x45, 0x4c, 0x46, 2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0x3e, 0, 1, 0, 0, 0, 0x40, 0x10, 0, 0, 0, 0, 0, 0];
  const last = [0, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 1, 0xa1, 1, 0x18, 0x60, 2, 0x7f, 0x7f, 0, 0x60, 1, 0x7f, 1, 0x7f, 0x60, 3, 0x7f, 0x7f, 0x7f, 0, 0x60, 0, 0, 0x60];
  first.forEach((b, i) => show(i, b));

  const inflate = async part => new Uint8Array(await new Response(new Blob([part]).stream().pipeThrough(new DecompressionStream('deflate-raw'))).arrayBuffer());
  const all = {};
  const loaded = (async () => {
    const data = await load(config);
    let at = 0;
    for (const name of ['kernel', 'translator', 'base', 'samples']) {
      const start = at, parts = config[name].map(n => data.subarray(at, at += n));
      all[name] = { packed: data.subarray(start, at), get: () => all[name].p || (all[name].p = Promise.all(parts.map(inflate)).then(join)) };
    }
  })();
  const ready = (async () => {
    await loaded;
    const module = await WebAssembly.compile(await all.translator.get());
    return { module, t: await loadTranslator(module) };
  })();
  ready.catch(e => status(e.message, true));
  const parsed = name => loaded.then(() => all[name].r || (all[name].r = all[name].get().then(b => {
    const list = records(b);
    return { list, byPath: new Map(list.map(f => [f.path, f])) };
  })));
  function join(l) {
    const out = new Uint8Array(l.reduce((n, p) => n + p.length, 0));
    l.reduce((n, p) => (out.set(p, n), n + p.length), 0);
    return out;
  }
  const records = b => {
    const v = new DataView(b.buffer, b.byteOffset, b.byteLength), out = [];
    let p = 0;
    const num = () => v.getUint32((p += 4) - 4, true), bytes = () => { const n = num(); return b.subarray(p, p += n); };
    while (p < b.length) out.push({ kind: num(), mode: num(), time: num(), path: dec.decode(bytes()), data: bytes() });
    return out;
  };

  const isElf = b => b[0] === 0x7f && b[1] === 0x45 && b[2] === 0x4c && b[3] === 0x46;
  const isLib = f => isElf(f.data) && /\.so(\.|$)/.test(f.name);
  const LIBS = '/usr/lib/x86_64-linux-gnu/', CONDA = '/opt/conda/';
  const where = f => f.path || (isLib(f) ? LIBS : '/root/') + f.name;
  const env = () => !pack.length ? config.env : [...config.env.map(s => s.replace(/^PATH=/, `PATH=${CONDA}bin:`)), 'CONDA_PREFIX=/opt/conda',
    ...(pack.some(f => f.path === CONDA + 'ssl/cacert.pem') ? [`SSL_CERT_FILE=${CONDA}ssl/cacert.pem`] : [])];
  const size = n => n < 1e3 ? n + ' B' : n < 1e6 ? (n / 1e3).toFixed(n < 1e4 ? 1 : 0) + ' kB' : (n / 1e6).toFixed(1) + ' MB';
  // items: all files given. program: the one to start. made: promise of its translation. pack: files
  // from a package.
  let items = [], program = null, pack = [], made = null, machine = null, stop = () => {}, turn = 0, busy = 0;

  function add(l) {
    if (machine) return l.forEach(f => { items = [...items.filter(x => x.name !== f.name), f]; machine.put({ ...f, mode: isElf(f.data) ? 0o755 : 0o644 }); });
    let code = false;
    for (const f of l) {
      items = [...items.filter(x => x.name !== f.name), f];
      code ||= isElf(f.data);
      if (isElf(f.data) && !isLib(f)) [program, pack] = [f, f.pack || []];
    }
    changed(code);
  }
  function remove(f) {
    items = items.filter(x => x !== f);
    if (program === f) [program, pack] = [items.filter(x => isElf(x.data) && !isLib(x)).pop() || null, []];
    changed(isElf(f.data));
  }
  function changed(code) {
    draw(items.map(f => ({ name: f.name, size: f.data.length, f })));
    $('label').textContent = program ? program.name : '$';
    if (program) $('args').focus({ preventScroll: true });
    if (code || !program) stop();
    if (!program) {
      made = null;
      first.forEach((b, i) => show(i, b));
      return status(items.length ? 'Add a program.' : '');
    }
    if (!code) return;
    const t = ++turn, { name } = program;
    made = translate([]);
    made.then(r => {
      if (t === turn) status(`${name} is translated: ${facts(r)}. Ready to run.`);
    }, e => {
      if (t !== turn) return;
      made = null;
      status(e.message, true);
    });
  }

  // Buttons for files: input files can be removed before the start, output saved after it.
  function draw(l) {
    $('files').replaceChildren(...l.filter(f => !/(^|\/)\./.test(f.name)).slice(0, 200).map(({ name, size: n, f }) => {
      const b = document.createElement('button');
      b.type = 'button';
      b.append(name + ' ', Object.assign(document.createElement('small'), { textContent: size(n) + (f ? ' \u00d7' : ' \u2193') }));
      b.title = f ? `Remove ${name}` : `Save ${name}`;
      b.classList.toggle('main', !!f && f === program);
      b.onclick = () => f ? remove(f) : machine.get(name);
      return b;
    }));
    const from = $('from'), old = from.value;
    from.replaceChildren(new Option('keyboard', ''), new Option('text', 'text'), ...l.filter(x => !x.f || !isElf(x.f.data)).map(x => new Option(x.name, '/' + x.name)));
    from.value = old;
    if (from.selectedIndex < 0) from.value = '';
    $('text').hidden = from.value !== 'text';
  }
  const stdin = () => { const v = $('from').value; return v === 'text' ? { text: $('text').value } : v ? { file: v.slice(1) } : null; };
  const big = n => n.toLocaleString('en');
  const facts = r => `${big(r.functions)} functions, ${big(r.instructions)} instructions in ${r.ms < 995 ? Math.round(r.ms) + ' ms' : (r.ms / 1000).toFixed(1) + ' s'}`;

  async function translate(args, now) {
    const p = program, everything = !!now, list = everything ? [...items.filter(f => isElf(f.data)), ...now.filter(f => !items.some(x => x.name === f.name && isElf(x.data)))] : items;
    if (!everything) {
      busy++;
      document.body.classList.add('busy');
      p.data.subarray(0, 32).forEach((b, i) => show(i, b));
      status(`Translating ${p.name}\u2026`);
    }
    try {
      // Transitive library dependencies.
      const [{ module, t }, { list: base, byPath }] = await Promise.all([ready, parsed('base')]);
      const given = new Map(list.map(f => [f.name, f])), packed = new Map(pack.map(f => [f.path, f]));
      const needed = new Set(), missing = [], todo = list.filter(f => isElf(f.data)).map(f => [f.name, f.data]), seen = new Set();
      p.alone = true;
      while (todo.length) {
        const [who, data] = todo.pop();
        t.error = '';
        const r = t.call('needs', [data]);
        if (!r) throw new Error(`${who}: ${t.error}.`);
        for (const n of dec.decode(t.bytes(r[0], r[1])).split('\n').filter(Boolean)) {
          const name = n.split('/').pop();
          if (seen.has(name)) continue;
          seen.add(name);
          if (given.has(name)) continue;
          let f = packed.get(CONDA + 'lib/' + name);
          while (f && f.kind === kinds.link) f = packed.get(CONDA + 'lib/' + dec.decode(f.data).split('/').pop());
          if (f) {
            p.alone &&= byPath.has(LIBS + name);
            todo.push([name, f.data]);
            continue;
          }
          f = byPath.get(LIBS + name);
          while (f && f.kind === kinds.link) f = byPath.get(LIBS + dec.decode(f.data).split('/').pop());
          if (!f) missing.push(name);
          else { needed.add(f.path); todo.push([name, f.data]); }
        }
      }
      if (missing.length) throw new Error(`${p.name} also needs ${missing.join(', ')}. Drop ${missing.length > 1 ? 'them' : 'it'} here, too.`);
      const out = base.filter(f => f.kind !== kinds.file || !isElf(f.data) || needed.has(f.path));
      // The rest of a package is translated on use.
      for (const f of pack) if (f.path !== where(p)) out.push(f);
      for (const f of list) if (everything || isElf(f.data)) out.push({ kind: 0, mode: f.mode || (isElf(f.data) ? 0o755 : 0o644), time: f.time || Date.now() / 1000, path: where(f), data: f.data });
      const kernel = await all.kernel.get(), progPath = enc.encode(where(p)), cwd = enc.encode('/root');
      const argEnc = [p.name, ...args].map(s => enc.encode(s)), envEnc = env().map(s => enc.encode(s));
      const pathEnc = out.map(f => enc.encode(f.path));
      let total = 4 + kernel.length + 4 + 4 + progPath.length + 4 + cwd.length + 4 + 4 + 4;
      for (const b of argEnc) total += 4 + b.length;
      for (const b of envEnc) total += 4 + b.length;
      for (let i = 0; i < out.length; i++) total += 20 + pathEnc[i].length + out[i].data.length;
      const job = new Uint8Array(total), dv = new DataView(job.buffer);
      let pos = 0;
      const num = n => { dv.setUint32(pos, n, true); pos += 4; };
      const bytes = b => { num(b.length); job.set(b, pos); pos += b.length; };
      bytes(kernel);
      num(pack.length ? 8 : 0);
      bytes(progPath);
      bytes(cwd);
      for (const l of [argEnc, envEnc]) { num(l.length); l.forEach(bytes); }
      num(out.length);
      for (let i = 0; i < out.length; i++) { const f = out[i]; num(f.kind); num(f.mode); num(f.time); bytes(pathEnc[i]); bytes(f.data); }
      const t0 = performance.now(), r = await convert(module, job, everything);
      if (!everything) last.forEach((_, i) => show(i, r.wasm[i], true));
      return Object.assign(r, { ms: performance.now() - t0 });
    } finally {
      if (!everything && !--busy) document.body.classList.remove('busy');
    }
  }

  function convert(module, job, quiet) {
    const code = new Blob([$('engine').textContent, `
      onmessage = async e => {
        const t = await loadTranslator(e.data.module, (i, n) => postMessage({ progress: i / n }));
        const r = t.call('convert', [e.data.job]);
        if (!r) return postMessage({ failed: t.error });
        const wasm = t.bytes(r[0], r[1]);
        postMessage({ wasm, functions: r[2], instructions: r[3], machine: r[4] }, [wasm.buffer]);
      };`], { type: 'text/javascript' });
    const url = URL.createObjectURL(code);
    const w = new Worker(url);
    URL.revokeObjectURL(url);
    return new Promise((yes, no) => {
      if (!quiet) stop = () => { w.terminate(); no(new Error('')); };
      w.onerror = e => no(new Error(e.message || 'The translator failed.'));
      w.onmessage = e => {
        if (e.data.progress !== undefined) {
          if (quiet) return;
          const n = Math.floor(e.data.progress * 32);
          for (let i = 0; i < n; i++) show(i, last[i], true);
          return;
        }
        w.terminate();
        e.data.failed ? no(new Error(e.data.failed)) : yes(e.data);
      };
      w.postMessage({ module, job }, [job.buffer]);
    });
  }

  const save = (name, parts, type) => {
    const a = document.createElement('a');
    a.href = URL.createObjectURL(new Blob(parts, { type }));
    a.download = name.split('/').pop();
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 60000);
  };
  let starting = false;
  $('form').onsubmit = async e => {
    e.preventDefault();
    if (machine) return machine.again();
    if (!made) {
      if (!program) status('Choose a program first.', true);
      return;
    }
    if (starting) return;
    starting = true;
    try {
      const t = turn, r = await made;
      if (t === turn) start(r);
    } catch { /* it has been said */ } finally {
      starting = false;
    }
  };
  function start(r) {
    document.querySelector('header').append($('form'));
    document.body.classList.add('running');
    $('name').textContent = program.name;
    $('facts').textContent = facts(r);
    $('go').textContent = 'Run again';
    $('files').replaceChildren();
    const { wasm } = r;
    let got;
    machine = shell({
      title: program.name,
      options: () => ({ args: words($('args').value), stdin: stdin() }),
      heard(m) {
        if (m.files) draw(m.files);
        if (m.all) got(m.all);
        if (m.file) save(m.file.name, [m.file.data], 'application/octet-stream');
      },
    });
    const files = items.filter(f => !isElf(f.data));
    machine.start({ start: { size: wasm.length, translator: config.translator, files, watchFiles: true }, bytes: join([wasm, all.translator.packed]) });
    // Saved pages get the current arguments and files.
    const whole = async () => {
      const args = words($('args').value), now = await new Promise(yes => { got = yes; machine.all(); });
      return args.length || now.length ? (await translate(args, now)).wasm : r.wasm;
    };
    const saving = (id, f) => {
      $(id).onclick = async () => {
        $(id).disabled = true;
        try { await f(await whole()); } catch (e) { $('facts').textContent = e.message; }
        $(id).disabled = false;
      };
    };
    saving('wasm', w => save(program.name + '.wasm', [w], 'application/wasm'));
    saving('page', async w => save(program.name + '.html', await page(program, w), 'text/html'));
  }

  const base64 = b => { let s = ''; for (let i = 0; i < b.length; i += 24573) s += btoa(String.fromCharCode(...b.subarray(i, i + 24573))); return s; };
  async function page(program, wasm) {
    const parts = [];
    for (let i = 0; i < wasm.length; i += 1 << 20) parts.push(wasm.subarray(i, i + (1 << 20)));
    const packed = await Promise.all(parts.map(async p => new Uint8Array(await new Response(new Blob([p]).stream().pipeThrough(new CompressionStream('deflate-raw'))).arrayBuffer())));
    const c = { title: program.name, base64: true, parts: packed.map(p => p.length), translator: config.translator, stdin: stdin() };
    let k = 0;
    const late = config.translator.map(n => all.translator.packed.subarray(k, k += n));
    const esc = program.name.replace(/[^\w.+-]/g, c => `&#${c.codePointAt(0)};`);
    const icon = document.querySelector('link[rel=icon]').href;
    const cfg = JSON.stringify(c).replace(/</g, '\\u003c');
    const head = `<!DOCTYPE html>\n<html lang="en">\n<meta charset="utf-8">\n<title>${esc}</title>\n<meta name="viewport" content="width=device-width, initial-scale=1">\n<meta name="generator" content="waself">\n<link rel="icon" href="${icon}">\n<style id="page-css">\n${config.css}<\/style>\n<body>\n<div id="term"></div>\n<div id="bar"><i></i></div>\n<script id="config" type="application/json">${cfg}<\/script>\n<script id="engine">${$('engine').textContent}<\/script>\n<script id="worker">${$('worker').textContent}<\/script>\n<script id="term-js">${$('term-js').textContent}<\/script>\n<script type="application/octet-stream" id="prog${'ram'}">`;
    const tail = `<\/script>\n<script id="shell-js">${$('shell-js').textContent}<\/script>\n<script>\n${config.page}<\/script>\n`;
    const out = [head, ...[...packed, ...late].map(p => base64(p) + '\n'), tail];
    // Prepend the original unless it contains the end of the comment that hides it: then the page is
    // still a Linux program.
    const text = LATIN1.decode(program.data);
    // With libraries from a package it couldn't run natively.
    if (!program.alone) return out;
    const [open, close] = !/--!?>/.test(text) ? ['<!--', '-->'] : !/<\/style/i.test(text) ? ['<style>', '</style>'] : !/<\/title/i.test(text) ? ['<title>', '</title>'] : [];
    const elf = program.data.slice();
    if (!open) return ahead(elf, out);
    elf.fill(0, 9, 16);
    elf.set(enc.encode(open), 9);
    return [elf, `\n${close}\n`, ...out];
  }
  // For programs with HTML in them: see `ahead` in page.rs.
  function ahead(elf, out) {
    const first = elf.slice(0, 64), v = new DataView(elf.buffer), h = new DataView(first.buffer);
    first.fill(0, 9, 16);
    first.set(enc.encode('<!--'), 9);
    const tail = out.pop(), i = tail.lastIndexOf('<script>') + 8;
    const page = new Blob(['-->', ...out, tail.slice(0, i), 'stop();', tail.slice(i)]);
    const by = Math.ceil((64 + page.size) / 65536) * 65536;
    const move = (v, a) => { if (a + 8 <= v.byteLength) v.setBigUint64(a, v.getBigUint64(a, true) + BigInt(by), true); };
    for (const [table, size, count, field] of [[32, 54, 56, 8], [40, 58, 60, 24]]) {
      const at = Number(v.getBigUint64(table, true));
      if (!at) continue;
      move(h, table);
      for (let i = 0; i < v.getUint16(count, true); i++) move(v, at + i * v.getUint16(size, true) + field);
    }
    return [first, page, new Uint8Array(by - 64 - page.size), elf];
  }

  // ---- packages: `#ripgrep`, `#jq . data.json`, or `#sqlite/sqlite3` if a program has another name
  async function fetched(wanted) {
    const [, name, bin, , args] = /^\s*([a-z0-9_][\w.-]*)(?:\/([\w.+-]+))?(\s+(.*))?$/is.exec(wanted) || [];
    if (!name) return status('That is not the name of a package.', true);
    const t = ++turn;
    stop();
    $('package').value = wanted;
    $('get').querySelector('button').disabled = true;
    try {
      const { t: tr } = await ready;
      const unpack = how => b => { const r = tr.call(how, [b]); if (!r) throw new Error('This package can\u2019t be unpacked.'); return tr.bytes(r[0], r[1]); };
      const { files } = await fromConda(name.toLowerCase(), { unzstd: unpack('unzstd'), unbzip2: unpack('unbzip2'), say: s => t === turn && status(s) });
      if (t !== turn) return;
      const at = new Map(files.map(f => [f.path, f]));
      const real = f => { while (f && f.kind === kinds.link) f = at.get(new URL(dec.decode(f.data), 'file://' + f.path).pathname); return f; };
      const bins = files.filter(f => f.own && f.path.startsWith(CONDA + 'bin/') && real(f)?.kind === kinds.file).map(f => ({ name: f.path.slice(CONDA.length + 4), f: real(f) }));
      const elfs = bins.filter(b => isElf(b.f.data)), want = bin || name.toLowerCase();
      const one = bins.find(b => b.name === want) || !bin && (elfs.length === 1 && elfs[0]);
      if (!one) throw new Error(!bins.length ? `${name} has no programs, only files for others.` : `${bin ? `There is no ${bin} in ${name}. It has` : `${name} has several programs`}: ${bins.slice(0, 12).map(b => `${name}/${b.name}`).join(', ')}${bins.length > 12 ? '\u2026' : ''}`);
      if (!isElf(one.f.data)) throw new Error(`${one.name} is a script, which this page can\u2019t start.`);
      $('args').value = args || '';
      add([{ name: one.name, data: one.f.data.slice(), path: one.f.path, mode: 0o755, pack: files }]);
      const mine = made, r = await mine;
      if (made === mine && !machine) start(r);
    } catch (e) {
      if (e.message && (t === turn || !made)) status(e.message, true);
    } finally {
      $('get').querySelector('button').disabled = false;
    }
  }
  const hash = () => { try { return decodeURIComponent(location.hash.slice(1)); } catch { return ''; } };
  $('get').onsubmit = e => {
    e.preventDefault();
    const s = $('package').value.trim() || $('package').placeholder;
    if (hash() === s) fetched(s);
    else location.hash = encodeURIComponent(s).replace(/%20/g, ' ').replace(/%2F/g, '/');
  };
  addEventListener('hashchange', () => machine ? location.reload() : hash() && fetched(hash()));
  if (hash()) fetched(hash());

  dropped(add);
  $('pick').onchange = async e => { const l = await read(e.target.files); e.target.value = ''; add(l); };
  $('from').onchange = () => { $('text').hidden = $('from').value !== 'text'; if (!$('text').hidden) $('text').focus(); };
  $('again').onclick = () => { history.replaceState(null, '', location.pathname + location.search); location.reload(); };
  draw([]);
  for (const s of config.names) {
    const b = document.createElement('button');
    b.textContent = s;
    b.onclick = async () => (await ready, add([{ name: s, data: (await parsed('samples')).byPath.get(s).data.slice() }]));
    $('samples').append(b);
  }
  $('try').hidden = !config.names.length;
})().catch(e => { document.getElementById('status').textContent = e.message; });
