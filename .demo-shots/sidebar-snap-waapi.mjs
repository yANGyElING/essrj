// Probe: would the snap be cheaper with WAAPI? Swap animateWidth for a 1-line Element.animate()
// equivalent (keeping the cancel/takeover contract) and re-run the snap checks.
import { spawn } from 'node:child_process';
import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const PORT = 9335;
const profile = mkdtempSync(join(tmpdir(), 'sb-waapi-'));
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
const mouse = (type, x, y) => send('Input.dispatchMouseEvent', { type, x, y, button: 'left', buttons: type === 'mousePressed' ? 1 : 0, clickCount: 1, pointerType: 'mouse' });

await send('Page.enable');
await frames(3);
const results = [];
const check = (name, actual, expected) => { const ok = Math.abs(actual - expected) <= 0.02; results.push(ok); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}  actual=${actual.toFixed(2)} expected=${expected}`); };

// Swap in the WAAPI version: 1 declaration + 2 lines of bookkeeping instead of solver + rAF loop.
await js(`
  let anim = null;
  cancelSettle = function(){ if (anim) { anim.cancel(); anim = null; } settleFrame = 0; };
  animateWidth = function(from, to, ms){
    cancelSettle();
    if (ms <= 0 || reducedMotion()) { paintWidth(to); return; }
    const el = document.querySelector('.sidebar');
    anim = el.animate([{ width: from + 'px' }, { width: to + 'px' }],
      { duration: ms, easing: 'cubic-bezier(.2,.8,.25,1)', fill: 'none' });
    anim.onfinish = () => { anim = null; paintWidth(to); };
  };
  1`);

async function release(fromX, toX, hold) {
  await js(`setWidth(${fromX})`); await frames(2);
  const h = await at();
  await mouse('mousePressed', h.x, h.y);
  await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: h.x + (toX - fromX), y: h.y, button: 'left', buttons: 1, pointerType: 'mouse' });
  await frames(2);
  const held = await width();
  await mouse('mouseReleased', h.x + (toX - fromX), h.y);
  return { held, h };
}

// raw 330 → damped 324.32, then release snaps home on the CSS curve.
let r = await release(250, 330);
check('drag raw 330 holds 324.32', r.held, 324.32);
await sleep(90);
const midFlight = await width();
await sleep(200);
check('release 330 → 320 (WAAPI)', await width(), 320);
console.log(`       mid-flight sample ${midFlight.toFixed(2)} (shows the easing is live, not a jump)`);

r = await release(250, 300);
check('drag raw 300 holds 305.83', r.held, 305.83);
await sleep(260);
check('release 300 → 320 (WAAPI)', await width(), 320);

r = await release(250, 299);
await sleep(260);
check('release 299 → 304.52, no snap (WAAPI)', await width(), 304.52);

// Grab mid-snap: cancel the WAAPI animation, keep the rendered width, drag on without a jump.
await js(`setWidth(310)`); await frames(2);
let h = await at();
await mouse('mousePressed', h.x, h.y);
await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: h.x + 20, y: h.y, button: 'left', buttons: 1, pointerType: 'mouse' });
await frames(2);
await mouse('mouseReleased', h.x + 20, h.y);
await sleep(80);
const midSnap = await width();
const h2 = await at(); // the handle rides the animating edge — re-measure before grabbing
await mouse('mousePressed', h2.x, h2.y);
await frames(2);
const takeover = await width();
await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: h2.x + 4, y: h2.y, button: 'left', buttons: 1, pointerType: 'mouse' });
await frames(2);
const firstMove = await width();
await mouse('mouseReleased', h2.x + 4, h2.y);
console.log(`       mid-snap ${midSnap.toFixed(2)} → takeover ${takeover.toFixed(2)} → first move ${firstMove.toFixed(2)}`);
check('takeover keeps the rendered width', takeover, midSnap);

const passed = results.filter(Boolean).length;
console.log(`${passed}/${results.length} WAAPI checks passed`);
ws.close(); chrome.kill();
