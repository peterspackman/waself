// Runs a converted program: drives the kernel, reports traps to it, and supplies run-time translations.
// Works in pages, workers, node and bun.

const TRAPS = [[/memory|bounds access|heap/i, 11], [/divi|overflow|unrepresentable/i, 8], [/unreachable/i, 4]];
const ENC = new TextEncoder(), DEC = new TextDecoder(), LATIN1 = new TextDecoder('latin1');

// A fake web server on port 80: requests are forwarded with `fetch`.
class Http {
  constructor(name, answer, other = []) {
    [this.host, this.port] = name.split(':');
    Object.assign(this, { answer, other, chunks: [], buffered: 0, data: new Uint8Array(0), turn: Promise.resolve(), over: new AbortController() });
    if (this.port === '443') queueMicrotask(() => answer(null));
  }
  stop() { this.over.abort(); }
  said(b) {
    this.chunks.push(b.slice());
    this.buffered += b.length;
    for (let r; (r = this.request());) this.turn = this.turn.then(() => this.serve(r)).catch(() => this.answer(null));
  }
  coalesce() {
    if (!this.chunks.length) return this.data;
    const d = new Uint8Array(this.data.length + this.buffered);
    let at = this.data.length;
    d.set(this.data);
    for (const c of this.chunks) { d.set(c, at); at += c.length; }
    this.chunks.length = 0;
    this.buffered = 0;
    return this.data = d;
  }
  // Limited parallelism, with retries.
  static async polite(ask) {
    while (Http.asking >= 6) await new Promise(r => Http.queue.push(r));
    Http.asking++;
    try {
      for (let i = 0; ; i++) {
        const r = await ask();
        if (r.status !== 429 || i === 4) return r;
        await new Promise(go => setTimeout(go, 1000 * Math.min(30, +r.headers.get('retry-after') || 2 ** (i + 1))));
      }
    } finally {
      Http.asking--;
      (Http.queue.shift() || (() => {}))();
    }
  }
  request() {
    const d = this.coalesce(), text = LATIN1.decode(d.subarray(0, 65536)), end = text.indexOf('\r\n\r\n') + 4;
    if (end < 4) return null;
    const [first, ...lines] = text.slice(0, end - 4).split('\r\n'), [method, path, version] = first.split(' ');
    const headers = new Map(lines.map(l => [l.slice(0, l.indexOf(':')).toLowerCase(), l.slice(l.indexOf(':') + 1).trim()]));
    let at = end, body = [];
    if (/chunked/i.test(headers.get('transfer-encoding'))) {
      for (;;) {
        const l = d.indexOf(10, at);
        if (l < 0) return null;
        const n = parseInt(DEC.decode(d.subarray(at, l)), 16);
        if (d.length < l + 1 + n + 2) return null;
        body.push(d.slice(l + 1, l + 1 + n));
        at = l + 1 + n + 2;
        if (!n) break;
      }
    } else {
      at = end + +(headers.get('content-length') || 0);
      if (d.length < at) return null;
      body.push(d.slice(end, at));
    }
    this.data = d.slice(at);
    return { method, path, headers, version, body: new Blob(body) };
  }
  async serve({ method, path, headers, version, body }) {
    const say = s => this.answer(ENC.encode(s));
    const close = version === 'HTTP/1.0' || /close/i.test(headers.get('connection'));
    let url = /^\w+:/.test(path) ? path.replace(/^http:/, 'https:') : `https://${this.host}${this.port === '80' ? '' : ':' + this.port}${path}`;
    for (const [a, b] of this.other) url = url.replace(a, b);
    // Only headers that don't cause a CORS preflight.
    const send = {};
    for (const h of ['accept', 'range', 'content-type']) if (headers.has(h)) send[h] = headers.get(h);
    let r;
    try {
      r = await Http.polite(() => fetch(url, { method, headers: send, body: /^(GET|HEAD)$/.test(method) ? undefined : body, signal: this.over.signal, credentials: 'omit', referrerPolicy: 'no-referrer' }));
    } catch (e) {
      if (this.over.signal.aborted) return;
      const s = `The browser cannot get ${url}: ${e.message}\n`;
      say(`HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain\r\nContent-Length: ${ENC.encode(s).length}\r\n\r\n${s}`);
      return;
    }
    if (/vnd\.pypi\.simple/.test(r.headers.get('content-type'))) r = new Response((await r.text()).replaceAll('https://', 'http://'), { status: r.status, headers: r.headers });
    const none = method === 'HEAD' || r.status === 204 || r.status === 304, chunks = !none && version !== 'HTTP/1.0';
    let head = `HTTP/1.1 ${r.status} ${r.statusText}\r\n`;
    r.headers.forEach((v, k) => { if (!/^(content-encoding|transfer-encoding|connection|keep-alive|alt-svc|strict-transport-security)$/.test(k) && (none || k !== 'content-length')) head += `${k}: ${v}\r\n`; });
    say(head + (chunks ? 'transfer-encoding: chunked\r\n' : '') + (close ? 'connection: close\r\n' : '') + '\r\n');
    if (!none && r.body) {
      for (const i = r.body.getReader(); ;) {
        const { done, value } = await i.read();
        if (done) break;
        if (chunks) say(value.length.toString(16) + '\r\n');
        this.answer(value);
        if (chunks) say('\r\n');
      }
    }
    if (chunks) say('0\r\n\r\n');
    if (close) this.answer(null);
  }
}

Object.assign(Http, { asking: 0, queue: [] });

class Kept {
  constructor(bytes) { this.bytes = bytes; }
  get size() { return this.bytes.length; }
  read(from, n) { return this.bytes.subarray(from, from + n); }
}

// A file on a server, compressed in pieces: { name, size, piece, packed: sizes, cuts: the first piece in
// each of the files NAME, NAME.1, ... }. `tr` is a translator, to
// unpack with. `load(name)` fetches a file, `now(name)` synchronously.
class Whole {
  constructor(about, tr, load, now) {
    Object.assign(this, about, { tr, load, now, bytes: [], coming: false });
    let at = 0;
    this.starts = this.packed.map((n, i) => { if (this.cuts.includes(i)) at = 0; return (at += n) - n; });
  }
  // Fetches it before it is needed.
  async ahead() {
    for (let k = 0; k < this.cuts.length; k++) {
      if (this.bytes[k]) continue;
      this.coming = true;
      try {
        const b = await this.load(this.file(k), true);
        this.bytes[k] ||= b;
      } finally { this.coming = false; }
    }
  }
  file(k) { return this.name + (k ? '.' + k : ''); }
  part(i) {
    const { recent } = Whole, at = recent.findIndex(r => r.of === this && r.i === i);
    let r = recent.splice(at, at < 0 ? 0 : 1)[0];
    if (!r) {
      // Not the same address as a request that cannot go on while this one waits.
      const k = this.cuts.findLastIndex(c => c <= i), all = this.bytes[k] ||= this.now(this.file(k) + (this.coming ? '?now' : ''));
      const u = this.tr.call('unpack', [all.subarray(this.starts[i], this.starts[i] + this.packed[i])]);
      const b = u && this.tr.bytes(u[0], u[1]);
      if (!b || b.length !== Math.min(this.piece, this.size - i * this.piece)) throw new Error(`${this.name} is damaged`);
      r = { of: this, i, b };
    }
    recent.unshift(r);
    recent.length = Math.min(recent.length, 4);
    return r.b;
  }
  into(out, from) {
    for (let at = 0; at < out.length;) {
      const i = Math.floor((from + at) / this.piece), b = this.part(i).subarray(from + at - i * this.piece, from + out.length - i * this.piece);
      out.set(b, at);
      at += b.length;
    }
  }
  read(from, n) {
    const out = new Uint8Array(Math.max(0, Math.min(n, this.size - from)));
    this.into(out, from);
    return out;
  }
}
// Unpacked pieces, newest first.
Whole.recent = [];

// As `file_key` in crates/lift/src/link.rs.
const fileKey = b => {
  let h = 0x811c9dc5;
  for (let i = 0; i < Math.min(b.length, 65536); i++) h = Math.imul(h ^ b[i], 0x01000193);
  return b.length + ' ' + (h >>> 0);
};

class Machine {
  // module: WebAssembly.Module. translator(): promise of another. fetch: URL replacements.
  // display(bytes): a frame. write(fd, bytes), exit(status), optionally flush(), and wasi: more WASI
  // functions. disk: files from save(), with what they need of its `kept`.
  // used: { files: new Map(), at: [] } records which functions are translated at run time.
  // late({ pc, bytes, lift, compile }): a module made from code in memory, and the milliseconds it took.
  constructor(o) {
    this.o = o;
    Object.assign(this, { args: [], env: [], rows: 24, cols: 80, tty: true, stack: 600000 }, o);
    this.over = false;
    this.busy = false;
    this.timer = null;
    this.waiting = [];
    this.channel = new MessageChannel();
    this.channel.port1.onmessage = () => this.step();
  }

  _views() {
    const b = this.x.memory.buffer;
    if (b !== this._buf) {
      this._buf = b;
      this._u8 = new Uint8Array(b);
      this._dv = new DataView(b);
    }
  }
  get u8() { this._views(); return this._u8; }
  get dv() { this._views(); return this._dv; }

  imports() {
    const m = this;
    const strings = l => l.map(s => ENC.encode(s + '\0'));
    const sizes = l => (a, b) => {
      a >>>= 0; b >>>= 0;
      const v = strings(l()), dv = m.dv;
      dv.setUint32(a, v.length, true);
      dv.setUint32(b, v.reduce((n, s) => n + s.length, 0), true);
      return 0;
    };
    const fetch = l => (a, b) => {
      a >>>= 0; b >>>= 0;
      const dv = m.dv, u8 = m.u8;
      for (const s of strings(l())) {
        dv.setUint32(a, b, true);
        u8.set(s, b);
        a += 4;
        b += s.length;
      }
      return 0;
    };
    // argv[0] is set by the program.
    const args = () => m.args.length ? ['', ...m.args] : [];
    const base = {
      args_sizes_get: sizes(args), args_get: fetch(args),
      environ_sizes_get: sizes(() => m.env), environ_get: fetch(() => m.env),
      fd_write(fd, iov, n, out) {
        fd >>>= 0; iov >>>= 0; n >>>= 0; out >>>= 0;
        const dv = m.dv, u8 = m.u8;
        let t = 0;
        if (fd === 1002) {
          // Stores something outside of the machine's memory, or frees it.
          const w = dv.getUint32(iov, true);
          const id = dv.getUint32(w, true), what = dv.getUint32(w + 4, true), at = dv.getUint32(w + 8, true), len = dv.getUint32(w + 12, true);
          // Packed ones stay for the next machine.
          if (what) id < FAR && m.kept.delete(id);
          else m.kept.set(id, new Kept(u8.slice(at, at + len)));
          dv.setUint32(out, dv.getUint32(iov + 4, true), true);
          return 0;
        }
        for (let i = 0; i < n; i++) {
          const a = dv.getUint32(iov + 8 * i, true), l = dv.getUint32(iov + 8 * i + 4, true);
          if (l) {
            if (fd === 1000) m.display && m.display(u8.slice(a, a + l));
            else if (fd === 1001) m.outside(u8.subarray(a, a + l));
            else m.write(fd, u8.slice(a, a + l));
            t += l;
          }
        }
        dv.setUint32(out, t, true);
        return 0;
      },
      fd_pread(fd, iov, n, at, out) {
        fd >>>= 0; iov >>>= 0; n >>>= 0; out >>>= 0;
        if (fd !== 1002) return 8;
        const dv = m.dv, to = dv.getUint32(iov, true), len = dv.getUint32(iov + 4, true), from = Number(at & 0xffffffffn);
        const k = m.kept.get(Number(BigInt.asUintN(32, at >> 32n))), u8 = m.u8.subarray(to, to + len);
        if (k.into) k.into(u8, from, n === 2);
        else u8.set(k.read(from, len));
        dv.setUint32(out, len, true);
        return 0;
      },
      fd_read(fd, iov, n, out) { m.dv.setUint32(out >>> 0, 0, true); return 0; },
      clock_time_get(id, _, out) {
        const t = (id >>> 0) === 0 ? Date.now() : performance.now();
        m.dv.setBigUint64(out >>> 0, BigInt(Math.floor(t * 1e6)), true);
        return 0;
      },
      random_get(p, n) {
        p >>>= 0; n >>>= 0;
        const u8 = m.u8;
        for (let i = 0; i < n; i += 65536) crypto.getRandomValues(u8.subarray(p + i, p + Math.min(n, i + 65536)));
        return 0;
      },
      proc_exit(s) { throw new Error('exit ' + (s >>> 0)); },
      fd_prestat_get: () => 8,
    };
    const all = { ...base };
    if (this.wasi) {
      const whole = f => (...a) => {
        for (let i = 0; i < a.length; i++) if (typeof a[i] === 'number') a[i] >>>= 0;
        return f(...a);
      };
      for (const k in this.wasi) all[k] = whole(this.wasi[k]);
      // Descriptors handled here, whoever implements the rest.
      const wWrite = all.fd_write, wPread = all.fd_pread;
      all.fd_write = (fd, iov, n, out) => ((fd >>> 0) < 1000 ? wWrite : base.fd_write)(fd, iov, n, out);
      all.fd_pread = (fd, iov, n, at, out) => ((fd >>> 0) < 1000 ? wPread : base.fd_pread)(fd, iov, n, at, out);
    }
    return { wasi_snapshot_preview1: new Proxy(all, { get: (o, k) => o[k] || (() => 52) }) };
  }

  async start() {
    this.kept = this.kept || new Map();
    this.far = new Map();
    this.links = {};
    this.learning = 0;
    this.enough ||= 800000;
    const i = await WebAssembly.instantiate(this.module, this.imports());
    this.x = i.exports;
    if (this.attached) this.attached(i);
    if (this.frozen) return this.thaw(this.frozen);
    this.x.init(this.tty ? 1 : 0, this.stack);
    this.x.resize(this.rows, this.cols);
    this.scratch = (this.x.alloc(64) >>> 0);
    this.x.stores();
    const old = this.disk;
    if (old) this.load(old);
    if (this.job) this.x.arrive(this.give(this.job), this.job.length);
    this.disk = this.job = null;
    if (this.online !== false) this.x.online();
    this.connections = new Map();
    // files: [{ name, data, mode, time }]; stdin: { text } or { file }, else the terminal.
    if (!old) for (const f of this.files || []) this.put(f);
    if (this.stdin) this.redirect(this.stdin);
    this.ready = true;
    this.waiting.splice(0).forEach(b => this.input(b));
    this.step();
  }

  // The state of a program that waits, for `frozen` of a machine with the same module; this one can't go
  // on. A list of [address, bytes], without empty pages.
  freeze() {
    this.x.freeze();
    this.over = true;
    const all = new BigUint64Array(this.x.memory.buffer), N = 8192, parts = [];
    for (let a = 0, from = -1; a <= all.length; a += N) {
      let some = false;
      for (let i = a; i < a + N && i < all.length && !some; i++) some = all[i] !== 0n;
      if (some && from < 0) from = a;
      if (!some && from >= 0) parts.push([from * 8, this.u8.subarray(from * 8, a * 8)]), from = -1;
    }
    return { size: all.length * 8, scratch: this.scratch, parts };
  }
  thaw({ size, scratch, parts }) {
    const m = this.x.memory;
    if (size > m.buffer.byteLength) m.grow((size - m.buffer.byteLength) / 65536);
    for (const [a, b] of parts) this.u8.set(b, a);
    this.scratch = scratch;
    this.disk = this.job = this.frozen = null;
    this.x.thaw();
    this.x.resize(this.rows, this.cols);
    if (this.online !== false) this.x.online();
    this.connections = new Map();
    this.ready = true;
    this.waiting.splice(0).forEach(b => this.input(b));
    this.step();
  }

  input(b) {
    if (!this.ready) return void this.waiting.push(b);
    if (this.over) return;
    if (this.guest) return this.guest.input(b);
    const p = this.give(b);
    this.x.input(p, b.length);
    this.x.free(p, b.length);
    this.step();
  }

  // Key and mouse events for /dev/display.
  event(b) {
    if (!this.ready || this.over) return;
    const p = this.give(b);
    this.x.event(p, b.length);
    this.x.free(p, b.length);
  }

  // Network messages: see crates/kernel/src/net.rs.
  outside(b) {
    const v = new DataView(b.buffer, b.byteOffset), id = v.getUint32(0, true), what = v.getUint32(4, true), c = this.connections.get(id);
    b = b.subarray(8);
    if (what === 0) this.connections.set(id, new Http(DEC.decode(b), r => this.came(id, r), this.fetch));
    else if (what === 1) c && c.said(b);
    else if (what === 3) c && (c.stop(), this.connections.delete(id));
  }
  // Response data, or null at the end of the connection.
  came(id, b) {
    if (this.over || !this.connections.has(id) || b && !b.length) return;
    const p = b ? this.give(b) : 0;
    this.x.came(id, p, b ? b.length : 0);
    if (b) this.x.free(p, b.length);
    this.step();
  }

  resize(rows, cols) {
    [this.rows, this.cols] = [rows, cols];
    if (this.guest) this.guest.resize(rows, cols);
    if (this.ready && !this.over) {
      this.x.resize(rows, cols);
      this.step();
    }
  }

  // ---- files: names are relative to the program's working directory
  give(b) {
    const p = (this.x.alloc(b.length) >>> 0);
    this.u8.set(b, p);
    return p;
  }
  taken() {
    const dv = this.dv, p = dv.getUint32(this.scratch, true), n = dv.getUint32(this.scratch + 4, true);
    const b = this.u8.slice(p, p + n);
    this.x.free(p, n);
    return b;
  }
  put({ name, data, mode = 0o644, time = Date.now() / 1000 }) {
    const n = ENC.encode(name), d = this.give(data), p = this.give(n);
    this.x.file_put(p, n.length, d, data.length, mode, time);
    this.x.free(p, n.length);
  }
  get(name) {
    const n = ENC.encode(name), p = this.give(n), found = this.x.file_get(p, n.length, this.scratch);
    this.x.free(p, n.length);
    return found ? this.taken() : null;
  }
  list() {
    this.x.file_list(this.scratch);
    const b = this.taken(), v = new DataView(b.buffer), out = [];
    for (let p = 0; p < b.length;) {
      const size = v.getUint32(p, true), mode = v.getUint32(p + 4, true), time = v.getUint32(p + 8, true), n = v.getUint32(p + 12, true);
      out.push({ size, mode, time, name: DEC.decode(b.subarray(p + 16, p += 16 + n)) });
    }
    return out;
  }
  redirect({ text, file }) {
    const b = ENC.encode(file ?? text);
    if (!this.x.redirect(this.give(b), b.length, file === undefined ? 0 : 1)) throw new Error(`there is no file ${file} to read from`);
  }

  // Sampled pointer calls: triples of return address, target, count.
  noted() {
    this.x.noted(this.scratch);
    return new Uint32Array(this.taken().buffer);
  }

  // All files, for another machine: { bytes, ids }, with the ids they need from `kept`. Not while the
  // program runs.
  save() {
    this.x.disk_save(this.scratch);
    const bytes = this.taken();
    return { bytes, ids: Machine.needs(bytes) };
  }
  static needs(bytes) {
    const v = new DataView(bytes.buffer, bytes.byteOffset);
    return Array.from({ length: v.getUint32(0, true) }, (_, i) => v.getUint32(4 + 4 * i, true));
  }
  // `foreign`: saved by another build; `later`: not from just now.
  load({ bytes, foreign, later }) {
    this.x.disk_load(this.give(bytes), bytes.length, (foreign ? 1 : 0) | (later ? 2 : 0));
  }

  // Runs a program in a machine of its own, since wasm memory never shrinks. Only its files and status
  // remain; this one waits.
  async visit() {
    const { x, scratch } = this, disk = this.save();
    x.depart(scratch);
    const job = this.taken();
    const g = await new Promise(done => {
      const g = this.guest = new Machine({
        ...this.o, args: [], files: [], stdin: null, idle: null, attached: null, rows: this.rows, cols: this.cols,
        kept: new Map(disk.ids.map(i => [i, this.kept.get(i)])), disk, job,
        exit(status, error) {
          if (error) g.write(2, ENC.encode(`\r\n${error}\r\n`));
          done(g);
        },
      });
      g.held = this.held;
      g.start().catch(e => g.finish(134, e));
    });
    this.guest = null;
    if (this.over) return;
    let status = 134 << 8, left = [], back = null;
    try {
      status = g.x.wait_status();
      g.x.unread(g.scratch);
      left = g.taken();
      back = g.save();
    } catch (e) {
      if (this.debug) console.error(e);
    }
    if (back) {
      for (const i of back.ids) if (!this.kept.has(i)) this.kept.set(i, g.kept.get(i));
      this.load(back);
    }
    if (left.length) x.reread(this.give(left), left.length);
    x.back(status);
  }

  stop() {
    this.over = true;
    if (this.guest) this.guest.stop();
    if (this.connections) { this.connections.forEach(c => c.stop()); this.connections.clear(); }
    this.flush = null;
    this.exit = this.write = () => {};
    clearTimeout(this.timer);
    this.channel.port1.close();
    this.channel.port2.close();
  }

  hold(on) {
    this.held = on;
    if (this.guest) this.guest.hold(on);
    if (!on && this.ready) this.step();
  }

  async step() {
    if (this.busy || this.over || this.held) return;
    this.busy = true;
    clearTimeout(this.timer);
    let r;
    try {
      r = this.x.run();
    } catch (e) {
      const f = TRAPS.find(t => t[0].test(e.message)) || (e instanceof RangeError ? [0, 11] : 0);
      if (!f) return this.finish(134, e);
      if (this.debug) console.error(e);
      try {
        this.x.fault(f[1]);
      } catch (e2) {
        return this.finish(134, e2);
      }
      r = 0;
    }
    if (r === 3) {
      try {
        await this.translate();
      } catch (e) {
        if (this.debug) console.error(e);
        this.x.translated(0, 0, 0, 0);
      }
      if (this.over) return;
      r = 0;
    }
    if (r === 4) {
      if (this.flush) this.flush();
      try {
        await this.visit();
      } catch (e) {
        return this.finish(134, e);
      }
      if (this.over) return;
      r = 0;
    }
    if (this.tr && !this.training && !this.learning) this.learn();
    this.busy = false;
    if (this.flush) this.flush();
    if (r === 2) return this.finish(this.x.exit_status());
    if (r === 0) return this.channel.port2.postMessage(0);
    const w = this.x.wake_in();
    if (w >= 0) this.timer = setTimeout(() => this.step(), Math.min(w, 1e8));
    if (this.idle) this.idle();
  }

  finish(status, error) {
    this.over = true;
    if (this.connections) { this.connections.forEach(c => c.stop()); this.connections.clear(); }
    this.channel.port1.close();
    this.channel.port2.close();
    this.exit(status, error);
  }

  // Translates code that didn't exist at conversion. Second tier: pointer calls are sampled, and after
  // many the functions around them are retranslated with direct calls, while the program goes on.
  learn() {
    const x = this.x, n = x.noted_calls();
    if (n < this.enough) return;
    const t = this.tr, table = x.__indirect_function_table, calls = this.noted(), began = performance.now();
    this.enough *= 8;
    for (const open of Object.keys(this.links).map(Number)) {
      const first = table.length, far = this.far.get(open);
      const r = t.call('learn', [new Uint8Array(calls.buffer)], open, n >> 2, ...['CPU', 'CACHE', 'FUEL'].map(n => x[n].value), first);
      if (!r) continue;
      const list = t.bytes(r[2], r[3]), count = r[4], old = r[5] && far ? [...far.made] : [], size = r[1], lifted = performance.now();
      table.grow(count);
      this.learning++;
      WebAssembly.compile(t.bytes(r[0], r[1])).then(async module => {
        if (this.timing) this.timing(`learned from ${n} calls: ${count} functions, ${size} bytes in ${(lifted - began).toFixed(0)} ms, ready after ${(performance.now() - began).toFixed(0)} ms`);
        if (far && (!old.length || far.made[0] === old[0])) far.made = [{ module, list, first, count }, ...far.made.filter(m => !old.includes(m))].sort((a, b) => a.first - b.first);
        if (this.over) return;
        const f = this.links[open], i = await WebAssembly.instantiate(module, { k: f });
        if (this.over) return;
        Object.assign(f, i.exports);
        const p = this.give(list);
        x.renewed(p, list.length, first, open);
        x.free(p, list.length);
      }).catch(e => { if (this.debug) console.error(e); }).then(() => this.learning--);
    }
    x.forget_calls();
  }

  async translate() {
    const x = this.x;
    x.missing(this.scratch);
    const [pc, lo, end, file, len, bias, open, kept, off] = Array.from({ length: 9 }, (_, i) => this.dv.getUint32(this.scratch + 4 * i, true));
    if (end <= lo || !this.translator) return x.translated(0, 0, 0, 0);
    const source = kept && this.kept.get(kept) instanceof Far && this.kept.get(kept);
    const t = this.tr || (this.tr = await loadTranslator(await this.translator()));
    t.exact(x.features() & 16);
    if (this.training) t.call('tune', [], 0), this.training(pc);
    if (this.used) t.call('tune', [], 0), (len || open) && this.used.at.push([bias, pc - bias]);
    const table = x.__indirect_function_table, began = performance.now();
    const rest = [pc, ...['CPU', 'CACHE', 'FUEL'].map(n => x[n].value), table.length];
    let r = null, code, far = null, memory = false;
    const link = async module => {
      const file = memory ? 0 : far ? far.open : r[5] || open;
      const f = file ? (this.links[file] ||= { ...x, table }) : { ...x, table };
      const i = await WebAssembly.instantiate(module, { k: f });
      if (file) Object.assign(f, i.exports);
    };
    if (source) {
      far = source;
      this.far.set(far.open, far);
      // Reuse an earlier run's translation if the address matches.
      for (const { module, list, first, count } of far.made) {
        if (table.length > first) {
          t.call('again', [], far.open);
          far.made = [];
          break;
        }
        table.grow(first + count - table.length);
        await link(module);
        const p = this.give(list);
        x.known(p, list.length, first, far.open);
        x.free(p, list.length);
      }
      if (x.known(0, 0, 0, 0)) return;
      rest[4] = table.length;
      r = t.call('more', [], far.open, ...rest);
    } else if (len) {
      code = kept ? this.kept.get(kept).read(off, len) : this.u8.slice(file, file + len);
      if (!kept) x.free(file, len);
      if (this.used) this.used.files.set(bias, fileKey(code));
      r = t.call('late', [code], 1, bias, ...rest);
    } else if (open) {
      far = this.far.get(open);
      r = t.call('more', [], open, ...rest);
    }
    // Some parts of the file have to come first.
    while (r && r[6]) {
      await far.supply(new Uint32Array(t.bytes(r[0], r[1]).buffer));
      if (this.over) return;
      r = t.call('more', [], far.open, ...rest);
    }
    // Outside the file's functions: may be anything.
    if (!r) {
      memory = true;
      const from = far ? Math.max(lo, pc - 65536) : lo;
      code = far ? far.text(from, Math.min(end, pc + 65536) - from) : this.u8.slice(lo, end);
      r = t.call('late', [code], 0, from, ...rest);
    }
    if (!r) return x.translated(0, 0, 0, 0);
    const lifted = performance.now();
    const made = t.bytes(r[0], r[1]), module = await WebAssembly.compile(made);
    if (memory && this.late) this.late({ pc, bytes: made, lift: lifted - began, compile: performance.now() - lifted });
    const list = t.bytes(r[2], r[3]), first = table.length;
    if (far && !memory) far.made.push({ module, list, first, count: r[4] });
    table.grow(r[4]);
    await link(module);
    const p = this.give(list);
    x.translated(p, list.length, first, memory ? -1 : r[5]);
    x.free(p, list.length);
    if (this.timing) this.timing(`${pc.toString(16)}: ${memory ? 'memory' : len ? 'file' : 'more of file'} of ${code ? code.length : 0} bytes at ${(len ? bias : lo).toString(16)}, to ${r[1]} bytes in ${(lifted - began).toFixed(0)} ms, ready after ${(performance.now() - began).toFixed(0)} ms`);
  }
}

// A large program on a server, fetched in parts: see crates/lift/src/far.rs. `about`: { name, size,
// code: [offset, length], block, packs: [{ runs, size, ranges }] }, the first pack being the initial
// one. `tr`: the translator, owned by one machine at a time. `load(name)` fetches a file, `now(name)`
// synchronously.
const FAR = 2 ** 31;
class Far {
  constructor(about, tr, load, now) {
    Object.assign(this, about, { packs: about.packs.map(p => ({ ...p })), tr, load, now, here: new Map(), blocks: new Map(), made: [], coming: new Map() });
    for (const p of this.packs) {
      let at = 0, sum = 0;
      p.starts = p.ranges.map(([skip, n]) => { const from = at + skip; at = from + n; return from; });
      p.places = p.ranges.map(([, n]) => (sum += n) - n);
    }
  }
  unpack(b) {
    const r = this.tr.call('unpack', [b]);
    if (!r) throw new Error('a part of the program is damaged');
    return this.tr.bytes(r[0], r[1]);
  }
  // The initial parts, and perhaps the packs for some runs.
  async start(runs = []) {
    const first = [0, ...this.packs.keys()].filter((k, i) => !i || k && this.packs[k].runs.some(r => runs.includes(r)));
    await Promise.all(['index', ...first].map(k => this.fetch('' + k)));
    const r = this.tr.call('far', [this.unpack(this.here.get('index'))]);
    if (!r) throw new Error('the index of the program is damaged');
    this.open = r[5];
    first.forEach(k => this.give(k));
    return this;
  }
  fetch(name) {
    if (!this.coming.has(name)) this.coming.set(name, this.load(this.name + '.' + name).catch(e => { this.coming.delete(name); throw e; }).then(b => this.here.set(name, b)));
    return this.coming.get(name);
  }
  // Fetches the packs for some runs.
  ahead(runs) {
    return Promise.all(this.packs.flatMap((p, k) => !p.given && p.runs.some(r => runs.includes(r)) ? [this.fetch('' + k)] : []));
  }
  give(k) {
    const p = this.packs[k];
    if (p.given) return;
    const b = this.unpack(this.here.get('' + k));
    this.here.set('' + k, null);
    p.given = true;
    const pairs = new Uint32Array(p.starts.length * 2);
    for (let i = 0; i < p.starts.length; i++) { pairs[2 * i] = p.starts[i]; pairs[2 * i + 1] = p.ranges[i][1]; }
    this.tr.call('supply', [b, new Uint8Array(pairs.buffer)], this.open);
    if (!k) p.bytes = b;
  }
  // First range starting strictly after `at`.
  static upper(p, at) {
    let a = 0, b = p.starts.length;
    while (a < b) { const m = a + b >> 1; if (p.starts[m] <= at) a = m + 1; else b = m; }
    return a;
  }
  // The range of a pack that has an offset, or -1.
  static find(p, at) {
    const a = Far.upper(p, at);
    return a && at < p.starts[a - 1] + p.ranges[a - 1][1] ? a - 1 : -1;
  }
  async supply(want) {
    const packs = new Set(), blocks = new Set();
    for (let i = 0; i < want.length; i += 2) {
      const end = want[i] + want[i + 1];
      for (let at = want[i]; at < end;) {
        let hit = -1, hitRange = -1;
        for (let k = 0; k < this.packs.length; k++) {
          const p = this.packs[k];
          if (p.given) continue;
          const r = Far.find(p, at);
          if (r >= 0) { hit = k; hitRange = r; break; }
        }
        if (hit >= 0) {
          packs.add(hit);
          at = this.packs[hit].starts[hitRange] + this.packs[hit].ranges[hitRange][1];
        } else {
          const b = Math.floor((at - this.code[0]) / this.block);
          blocks.add(b);
          at = this.code[0] + (b + 1) * this.block;
        }
      }
    }
    await Promise.all([...[...packs].map(k => this.fetch('' + k)), ...[...blocks].filter(b => !this.blocks.has(b)).map(b => this.fetch('c' + b))]);
    packs.forEach(k => this.give(k));
    for (const b of blocks) {
      const d = this.cold(b);
      this.tr.call('supply', [d, new Uint8Array(new Uint32Array([this.code[0] + b * this.block, d.length]).buffer)], this.open);
    }
  }
  text(pc, n) {
    const out = new Uint8Array(n), from = pc - this.base - this.code[0];
    for (let at = Math.max(0, from); at < from + n && at < this.code[1];) {
      const b = Math.floor(at / this.block), d = this.cold(b).subarray(at - b * this.block);
      out.set(d.subarray(0, from + n - at), at - from);
      at += d.length;
    }
    return out;
  }
  cold(b) {
    if (!this.blocks.has(b)) {
      this.blocks.set(b, this.unpack(this.here.get('c' + b) || this.now(this.name + '.c' + b)));
      this.here.delete('c' + b);
    }
    return this.blocks.get(b);
  }
  // Contents of the file. With `code`, absent parts are left out, as the program never reads them: that
  // memory stays untouched.
  into(out, from, code) {
    const p = this.packs[0], end = from + out.length;
    const u = Far.upper(p, from);
    let i = u && from < p.starts[u - 1] + p.ranges[u - 1][1] ? u - 1 : u;
    for (let at = from; at < end; i++) {
      const start = i >= 0 && i < p.starts.length ? p.starts[i] : end;
      for (; at < Math.min(start, end) && !code;) {
        const b = Math.floor((at - this.code[0]) / this.block), d = this.cold(b), o = at - this.code[0] - b * this.block, l = Math.min(d.length - o, Math.min(start, end) - at);
        out.set(d.subarray(o, o + l), at - from);
        at += l;
      }
      if (start >= end) break;
      at = Math.max(at, start);
      const l = Math.min(end, start + p.ranges[i][1]) - at, o = p.places[i] + at - start;
      out.set(p.bytes.subarray(o, o + l), at - from);
      at += l;
    }
  }
}

// Detects relaxed SIMD instructions that behave like the x86 ones here. Bits as in
// crates/lift/src/gen.rs.
let known = null;
function habits() {
  if (known !== null) return known;
  const s8 = v => v << 24 >> 24, s16 = v => v << 16 >> 16, sat = v => Math.max(-32768, Math.min(32767, v));
  const out = new Uint8Array(16);
  const words = f => (a, b) => {
    for (let i = 0; i < 16; i += 2) {
      const r = f(a[i] | a[i + 1] << 8, b[i] | b[i + 1] << 8);
      out[i] = r; out[i + 1] = r >> 8;
    }
    return out;
  };
  const tests = [
    [274, 2, words((a, b) => sat((b & 255) * s8(a) + (b >> 8) * s8(a >> 8)))],
    [273, 2, words((a, b) => s16(s16(a) * s16(b) + 0x4000 >> 15))],
    [256, 2, (a, b) => { for (let i = 0; i < 16; i++) out[i] = b[i] & 128 ? 0 : a[b[i] & 15]; return out; }],
    [265, 3, (a, b, m) => { for (let i = 0; i < 16; i++) out[i] = m[i] & 128 ? a[i] : b[i]; return out; }],
  ];
  let seed = 1;
  const edge = [0, 1, 2, 15, 16, 127, 128, 129, 254, 255], byte = () => { seed = Math.imul(seed, 1103515245) + 12345 | 0; const r = seed >>> 16; return r & 256 ? r & 255 : edge[(r & 255) % 10]; };
  known = 0;
  tests.forEach(([op, n, want], bit) => {
    const code = [0, 65, 48];
    for (let i = 0; i < n; i++) code.push(65, 0, 253, 0, 0, 16 * i);
    code.push(253, op & 127 | 128, op >> 7, 253, 11, 0, 0, 11);
    let x;
    try {
      x = new WebAssembly.Instance(new WebAssembly.Module(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0, 1, 4, 1, 96, 0, 0, 3, 2, 1, 0, 5, 3, 1, 0, 1, 7, 9, 2, 1, 109, 2, 0, 1, 102, 0, 0, 10, code.length + 2, 1, code.length, ...code]))).exports;
    } catch { return; }
    const m = new Uint8Array(x.m.buffer), a = m.subarray(0, 16), b = m.subarray(16, 32), c = m.subarray(32, 48);
    for (let i = 0; i < 2500; i++) {
      for (let k = 0; k < 48; k++) m[k] = byte();
      x.f();
      const w = want(a, b, c);
      for (let k = 0; k < 16; k++) if (m[48 + k] !== w[k]) return;
    }
    known |= 1 << bit;
  });
  return known;
}

// Translator calls take buffers first, and return the address of a few numbers, or null.
async function loadTranslator(module, progress = () => {}) {
  let e;
  const host = {
    progress,
    failed(p, n) { t.error = DEC.decode(new Uint8Array(e.memory.buffer, p >>> 0, n >>> 0)); },
  };
  e = (await WebAssembly.instantiate(module, { host })).exports;
  e.start();
  e.host(habits());
  const t = {
    error: '',
    get size() { return e.memory.buffer.byteLength; },
    // Exact floating point: `EXACT` in crates/lift/src/link.rs.
    exact(on) { e.host(habits() | (on ? 16 : 0)); },
    call(name, buffers, ...rest) {
      const a = [];
      for (const b of buffers) {
        const p = e.alloc(b.length) >>> 0;
        new Uint8Array(e.memory.buffer).set(b, p);
        a.push(p, b.length);
      }
      const r = e[name](...a, ...rest) >>> 0;
      return r ? [...new Uint32Array(e.memory.buffer, r, 8)] : null;
    },
    // A copy; frees the original.
    bytes(p, n) {
      const b = new Uint8Array(e.memory.buffer, p >>> 0, n >>> 0).slice();
      e.free(p, n);
      return b;
    },
  };
  return t;
}
