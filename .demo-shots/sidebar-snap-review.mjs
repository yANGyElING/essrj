// Review probes: (1) plain click on the handle, (2) touch drag without touch-action:none.
import { spawn } from 'node:child_process';
import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const PORT = 9334;
const profile = mkdtempSync(join(tmpdir(), 'sb-review-'));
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
const frames = n => js(`new Promise(r=>{let i=${n};const f=()=>--i<=0?r(1):requestAnimationFrame(f);requestAnimationFrame(f)})`);
const width = () => js(`document.querySelector('.sidebar').getBoundingClientRect().width`);
const at = () => js(`(()=>{const r=document.getElementById('resize').getBoundingClientRect();return{x:r.x+r.width/2,y:r.y+r.height/2}})()`);

await send('Page.enable');
await frames(3);

// Probe 1: rest at 316 (set by the slider), then a click with no pointer movement.
await js(`setWidth(316)`); await frames(2);
let h = await at();
await send('Input.dispatchMouseEvent', { type: 'mousePressed', x: h.x, y: h.y, button: 'left', buttons: 1, clickCount: 1, pointerType: 'mouse' });
await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: h.x, y: h.y, button: 'left', buttons: 0, clickCount: 1, pointerType: 'mouse' });
await sleep(260);
console.log(`probe 1  click on the handle at rest 316px → ${(await width()).toFixed(2)}px (a no-op click should not move it)`);

// Probe 2: same at rest 260 (outside any snap radius) for contrast.
await js(`setWidth(260)`); await frames(2);
h = await at();
await send('Input.dispatchMouseEvent', { type: 'mousePressed', x: h.x, y: h.y, button: 'left', buttons: 1, clickCount: 1, pointerType: 'mouse' });
await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: h.x, y: h.y, button: 'left', buttons: 0, clickCount: 1, pointerType: 'mouse' });
await sleep(260);
console.log(`probe 2  click on the handle at rest 260px → ${(await width()).toFixed(2)}px`);

// Probe 3: touch drag (no touch-action:none on the handle). Does pointermove arrive, or is it cancelled?
await send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 1 });
await js(`setWidth(260)`); await frames(2);
h = await at();
const touch = (type, x, y) => send('Input.dispatchTouchEvent', { type, touchPoints: type === 'touchEnd' ? [] : [{ x, y, id: 1 }] });
await js(`window.__log=[];['pointerdown','pointermove','pointercancel','pointerup'].forEach(t=>document.getElementById('resize').addEventListener(t,e=>window.__log.push(t)))`);
await touch('touchStart', h.x, h.y);
await sleep(30);
for (const dx of [12, 26, 42, 70]) { await touch('touchMove', h.x + dx, h.y); await sleep(25); }
await frames(2);
const duringTouch = await width();
await touch('touchEnd', h.x + 70, h.y);
await sleep(260);
console.log(`probe 3  touch drag +70px (raw 330) → width ${duringTouch.toFixed(2)} during the drag (expected 324.32 if damping runs), events: ${(await js('window.__log.join(",")')).replace(/,/g, ', ')}`);

ws.close(); chrome.kill();
