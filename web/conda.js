// Programs from conda-forge: resolves a package and its dependencies, and unpacks them.

function msgpack(b) {
  const v = new DataView(b.buffer, b.byteOffset, b.byteLength), dec = new TextDecoder();
  let p = 0;
  const num = n => { const x = n === 1 ? v.getUint8(p) : n === 2 ? v.getUint16(p) : n === 4 ? v.getUint32(p) : Number(v.getBigUint64(p)); p += n; return x; };
  const text = n => dec.decode(b.subarray(p, p += n)), bin = n => b.slice(p, p += n);
  const list = n => Array.from({ length: n }, one), map = n => { const m = new Map(); while (n--) m.set(one(), one()); return m; };
  function one() {
    const t = num(1);
    if (t < 0x80) return t;
    if (t < 0x90) return map(t & 15);
    if (t < 0xa0) return list(t & 15);
    if (t < 0xc0) return text(t & 31);
    if (t >= 0xe0) return t - 256;
    switch (t) {
      case 0xc0: return null;
      case 0xc2: return false;
      case 0xc3: return true;
      case 0xc4: case 0xc5: case 0xc6: return bin(num(1 << t - 0xc4));
      case 0xca: p += 4; return v.getFloat32(p - 4);
      case 0xcb: p += 8; return v.getFloat64(p - 8);
      case 0xcc: case 0xcd: case 0xce: case 0xcf: return num(1 << t - 0xcc);
      case 0xd0: return v.getInt8(p++);
      case 0xd1: p += 2; return v.getInt16(p - 2);
      case 0xd2: p += 4; return v.getInt32(p - 4);
      case 0xd3: p += 8; return Number(v.getBigInt64(p - 8));
      case 0xd9: case 0xda: case 0xdb: return text(num(1 << t - 0xd9));
      case 0xdc: case 0xdd: return list(num(2 << t - 0xdc));
      case 0xde: case 0xdf: return map(num(2 << t - 0xde));
    }
    throw new Error('The index of packages has an unknown format.');
  }
  return one();
}

// Conda's version order: parts between dots, of numbers and words; `dev` before everything, other words
// before numbers, `post` last.
function compareVersions(a, b) {
  const split = s => {
    const [, e, main, local] = /^(?:(\d+)!)?([^+]*)(?:\+(.*))?$/.exec(s.toLowerCase());
    const parts = t => t ? t.split(/[._-]/).map(x => (/^[a-z]/.test(x) ? ['0'] : []).concat(x.match(/\d+|[^\d]+/g) || ['0'])) : [];
    return [[[e || '0']], parts(main), parts(local)];
  };
  const rank = x => x === undefined ? [2, 0] : /^\d/.test(x) ? [2, Number(x)] : x === 'dev' ? [0, 0] : x === 'post' ? [3, 0] : [1, x];
  const [x, y] = [split(a), split(b)];
  for (let k = 0; k < 3; k++) {
    for (let i = 0; i < Math.max(x[k].length, y[k].length); i++) {
      const [p, q] = [x[k][i] || ['0'], y[k][i] || ['0']];
      for (let j = 0; j < Math.max(p.length, q.length); j++) {
        const [r, s] = [rank(p[j]), rank(q[j])];
        if (r[0] !== s[0]) return r[0] - s[0];
        if (r[1] !== s[1]) return r[1] < s[1] ? -1 : 1;
      }
    }
  }
  return 0;
}
// Matches specs like `>=1.2,<2.0a0|3.*`.
function versionFits(v, spec) {
  const starts = (v, s) => v === s || v.startsWith(s) && /[._+-]/.test(v[s.length]);
  return spec.split('|').some(all => all.split(',').every(one => {
    const [, op, x] = /^(>=|<=|==|!=|~=|=|>|<)?(.*)$/.exec(one.trim());
    const s = x.replace(/\.?\*$/, ''), star = s !== x, c = () => compareVersions(v, s);
    if (!s) return true;
    switch (op) {
      case '>=': return c() >= 0;
      case '<=': return c() <= 0;
      case '>': return c() > 0;
      case '<': return c() < 0;
      case '!=': return star ? !starts(v, s) : c() !== 0;
      case '=': return starts(v, s);
      case '~=': return c() >= 0 && starts(v, s.replace(/\.[^.]*$/, ''));
      default: return star ? starts(v, s) : c() === 0;
    }
  }));
}

// `unzstd` and `unbzip2` unpack, `say` reports progress. Returns the version and a list of { path,
// kind, mode, time, data, own }, with kinds as in the kernel and `own` for the package itself.
async function fromConda(wanted, { unzstd, unbzip2, say = () => {}, base = 'https://conda.anaconda.org/conda-forge/', prefix = '/opt/conda' }) {
  const enc = new TextEncoder(), dec = new TextDecoder(), latin1 = new TextDecoder('latin1');
  // Limit parallel requests: when throttled, servers fail in a way that pages can't distinguish.
  let free = 6;
  const queue = [];
  const get = async (url, sum) => {
    if (free) free--;
    else await new Promise(yes => queue.push(yes));
    let b;
    try {
      for (let wait = 1000; !b; wait *= 3) {
        const r = await fetch(url).catch(() => null);
        if (r?.ok) b = await r.arrayBuffer().then(x => new Uint8Array(x), () => null);
        else if (r && r.status < 500 && r.status !== 429) throw new Error(`${url} can't be had: ${r.status}.`);
        if (!b && wait > 9000) throw new Error(`${new URL(url).host} doesn't answer. Try again in a while.`);
        if (!b) await new Promise(yes => setTimeout(yes, wait));
      }
    } finally {
      queue.length ? queue.shift()() : free++;
    }
    // crypto.subtle needs a secure context.
    if (sum && globalThis.crypto?.subtle) {
      const is = new Uint8Array(await crypto.subtle.digest('SHA-256', b));
      if (is.some((x, i) => x !== sum[i])) throw new Error(`${url} is not what it should be.`);
    }
    return b;
  };

  const indexes = {}, known = new Map();
  const index = sub => indexes[sub] ||= get(`${base}${sub}/repodata_shards.msgpack.zst`).then(b => {
    const m = msgpack(unzstd(b)), dir = new URL(`${base}${sub}/`);
    return { shards: m.get('shards'), at: new URL((m.get('info').get('shards_base_url') || './').replace(/\/?$/, '/'), dir), files: new URL((m.get('info').get('base_url') || './').replace(/\/?$/, '/'), dir) };
  });
  const candidates = name => {
    if (!known.has(name)) known.set(name, (async () => {
      const l = [];
      for (const sub of ['linux-64', 'noarch']) {
        const { shards, at, files } = await index(sub), sum = shards.get(name);
        if (!sum) continue;
        const m = msgpack(unzstd(await get(new URL([...sum].map(x => x.toString(16).padStart(2, '0')).join('') + '.msgpack.zst', at), sum)));
        for (const [file, r] of [...m.get('packages.conda') || [], ...m.get('packages') || []]) l.push({ url: new URL(file, files).href, depends: [], build_number: 0, timestamp: 0, ...Object.fromEntries(r) });
        if (l.length) break;
      }
      // Newest first. Skip builds for newer CPUs or with "features".
      const odd = r => !!r.track_features?.length || r.depends.some(d => /^_x86_64-microarch-level /.test(d));
      return l.sort((a, b) => odd(a) - odd(b) || compareVersions(b.version, a.version) || b.build_number - a.build_number || b.timestamp - a.timestamp);
    })());
    return known.get(name);
  };
  const glob = (s, g) => g.startsWith('^') ? new RegExp(g).test(s) : new RegExp('^' + g.replace(/[.+?^${}()|[\]\\]/g, '\\$&').replace(/\*/g, '.*') + '$').test(s);
  const fits = (r, spec) => { const [, v, b] = spec.split(/\s+/); return (!v || versionFits(r.version, v)) && (!b || glob(r.build, b)); };
  say(`Looking for ${wanted} on conda-forge\u2026`);
  // Picks the newest versions that satisfy everyone, in rounds. If none does, the most wanted one wins
  // and the others' packages have to be older builds.
  let chosen = new Map();
  const wants = new Map(), banned = new Set();
  for (let round = 0, again = true; again; round++) {
    if (round > 60) throw new Error(`What ${wanted} needs doesn't go together.`);
    const before = new Set([...chosen.values()].map(r => r.url));
    chosen = new Map();
    again = false;
    const todo = [wanted];
    while (todo.length) {
      await Promise.all(todo.map(candidates));
      const name = todo.shift();
      if (chosen.has(name)) continue;
      const all = await candidates(name), l = all.filter(r => !banned.has(r.url));
      if (!all.length) throw new Error(`conda-forge has no package ${name} for Linux.`);
      if (!l.length) throw new Error(`What ${wanted} needs doesn't go together.`);
      const now = new Set([...chosen.values()].map(r => r.url));
      const specs = [...wants.get(name) || []].filter(([, by]) => [...by].some(u => !banned.has(u) && (now.has(u) || before.has(u))));
      let r = l.find(r => specs.every(([s]) => fits(r, s)));
      if (!r) {
        const weight = r => specs.reduce((n, [s, by]) => n + (fits(r, s) && by.size), 0);
        r = l.reduce((a, b) => weight(b) > weight(a) ? b : a);
        for (const [s, by] of specs) if (!fits(r, s)) by.forEach(u => banned.add(u));
        again = true;
      }
      chosen.set(name, r);
      for (const d of r.depends) {
        const n = d.split(/\s+/)[0];
        if (n.startsWith('__')) continue;
        if (!wants.has(n)) wants.set(n, new Map());
        const w = wants.get(n);
        w.has(d) ? w.get(d).add(r.url) : w.set(d, new Set([r.url]));
        if (chosen.has(n)) again ||= !fits(chosen.get(n), d);
        else todo.push(n);
      }
    }
  }

  const all = [...chosen.values()], total = all.reduce((n, r) => n + r.size, 0), mb = n => (n / 1e6).toFixed(n < 1e7 ? 1 : 0);
  let had = 0;
  const tell = () => say(`Getting ${wanted} ${chosen.get(wanted).version} from conda-forge: ${mb(had)} of ${mb(total)} MB\u2026`);
  tell();
  const out = new Map();
  const packages = await Promise.all(all.map(async r => { const b = await get(r.url, r.sha256); had += b.length; tell(); return b; }));
  for (const [i, b] of packages.entries()) {
    const parts = {};
    if (all[i].url.endsWith('.bz2')) parts.pkg = parts.info = unbzip2(b);
    else unzip(b, all[i].name, parts);
    // Files with an embedded prefix.
    const holders = new Map();
    for (const f of untar(parts.info)) {
      if (f.path !== 'info/paths.json') continue;
      for (const x of JSON.parse(dec.decode(f.data)).paths) if (x.prefix_placeholder) holders.set(x._path, x);
    }
    for (const f of untar(parts.pkg)) {
      if (/^(info|include|share\/(man|doc|info|gtk-doc|locale))\/|^lib\/(pkgconfig|cmake)\/|\.a$/.test(f.path)) continue;
      const h = holders.get(f.path);
      if (h) f.data = moved(f.data, h.prefix_placeholder, h.file_mode === 'binary');
      const path = `${prefix}/${f.path}`;
      if (f.same) {
        const o = out.get(`${prefix}/${f.same}`);
        if (o) Object.assign(f, { kind: 0, data: o.data, mode: o.mode });
        else continue;
      }
      out.set(path, { path, kind: f.kind, mode: f.mode, time: f.time, data: f.data, own: all[i].name === wanted });
    }
  }
  for (const f of [...out.values()]) {
    for (let d = f.path; (d = d.slice(0, d.lastIndexOf('/')));) if (!out.has(d)) out.set(d, { path: d, kind: 1, mode: 0o755, time: f.time, data: new Uint8Array(0) });
  }
  return { files: [...out.values()], version: chosen.get(wanted).version, packages: all.length };

  // A zip with two uncompressed archives.
  function unzip(b, who, parts) {
    const v = new DataView(b.buffer);
    let end = b.length - 22;
    while (end >= 0 && v.getUint32(end, true) !== 0x06054b50) end--;
    for (let k = v.getUint16(end + 10, true), p = v.getUint32(end + 16, true); k--;) {
      const n = v.getUint16(p + 28, true);
      let at = v.getUint32(p + 42, true), size = v.getUint32(p + 20, true);
      // zip64: sizes and offset are in the extra field.
      for (let q = p + 46 + n, e = q + v.getUint16(p + 30, true); q < e; q += 4 + v.getUint16(q + 2, true)) {
        if (v.getUint16(q, true) !== 1) continue;
        let k = q + 4;
        const big = () => Number(v.getBigUint64((k += 8) - 8, true));
        if (v.getUint32(p + 24, true) === 0xffffffff) big();
        if (size === 0xffffffff) size = big();
        if (at === 0xffffffff) at = big();
      }
      const name = dec.decode(b.subarray(p + 46, p + 46 + n)), from = at + 30 + v.getUint16(at + 26, true) + v.getUint16(at + 28, true);
      if (v.getUint16(p + 10, true)) throw new Error(`${who} is packed in an unknown way.`);
      if (name.endsWith('.tar.zst')) parts[name.split('-')[0]] = unzstd(b.subarray(from, from + size));
      p += 46 + n + v.getUint16(p + 30, true) + v.getUint16(p + 32, true);
    }
  }
  function moved(b, old, binary) {
    const s = latin1.decode(b), o = latin1.decode(enc.encode(old));
    if (!s.includes(o)) return b;
    // Text can change length. In binaries, strings are padded with zeros.
    const raw = t => Uint8Array.from(t, c => c.charCodeAt(0));
    if (!binary) return raw(plain(b).split(o).join(prefix));
    const r = b.slice(), t = plain(b);
    for (let i = t.indexOf(o); i >= 0;) {
      let e = t.indexOf('\0', i);
      if (e < 0) e = t.length;
      const n = t.slice(i, e).split(o).join(prefix);
      r.fill(0, i, e);
      r.set(raw(n), i);
      i = t.indexOf(o, e);
    }
    return r;
  }
  // Bytes as code points; `latin1` in TextDecoder is windows-1252.
  function plain(b) {
    let s = '';
    for (let i = 0; i < b.length; i += 32768) s += String.fromCharCode(...b.subarray(i, i + 32768));
    return s;
  }
  function* untar(b) {
    const str = (p, n) => { let e = p; while (e < p + n && b[e]) e++; return dec.decode(b.subarray(p, e)); };
    let long = {};
    for (let p = 0; p + 512 <= b.length && b[p];) {
      const type = String.fromCharCode(b[p + 156] || 48), size = parseInt(str(p + 124, 12), 8) || 0, body = b.subarray(p + 512, p + 512 + size);
      const before = str(p + 257, 5) === 'ustar' ? str(p + 345, 155) : '';
      let path = (before && before + '/') + str(p, 100), link = str(p + 157, 100);
      const mode = parseInt(str(p + 100, 8), 8) & 0o7777, time = parseInt(str(p + 136, 12), 8) || 0;
      p += 512 + Math.ceil(size / 512) * 512;
      if (type === 'L' || type === 'K') { long[type === 'L' ? 'path' : 'linkpath'] = dec.decode(body).replace(/\0.*$/s, ''); continue; }
      if (type === 'x') {
        for (let q = 0; q < body.length;) {
          const n = parseInt(latin1.decode(body.subarray(q, q + 12))), [k, ...v] = dec.decode(body.subarray(q, q + n - 1)).replace(/^\d+ /, '').split('=');
          long[k] = v.join('=');
          q += n;
        }
        continue;
      }
      if (type === 'g') continue;
      path = (long.path || path).replace(/^\.\//, '').replace(/\/$/, '');
      link = long.linkpath || link;
      long = {};
      if (path.split('/').includes('..') || path.startsWith('/')) continue;
      if (type === '0' || type === '7') yield { path, kind: 0, mode, time, data: body };
      else if (type === '1') yield { path, same: link.replace(/^\.\//, ''), mode, time };
      else if (type === '2') yield { path, kind: 2, mode: 0o777, time, data: enc.encode(link) };
      else if (type === '5') yield { path, kind: 1, mode: 0o755, time, data: new Uint8Array(0) };
    }
  }
}
