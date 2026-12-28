// A terminal: the subset of xterm that programs use, drawn with ordinary elements.

const PALETTE = (() => {
  const base = ['1d2026', 'e0645c', '8fbf6a', 'e0b45c', '6a9fd8', 'c087d0', '5fb8b4', 'cfd2d6',
    '6b7280', 'f0857d', 'abd98a', 'f2cd7e', '8dbcf0', 'd8a6e6', '82d3cf', 'ffffff'];
  const h = v => v.toString(16).padStart(2, '0'), l = [0, 95, 135, 175, 215, 255];
  for (let i = 0; i < 216; i++) base.push(h(l[i / 36 | 0]) + h(l[(i / 6 | 0) % 6]) + h(l[i % 6]));
  for (let i = 0; i < 24; i++) base.push(h(8 + 10 * i).repeat(3));
  return base.map(c => '#' + c);
})();
const [BOLD, DIM, ITALIC, UNDER, BLINK, INVERSE, HIDDEN, STRIKE] = [1, 2, 4, 8, 16, 32, 64, 128];
const SGR_ON = { 1: BOLD, 2: DIM, 3: ITALIC, 4: UNDER, 5: BLINK, 7: INVERSE, 8: HIDDEN, 9: STRIKE };
const SGR_OFF = { 21: BOLD, 22: BOLD | DIM, 23: ITALIC, 24: UNDER, 25: BLINK, 27: INVERSE, 28: HIDDEN, 29: STRIKE };
const LINES = [...'\u25c6\u2592\u2409\u240c\u240d\u240a\u00b0\u00b1\u2424\u240b\u2518\u2510\u250c\u2514\u253c\u23ba\u23bb\u2500\u23bc\u23bd\u251c\u2524\u2534\u252c\u2502\u2264\u2265\u03c0\u2260\u00a3\u00b7'];

function wide(c) {
  return c >= 0x1100 && (c <= 0x115f || c >= 0x2e80 && c <= 0xa4cf && c !== 0x303f || c >= 0xac00 && c <= 0xd7a3 ||
    c >= 0xf900 && c <= 0xfaff || c >= 0xfe30 && c <= 0xfe6f || c >= 0xff00 && c <= 0xff60 || c >= 0xffe0 && c <= 0xffe6 ||
    c >= 0x1f300 && c <= 0x1f64f || c >= 0x1f680 && c <= 0x1f6ff || c >= 0x1f900 && c <= 0x1f9ff || c >= 0x20000 && c <= 0x3fffd);
}
const combining = /^[\p{Mn}\p{Me}\u200b-\u200d\ufe0f]$/u;

class Terminal {
  // send(bytes) takes input, resized(rows, cols) is told the size.
  constructor(el, { send, resized, title, forget }) {
    Object.assign(this, { el, send, resized, title, forget });
    el.classList.add('term');
    el.innerHTML = '<div class="past"></div><div class="screen"><div class="cursor"></div><textarea aria-label="Terminal input" autocapitalize="off" autocomplete="off" autocorrect="off" spellcheck="false"></textarea></div>';
    [this.past, this.screen] = el.children;
    [this.cursor, this.keys] = this.screen.children;
    this.styles = [{ fg: -1, bg: -1, on: 0 }];
    this.known = new Map([['-1,-1,0', 0]]);
    this.decoder = new TextDecoder();
    this.encoder = new TextEncoder();
    this.rowsEls = [];
    this.reset();
    this.listen();
    new ResizeObserver(() => this.fit()).observe(el);
    this.fit();
  }

  reset() {
    this.rows = this.rows || 24;
    this.cols = this.cols || 80;
    this.main = this.blank();
    this.lines = this.main;
    this.alt = false;
    Object.assign(this, {
      x: 0, y: 0, style: 0, pen: { fg: -1, bg: -1, on: 0 }, top: 0, bottom: this.rows - 1, saved: null, mainSaved: null,
      wrap: true, origin: false, insert: false, visible: true, shape: 0, appCursor: false, appKeys: false, paste: false,
      mouse: 0, sgrMouse: false, focusEvents: false, charsets: ['B', 'B'], shift: 0, state: 'text', args: '', last: ' ', tabs: null,
    });
    this.dirty = new Set(this.lines.keys());
    this.draw();
  }

  line() { return { ch: Array(this.cols).fill(' '), st: Array(this.cols).fill(this.fill()) }; }
  blank() { return Array.from({ length: this.rows }, () => this.line()); }
  fill() { return this.pen && this.pen.bg !== -1 ? this.intern({ fg: -1, bg: this.pen.bg, on: 0 }) : 0; }
  intern(p) {
    const k = p.fg + ',' + p.bg + ',' + p.on;
    let i = this.known.get(k);
    if (i === undefined) {
      this.known.set(k, i = this.styles.length);
      this.styles.push({ ...p });
    }
    return i;
  }


  fit() {
    const probe = document.createElement('span');
    probe.textContent = 'M'.repeat(100);
    probe.className = 'probe';
    this.screen.append(probe);
    const r = probe.getBoundingClientRect();
    probe.remove();
    if (!r.width) return;
    this.cw = r.width / 100;
    this.chh = this.rowsEls[0] ? this.rowsEls[0].getBoundingClientRect().height : r.height;
    const s = getComputedStyle(this.el);
    const w = this.el.clientWidth - parseFloat(s.paddingLeft) - parseFloat(s.paddingRight);
    const h = this.el.clientHeight - parseFloat(s.paddingTop) - parseFloat(s.paddingBottom);
    this.resize(Math.max(2, Math.floor(h / this.chh)), Math.max(8, Math.floor(w / this.cw)));
  }

  resize(rows, cols) {
    if (rows === this.rows && cols === this.cols && this.rowsEls.length === rows) return;
    [this.rows, this.cols] = [rows, cols];
    for (const g of new Set([this.main, this.lines])) {
      for (const l of g) {
        while (l.ch.length < cols) { l.ch.push(' '); l.st.push(0); }
        l.ch.length = l.st.length = cols;
      }
      while (g.length < rows) g.push(this.line());
      while (g.length > rows) {
        // Lines below the cursor go first.
        if (g === this.lines && this.y < g.length - 1) g.pop();
        else {
          const l = g.shift();
          if (g === this.main) this.keep(l);
          if (g === this.lines) this.y = Math.max(0, this.y - 1);
        }
      }
    }
    this.top = 0;
    this.bottom = rows - 1;
    this.x = Math.min(this.x, cols - 1);
    this.y = Math.min(this.y, rows - 1);
    this.dirty = new Set(this.lines.keys());
    this.draw();
    this.resized(rows, cols);
  }


  draw() {
    if (this.pending) return;
    this.pending = true;
    requestAnimationFrame(() => {
      this.pending = false;
      this.paint();
    });
  }

  css(i) {
    const s = this.styles[i];
    if (s.css !== undefined) return s.css;
    const col = (c, bright) => typeof c === 'string' ? c : c === -1 ? null : PALETTE[bright && c < 8 ? c + 8 : c];
    let fg = col(s.fg, s.on & BOLD), bg = col(s.bg), out = '';
    if (s.on & INVERSE) [fg, bg] = [bg || 'var(--bg)', fg || 'var(--fg)'];
    if (s.on & HIDDEN) fg = 'transparent';
    if (fg) out += 'color:' + fg + ';';
    if (bg) out += 'background:' + bg + ';';
    if (s.on & BOLD) out += 'font-weight:700;';
    if (s.on & DIM) out += 'opacity:.65;';
    if (s.on & ITALIC) out += 'font-style:italic;';
    const d = [s.on & UNDER && 'underline', s.on & STRIKE && 'line-through'].filter(Boolean).join(' ');
    if (d) out += 'text-decoration:' + d + ';';
    return s.css = out;
  }

  render(l, el) {
    const out = [];
    let end = l.ch.length;
    while (end && l.ch[end - 1] === ' ' && l.st[end - 1] === 0) end--;
    for (let i = 0; i < end;) {
      const st = l.st[i];
      let text = '', j = i;
      // Characters from fallback fonts get a fixed width.
      const odd = c => c === '' || c.length > 1 || c.charCodeAt(0) > 0x17f;
      if (l.ch[i + 1] !== '' && !odd(l.ch[i])) {
        while (j < end && l.st[j] === st && !odd(l.ch[j]) && l.ch[j + 1] !== '') text += l.ch[j++];
      } else {
        text = l.ch[j++];
        const n = l.ch[j] === '' ? 2 : 1;
        if (n === 2) j++;
        const s = document.createElement('span');
        s.textContent = text;
        s.className = n === 2 ? 'w2' : 'w1';
        s.style.cssText = this.css(st);
        out.push(s);
        i = j;
        continue;
      }
      if (st === 0) out.push(text);
      else {
        const s = document.createElement('span');
        s.textContent = text;
        s.style.cssText = this.css(st);
        out.push(s);
      }
      i = j;
    }
    el.replaceChildren(...out);
    if (!out.length) el.append('\u200b');
  }

  paint() {
    const down = this.el.scrollHeight - this.el.scrollTop - this.el.clientHeight < 30;
    while (this.rowsEls.length < this.rows) {
      const d = document.createElement('div');
      d.className = 'row';
      this.screen.append(d);
      this.dirty.add(this.rowsEls.length);
      this.rowsEls.push(d);
    }
    while (this.rowsEls.length > this.rows) this.rowsEls.pop().remove();
    if (this.kept && this.kept.length) {
      const batch = this.kept.splice(0).slice(-3000), f = document.createDocumentFragment();
      for (const l of batch) {
        const d = document.createElement('div');
        d.className = 'row';
        this.render(l, d);
        f.append(d);
      }
      if (batch.length >= 3000) this.past.replaceChildren(f);
      else {
        this.past.append(f);
        while (this.past.childElementCount > 3000) this.past.firstChild.remove();
      }
    }
    this.past.hidden = this.alt;
    for (const y of this.dirty) if (this.rowsEls[y]) this.render(this.lines[y], this.rowsEls[y]);
    this.dirty.clear();
    const c = this.cursor.style;
    c.transform = `translate(${Math.min(this.x, this.cols - 1) * this.cw}px, ${this.y * 100}%)`;
    c.width = this.cw + 'px';
    this.cursor.hidden = !this.visible || this.dead;
    this.cursor.dataset.shape = this.shape > 4 ? 'bar' : this.shape > 2 ? 'under' : 'block';
    this.keys.style.top = this.y * (this.chh || 18) + 'px';
    if (down || this.alt) this.el.scrollTop = this.el.scrollHeight;
  }


  write(bytes) {
    this.text(this.decoder.decode(bytes, { stream: true }));
    this.draw();
  }

  text(s) {
    for (let i = 0; i < s.length; i++) {
      let c = s[i], n = s.charCodeAt(i);
      if (this.state !== 'text') {
        this.escape(c, n);
        continue;
      }
      if (n < 32 || n === 127) {
        this.control(n);
        continue;
      }
      if (n >= 0xd800 && n < 0xdc00 && i + 1 < s.length) {
        c = s.slice(i, i + 2);
        n = c.codePointAt(0);
        i++;
      }
      this.put(c, n);
    }
  }

  put(c, n) {
    if (n > 0x2ff && combining.test(c)) {
      const l = this.lines[this.y], x = Math.max(0, this.x - 1);
      l.ch[l.ch[x] === '' ? x - 1 : x] += c;
      this.dirty.add(this.y);
      return;
    }
    if (this.charsets[this.shift] === '0' && n >= 0x60 && n < 0x7f) c = LINES[n - 0x60];
    const w = n > 0x10ff && wide(n) ? 2 : 1;
    if (this.x + w > this.cols) {
      if (this.wrap) {
        this.x = 0;
        this.feed();
      } else this.x = this.cols - w;
    }
    const l = this.lines[this.y];
    if (this.insert) {
      l.ch.splice(this.x, 0, ...Array(w).fill(' '));
      l.st.splice(this.x, 0, ...Array(w).fill(0));
      l.ch.length = l.st.length = this.cols;
    }
    // Drop halves of overwritten wide characters.
    if (l.ch[this.x] === '' && this.x) l.ch[this.x - 1] = ' ';
    if (l.ch[this.x + w] === '') l.ch[this.x + w] = ' ';
    l.ch[this.x] = c;
    l.st[this.x] = this.style;
    if (w === 2) {
      l.ch[this.x + 1] = '';
      l.st[this.x + 1] = this.style;
    }
    this.x += w;
    this.last = c;
    this.dirty.add(this.y);
  }

  control(n) {
    if (n === 13) this.x = 0;
    else if (n === 10 || n === 11 || n === 12) this.feed();
    else if (n === 8) this.x = Math.max(0, Math.min(this.x, this.cols - 1) - 1);
    else if (n === 9) this.tab(1);
    else if (n === 27) { this.state = 'esc'; this.args = ''; }
    else if (n === 14 || n === 15) this.shift = 15 - n;
    else if (n === 7) this.bell();
  }
  bell() {
    this.el.classList.add('bell');
    setTimeout(() => this.el.classList.remove('bell'), 120);
  }
  stops() { return this.tabs || (this.tabs = new Set(Array.from({ length: 128 }, (_, i) => 8 * i))); }
  tab(n) {
    const t = this.stops();
    for (; n > 0; n--) do this.x++; while (this.x < this.cols - 1 && !t.has(this.x));
    for (; n < 0; n++) do this.x--; while (this.x > 0 && !t.has(this.x));
    this.x = Math.max(0, Math.min(this.cols - 1, this.x));
  }

  keep(l) {
    const k = this.kept || (this.kept = []);
    k.push(l);
    if (k.length > 6000) k.splice(0, k.length - 3000);
  }
  feed() {
    if (this.y === this.bottom) this.scroll(1);
    else if (this.y < this.rows - 1) this.y++;
  }
  scroll(n, top = this.top, bottom = this.bottom) {
    const h = bottom - top + 1, k = Math.min(Math.abs(n), h);
    for (let i = 0; i < k; i++) {
      if (n > 0) {
        const [l] = this.lines.splice(top, 1);
        if (top === 0 && !this.alt) this.keep(l);
        this.lines.splice(bottom, 0, this.line());
      } else {
        this.lines.splice(bottom, 1);
        this.lines.splice(top, 0, this.line());
      }
    }
    for (let y = top; y <= bottom; y++) this.dirty.add(y);
  }

  erase(y, a, b) {
    const l = this.lines[y], f = this.fill();
    for (let x = Math.max(0, a); x < Math.min(b, this.cols); x++) {
      l.ch[x] = ' ';
      l.st[x] = f;
    }
    this.dirty.add(y);
  }

  escape(c, n) {
    if (n === 27 && this.state !== 'osc' && this.state !== 'skip') {
      this.state = 'esc';
      this.args = '';
      return;
    }
    const s = this.state;
    if (s === 'esc') {
      this.state = 'text';
      if (c === '[') this.state = 'csi';
      else if (c === ']') this.state = 'osc';
      else if ('PX^_'.includes(c)) this.state = 'skip';
      else if ('()*+#% '.includes(c)) { this.state = 'one'; this.args = c; }
      else if (c === '7') this.save();
      else if (c === '8') this.restore();
      else if (c === 'D') this.feed();
      else if (c === 'E') { this.x = 0; this.feed(); }
      else if (c === 'M') { if (this.y === this.top) this.scroll(-1); else if (this.y) this.y--; }
      else if (c === 'H') this.stops().add(this.x);
      else if (c === 'c') { this.reset(); }
      else if (c === '=') this.appKeys = true;
      else if (c === '>') this.appKeys = false;
    } else if (s === 'one') {
      this.state = 'text';
      if (this.args === '(') this.charsets[0] = c;
      else if (this.args === ')') this.charsets[1] = c;
      else if (this.args === '#' && c === '8') this.lines.forEach((l, y) => { l.ch.fill('E'); this.dirty.add(y); });
    } else if (s === 'csi') {
      if (n < 32) return this.control(n);
      if (n < 0x40) { this.args += c; return; }
      this.state = 'text';
      this.csi(c, this.args);
    } else {
      // Strings end with BEL or ESC \.
      if (n === 7 || c === '\\' && this.args.endsWith('\x1b')) {
        this.state = 'text';
        if (s === 'osc') this.osc(this.args.replace(/\x1b$/, ''));
      } else if (this.args.length < 100000) this.args += c;
    }
  }

  osc(a) {
    const [, n, v] = /^(\d+);?([^]*)$/.exec(a) || [];
    if (n === '0' || n === '2') this.title && this.title(v);
    else if (n === '7770' && v === 'forget') this.forget && this.forget();
    else if ((n === '10' || n === '11') && v === '?') {
      const c = getComputedStyle(this.el)[n === '10' ? 'color' : 'backgroundColor'].match(/\d+/g).slice(0, 3).map(x => (+x * 257).toString(16).padStart(4, '0'));
      this.reply(`\x1b]${n};rgb:${c.join('/')}\x1b\\`);
    }
  }

  reply(s) { this.send(this.encoder.encode(s)); }
  save() { this.saved = { x: this.x, y: this.y, pen: { ...this.pen }, style: this.style, charsets: [...this.charsets], shift: this.shift, origin: this.origin }; }
  restore() {
    const s = this.saved || { x: 0, y: 0, pen: { fg: -1, bg: -1, on: 0 }, style: 0, charsets: ['B', 'B'], shift: 0, origin: false };
    Object.assign(this, { ...s, pen: { ...s.pen }, charsets: [...s.charsets] });
    this.x = Math.min(this.x, this.cols - 1);
    this.y = Math.min(this.y, this.rows - 1);
  }

  csi(c, raw) {
    const mark = /^[?>=!]/.test(raw) ? raw[0] : '';
    if (c === 'm' && !mark) return this.sgr(raw);
    const tail = /[ "$'*]$/.test(raw) ? raw.slice(-1) : '';
    const p = raw.replace(/[?>=! "$'*]/g, '').split(';').map(x => x === '' ? 0 : parseInt(x));
    const n = Math.max(1, p[0]), at = i => p[i] || 1;
    if (mark === '?' && (c === 'h' || c === 'l')) return p.forEach(m => this.mode(m, c === 'h'));
    if (mark === '>' && c === 'c') return this.reply('\x1b[>0;276;0c');
    if (tail === ' ' && c === 'q') { this.shape = p[0]; return; }
    if (tail === '!' || mark === '!') { if (c === 'p') this.soft(); return; }
    if (mark === '?' && c === 'J' || mark === '?' && c === 'K') { /* like the plain ones */ } else if (mark || tail) return;
    const row = v => this.origin ? Math.min(this.bottom, this.top + v - 1) : Math.min(this.rows, v) - 1;
    const X = this.cols - 1, inside = this.y >= this.top && this.y <= this.bottom;
    this.x = Math.min(this.x, c === 'n' || c === 'c' ? this.cols : X);
    switch (c) {
      case 'A': this.y = Math.max(inside ? this.top : 0, this.y - n); break;
      case 'B': case 'e': this.y = Math.min(inside ? this.bottom : this.rows - 1, this.y + n); break;
      case 'C': case 'a': this.x = Math.min(X, this.x + n); break;
      case 'D': this.x = Math.max(0, this.x - n); break;
      case 'E': this.y = Math.min(inside ? this.bottom : this.rows - 1, this.y + n); this.x = 0; break;
      case 'F': this.y = Math.max(inside ? this.top : 0, this.y - n); this.x = 0; break;
      case 'G': case '`': this.x = Math.min(X, n - 1); break;
      case 'H': case 'f': this.y = row(at(0)); this.x = Math.min(X, at(1) - 1); break;
      case 'd': this.y = row(n); break;
      case 'I': this.tab(n); break;
      case 'Z': this.tab(-n); break;
      case 'J':
        if (p[0] === 0) { this.erase(this.y, this.x, this.cols); for (let y = this.y + 1; y < this.rows; y++) this.erase(y, 0, this.cols); }
        else if (p[0] === 1) { this.erase(this.y, 0, this.x + 1); for (let y = 0; y < this.y; y++) this.erase(y, 0, this.cols); }
        else if (p[0] === 2) for (let y = 0; y < this.rows; y++) this.erase(y, 0, this.cols);
        else if (p[0] === 3) { this.kept = []; this.past.replaceChildren(); }
        break;
      case 'K': this.erase(this.y, p[0] ? 0 : this.x, p[0] === 1 ? this.x + 1 : this.cols); break;
      case 'X': this.erase(this.y, this.x, this.x + n); break;
      case 'L': if (inside) { this.scroll(-n, this.y); this.x = 0; } break;
      case 'M': if (inside) {
        const top = this.y;
        for (let i = 0; i < Math.min(n, this.bottom - top + 1); i++) { this.lines.splice(top, 1); this.lines.splice(this.bottom, 0, this.line()); }
        for (let y = top; y <= this.bottom; y++) this.dirty.add(y);
        this.x = 0;
      } break;
      case 'P': case '@': {
        const l = this.lines[this.y], k = Math.min(n, this.cols - this.x), f = this.fill();
        const [ch, st] = [Array(k).fill(' '), Array(k).fill(f)];
        if (c === 'P') {
          l.ch.splice(this.x, k); l.st.splice(this.x, k);
          l.ch.push(...ch); l.st.push(...st);
        } else {
          l.ch.splice(this.x, 0, ...ch); l.st.splice(this.x, 0, ...st);
          l.ch.length = l.st.length = this.cols;
        }
        this.dirty.add(this.y);
        break;
      }
      case 'S': this.scroll(n); break;
      case 'T': this.scroll(-n); break;
      case 'b': for (let i = 0; i < Math.min(n, 10000); i++) this.put(this.last, this.last.codePointAt(0)); break;
      case 'r': {
        const [a, b] = [at(0) - 1, (p[1] || this.rows) - 1];
        if (a < b && b < this.rows) { this.top = a; this.bottom = b; this.x = 0; this.y = this.origin ? a : 0; }
        break;
      }
      case 's': this.save(); break;
      case 'u': this.restore(); break;
      case 'g': if (p[0] === 3) this.tabs = new Set(); else this.stops().delete(this.x); break;
      case 'h': case 'l': if (p.includes(4)) this.insert = c === 'h'; break;
      case 'n': if (p[0] === 6) this.reply(`\x1b[${this.y + 1 - (this.origin ? this.top : 0)};${Math.min(this.x, X) + 1}R`); else if (p[0] === 5) this.reply('\x1b[0n'); break;
      case 'c': this.reply('\x1b[?62;22c'); break;
      case 't': if (p[0] === 18) this.reply(`\x1b[8;${this.rows};${this.cols}t`); break;
    }
  }
  soft() {
    Object.assign(this, { insert: false, origin: false, wrap: true, visible: true, appCursor: false, appKeys: false, top: 0, bottom: this.rows - 1, charsets: ['B', 'B'], shift: 0, saved: null, pen: { fg: -1, bg: -1, on: 0 }, style: 0 });
  }

  mode(m, on) {
    if (m === 1) this.appCursor = on;
    else if (m === 6) { this.origin = on; this.x = 0; this.y = on ? this.top : 0; }
    else if (m === 7) this.wrap = on;
    else if (m === 25) this.visible = on;
    else if (m === 2004) this.paste = on;
    else if (m === 1004) this.focusEvents = on;
    else if (m === 1006) this.sgrMouse = on;
    else if (m === 9 || m >= 1000 && m <= 1003) { this.mouse = on ? m : 0; this.el.classList.toggle('mouse', on); }
    else if (m === 1048) on ? this.save() : this.restore();
    else if (m === 47 || m === 1047 || m === 1049) {
      if (on === this.alt) return;
      if (on) {
        if (m === 1049) this.save();
        this.mainSaved = this.saved;
        this.alt = true;
        this.lines = this.blank();
      } else {
        this.alt = false;
        this.lines = this.main;
        this.saved = this.mainSaved;
        if (m === 1049) this.restore();
      }
      this.dirty = new Set(this.lines.keys());
    }
  }

  sgr(raw) {
    const p = raw === '' ? [0] : raw.split(/[;:]/).map(x => x === '' ? 0 : +x), s = this.pen;
    // Colon subparameters, as in 4:3 for curly underlines.
    if (/^4:/.test(raw)) { s.on = p[1] ? s.on | UNDER : s.on & ~UNDER; this.style = this.intern(s); return; }
    for (let i = 0; i < p.length; i++) {
      const v = p[i];
      if (v === 0) Object.assign(s, { fg: -1, bg: -1, on: 0 });
      else if (SGR_ON[v]) s.on |= SGR_ON[v];
      else if (SGR_OFF[v]) s.on &= ~SGR_OFF[v];
      else if (v >= 30 && v < 38) s.fg = v - 30;
      else if (v >= 40 && v < 48) s.bg = v - 40;
      else if (v >= 90 && v < 98) s.fg = v - 82;
      else if (v >= 100 && v < 108) s.bg = v - 92;
      else if (v === 39) s.fg = -1;
      else if (v === 49) s.bg = -1;
      else if (v === 38 || v === 48) {
        let c = null;
        if (p[i + 1] === 5) { c = p[i + 2] & 255; i += 2; }
        else if (p[i + 1] === 2) { c = `rgb(${p[i + 2] | 0} ${p[i + 3] | 0} ${p[i + 4] | 0})`; i += 4; }
        if (c !== null) s[v === 38 ? 'fg' : 'bg'] = c;
      }
    }
    this.style = this.intern(s);
  }


  listen() {
    const { el, keys } = this, type = s => { this.el.scrollTop = this.el.scrollHeight; this.reply(s); };
    this.type = type;
    el.addEventListener('mouseup', () => { if (getSelection().isCollapsed) keys.focus({ preventScroll: true }); });
    keys.addEventListener('keydown', e => {
      if (e.isComposing) return;
      const s = this.key(e);
      if (s === null) return;
      e.preventDefault();
      type(s);
    });
    // Text input that isn't a key: input methods, dead keys, touch keyboards.
    keys.addEventListener('input', e => {
      if (e.isComposing) return;
      const v = keys.value;
      keys.value = '';
      if (v) type(v.replace(/\n/g, '\r'));
    });
    keys.addEventListener('compositionend', () => { const v = keys.value; keys.value = ''; if (v) type(v); });
    keys.addEventListener('paste', e => {
      e.preventDefault();
      this.pasteText(e.clipboardData.getData('text'));
    });
    keys.addEventListener('focus', () => { el.classList.add('focus'); if (this.focusEvents) this.reply('\x1b[I'); });
    keys.addEventListener('blur', () => { el.classList.remove('focus'); if (this.focusEvents) this.reply('\x1b[O'); });
    let held = -1;
    const report = (e, b, up) => {
      const r = this.screen.getBoundingClientRect();
      const x = Math.min(this.cols, Math.max(1, Math.ceil((e.clientX - r.left) / this.cw))), y = Math.min(this.rows, Math.max(1, Math.ceil((e.clientY - r.top) / this.chh)));
      b += (e.shiftKey ? 4 : 0) + (e.altKey ? 8 : 0) + (e.ctrlKey ? 16 : 0);
      if (this.sgrMouse) this.reply(`\x1b[<${b};${x};${y}${up ? 'm' : 'M'}`);
      else if (x < 224 && y < 224) this.send(new Uint8Array([27, 91, 77, 32 + (up ? 3 : b), 32 + x, 32 + y]));
    };
    el.addEventListener('mousedown', e => { if (this.mouse && !e.shiftKey) { e.preventDefault(); keys.focus({ preventScroll: true }); report(e, held = e.button); } });
    el.addEventListener('mouseup', e => { if (this.mouse && held >= 0) { report(e, held, true); held = -1; } });
    el.addEventListener('mousemove', e => { if (this.mouse >= 1002 && (held >= 0 || this.mouse === 1003)) report(e, 32 + (held < 0 ? 3 : held)); });
    el.addEventListener('wheel', e => {
      if (!this.alt) return;
      e.preventDefault();
      if (this.mouse) report(e, e.deltaY < 0 ? 64 : 65);
      else this.reply((e.deltaY < 0 ? '\x1b' + (this.appCursor ? 'OA' : '[A') : '\x1b' + (this.appCursor ? 'OB' : '[B')).repeat(3));
    }, { passive: false });
  }

  pasteText(s) {
    s = s.replace(/\r?\n/g, '\r');
    this.type(this.paste ? '\x1b[200~' + s.replace(/\x1b/g, '') + '\x1b[201~' : s);
  }

  key(e) {
    const { key, ctrlKey: ctrl, altKey: alt, shiftKey: shift, metaKey: meta } = e;
    if (meta) return null;
    if (ctrl && shift && /^[cv]$/i.test(key)) {
      if (/c/i.test(key)) { e.preventDefault(); document.execCommand('copy'); }
      return null;
    }
    if (ctrl && key === 'c' && !getSelection().isCollapsed) return null;
    const mod = 1 + (shift ? 1 : 0) + (alt ? 2 : 0) + (ctrl ? 4 : 0);
    const arrows = { ArrowUp: 'A', ArrowDown: 'B', ArrowRight: 'C', ArrowLeft: 'D', Home: 'H', End: 'F' };
    if (arrows[key]) return mod > 1 ? `\x1b[1;${mod}${arrows[key]}` : '\x1b' + (this.appCursor ? 'O' : '[') + arrows[key];
    const tilde = { Insert: 2, Delete: 3, PageUp: 5, PageDown: 6, F5: 15, F6: 17, F7: 18, F8: 19, F9: 20, F10: 21, F11: 23, F12: 24 };
    if (shift && !this.alt && (key === 'PageUp' || key === 'PageDown')) {
      this.el.scrollBy(0, (key === 'PageUp' ? -1 : 1) * this.el.clientHeight * 0.9);
      e.preventDefault();
      return null;
    }
    if (tilde[key]) return `\x1b[${tilde[key]}${mod > 1 ? ';' + mod : ''}~`;
    const f = { F1: 'P', F2: 'Q', F3: 'R', F4: 'S' };
    if (f[key]) return mod > 1 ? `\x1b[1;${mod}${f[key]}` : '\x1bO' + f[key];
    const pre = alt ? '\x1b' : '';
    if (key === 'Enter') return pre + '\r';
    if (key === 'Backspace') return pre + (ctrl ? '\x08' : '\x7f');
    if (key === 'Tab') return shift ? '\x1b[Z' : '\t';
    if (key === 'Escape') return '\x1b';
    if (key.length !== 1) return null;
    if (e.getModifierState('AltGraph')) return key;
    if (ctrl) {
      const c = key.toUpperCase().charCodeAt(0);
      if (key === ' ' || key === '2') return pre + '\0';
      if (key === '/') return pre + '\x1f';
      if (c >= 64 && c < 96) return pre + String.fromCharCode(c - 64);
      return null;
    }
    return pre + key;
  }
}
