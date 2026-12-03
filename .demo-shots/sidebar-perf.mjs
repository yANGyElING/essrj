// Perf probe: cost of one width write (style recalc + layout forced), by implementation variant.
// Measures main-thread work per frame — the number that decides whether 120/144 Hz is reachable.
import { spawn } from 'node:child_process';
import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const PORT = 9336;
const profile = mkdtempSync(join(tmpdir(), 'sb-perf-'));
const chrome = spawn('D:/Apps/Scoop/shims/chrome.exe', [
  '--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--window-size=1400,900', '--hide-scrollbars', '--force-device-scale-factor=1',
  '--no-first-run', '--no-default-browser-check',
  'file:///D:/Personal/vibe-coding/essrj/demo-sidebar-current.html',
], { stdio: 'ignore' });
const sleep = ms => new Promise(r => setTimeout(r, ms));
let url;
for (let i = 0; i < 100 && !url; i++) {
  try { url = (await (await fetch(`http://127.0.0.1:${PORT}/json/list`)).json()).find(t => t.type === 'page' && t.url.startsWith('file://'))?.webSocketDebuggerUrl; } catch {}
  if (!url) await sleep(150);
}
const ws = new WebSocket(url);
await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });
let seq = 0; const pending = new Map();
ws.onmessage = ev => { const m = JSON.parse(ev.data); const p = m.id && pending.get(m.id); if (p) { pending.delete(m.id); m.error ? p.reject(new Error(JSON.stringify(m.error))) : p.resolve(m.result); } };
const send = (method, params = {}) => new Promise((resolve, reject) => { const id = ++seq; pending.set(id, { resolve, reject }); ws.send(JSON.stringify({ id, method, params })); });
const js = async expression => (await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true })).result.value;

await send('Page.enable');
await send('Performance.enable');
await sleep(600);

console.log('nodes:', await js(`document.getElementsByTagName('*').length`));
console.log('sidebar subtree:', await js(`document.querySelector('.sidebar').getElementsByTagName('*').length`));
console.log('stylesheets/rules:', await js(`[...document.styleSheets].reduce((n,s)=>n+(s.cssRules?.length||0),0)`));

// Each variant receives a fractional width and must apply it to the layout.
await js(`
  window.__v = {
    current: w => { document.documentElement.style.setProperty('--width', w + 'px');
                    const s = Math.round(w); $('#width').value = s; $('#width-value').textContent = s + ' px';
                    $('#resize').setAttribute('aria-valuenow', s); },
    onApp:   w => { document.querySelector('.app').style.setProperty('--width', w + 'px');
                    const s = Math.round(w); $('#width').value = s; $('#width-value').textContent = s + ' px';
                    $('#resize').setAttribute('aria-valuenow', s); },
    direct:  w => { const el = document.querySelector('.sidebar'); el.style.width = w + 'px';
                    const s = Math.round(w); $('#width').value = s; $('#width-value').textContent = s + ' px';
                    $('#resize').setAttribute('aria-valuenow', s); },
    quiet:   w => { document.querySelector('.sidebar').style.width = w + 'px'; },
  };
  window.__bench = (name, n) => {
    const apply = window.__v[name], el = document.querySelector('.sidebar');
    for (let i = 0; i < 20; i++) { apply(300 + (i % 40)); document.body.offsetWidth; }   // warm up
    const times = [];
    for (let i = 0; i < n; i++) {
      const w = 300 + (i % 40) + 0.37;                    // sweep the damping band, always a new value
      const t0 = performance.now();
      apply(w);
      document.body.offsetWidth;                          // force style + layout, as a frame would
      times.push(performance.now() - t0);
    }
    times.sort((a, b) => a - b);
    const at = p => times[Math.min(times.length - 1, Math.floor(p * times.length))];
    return { p50: +at(0.5).toFixed(3), p95: +at(0.95).toFixed(3), max: +times[times.length - 1].toFixed(3), mean: +(times.reduce((a, b) => a + b, 0) / times.length).toFixed(3) };
  };
  1`);

const metrics = async () => Object.fromEntries((await send('Performance.getMetrics')).metrics.map(m => [m.name, m.value]));

async function bench(name, label, iterations = 300) {
  const a = await metrics();
  const stats = await js(`window.__bench(${JSON.stringify(name)}, ${iterations})`);
  const b = await metrics();
  const per = k => ((b[k] - a[k]) / iterations);
  console.log(`${label.padEnd(34)} p50=${String(stats.p50).padStart(6)}ms  p95=${String(stats.p95).padStart(6)}ms  max=${String(stats.max).padStart(6)}ms  ·  recalc ${(per('RecalcStyleCount')).toFixed(2)} el/write, style ${(per('RecalcStyleDuration') * 1000).toFixed(0)}µs, layout ${(per('LayoutDuration') * 1000).toFixed(0)}µs, layouts/write ${per('LayoutCount').toFixed(2)}`);
  return stats;
}

// Interleaved rounds: per-variant medians collected round-robin so drift/thermal noise hits all variants equally.
async function interleaved(names, rounds = 5) {
  const collected = Object.fromEntries(names.map(n => [n, []]));
  for (let r = 0; r < rounds; r++)
    for (const n of Object.keys(collected)) collected[n].push(await js(`window.__bench(${JSON.stringify(n)}, 250)`));
  const med = xs => { const s = [...xs].sort((a, b) => a - b); return s[Math.floor(s.length / 2)]; };
  console.log('\nvariant                            p50 (median of 5 rounds)   p95     max');
  for (const [n, runs] of Object.entries(collected)) {
    const p50 = med(runs.map(r => r.p50)), p95 = med(runs.map(r => r.p95)), max = med(runs.map(r => r.max));
    console.log(`${n.padEnd(34)} ${String(p50).padStart(6)}ms                  ${String(p95).padStart(6)}ms ${String(max).padStart(6)}ms   [${runs.map(r => r.p50).join(' ')}]`);
  }
}

console.log('\n— CPU 1×, interleaved —');
await interleaved(['current', 'onApp', 'direct', 'quiet']);

console.log('\n— single pass, per-metric —');
await bench('current', 'current: --width on :root + 3 readouts');
await bench('direct', 'inline sidebar width + 3 readouts');
await bench('quiet', 'inline sidebar width only');

await send('Emulation.setCPUThrottlingRate', { rate: 4 });
console.log('\n— CPU 4× (slower laptop), interleaved —');
await interleaved(['current', 'quiet']);
await send('Emulation.setCPUThrottlingRate', { rate: 1 });

// Whole-frame cost including the workbench repaint: drive a real rAF loop and time each frame.
await js(`
  window.__frameRun = (name, frames) => new Promise(resolve => {
    const apply = window.__v[name], out = [];
    let i = 0, last = 0;
    document.querySelector('.sidebar').classList.add('dragging');
    const tick = now => {
      if (last) out.push(now - last);
      last = now;
      apply(300 + 0.4 * i);
      if (++i < frames) requestAnimationFrame(tick);
      else { out.sort((a, b) => a - b); const at = p => out[Math.min(out.length - 1, Math.floor(p * out.length))];
             resolve({ p50: +at(0.5).toFixed(2), p95: +at(0.95).toFixed(2), max: +out[out.length - 1].toFixed(2) }); }
    };
    requestAnimationFrame(tick);
  });
  1`);
for (const [name, label] of [['current', 'current'], ['quiet', 'inline width only']]) {
  const r = await js(`window.__frameRun(${JSON.stringify(name)}, 120)`);
  console.log(`\nframe pacing ${label}: p50=${r.p50}ms p95=${r.p95}ms max=${r.max}ms (headless paces at 60Hz; the gap is idle headroom)`);
}

ws.close(); chrome.kill();
