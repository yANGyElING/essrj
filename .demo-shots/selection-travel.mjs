// Verifies demo-sidebar-selection-travel.html:
//   · 现状 — the target row is already fully selected on the click frame
//   · 期望 — nothing is lit while the block travels; the target lights up only
//     when the block lands
//   · the pressed face covers the whole row for PRESS_MS
// Real Chrome over CDP, no deps.
import { spawn } from 'node:child_process';
import { mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const CHROME = 'D:/Apps/Scoop/shims/chrome.exe';
const PAGE = 'file:///D:/Personal/vibe-coding/essrj/demo-sidebar-selection-travel.html';
const PORT = 9371;
const profile = mkdtempSync(join(tmpdir(), 'sel-travel-'));
const chrome = spawn(CHROME, [
  '--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--window-size=1200,900', '--hide-scrollbars', '--force-device-scale-factor=1',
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
const shares = rail => js(`[...document.querySelectorAll('#${rail} .row')].map(r=>+r.dataset.share)`);
const pillY = rail => js(`(()=>{
  const el=document.querySelector('#${rail} .pill');
  const m=/translateY\\(([-0-9.]+)px\\)/.exec(el.style.transform);
  return m?+m[1]:0;
})()`);
const clickRow = (rail, i) => js(`(()=>{
  document.querySelectorAll('#${rail} .row')[${i}]
    .dispatchEvent(new MouseEvent('click',{bubbles:true}));
  return 1;
})()`);
// Clicks inside the page and records every frame, so the evidence is not
// shifted by the CDP round trip.
const record = (rail, row, maxMs = 420) => js(`(async()=>{
  window.__log=[];
  const t0=performance.now();
  const sample=()=>{
    const rows=[...document.querySelectorAll('#${rail} .row')].map(r=>+r.dataset.share);
    const el=document.querySelector('#${rail} .pill');
    const m=/translateY\\(([-0-9.]+)px\\)/.exec(el.style.transform);
    const press=[...document.querySelectorAll('#${rail} .press')].map(p=>+p.style.opacity||0);
    window.__log.push({ t:+(performance.now()-t0).toFixed(1), y:m?+m[1]:0, s:rows, p:press });
    if (performance.now() - t0 < ${maxMs}) requestAnimationFrame(sample);
  };
  requestAnimationFrame(sample);
  await new Promise(r=>requestAnimationFrame(r));
  document.querySelectorAll('#${rail} .row')[${row}]
    .dispatchEvent(new MouseEvent('click',{bubbles:true}));
  return 1;
})()`);
const log = () => js(`window.__log`);
const freezeAt = ms => js(`(()=>{
  const el=document.getElementById('freeze');
  el.value=${ms};
  el.dispatchEvent(new Event('input',{bubbles:true}));
  return 1;
})()`);

const results = [];
const check = (name, ok, detail) => {
  results.push({ name, ok });
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  ' + detail : ''}`);
};

await send('Page.enable');
await send('Runtime.enable');
await js('1');
await frames(4);

// --- resting
check('resting: both rails start on row 0', JSON.stringify(await shares('rail-now')) === '[1,0,0,0,0,0]' && JSON.stringify(await shares('rail-want')) === '[1,0,0,0,0,0]', JSON.stringify(await shares('rail-want')));

// --- live play, frame by frame
await record('rail-now', 4, 420);
await sleep(500);
const nowLog = await log();
check('现状 click frame: target already fully selected', nowLog[nowLog.length - 1].s[4] === 1 && nowLog[nowLog.length - 1].s[0] === 0, JSON.stringify(nowLog[nowLog.length - 1].s));
const nowAfter = nowLog.slice(1);
check('现状: it stays selected for the whole travel', nowAfter.every(f => f.s[4] === 1), `${nowAfter.filter(f => f.s[4] === 1).length}/${nowAfter.length} frames`);

await js(`document.getElementById('freeze').value=240; document.getElementById('freeze').dispatchEvent(new Event('input',{bubbles:true}))`);

await record('rail-want', 1, 420);
await sleep(500);
const want = await log();
const afterClick = want.slice(1);
check('期望 click frame: nothing is lit', afterClick[0].s.every(v => v < 0.06), JSON.stringify(afterClick[0].s));
const travelTo = 1 * 48;
const travelling = afterClick.filter(f => f.y !== travelTo);
check('期望: no row lights up while the block travels', travelling.every(f => f.s.every(v => v <= 0.02)), `${travelling.length} travelling frames`);
check('期望: old row ink drops on the click frame', afterClick.every(f => f.s[0] <= 0.02), `row0 max ${Math.max(...afterClick.map(f => f.s[0]))}`);
check('期望: reveals only after the block lands', afterClick[afterClick.length - 1].s[1] === 1 && afterClick[afterClick.length - 1].s[4] === 0, JSON.stringify(afterClick[afterClick.length - 1].s));
const ys = afterClick.map(f => f.y);
const startY = 4 * 48;
check('期望: block travels one way, 192 → 48 with no snap',
  ys.every((v, i) => i === 0 || v <= ys[i - 1] + 0.01) && ys[0] > startY - 8 && ys[ys.length - 1] === 48,
  `${ys[0]} → ${ys[ys.length - 1]}, max step ${Math.max(...ys.map((v, i) => i === 0 ? 0 : Math.abs(v - ys[i - 1]))).toFixed(1)}px`);
const half = afterClick.find(f => f.t >= 120);
const progress = half ? (startY - half.y) / (startY - 48) : 0;
check('期望: at 120ms the block is ~87% of the way', half ? Math.abs(progress - 0.87) < 0.07 : false, half ? `y=${half.y.toFixed(1)} t=${half.t}ms → ${(progress * 100).toFixed(0)}%` : 'none');

// --- pressed face: whole row, PRESS_MS, regardless of mode
await js(`document.getElementById('freeze').value=240; document.getElementById('freeze').dispatchEvent(new Event('input',{bubbles:true}))`);
const box = await js(`(()=>{const r=document.querySelectorAll('#rail-now .row')[2].getBoundingClientRect();
  return {x:Math.round(r.x+r.width/2), y:Math.round(r.y+r.height/2)}})()`);
const pressMoved = send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: box.x, y: box.y, pointerType: 'mouse' });
await pressMoved;
await send('Input.dispatchMouseEvent', { type: 'mousePressed', x: box.x, y: box.y, button: 'left', buttons: 1, clickCount: 1, pointerType: 'mouse' });
await frames(1);
const pressNow = await js(`[...document.querySelectorAll('#rail-now .press')].map(p=>+p.style.opacity||0)`);
await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: box.x, y: box.y, button: 'left', buttons: 0, clickCount: 1, pointerType: 'mouse' });
check('按下: the pressed face covers the row', pressNow[2] > 0.5, JSON.stringify(pressNow));
await sleep(220);
const pressGone = await js(`+document.querySelectorAll('#rail-now .press')[2].style.opacity||0`);
check('按下: it is gone after PRESS_MS', pressGone < 0.02, `opacity=${pressGone}`);

// --- the 定格 slider: -70ms, 0ms and 120ms frames
await js(`document.getElementById('speed').querySelector('[data-speed="1"]').click()`);
await freezeAt(-70);
await frames(2);
const pIdx = await js(`+document.querySelector('#rail-want .list').dataset.active`);
await clickRow('rail-now', 3);
await frames(2);
const pressNow2 = await js(`[...document.querySelectorAll('#rail-now .press')].map(p=>+p.style.opacity||0)`);
const pressWant = await js(`[...document.querySelectorAll('#rail-want .press')].map(p=>+p.style.opacity||0)`);
check('定格 -70ms: 现状 covers the row with a pressed face', pressNow2[3] > 0.9, JSON.stringify(pressNow2));
check('定格 -70ms: 期望 paints no row-bottom face at all', pressWant.every(v => v === 0), JSON.stringify(pressWant));
check('定格 -70ms: neither rail has lit the target yet', (await shares('rail-want')).every(v => v < 0.06), JSON.stringify(await shares('rail-want')));

await freezeAt(0);
await frames(2);
const beforeIdx = await js(`+document.querySelector('#rail-want .list').dataset.prev`);
await clickRow('rail-now', 3);
await frames(2);
const f0now = await shares('rail-now'), f0want = await shares('rail-want');
const f0y = await pillY('rail-want');
check('定格 +0ms: 现状 already lit its target', f0now[3] === 1, JSON.stringify(f0now));
check('定格 +0ms: 期望 has nothing lit', f0want.every(v => v < 0.06), JSON.stringify(f0want));
check('定格 +0ms: block still sits on the old row', Math.abs(f0y - beforeIdx * 48) < 0.01, `y=${f0y}, old row ${beforeIdx}`);

await freezeAt(120);
await frames(2);
const f1now = await shares('rail-now'), f1want = await shares('rail-want');
const f1y = await pillY('rail-want');
check('定格 +120ms: 现状 target still lit, block mid-flight', f1now[3] === 1 && f1y > 100 && f1y < 190, `y=${f1y}`);
check('定格 +120ms: 期望 still dark end to end', f1want.every(v => v < 0.06), JSON.stringify(f1want));

// --- screenshots
await send('Emulation.setDeviceMetricsOverride', { width: 1120, height: 780, deviceScaleFactor: 1, mobile: false });
await freezeAt(-70);
await frames(2);
const shotPress = await send('Page.captureScreenshot', { format: 'png' });
await freezeAt(0);
await frames(2);
const shot0 = await send('Page.captureScreenshot', { format: 'png' });
await freezeAt(120);
await frames(2);
const shot120 = await send('Page.captureScreenshot', { format: 'png' });
await freezeAt(240);
await frames(2);
const shotEnd = await send('Page.captureScreenshot', { format: 'png' });
writeFileSync('D:/Personal/vibe-coding/essrj/.demo-shots/selection-travel-press.png', Buffer.from(shotPress.data, 'base64'));
writeFileSync('D:/Personal/vibe-coding/essrj/.demo-shots/selection-travel-0ms.png', Buffer.from(shot0.data, 'base64'));
writeFileSync('D:/Personal/vibe-coding/essrj/.demo-shots/selection-travel-120ms.png', Buffer.from(shot120.data, 'base64'));
writeFileSync('D:/Personal/vibe-coding/essrj/.demo-shots/selection-travel-settled.png', Buffer.from(shotEnd.data, 'base64'));
console.log('shots: .demo-shots/selection-travel-{press,0ms,120ms,settled}.png');

const failed = results.filter(r => !r.ok).length;
console.log(`\n${results.length - failed}/${results.length} checks passed`);
chrome.kill();
process.exit(failed ? 1 : 0);
