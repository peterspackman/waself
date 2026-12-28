// Finds tail calls that may lead to another module, which crash WebKit on iOS 27.0 to 27.2
// (https://bugs.webkit.org/show_bug.cgi?id=325447). For other tests; or: node tests/tails.mjs FILE.wasm...
import fs from 'node:fs';

export function tails(b) {
  b = new Uint8Array(b.buffer ?? b, b.byteOffset ?? 0, b.byteLength);
  let p = 8;
  const u = () => { let v = 0, s = 1; for (;;) { const x = b[p++]; if (x === undefined) throw Error('past the end'); v += (x & 127) * s; s *= 128; if (x < 128) return v; } };
  const skip = () => { while (b[p++] > 127); };
  const limits = () => { const f = b[p++], n = u(); if (f & 1) u(); return n; };
  const bad = [];
  let imported = 0, own = 0, tails = 0;
  // Passes over an instruction's operands.
  const operands = o => {
    const mem = () => { if (u() & 64) u(); skip(); };
    if (o >= 0x02 && o <= 0x04 || o === 0x06 || o === 0xd0) skip();
    else if (o === 0x0c || o === 0x0d || o === 0x10 || o === 0x12 || o >= 0x20 && o <= 0x26 || o === 0x3f || o === 0x40 || o === 0x41 || o === 0x42 || o === 0xd2) skip();
    else if (o === 0x0e) { for (let n = u() + 1; n--;) u(); }
    else if (o === 0x11 || o === 0x13) { u(); u(); }
    else if (o === 0x1c) p = u() + p;
    else if (o >= 0x28 && o <= 0x3e) mem();
    else if (o === 0x43) p += 4;
    else if (o === 0x44) p += 8;
    else if (o === 0xfc) { const x = u(); if (x === 8 || x === 10 || x === 12 || x === 14) { u(); u(); } else if (x > 7) u(); }
    else if (o === 0xfd) {
      const x = u();
      if (x <= 11 || x === 92 || x === 93) mem();
      else if (x === 12 || x === 13) p += 16;
      else if (x >= 21 && x <= 34) p++;
      else if (x >= 84 && x <= 91) { mem(); p++; }
    } else if (!(o <= 0x01 || o === 0x05 || o === 0x0b || o === 0x0f || o === 0x1a || o === 0x1b || o >= 0x45 && o <= 0xc4 || o === 0xd1)) throw Error(`instruction ${o.toString(16)} at ${p}`);
  };
  while (p < b.length) {
    const id = b[p++], end = u() + p;
    if (id === 2) {
      for (let n = u(); n--;) {
        p = u() + p;
        p = u() + p;
        const kind = b[p++];
        if (kind === 0) { u(); imported++; } else if (kind === 1) { p++; limits(); } else if (kind === 2) limits(); else p += 2;
      }
    } else if (id === 4) { u(); p++; own = limits(); }
    else if (id === 10) {
      for (let n = u(), f = imported; n--; f++) {
        const size = u(), last = p + size;
        for (let k = u(); k--;) { u(); p++; }
        let limit = -1, checked = false;
        while (p < last) {
          const o = b[p++], at = p;
          if (o === 0x12) { tails++; if (u() < imported) bad.push(`function ${f} leaves for an import`); }
          else if (o === 0x13) { tails++; if (!checked) bad.push(`function ${f} leaves through the table`); }
          else if (o === 0x4f && limit === own && own) checked = true;
          p = at;
          operands(o);
          if (o === 0x41) { const q = p; p = at; limit = u(); p = q; }
        }
        if (p !== last) throw Error(`function ${f} ends at ${p}, not ${last}`);
      }
    }
    p = end;
  }
  return { bad, tails };
}

if (process.argv[1] === import.meta.filename) {
  for (const f of process.argv.slice(2)) { const r = tails(fs.readFileSync(f)); console.log(f, r.tails, 'tail calls,', r.bad.length, 'bad', r.bad.slice(0, 5)); process.exitCode ||= r.bad.length ? 1 : 0; }
}
