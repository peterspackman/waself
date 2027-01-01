// Runs the machine, in a worker or else in the page. `post` sends to the page.

class Stored {
  constructor(blob) { this.blob = blob; }
  get size() { return this.blob.size; }
  read(from, n) {
    const { size } = this;
    if (size > 8 << 20) return this.part(from, n);
    let b = Stored.recent.get(this);
    Stored.recent.delete(this);
    if (!b) {
      b = this.part(0, size);
      Stored.bytes += size;
      for (const [k, v] of Stored.recent) {
        if (Stored.bytes <= 64 << 20) break;
        Stored.recent.delete(k);
        Stored.bytes -= v.length;
      }
    }
    Stored.recent.set(this, b);
    return b.subarray(from, from + n);
  }
  part(from, n) {
    const r = Stored.reader || (Stored.reader = new FileReaderSync());
    return new Uint8Array(r.readAsArrayBuffer(this.blob.slice(from, from + n)));
  }
}
Object.assign(Stored, { recent: new Map(), bytes: 0, reader: null });

// Persistent files in IndexedDB, for one page at a time.
class Shelf {
  static async open(name) {
    // After a reload, the old page may still hold the lock.
    const mine = await new Promise((yes, no) => navigator.locks.request(name, { signal: AbortSignal.timeout(1500) }, () => {
      yes(true);
      return new Promise(() => {});
    }).catch(e => e.name === 'TimeoutError' || e.name === 'AbortError' ? yes(false) : no(e)));
    if (!mine) return null;
    const s = new Shelf();
    s.has = new Set();
    s.db = await new Promise((yes, no) => {
      const r = indexedDB.open(name, 1);
      r.onupgradeneeded = () => ['contents', 'state'].forEach(n => r.result.createObjectStore(n));
      r.onsuccess = () => yes(r.result);
      r.onerror = () => no(r.error);
    });
    return s;
  }
  // Runs f's requests in one transaction.
  all(mode, f) {
    return new Promise((yes, no) => {
      const t = this.db.transaction(['contents', 'state'], mode), l = f(t.objectStore('contents'), t.objectStore('state'));
      t.oncomplete = () => yes(l && l.map(r => r.result));
      t.onabort = t.onerror = () => no(t.error || new Error('the browser did not store it'));
    });
  }
  // The last saved state, if complete: { bytes, build, kept }.
  async load() {
    const [disk, ids, blobs] = await this.all('readonly', (c, s) => [s.get('disk'), c.getAllKeys(), c.getAll()]);
    this.has = new Set(ids);
    if (!disk) return null;
    const kept = new Map(ids.map((id, i) => [id, new Stored(blobs[i])]));
    return Machine.needs(disk.bytes).every(i => i >= FAR || kept.has(i)) ? { ...disk, kept } : null;
  }
  // From now on `kept` refers to the stored objects.
  async save({ bytes, ids }, build, kept) {
    ids = ids.filter(i => i < FAR);
    const need = new Set(ids), add = ids.filter(i => !this.has.has(i)), drop = [...this.has].filter(i => !need.has(i));
    await this.all('readwrite', (c, s) => {
      for (const i of add) c.put(new Blob([kept.get(i).bytes]), i);
      for (const i of drop) c.delete(i);
      s.put({ bytes, build }, 'disk');
    });
    add.forEach(i => this.has.add(i));
    drop.forEach(i => this.has.delete(i));
    if (typeof FileReaderSync !== 'function') return;
    const blobs = await this.all('readonly', c => add.map(i => c.get(i)));
    add.forEach((id, i) => { if (blobs[i] && kept.has(id)) kept.set(id, new Stored(blobs[i])); });
  }
  forget() {
    this.has.clear();
    return this.all('readwrite', (c, s) => { c.clear(); s.clear(); });
  }
}

function host(post) {
  let machine, module, translator, options, bytes, trBytes, held = 0, out = [], known = '', knownChanges = -1;
  // For pages with `--keep`: name, status, and what was restored.
  let shelf = null, visit = '', saved = 0, timer = null, pause = 1000, saving = Promise.resolve();

  const inflate = async part => {
    const s = new Blob([part]).stream().pipeThrough(new DecompressionStream('deflate-raw'));
    return new Uint8Array(await new Response(s).arrayBuffer());
  };
  // Chunks are inflated in parallel within a sliding window, while the engine compiles.
  const compile = stream => {
    const r = new Response(stream, { headers: { 'Content-Type': 'application/wasm' } });
    return WebAssembly.compileStreaming ? WebAssembly.compileStreaming(r) : r.arrayBuffer().then(b => WebAssembly.compile(b));
  };
  const unpack = (src, sizes, at, told, onDone) => {
    let done = 0, next = 0, i = 0;
    const offsets = new Array(sizes.length);
    for (let k = 0; k < sizes.length; k++) { offsets[k] = at; at += sizes[k]; }
    const queue = new Array(sizes.length);
    const launch = () => {
      while (next < sizes.length && next - i < 6) {
        const k = next++;
        const p = inflate(src.subarray(offsets[k], offsets[k] + sizes[k]));
        if (told) p.then(() => post({ progress: ++done / sizes.length }));
        p.catch(() => {});
        queue[k] = p;
      }
    };
    launch();
    return new ReadableStream({
      async pull(c) {
        if (i === sizes.length) { if (onDone) onDone(); return c.close(); }
        const chunk = await queue[i];
        queue[i++] = null;
        launch();
        c.enqueue(chunk);
      },
    });
  };
  const tools = () => translator || (translator = compile(unpack(trBytes, options.translator, 0, false, () => { trBytes = null; })));
  const make = async () => {
    const [t, job] = await Promise.all([
      tools().then(m => loadTranslator(m, (i, n) => post({ progress: i / n }))),
      new Response(unpack(bytes, options.parts, 0)).arrayBuffer(),
    ]);
    bytes = null;
    const r = t.call('convert', [new Uint8Array(job)]);
    if (!r) throw new Error(t.error);
    return WebAssembly.compile(t.bytes(r[0], r[1]));
  };
  const flush = () => {
    if (!out.length) return;
    let b;
    if (out.length === 1) b = out[0];
    else {
      b = new Uint8Array(out.reduce((n, o) => n + o.length, 0));
      out.reduce((n, o) => (b.set(o, n), n + o.length), 0);
    }
    out = [];
    held += b.length;
    if (held > 1 << 18) machine?.hold(true);
    post({ out: b });
  };

  // Sends the list of files (only when the page uses it).
  const files = force => {
    if (!options.watchFiles || !machine) return;
    let c;
    try { c = machine.x.changes(); } catch { return; }
    if (!force && c === knownChanges) return;
    knownChanges = c;
    let l;
    try { l = machine.list().map(({ name, size }) => ({ name, size })); } catch { return; }
    const s = JSON.stringify(l);
    if (s !== known) post({ files: l });
    known = s;
  };
  const contents = () => machine.list().map(f => ({ ...f, data: machine.get(f.name) }));
  // The current UTC offset, as TZ.
  const zone = () => {
    const m = new Date().getTimezoneOffset(), two = n => String(Math.floor(n)).padStart(2, '0'), a = Math.abs(m), t = `${two(a / 60)}:${two(a % 60)}`;
    return `TZ=<${m > 0 ? '-' : '+'}${t.replace(':', '')}>${m > 0 ? '' : '-'}${t}`;
  };
  // Save once files have changed and nothing happens for a moment.
  const save = () => {
    if (!shelf || timer) return;
    timer = setTimeout(() => {
      timer = null;
      const m = machine;
      if (!m.ready || m.busy && !m.over) return save();
      const count = m.x.changes();
      if (count === saved) return;
      const began = performance.now(), disk = m.save();
      pause = Math.max(1000, 10 * (performance.now() - began));
      saving = saving.then(() => shelf && shelf.save(disk, options.build, m.kept)).then(() => { if (m === machine) saved = count; }, e => {
        shelf = null;
        post({ notice: `Files are no longer being saved: ${e && e.message || e}` });
      });
    }, pause);
  };
  // ---- pages that start from a snapshot: `state` has size, scratch, parts ([address, length]), and the
  // files with the pieces of the program and then of memory: see `Machine.freeze`.
  let arrived = null;
  const fetched = async (f, told) => {
    for (let n = 0; ; n++) {
      try {
        const r = await fetch(new URL(f.name, options.base));
        if (!r.ok) throw new Error(`${f.name}: ${r.status}`);
        const b = new Uint8Array(f.packed.reduce((a, b) => a + b, 0)), from = r.body.getReader();
        let at = 0;
        for (;;) {
          const { done, value } = await from.read();
          if (done) break;
          if (at + value.length > b.length) throw new Error(`${f.name} is damaged`);
          b.set(value, at);
          told(at += value.length);
        }
        if (at !== b.length) throw new Error(`${f.name} is incomplete`);
        return b;
      } catch (e) {
        if (n === 2) throw e;
        await new Promise(r => setTimeout(r, 500 << n));
      }
    }
  };
  // Workers that unpack. `piece(i, bytes)` is called for each.
  const unpacked = async piece => {
    const { files, program, piece: size } = options.state, t = await tools();
    const source = `const DEC = new TextDecoder(), ENC = new TextEncoder();\nconst habits = () => ${habits()};\n${loadTranslator}\nlet t; onmessage = async ({ data: { module, i, b } }) => { try { t ||= await loadTranslator(module); const r = t.call('unpack', [b]); if (!r) throw new Error('a part of the program is damaged'); const o = t.bytes(r[0], r[1]); postMessage({ i, o }, [o.buffer]); } catch (e) { postMessage({ error: e.message }); } };`;
    const url = URL.createObjectURL(new Blob([source], { type: 'text/javascript' }));
    const todo = [], idle = [], all = [];
    const count = files.reduce((n, f) => n + f.packed.length, 0);
    let left = count, yes, no;
    const end = new Promise((a, b) => { yes = a; no = b; });
    end.catch(() => {});
    const go = () => {
      while (todo.length && idle.length) {
        const { i, b } = todo.shift();
        idle.pop().postMessage({ module: t, i, b }, [b.buffer]);
      }
    };
    for (let k = Math.max(1, Math.min(6, (navigator.hardwareConcurrency || 4) - 1)); k--;) {
      const w = new Worker(url);
      w.onerror = e => no(new Error(e.message || 'cannot unpack'));
      w.onmessage = ({ data }) => {
        if (data.error) return no(new Error(data.error));
        try { piece(data.i, data.o); } catch (e) { return no(e); }
        post({ unpacked: (count - --left) / count });
        idle.push(w);
        if (left) go(); else yes();
      };
      all.push(w);
      idle.push(w);
    }
    let first = 0;
    const jobs = files.map(async (f, k) => {
      const from = first;
      first += f.packed.length;
      const b = await arrived[k];
      let at = 0;
      f.packed.forEach((n, i) => todo.push({ i: from + i, b: b.slice(at, at += n) }));
      todo.sort((a, b) => a.i - b.i);
      go();
    });
    Promise.all(jobs).catch(no);
    try { await end; } finally {
      all.forEach(w => w.terminate());
      URL.revokeObjectURL(url);
    }
  };
  const frozen = async () => {
    const { files, size, scratch, parts, program, piece, total } = options.state, blocks = [];
    if (!arrived) {
      const had = files.map(() => 0), sum = files.reduce((n, f) => n + f.packed.reduce((a, b) => a + b, 0), 0);
      arrived = files.map((f, k) => fetched(f, n => { had[k] = n; post({ got: had.reduce((a, b) => a + b, 0), of: sum }); }));
      arrived.forEach(p => p.catch(() => {}));
    }
    // The program is compiled while the rest is unpacked.
    const code = module ? 0 : Math.ceil(program / piece);
    let wait = code, compiled = null;
    const own = code && new Uint8Array(program);
    await unpacked((i, b) => {
      if (b.length !== Math.min(piece, total - i * piece)) throw new Error('a part of the program is damaged');
      if (i * piece + b.length > program) blocks[i] = b;
      if (i >= code) return;
      own.set(b.subarray(0, Math.min(b.length, program - i * piece)), i * piece);
      if (!--wait) (compiled = WebAssembly.compile(own)).catch(() => {});
    });
    if (compiled) module = await compiled;
    const list = [];
    let at = program;
    for (let [a, n] of parts) {
      while (n) {
        const i = Math.floor(at / piece), from = at - i * piece, k = Math.min(n, piece - from);
        list.push([a, blocks[i].subarray(from, from + k)]);
        [a, n, at] = [a + k, n - k, at + k];
      }
    }
    return { size, scratch, parts: list };
  };
  // Programs that come in parts, shared by all machines, with the translator that knows them.
  let far = null;
  const parts = async () => {
    const at = name => new URL(name, options.base).href;
    const load = async (name, quiet) => {
      for (let n = 0; ; n++) {
        try {
          const r = await fetch(at(name));
          if (!r.ok) throw new Error(`${at(name)}: ${r.status}`);
          const b = new Uint8Array(await r.arrayBuffer());
          post({ got: b.length, part: name });
          return b;
        } catch (e) {
          if (n === 2) {
            if (!quiet) post({ notice: `Loading part of the program failed. Try reloading the page. (${e.message})` });
            throw e;
          }
          await new Promise(r => setTimeout(r, 500 << n));
        }
      }
    };
    const now = name => {
      for (let n = 0; ; n++) {
        try {
          const r = new XMLHttpRequest();
          r.open('GET', at(name), false);
          r.responseType = 'arraybuffer';
          r.send();
          if (r.status !== 200) throw new Error(`${at(name)}: ${r.status}`);
          post({ got: r.response.byteLength, part: name });
          return new Uint8Array(r.response);
        } catch (e) {
          if (n < 2) continue;
          post({ notice: `Loading part of the program failed. Try reloading the page. (${e.message})` });
          throw e;
        }
      }
    };
    const tr = options.far.length ? await loadTranslator(await tools()) : undefined;
    const l = await Promise.all(options.far.map(a => new Far(a, tr, load, now).start(options.runs)));
    // Machines free their translators, so this needs its own.
    const other = options.apart.length && await loadTranslator(await tools()), whole = options.apart.map(a => new Whole(a, other, load, now));
    return { tr, whole, kept: [...l, ...whole].map((f, i) => [FAR + i, f]) };
  };
  // Fetches what may be used later, one after the other.
  const ahead = async () => {
    for (const f of far.whole) await f.ahead();
  };
  const run = async disk => {
    saved = 0;
    knownChanges = -1;
    const state = options.state && await frozen();
    machine = new Machine({
      ...options, ...state && { frozen: state }, env: [zone(), ...visit ? ['WASELF_VISIT=' + visit] : []], module, flush,
      translator: tools,
      write(fd, b) { out.push(b); },
      display(b) { post({ frame: b }); },
      ...options.watchCode && { late(module) { post({ module }); } },
      idle() { files(); save(); },
      ...disk && { disk },
      kept: new Map([...disk ? disk.kept : [], ...far ? far.kept : []]), tr: far && far.tr,
      exit(status, error) {
        flush();
        files();
        save();
        post({ exit: status, error: error && String(error.stack || error) });
      },
    });
    held = 0;
    await machine.start();
    if (state) post({ started: true });
  };

  return async m => {
    try {
      if (m.start) {
        options = m.start;
        bytes = m.bytes;
        const trAt = options.parts ? options.parts.reduce((a, b) => a + b, 0) : options.size;
        trBytes = bytes.slice(trAt);
        // Compressed, or a plain module followed by the translator.
        if (options.small) module = await make();
        else if (options.state) ;
        else if (options.parts) module = await compile(unpack(bytes, options.parts, 0, true));
        else {
          module = await WebAssembly.compile(bytes.subarray(0, options.size));
          options.parts = [options.size];
        }
        bytes = null;
        let disk = null;
        if (options.keep) {
          try {
            shelf = await Shelf.open('waself ' + options.keep);
            visit = shelf ? 'first' : 'other';
            disk = shelf && await shelf.load();
            if (disk) visit = 'again';
          } catch { shelf = null; }
        }
        options.far ||= [];
        options.apart ||= [];
        if (options.far.length + options.apart.length) far = await parts();
        post({ ready: true });
        if (options.apart.length && !options.state) setTimeout(() => ahead().catch(() => {}), 2000);
        await run(disk && { ...disk, foreign: disk.build !== options.build, later: true });
      } else if (m.again) {
        // Files stay when a program is restarted.
        let disk = null;
        if (machine && options.state) { machine.stop(); machine = null; }
        else if (machine) {
          try { disk = { ...machine.save(), kept: machine.kept, later: true }; } catch { /* it broke; then those from the start */ }
          machine.stop();
        }
        out = [];
        Object.assign(options, m.again);
        post({ fresh: true });
        await run(disk);
      } else if (m.runs) {
        // Prefetch for these runs. Failures are retried on demand.
        if (far) far.kept.forEach(([, f]) => f instanceof Far && f.ahead(m.runs).catch(() => {}));
      } else if (m.forget) {
        if (machine) machine.stop();
        await saving;
        if (shelf) await shelf.forget();
        if (visit === 'again') visit = 'first';
        out = [];
        post({ fresh: true });
        await run();
      } else if (m.put) {
        if (!machine) return;
        machine.put(m.put);
        files(true);
      } else if (m.all) post({ all: machine ? contents() : [] });
      else if (m.get) {
        const data = machine && machine.get(m.get);
        if (data) post({ file: { name: m.get, data } });
      } else if (m.event) machine && machine.event(m.event);
      else if (m.input) machine && machine.input(m.input);
      else if (m.size) {
        Object.assign(options, m.size);
        if (machine) machine.resize(m.size.rows, m.size.cols);
      } else if (m.shown) {
        held -= m.shown;
        if (held < 1 << 17) machine?.hold(false);
      }
    } catch (e) {
      post({ failed: String(e && e.message || e) });
    }
  };
}
