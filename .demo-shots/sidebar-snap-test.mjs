// Drives demo-sidebar-current.html in real Chrome over CDP (no deps; Node 22 global WebSocket).
import { spawn } from 'node:child_process';
import { mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const CHROME = 'D:/Apps/Scoop/shims/chrome.exe';
const PAGE = 'file:///D:/Personal/vibe-coding/essrj/demo-sidebar-current.html';
const PORT = 9333;
const profile = mkdtempSync(join(tmpdir(), 'sb-snap-'));
const chrome = spawn(CHROME, [
  '--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--window-size=1400,900', '--hide-scrollbars', '--force-device-scale-factor=1',
  '--no-first-run', '--no-default-browser-check', PAGE,
], { stdio: 'ignore' });

const sleep = ms => new Promise(r => setTimeout(r, ms));

async function targetUrl() {
  for (let i = 0; i < 100; i++) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${PORT}/json/list`)).json();
      const page = list.find(t => t.type === 'page' && t.url.startsWith('file://'));
      if (page) return page.webSocketDebuggerUrl;
    } catch {}
    await sleep(150);
  }
  throw new Error('devtools never came up');
}

const ws = new WebSocket(await targetUrl());
await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });
let seq = 0;
const pending = new Map();
ws.onmessage = ev => {
  const msg = JSON.parse(ev.data);
  if (msg.id && pending.has(msg.id)) {
    const { resolve, reject } = pending.get(msg.id);
    pending.delete(msg.id);
    msg.error ? reject(new Error(JSON.stringify(msg.error))) : resolve(msg.result);
  }
};
const send = (method, params = {}) => new Promise((resolve, reject) => {
  const id = ++seq;
  pending.set(id, { resolve, reject });
  ws.send(JSON.stringify({ id, method, params }));
});

const js = async expression => {
  const r = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || 'eval failed');
  return r.result.value;
};
const frames = n => js(`new Promise(r=>{let i=${n};const f=()=>--i<=0?r(1):requestAnimationFrame(f);requestAnimationFrame(f)})`);
const width = () => js(`document.querySelector('.sidebar').getBoundingClientRect().width`);
const painted = () => js(`document.querySelector('.sidebar').style.width`);
const reset = async w => { await js(`setWidth(${w})`); await frames(2); };

const mouse = (type, x, y) => send('Input.dispatchMouseEvent', {
  type, x, y, button: 'left', buttons: type === 'mouseReleased' ? 0 : 1, clickCount: 1, pointerType: 'mouse',
});

let handle = null;
async function grab() {
  return js(`(()=>{const r=document.getElementById('resize').getBoundingClientRect();return{x:r.x+r.width/2,y:r.y+r.height/2}})()`);
}
// ox/oy: pointer offset from the handle centre; raw width = baseRaw + (pointer x - x at pointerdown)
async function press(offset = 0) {
  handle = await grab();
  await mouse('mousePressed', handle.x + offset, handle.y);
  await frames(2);
}
async function moveTo(offset) { await mouse('mouseMoved', handle.x + offset, handle.y); await frames(2); }
async function releaseAt(offset) {
  if (offset !== undefined) { await mouse('mouseMoved', handle.x + offset, handle.y); await frames(2); }
  await mouse('mouseReleased', (offset ?? 0) + handle.x, handle.y);
}

const results = [];
const check = (name, actual, expected, tol = 0.06) => {
  const numeric = typeof actual === 'number' && typeof expected === 'number';
  const ok = numeric ? Math.abs(actual - expected) <= tol : actual === expected;
  results.push({ name, actual: numeric ? +actual.toFixed(2) : actual, expected, ok });
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}  actual=${numeric ? actual.toFixed(2) : actual} expected=${expected}`);
};

await send('Page.enable');
await send('Runtime.enable');
await js('1');
await frames(3);

// --- A. outside the damping band the width is the raw width
await reset(260);
await press();
await moveTo(20);   // raw 280
check('drag raw 280 → display 280', await width(), 280);
await moveTo(100);  // raw 360
check('drag raw 360 → display 360', await width(), 360);

// --- B. damping inside 320 ± 36
await moveTo(50);   // raw 310
check('drag raw 310 → display 315.68', await width(), 315.68);
await moveTo(70);   // raw 330
check('drag raw 330 → display 324.32', await width(), 324.32);
await moveTo(50);   // back to raw 310
await sleep(350);   // hold still
check('held at raw 310 stays 315.68 (no snap while held)', await width(), 315.68);
check('inline sidebar width keeps the fraction', parseFloat(await painted()), 315.68, 0.001);

// --- C. slow pass through 320 is continuous
const samples = [];
for (const raw of [300, 310, 315, 318, 320, 322, 325, 330, 335]) {
  await moveTo(raw - 260);
  samples.push(await width());
}
console.log('pass-through widths:', samples.map(v => v.toFixed(2)).join(' → '));
const monotonic = samples.every((v, i) => i === 0 || v >= samples[i - 1] - 1e-6);
results.push({ name: 'pass through 320 monopolistically increasing', actual: monotonic, expected: true, ok: monotonic });
check('display passes through exactly 320 at raw 320', samples[4], 320);

// --- D. release inside the snap radius animates home
await moveTo(50);   // raw 310, display 315.68
await releaseAt(50);
const snapMid = await width();
await sleep(60);
const snapDuring = await width();
await sleep(240);
check('release at raw 310 → animates to 320', await width(), 320, 0.3);
results.push({ name: 'snap animation actually moves through intermediate widths', actual: `${snapMid.toFixed(2)}→${snapDuring.toFixed(2)}`, expected: 'in between 315.68 and 320', ok: snapMid < 320 && snapMid > 315.6 });

// --- D2. the easing used by the snap is exactly cubic-bezier(.2,.8,.25,1)
const easeSamples = await js('[0.1,0.25,0.5,0.75,0.9].map(x=>+snapEase(x).toFixed(6))');
const easeExpected = [0.381579, 0.742663, 0.938557, 0.989853, 0.998667];
results.push({ name: 'snap easing equals cubic-bezier(.2,.8,.25,1)', actual: easeSamples.join(','), expected: easeExpected.join(','), ok: easeSamples.every((v, i) => Math.abs(v - easeExpected[i]) < 2e-4) });
console.log(`easing y(x): ${easeSamples.join(' ')} (reference ${easeExpected.join(' ')})`);

// --- D3. snap timeline under real frames (wall-clock evidence; CDP overhead makes it approximate)
await reset(260);
await press();
await moveTo(50);
const t0 = Date.now();
await releaseAt(50);
const stamps = [0, 45, 90, 135, 190, 250];
const timeline = [];
for (const at of stamps) {
  await sleep(Math.max(0, at - (Date.now() - t0)));
  timeline.push(+(await width()).toFixed(2));
}
console.log('snap timeline (ms → px):', stamps.map((ms, i) => `${ms}:${timeline[i]}`).join(' '));
const rising = timeline.every((v, i) => i === 0 || v >= timeline[i - 1] - 1e-6);
results.push({ name: 'snap is monotone and settled at 320 by ~180ms', actual: timeline.join(' → '), expected: 'monotone, 320 by 190ms', ok: rising && Math.abs(timeline[4] - 320) < 0.05 });

// --- E. snap boundary: 300/340 snap, 299/341 do not
for (const [raw, expect] of [[300, 320], [340, 320], [299, 304.53], [341, 335.47]]) {
  await reset(260);
  await press();
  await moveTo(raw - 260);
  await releaseAt(raw - 260);
  await sleep(260);
  check(`release at raw ${raw} → ${expect}`, await width(), expect, 0.35);
}

// --- F. pointerup coordinate wins over the last move
await reset(260);
await press();
await moveTo(39);   // raw 299 → display 304.53
check('last move raw 299 → 304.53', await width(), 304.53);
await releaseAt(50);            // pointerup at raw 310
await sleep(260);
check('last move 299, up at 310 → snaps to 320', await width(), 320, 0.3);

// --- G. grabbing mid-snap takes over the rendered width (no jump)
await reset(260);
await press();
await moveTo(50);
await releaseAt(50);
await sleep(50);
const beforeGrab = await width();
await press();
await frames(1);
const afterGrab = await width();
await frames(3);
const frozen = await width();
check('re-grab mid-snap takes over without a jump', afterGrab, beforeGrab, 1);
check('re-grab freezes the rendered width', frozen, afterGrab, 0.02);
const firstFrame = await (async () => { await mouse('mouseMoved', handle.x, handle.y); await frames(1); return width(); })();
check('first move after re-grab is continuous', firstFrame, afterGrab, 0.02);
const base = await js('gesture.baseRaw');
await moveTo(-40);              // drag 40px left of the grab point
check('drag after mid-snap re-grab follows the pointer (base - 40)', await width(), base - 40, 0.35);
await releaseAt(-40);
await sleep(60);
check('release outside snap keeps that width', await width(), base - 40, 0.35);

// --- H. continuity when re-grabbing a damped (non-snapped) width
await reset(260);
await press();
await moveTo(39);               // raw 299 → shown 304.53
await releaseAt(39);
await sleep(60);
const dampedRest = await width();
await press();
await mouse('mouseMoved', handle.x, handle.y);
await frames(2);
check('re-grab a damped rest width does not jump', await width(), dampedRest, 0.3);
await releaseAt();
await sleep(60);

// --- I. pointercancel keeps the last displayed width
await reset(260);
await press();
await moveTo(50);               // raw 310, shown 315.68
await js(`document.getElementById('resize').dispatchEvent(new PointerEvent('pointercancel',{pointerId:1,bubbles:true}))`);
await sleep(260);
check('pointercancel keeps the last displayed width', await width(), 315.68, 0.35);

// --- J. reduced motion snaps without an animation
await send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'reduce' }] });
await reset(260);
await press();
await moveTo(50);
await releaseAt(50);
await frames(1);
check('reduced motion: release snaps immediately', await width(), 320, 0.3);
await send('Emulation.setEmulatedMedia', { features: [] });

// --- K. limits still respected
await reset(260);
await press();
await moveTo(500);              // far right, raw 760 → clamped to min(600, innerWidth-80)
await frames(2);
const ceiling = await js(`Math.max(180,Math.min(600,innerWidth-80))`);
check('drag beyond the ceiling clamps to the layout max', await width(), ceiling);
await releaseAt(500);
await sleep(60);
await reset(260);
await press();
await moveTo(-300);
check('drag below the floor clamps to 180', await width(), 180);
await releaseAt(-300);
await sleep(60);

// --- L. the existing width paths still work (slider input and the reset button)
await js(`(()=>{const i=document.getElementById('width');i.value=345;i.dispatchEvent(new Event('input',{bubbles:true}))})()`);
await frames(2);
check('slider input sets 345 immediately', await width(), 345);
await js(`document.getElementById('reset').click()`);
await frames(2);
check('reset restores 260', await width(), 260);

// --- M. clicking is a no-op; a real drag still uses the release position
await reset(316);
await press();
await releaseAt();
await sleep(260);
check('click without a drag leaves 316 unchanged', await width(), 316);
await reset(260);
await press();
await mouse('mouseReleased', handle.x + 50, handle.y);
await sleep(260);
check('release delta counts when no pointermove was delivered', await width(), 320);
await reset(316);
await press();
await moveTo(5);
await moveTo(0);
await releaseAt();
await sleep(260);
check('drag back to the grab point still snaps', await width(), 320);

// --- screenshot of the damped hold, for the report
await reset(260);
await press();
await moveTo(50);
await frames(2);
const shot = await send('Page.captureScreenshot', { format: 'png' });
writeFileSync('D:/Personal/vibe-coding/essrj/.demo-shots/sidebar-damped-hold.png', Buffer.from(shot.data, 'base64'));
await releaseAt(50);
await sleep(260);

const failed = results.filter(r => !r.ok);
console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
ws.close();
chrome.kill();
process.exit(failed.length ? 1 : 0);
