// A page around one program.

(async () => {
  // Remove what the browser rendered of the binary parts.
  for (const n of [...document.body.childNodes]) if (n.nodeType !== 1) n.remove();
  const config = JSON.parse($('config').textContent);

  // `page.html#-c "print(6 * 7)"` passes arguments.
  const args = () => { try { return words(decodeURIComponent(location.hash.slice(1))); } catch { return []; } };

  const s = shell({ title: config.title, options: () => ({ args: args(), stdin: config.stdin }) });

  let timer;
  dropped(l => {
    l.forEach(s.put);
    const n = $('note') || document.body.appendChild(Object.assign(document.createElement('div'), { id: 'note', role: 'status' }));
    n.textContent = `Added ${l.map(f => f.name).join(', ')}`;
    n.hidden = false;
    clearTimeout(timer);
    timer = setTimeout(() => { n.hidden = true; }, 4000);
  });
  try {
    if (typeof WebAssembly !== 'object' || typeof DecompressionStream !== 'function') throw new Error('this browser is too old');
    const { parts, translator, small, fetch, keep, build, far, apart, runs } = config;
    if (location.protocol === 'file:' && (far || []).length + (apart || []).length) throw new Error('it needs a web server, for example python3 -m http.server');
    s.start({ start: { parts, translator, small, fetch, keep, build, far, apart, runs, base: location.href.replace(/#.*/, '') }, bytes: await load(config) });
  } catch (e) {
    s.heard({ failed: e.message });
  }
})();
