// Browser-level drag test: CDP input while rAF records callback cadence, not physical presentation.
import { spawn } from 'node:child_process';
import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const PORT = 9337;
const profile = mkdtempSync(join(tmpdir(), 'sb-drag-'));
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
const js = async expression => { const r = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.text + ' ' + (r.exceptionDetails.exception?.description || '')); return r.result.value; };
const mouse = (type, x, y, buttons) => send('Input.dispatchMouseEvent', { type, x, y, button: 'left', buttons, clickCount: 1, pointerType: 'mouse' });

await send('Page.enable');
await send('Performance.enable');
const metrics = async () => Object.fromEntries((await send('Performance.getMetrics')).metrics.map(m => [m.name, m.value]));
await sleep(600);
await js(`new Promise(r=>{let i=5;const f=()=>--i<=0?r(1):requestAnimationFrame(f);requestAnimationFrame(f)})`);

await js(`
  window.__startFrames = () => {
    const deltas = [], long = [];
    const obs = new PerformanceObserver(l => long.push(...l.getEntries().map(e => e.duration)));
    try { obs.observe({ entryTypes: ['longtask'] }); } catch {}
    let last, frame;
    const tick = now => {
      if (last !== undefined) deltas.push(now - last);
      last = now;
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    window.__stopFrames = () => {
      cancelAnimationFrame(frame);
      long.push(...obs.takeRecords().map(e => e.duration));
      obs.disconnect();
      deltas.sort((a, b) => a - b);
      const at = p => deltas[Math.min(deltas.length - 1, Math.floor(p * deltas.length))];
      return { frames: deltas.length, p50: +at(.5).toFixed(2), p95: +at(.95).toFixed(2), max: +deltas[deltas.length - 1].toFixed(2),
               over10: deltas.filter(d => d > 10).length, over17: deltas.filter(d => d > 17).length, longTasks: long };
    };
  };
  window.__rewrites = 0;
  const origPaint = paintWidth;
  paintWidth = function(w){ window.__rewrites++; return origPaint(w); };
  1`);

async function dragRun(label, throttle) {
  if (throttle) await send('Emulation.setCPUThrottlingRate', { rate: throttle });
  await js(`setWidth(260); window.__rewrites = 0`);
  await js(`new Promise(r=>{let i=2;const f=()=>--i<=0?r(1):requestAnimationFrame(f);requestAnimationFrame(f)})`);
  const h = await js(`(()=>{const r=document.getElementById('resize').getBoundingClientRect();return{x:r.x+r.width/2,y:r.y+r.height/2}})()`);
  const hit = await js(`document.elementFromPoint(${h.x}, ${h.y})?.id`);
  const baseline = await js(`({root:getComputedStyle(document.documentElement).getPropertyValue('--width').trim(),inline:document.querySelector('.sidebar').style.width})`);
  if (hit !== 'resize') throw new Error(`Drag missed handle: ${hit}`);
  await mouse('mousePressed', h.x, h.y, 1);
  const m0 = await metrics();
  if (baseline.root !== '') throw new Error(`Page still writes --width: ${baseline.root}`);
  if (baseline.inline !== '260px') throw new Error(`Page width setup wrong: ${baseline.inline}`);
  await js('window.__startFrames()');
  // Sweep from raw 270 through 320 to 370 and back repeatedly.
  for (let i = 0; i < 240; i++) {
    const step = i % 80;
    await mouse('mouseMoved', h.x + 10 + 2.5 * Math.min(step, 80 - step), h.y, 1);
  }
  const result = await js('window.__stopFrames()');
  const m1 = await metrics();
  const rewrites = await js('window.__rewrites');
  await mouse('mouseReleased', h.x + 10, h.y, 0);
  if (throttle) await send('Emulation.setCPUThrottlingRate', { rate: 1 });
  if (rewrites === 0) throw new Error('Drag did not update width');
  const per = k => ((m1[k] - m0[k]) / (result.frames + 1) * 1000).toFixed(2);
  console.log(`${label.padEnd(22)} intervals=${result.frames} p50=${result.p50}ms p95=${result.p95}ms max=${result.max}ms  >10ms:${result.over10} >17ms:${result.over17} longTasks:${result.longTasks.length}  widthWrites=${rewrites}`);
  console.log(`${''.padEnd(22)} main thread/interval: task=${per('TaskDuration')}ms script=${per('ScriptDuration')}ms style=${per('RecalcStyleDuration')}ms layout=${per('LayoutDuration')}ms`);
}

console.log('virtual vsync p50 while idle: ' + await js(`new Promise(r=>{const d=[];let l=0,n=0;const f=t=>{if(l)d.push(t-l);l=t;if(++n<90)requestAnimationFrame(f);else{d.sort((a,b)=>a-b);r(d[d.length>>1].toFixed(2)+'ms')}};requestAnimationFrame(f)})`));
await dragRun('drag, CPU 1x', 0);
await dragRun('drag, CPU 4x', 4);
await dragRun('drag, CPU 1x (again)', 0);

ws.close(); chrome.kill();
