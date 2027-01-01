// Disassembles one function of a module that waself made: what it exports as `name`. Returns lines of
// [depth, text], or null if there is none. Without `name`, returns all exported names.
const wat = (() => {
  const list = (from, s) => s.trim().split(/\s+/).map((n, i) => [from + i, n]).filter(x => x[1] !== '-');
  const num = (t, s) => s.trim().split(/\s+/).map(n => t + '.' + n).join(' ');
  const INT = 'eqz eq ne lt_s lt_u gt_s gt_u le_s le_u ge_s ge_u', FLOAT = 'eq ne lt gt le ge';
  const ARITH = 'clz ctz popcnt add sub mul div_s div_u rem_s rem_u and or xor shl shr_s shr_u rotl rotr', FL = 'abs neg ceil floor trunc nearest sqrt add sub mul div min max copysign';
  const OPS = new Map([
    ...list(0x00, 'unreachable nop block loop if else - - - - - end br br_if br_table return call call_indirect return_call return_call_indirect'),
    ...list(0x1a, 'drop select select'),
    ...list(0x20, 'local.get local.set local.tee global.get global.set table.get table.set'),
    ...list(0x28, 'i32.load i64.load f32.load f64.load i32.load8_s i32.load8_u i32.load16_s i32.load16_u i64.load8_s i64.load8_u i64.load16_s i64.load16_u i64.load32_s i64.load32_u i32.store i64.store f32.store f64.store i32.store8 i32.store16 i64.store8 i64.store16 i64.store32 memory.size memory.grow i32.const i64.const f32.const f64.const'),
    ...list(0x45, [num('i32', INT), num('i64', INT), num('f32', FLOAT), num('f64', FLOAT), num('i32', ARITH), num('i64', ARITH), num('f32', FL), num('f64', FL)].join(' ')),
    ...list(0xa7, 'i32.wrap_i64 i32.trunc_f32_s i32.trunc_f32_u i32.trunc_f64_s i32.trunc_f64_u i64.extend_i32_s i64.extend_i32_u i64.trunc_f32_s i64.trunc_f32_u i64.trunc_f64_s i64.trunc_f64_u f32.convert_i32_s f32.convert_i32_u f32.convert_i64_s f32.convert_i64_u f32.demote_f64 f64.convert_i32_s f64.convert_i32_u f64.convert_i64_s f64.convert_i64_u f64.promote_f32 i32.reinterpret_f32 i64.reinterpret_f64 f32.reinterpret_i32 f64.reinterpret_i64 i32.extend8_s i32.extend16_s i64.extend8_s i64.extend16_s i64.extend32_s'),
  ]);
  const FC = new Map(list(0, 'i32.trunc_sat_f32_s i32.trunc_sat_f32_u i32.trunc_sat_f64_s i32.trunc_sat_f64_u i64.trunc_sat_f32_s i64.trunc_sat_f32_u i64.trunc_sat_f64_s i64.trunc_sat_f64_u - - memory.copy memory.fill'));
  // The ones with immediates are complete; others fall back to their number.
  const FD = new Map([
    ...list(0, 'v128.load v128.load8x8_s v128.load8x8_u v128.load16x4_s v128.load16x4_u v128.load32x2_s v128.load32x2_u v128.load8_splat v128.load16_splat v128.load32_splat v128.load64_splat v128.store v128.const i8x16.shuffle i8x16.swizzle i8x16.splat i16x8.splat i32x4.splat i64x2.splat f32x4.splat f64x2.splat i8x16.extract_lane_s i8x16.extract_lane_u i8x16.replace_lane i16x8.extract_lane_s i16x8.extract_lane_u i16x8.replace_lane i32x4.extract_lane i32x4.replace_lane i64x2.extract_lane i64x2.replace_lane f32x4.extract_lane f32x4.replace_lane f64x2.extract_lane f64x2.replace_lane'),
    ...list(77, 'v128.not v128.and v128.andnot v128.or v128.xor v128.bitselect v128.any_true v128.load8_lane v128.load16_lane v128.load32_lane v128.load64_lane v128.store8_lane v128.store16_lane v128.store32_lane v128.store64_lane v128.load32_zero v128.load64_zero'),
    ...list(224, 'f32x4.abs f32x4.neg - f32x4.sqrt f32x4.add f32x4.sub f32x4.mul f32x4.div f32x4.min f32x4.max f32x4.pmin f32x4.pmax f64x2.abs f64x2.neg - f64x2.sqrt f64x2.add f64x2.sub f64x2.mul f64x2.div f64x2.min f64x2.max f64x2.pmin f64x2.pmax'),
  ]);
  const TYPES = { 0x7f: 'i32', 0x7e: 'i64', 0x7d: 'f32', 0x7c: 'f64', 0x7b: 'v128', 0x70: 'funcref' };

  return (b, name) => {
    const v = new DataView(b.buffer, b.byteOffset, b.length), text = new TextDecoder();
    let p = 8;
    const u = () => { let x = 0, s = 0, c; do { c = b[p++]; x += (c & 127) * 2 ** s; s += 7; } while (c & 128); return x; };
    const sleb = () => { let x = 0n, s = 0n, c; do { c = b[p++]; x |= BigInt(c & 127) << s; s += 7n; } while (c & 128); return c & 64 ? x - (1n << s) : x; };
    const str = () => { const n = u(); p += n; return text.decode(b.subarray(p - n, p)); };
    const limits = () => { const f = u(); u(); if (f & 1) u(); };
    const imports = [], exported = new Map();
    let code = 0;
    while (p < b.length) {
      const id = b[p++], size = u(), end = p + size;
      if (id === 2) for (let n = u(); n--;) {
        str();
        const name = str(), kind = b[p++];
        if (kind === 0) { u(); imports.push(name); }
        else if (kind === 1) { p++; limits(); }
        else if (kind === 2) limits();
        else p += 2;
      } else if (id === 7) for (let n = u(); n--;) { const name = str(), kind = b[p++], i = u(); if (kind === 0) exported.set(name, i); }
      else if (id === 10) code = p;
      p = end;
    }
    if (!name) return [...exported.keys()];
    if (!exported.has(name)) return null;
    const names = new Map([...exported].map(([n, i]) => [i, n])), func = i => '$' + (imports[i] || names.get(i) || i);
    p = code;
    u();
    for (let n = exported.get(name) - imports.length; n--;) { const s = u(); p += s; }
    const end = u() + p, out = [];
    for (let n = u(); n--;) { const k = u(); out.push([0, `(local ${k} ${TYPES[b[p++]]})`]); }
    let depth = 0;
    const memory = () => { const a = u(), o = u(); if (a & 64) u(); return (o ? ' offset=' + o : ''); };
    while (p < end) {
      const c = b[p++];
      let s = OPS.get(c), more = '', open = false;
      if (c === 0xfc) { const k = u(); s = FC.get(k) || 'fc.' + k; if (k === 10) p += 2; else if (k === 11) p++; }
      else if (c === 0xfd) {
        const k = u();
        s = FD.get(k) || 'simd.' + k;
        if (k <= 11 || k === 92 || k === 93) more = memory();
        else if (k === 12) { more = ' i64x2 ' + [0, 8].map(i => '0x' + v.getBigUint64(p + i, true).toString(16)).join(' '); p += 16; }
        else if (k === 13) { more = ' ' + b.subarray(p, p + 16).join(' '); p += 16; }
        else if (k >= 21 && k <= 34) more = ' ' + b[p++];
        else if (k >= 84 && k <= 91) more = memory() + ' ' + b[p++];
      } else if (c === 2 || c === 3 || c === 4) { const t = Number(sleb()); if (t !== -64) more = t >= 0 ? ` (type ${t})` : ` (result ${TYPES[t + 128]})`; open = true; }
      else if (c === 0x0c || c === 0x0d) more = ' ' + u();
      else if (c === 0x0e) { const l = []; for (let n = u(); n-- >= 0;) l.push(u()); more = ' ' + l.join(' '); }
      else if (c === 0x10 || c === 0x12) more = ' ' + func(u());
      else if (c === 0x11 || c === 0x13) { more = ` (type ${u()})`; u(); }
      else if (c === 0x1c) for (let n = u(); n--;) more += ' ' + TYPES[b[p++]];
      else if (c >= 0x20 && c <= 0x26) more = ' ' + u();
      else if (c >= 0x28 && c <= 0x3e) more = memory();
      else if (c === 0x3f || c === 0x40) p++;
      else if (c === 0x41 || c === 0x42) more = ' ' + sleb();
      else if (c === 0x43) { more = ' ' + v.getFloat32(p, true); p += 4; }
      else if (c === 0x44) { more = ' ' + v.getFloat64(p, true); p += 8; }
      else if (!s) throw new Error(`unknown instruction ${c.toString(16)}`);
      if (c === 0x0b || c === 0x05) depth--;
      if (depth < 0) break;
      out.push([depth, s + more]);
      if (open || c === 0x05) depth++;
    }
    if (p !== end) throw new Error('this function was not understood');
    return out;
  };
})();
