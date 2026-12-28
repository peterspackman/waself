// Shared by all pages: embedded data, and programs in a terminal.

const $ = id => document.getElementById(id);
const SHELL_ENC = new TextEncoder();

// Decodes windows-1252 characters and escapes back to bytes.
const letters = s => {
  const map = new Uint8Array(65536);
  for (let i = 0; i < 256; i++) map[i] = i;
  const extra = '\u20ac\x81\u201a\u0192\u201e\u2026\u2020\u2021\u02c6\u2030\u0160\u2039\u0152\x8d\u017d\x8f\x90\u2018\u2019\u201c\u201d\u2022\u2013\u2014\u02dc\u2122\u0161\u203a\u0153\x9d\u017e\u0178';
  for (let i = 0; i < extra.length; i++) map[extra.charCodeAt(i)] = 128 + i;
  const n = s.length, out = new Uint8Array(n);
  let k = 0;
  for (let i = 0; i < n; i++) {
    const c = map[s.charCodeAt(i)];
    out[k++] = c === 61 ? map[s.charCodeAt(++i)] - 64 : c;
  }
  return k === n ? out : out.slice(0, k);
};
const load = async config => {
  const el = $('program');
  if (config.base64) {
    const text = el.textContent.trim();
    el.textContent = '';
    el.remove();
    if (Uint8Array.fromBase64) {
      const lines = text.split('\n');
      const parts = lines.map(l => Uint8Array.fromBase64(l));
      const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
      parts.reduce((n, p) => (out.set(p, n), n + p.length), 0);
      return out;
    }
    const bins = text.split('\n').map(atob);
    let total = 0;
    for (const s of bins) total += s.length;
    const out = new Uint8Array(total);
    let k = 0;
    for (const s of bins) for (let i = 0; i < s.length; i++) out[k++] = s.charCodeAt(i);
    return out;
  }
  if (document.characterSet === 'windows-1252') {
    const text = el.textContent;
    el.textContent = '';
    el.remove();
    return letters(text);
  }
  el.textContent = '';
  el.remove();
  // Served with another charset: refetch the raw bytes.
  const all = new Uint8Array(await (await fetch(location.href)).arrayBuffer());
  // Split here and in drop.js, or those would be found.
  const mark = [...'id="prog' + 'ram">'].map(c => c.charCodeAt(0));
  let a = all.length - mark.length;
  search: for (; a >= 0; a--) {
    for (let i = 0; i < mark.length; i++) if (all[a + i] !== mark[i]) continue search;
    break;
  }
  if (a < 0) throw new Error('the program is not where it should be in this page');
  a += mark.length;
  const b = all.indexOf(60, a), n = b - a, out = new Uint8Array(n);
  let k = 0;
  for (let i = 0; i < n; i++) {
    const c = all[a + i];
    out[k++] = c === 61 ? all[a + (++i)] - 64 : c;
  }
  return k === n ? out : out.slice(0, k);
};


const words = s => [...s.matchAll(/(?:[^\s"']+|"[^"]*"|'[^']*')+/g)].map(m => m[0].replace(/"([^"]*)"|'([^']*)'/g, (_, a, b) => a ?? b));

const read = l => Promise.all([...l].map(async f => ({ name: f.name.replace(/[\/\0]/g, '_'), data: new Uint8Array(await f.arrayBuffer()), time: f.lastModified / 1000 })));
const dropped = take => {
  let depth = 0;
  const over = on => document.body.classList.toggle('over', on);
  addEventListener('dragenter', () => { depth++; over(true); });
  addEventListener('dragleave', () => { if (--depth <= 0) { depth = 0; over(false); } });
  addEventListener('dragover', e => e.preventDefault());
  addEventListener('drop', async e => {
    e.preventDefault();
    depth = 0;
    over(false);
    // A folder.
    try { if (e.dataTransfer.files.length) take(await read(e.dataTransfer.files)); } catch { /* nothing to take, then */ }
  });
};

// Frames from /dev/display, in place of the terminal. `send` gets key and mouse events; keys use X11
// names.
const KEYS = {
  Backspace: 0xff08, Tab: 0xff09, Enter: 0xff0d, Escape: 0xff1b, Home: 0xff50, ArrowLeft: 0xff51, ArrowUp: 0xff52, ArrowRight: 0xff53, ArrowDown: 0xff54,
  PageUp: 0xff55, PageDown: 0xff56, End: 0xff57, Insert: 0xff63, Delete: 0xffff, Pause: 0xff13,
  ShiftLeft: 0xffe1, ShiftRight: 0xffe2, ControlLeft: 0xffe3, ControlRight: 0xffe4, AltLeft: 0xffe9, AltRight: 0xffea,
};
function display(send, title) {
  const c = document.createElement('canvas'), g = c.getContext('2d', { alpha: false }), down = new Map();
  c.id = 'screen';
  c.tabIndex = 0;
  c.setAttribute('role', 'application');
  c.setAttribute('aria-label', title);
  const emit = (type, { button = 0, sym = 0, x = 0, y = 0 }) => {
    const v = new DataView(new ArrayBuffer(16));
    v.setUint8(0, type);
    v.setUint8(1, button);
    v.setUint32(4, sym, true);
    v.setUint16(12, x, true);
    v.setUint16(14, y, true);
    send(new Uint8Array(v.buffer));
  };
  const at = e => {
    const r = c.getBoundingClientRect(), to = (p, a, n, m) => Math.max(0, Math.min(m - 1, Math.floor((p - a) / n * m)));
    return { x: to(e.clientX, r.left, r.width, c.width), y: to(e.clientY, r.top, r.height, c.height) };
  };
  c.onpointermove = e => emit(3, at(e));
  c.onpointerdown = e => { c.setPointerCapture(e.pointerId); c.focus({ preventScroll: true }); emit(4, { ...at(e), button: e.button + 1 }); e.preventDefault(); };
  c.onpointerup = e => emit(5, { ...at(e), button: e.button + 1 });
  c.oncontextmenu = e => e.preventDefault();
  c.addEventListener('wheel', e => { for (const t of [4, 5]) emit(t, { ...at(e), button: e.deltaY < 0 ? 4 : 5 }); e.preventDefault(); }, { passive: false });
  const release = () => { down.forEach(sym => emit(2, { sym })); down.clear(); };
  // Release keys by the name they were pressed with, whatever Shift does meanwhile.
  c.onkeydown = e => {
    if (e.metaKey) return;
    const sym = KEYS[e.code] || KEYS[e.key] || (/^F\d+$/.test(e.key) ? 0xffbd + +e.key.slice(1) : [...e.key].length === 1 ? e.key.codePointAt(0) : 0);
    if (!sym) return;
    e.preventDefault();
    if (sym < 0xff00 && e.getModifierState('AltGraph')) release();
    down.set(e.code, sym);
    emit(1, { sym });
  };
  c.onkeyup = e => {
    if (!down.has(e.code)) return;
    emit(2, { sym: down.get(e.code) });
    down.delete(e.code);
    e.preventDefault();
  };
  c.onblur = release;
  document.body.append(c);
  document.body.classList.add('graphics');
  c.focus({ preventScroll: true });
  return {
    show(b) {
      const [w, h, x, y, bw, bh] = new Uint32Array(b.buffer, b.byteOffset, 6);
      if (c.width !== w || c.height !== h) {
        [c.width, c.height] = [w, h];
        c.style.setProperty('--shape', w / h);
      }
      g.putImageData(new ImageData(new Uint8ClampedArray(b.buffer, b.byteOffset + 24, bw * bh * 4), bw, bh), x, y);
    },
    close() { c.remove(); document.body.classList.remove('graphics'); },
  };
}

// The machine, in a worker if possible: see worker.js for the messages. Returns its `send`.
function machine(heard) {
  try {
    const code = new Blob([$('engine').textContent, $('worker').textContent, '\nonmessage = (h => e => h(e.data))(host(m => postMessage(m, m.out ? [m.out.buffer] : m.frame ? [m.frame.buffer] : [])));'], { type: 'text/javascript' });
    const url = URL.createObjectURL(code);
    const w = new Worker(url);
    URL.revokeObjectURL(url);
    w.onmessage = e => heard(e.data);
    w.onerror = e => heard({ failed: e.message || 'the worker failed' });
    return (m, t) => w.postMessage(m, t);
  } catch {
    const h = host(m => setTimeout(heard, 0, m));
    return m => { h(m); };
  }
}

// A program in a terminal. `o`: title, options() for each start (args, stdin), and heard(message) for
// other messages.
function shell(o) {
  const bar = $('bar');
  let post = () => {}, ended = false, screen = null;
  const options = () => ({ stdin: null, ...o.options(), rows: term.rows, cols: term.cols });
  const again = () => {
    ended = false;
    post({ again: options() });
    term.keys.focus({ preventScroll: true });
  };
  const term = new Terminal($('term'), {
    send(b) {
      if (!ended) post({ input: b });
      else if (b.includes(13)) again();
    },
    resized: (rows, cols) => post({ size: { rows, cols } }),
    title: s => { document.title = s || o.title; },
    // A program asks for a fresh start; the user confirms.
    forget() { if (confirm('Delete all files that this page keeps?')) post({ forget: true }); },
  });
  term.keys.focus({ preventScroll: true });
  const say = s => term.write(SHELL_ENC.encode(s));
  const progress = x => { bar.firstElementChild.style.transform = `scaleX(${x})`; };

  const heard = m => {
    if (m.out) {
      term.write(m.out);
      post({ shown: m.out.length });
    } else if (m.frame) {
      if (!screen) screen = display(e => post({ event: e }), o.title);
      screen.show(m.frame);
    } else if (m.fresh) {
      if (screen) screen.close();
      screen = null;
      term.dead = false;
      term.reset();
      term.past.replaceChildren();
    } else if (m.progress) progress(m.progress);
    else if (m.ready) bar.hidden = true;
    else if (m.notice) say(`\r\n\x1b[33m${m.notice}\x1b[0m\r\n`);
    else if (m.failed) { bar.hidden = true; say(`\r\n\x1b[31mThis program cannot run here: ${m.failed}\x1b[0m\r\n`); }
    else if ('exit' in m) {
      ended = term.dead = true;
      if (screen) screen.close();
      screen = null;
      if (m.error) say(`\r\n\x1b[31m${m.error.replace(/\n/g, '\r\n')}\x1b[0m`);
      if (term.alt) say('\x1b[?1049l');
      say(`\x1b[0m\r\n\x1b[2m${o.title} has ended${m.exit ? ' with status ' + m.exit : ''}. Press Enter to run it again.\x1b[0m`);
    }
    if (o.heard) o.heard(m);
  };
  post = machine(heard);
  return {
    term, say, heard, progress, again,
    put: f => post({ put: f }),
    get: name => post({ get: name }),
    all: () => post({ all: true }),
    start: m => post({ ...m, start: { ...m.start, ...options() } }, [m.bytes.buffer]),
  };
}
