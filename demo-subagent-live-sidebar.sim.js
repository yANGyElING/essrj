/* 模拟引擎：推进各子代理的剧本（demo-subagent-live-sidebar） */

const CTX_WINDOW = 200000;
const sim = { t: 0, speed: 1, runs: [], scene: "three", focusId: null, follow: true, seq: 0, intro: [] };

const newRun = (s, at) => ({
  id: ++sim.seq, kind: s.kind, title: s.title, model: s.model, tokens: s.tokens, steps: s.steps, at,
  i: 0, entered: false, stepStart: 0, status: "queued", events: [], tools: 0,
  endAt: null, last: at, now: "排队中",
});

function loadScene(key) {
  const sc = SCENES[key];
  Object.assign(sim, { t: 0, seq: 0, scene: key, focusId: null, intro: sc.intro });
  sim.runs = sc.runs.map(([s, at]) => newRun(s, at));
}

const live = (r) => r.status === "running" || r.status === "waiting";
const ended = (r) => r.status === "done" || r.status === "fail";
const elapsed = (r) => (r.status === "queued" ? 0 : (r.endAt ?? sim.t) - r.at);
/** 子代理自己的上下文占用（随进度增长） */
const ctxOf = (r) => Math.round((r.tokens * Math.min(r.i + 1, r.steps.length)) / r.steps.length);
const tail = (r) => r.events[r.events.length - 1];
const push = (r, ev) => { r.events.push(ev); r.last = sim.t; };

function enter(r, s) {
  r.entered = true;
  if (s.think) { push(r, { type: "think", text: s.think }); r.now = "思考中…"; }
  else if (s.ask) { push(r, { type: "ask", name: s.ask, arg: s.arg, at: sim.t }); r.status = "waiting"; r.now = `等待批准 · ${s.ask} ${s.arg}`; }
  else if (s.tool) { r.tools++; push(r, { type: "tool", name: s.tool, arg: s.arg, at: sim.t, state: "run" }); r.now = `${s.tool} ${s.arg}`; }
  else if (s.say) { push(r, { type: "say", text: s.say }); r.now = "输出中…"; }
  else if (s.done) { push(r, { type: "done", text: s.done }); r.status = "done"; r.endAt = sim.t; r.now = s.done; }
}

function leave(r, s, dur) {
  const ev = tail(r);
  if (s.tool) Object.assign(ev, { state: s.fail ? "fail" : "ok", res: s.res, dur, file: s.file, add: s.add, del: s.del });
  if (s.ask) { ev.approved = true; r.status = "running"; }
  r.last = sim.t; r.i++; r.entered = false; r.stepStart += dur;
}

function stepRun(r) {
  while (live(r)) {
    const s = r.steps[r.i];
    if (!r.entered) { enter(r, s); if (!live(r)) return; }
    const dur = s.dur ?? 700;
    if (sim.t - r.stepStart < dur) return;
    leave(r, s, dur);
  }
}

function tick(dt) {
  sim.t += dt * sim.speed;
  for (const r of sim.runs) {
    if (r.status === "queued" && sim.t >= r.at) { r.status = "running"; r.stepStart = r.at; r.last = sim.t; }
    stepRun(r);
  }
  if (sim.follow) autoFocus();
}

/** 自动跟随：等待批准的优先，其次最近有动静的运行中子代理，都结束了就停在最后结束的那个 */
function autoFocus() {
  const started = sim.runs.filter((r) => r.status !== "queued");
  if (!started.length) { sim.focusId = null; return; }
  const waiting = started.filter((r) => r.status === "waiting");
  const running = started.filter((r) => r.status === "running");
  const pool = waiting.length ? waiting : running.length ? running : started;
  sim.focusId = pool.reduce((a, b) => (b.last > a.last ? b : a)).id;
}

/** 立即批准：把等待中的步骤提前结束 */
function approve(r) {
  if (r.status !== "waiting") return;
  const s = r.steps[r.i];
  r.stepStart = sim.t - (s.dur ?? 700);
}

function failRun(r) {
  if (!live(r)) return;
  const ev = tail(r);
  if (ev?.type === "tool" && ev.state === "run") Object.assign(ev, { state: "fail", res: "超时 · 已取消", dur: sim.t - ev.at });
  if (ev?.type === "ask" && !ev.approved) ev.denied = true;
  push(r, { type: "err", text: "子代理出错，已终止" });
  Object.assign(r, { status: "fail", endAt: sim.t, now: "工具超时，已终止" });
}

/** CHANGES：按文件汇总子代理的改动；多个子代理改同一文件 = 冲突风险 */
function changes() {
  const map = new Map();
  for (const r of sim.runs) for (const ev of r.events) {
    if (ev.type !== "tool" || !ev.file || ev.state !== "ok") continue;
    const c = map.get(ev.file) ?? { file: ev.file, add: 0, del: 0, by: new Set() };
    c.add += ev.add; c.del += ev.del; c.by.add(r.id);
    map.set(ev.file, c);
  }
  return [...map.values()];
}
