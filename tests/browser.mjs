// Opens a page in headless Chromium, types, and prints what the terminal shows.
//   CHROME=... node browser.mjs PAGE [--shot FILE] [--size WxH] [--wait TEXT] [--type TEXT]
//     [--file PATH,...] [--downloads DIR] [--js CODE] [--sleep MS] [--text x]
//     [--drag X,Y[,X,Y]]...
// Steps run in order; a text may take PATIENCE seconds to appear. In TEXT, \r \e \x03 and so on are understood.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const [page, ...steps] = process.argv.slice(2);
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'browser-'));
const chrome = spawn(process.env.CHROME, ['--headless', '--no-sandbox', '--disable-gpu', '--remote-debugging-port=0', '--user-data-dir=' + dir, 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] });
const url = await new Promise(r => { let s = ''; chrome.stderr.on('data', d => { s += d; const m = /ws:\/\/\S+/.exec(s); if (m) r(m[0]); }); });
const port = new URL(url).port;
const target = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find(t => t.type === 'page');
const ws = new WebSocket(target.webSocketDebuggerUrl);
await new Promise(r => { ws.onopen = r; });
let n = 0, onload = () => {};
const open = new Map();
ws.onmessage = e => {
  const m = JSON.parse(e.data);
  if (m.id) open.get(m.id)(m);
  else if (m.method === 'Page.loadEventFired' || m.method === 'Page.frameStoppedLoading') onload();
  else if (m.method === 'Runtime.exceptionThrown') console.log('EXCEPTION', m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text);
  else if (m.method === 'Runtime.consoleAPICalled') console.log('console:', ...m.params.args.map(a => a.value ?? a.description));
};
const cdp = (method, params = {}) => new Promise(r => { open.set(++n, m => { if (m.error) console.log(method, m.error.message); r(m.result); }); ws.send(JSON.stringify({ id: n, method, params })); });
const js = async s => (await cdp('Runtime.evaluate', { expression: s, awaitPromise: true, returnByValue: true })).result?.value;
const text = () => js(`[...document.querySelectorAll('.past .row, .screen .row')].map(r => r.textContent.replace(/\\u200b/g, '').trimEnd()).join('\\n').trimEnd()`);
const sleep = t => new Promise(r => setTimeout(r, t));
const plain = s => s.replace(/\\(r|n|t|e|x[0-9a-f]{2})/g, (_, c) => ({ r: '\r', n: '\n', t: '\t', e: '\x1b' })[c] || String.fromCharCode(parseInt(c.slice(1), 16)));

let status = 0;
await cdp('Runtime.enable');
await cdp('Page.enable');
const t0 = Date.now();
const go = async () => { const loaded = new Promise(r => { onload = r; }); await cdp('Page.navigate', { url: /^\w+:/.test(page) ? page : 'file://' + path.resolve(page) }); await loaded; };
let gone = false;
for (let i = 0; i < steps.length; i += 2) {
  const [k, v] = [steps[i], steps[i + 1]];
  if (k === '--size') {
    const [width, height] = v.split('x').map(Number);
    await cdp('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false });
    continue;
  }
  if (!gone) { await go(); gone = true; }
  if (k === '--wait') {
    const end = Date.now() + 1000 * (process.env.PATIENCE || 12);
    let s = '';
    while (Date.now() < end && !(s = await text() || '').includes(v)) await sleep(50);
    console.log(s.includes(v) ? `[${((Date.now() - t0) / 1000).toFixed(2)} s] ${v}` : (status = 1, `NOT SEEN: ${v}\n${s}`));
    if (status) break;
  } else if (k === '--type') {
    for (const c of plain(v)) {
      const code = c.charCodeAt(0), named = { '\r': 'Enter', '\t': 'Tab', '\x1b': 'Escape', '\x7f': 'Backspace' }[c];
      const key = named || (code < 32 ? String.fromCharCode(code + 96) : c);
      await cdp('Input.dispatchKeyEvent', { type: 'keyDown', key, modifiers: !named && code < 32 ? 2 : 0, text: named || code < 32 ? undefined : c });
      await cdp('Input.dispatchKeyEvent', { type: 'keyUp', key });
    }
  } else if (k === '--drag') {
    const [x, y, u = x, w = y] = v.split(',').map(Number), at = (type, x, y) => cdp('Input.dispatchMouseEvent', { type, x, y, button: 'left', clickCount: 1 });
    await at('mouseMoved', x, y);
    await at('mousePressed', x, y);
    for (let i = 1; i <= 10; i++) { await at('mouseMoved', x + (u - x) * i / 10, y + (w - y) * i / 10); await sleep(15); }
    await at('mouseReleased', u, w);
  } else if (k === '--sleep') await sleep(+v);
  else if (k === '--js') console.log(await js(v));
  else if (k === '--shot') {
    await sleep(150);
    fs.writeFileSync(v, Buffer.from((await cdp('Page.captureScreenshot', { format: 'png' })).data, 'base64'));
  } else if (k === '--file') {
    const { root } = await cdp('DOM.getDocument');
    const { nodeId } = await cdp('DOM.querySelector', { nodeId: root.nodeId, selector: 'input[type=file]' });
    await cdp('DOM.setFileInputFiles', { nodeId, files: v.split(',').map(f => path.resolve(f)) });
  } else if (k === '--downloads') await cdp('Browser.setDownloadBehavior', { behavior: 'allow', downloadPath: path.resolve(v) });
  else if (k === '--text') console.log(await text());
}
ws.close();
chrome.kill();
await new Promise(r => chrome.once('exit', r));
fs.rmSync(dir, { recursive: true, force: true });
process.exit(status);
