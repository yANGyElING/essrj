/* 布局 + 渲染 + 交互（demo-subagent-live-sidebar） */

const COLS = 150, ROWS = 40;
const $ = (id) => document.getElementById(id);

/**
 * 侧栏宽度。auto：没有子代理（或回顾已被收起）时为 0，主区占满；
 * 有子代理时，主区还能留 ≥110 列用 36，≥64 列用 28，否则隐藏。
 */
function sideWidth() {
  if (ui.widthMode === "0") return 0;
  if (ui.widthMode !== "auto") return +ui.widthMode;
  if (!started().length || ui.dismissed) return 0;
  return COLS - 37 >= 110 ? 36 : COLS - 29 >= 64 ? 28 : 0;
}

function sideRows(W) {
  const list = started();
  if (!list.length || ui.dismissed) return { top: emptyPanel(W), rest: [] };
  const solo = list.length === 1;
  const top = solo ? [] : subagentsPanel(W);
  const ch = changesPanel(W), foot = footerRow(W);
  const liveRows = ROWS - top.length - ch.length - foot.length;
  const liveP = ui.folded.has("live") ? livePanel(W, 1, solo).slice(0, 1) : livePanel(W, liveRows, solo);
  const used = top.length + liveP.length + ch.length + foot.length;
  const pad = Array.from({ length: Math.max(0, ROWS - used) }, () => ({ html: " ".repeat(W) }));
  return { top, rest: [...liveP, ...ch, ...pad, ...foot] };
}

function mainLines(w) {
  const out = sim.intro.map((segs) => fit(segs, w));
  for (const r of started()) {
    out.push(fit([["⏺ ", r.status === "fail" ? "c-red" : "c-green"], ["Task", "c-text b"], [`(${r.kind} · ${r.title})`, "c-sub"]], w));
    const [g, gc] = glyph(r);
    const label = r.status === "running" ? `运行中 · ${r.tools} 次工具 · ${fmtT(elapsed(r))}`
      : r.status === "waiting" ? r.now
      : r.status === "done" ? `完成 · ${r.now} · ${fmtT(elapsed(r))}` : `失败 · ${r.now}`;
    out.push(fit([["  ⎿ ", "c-faint"], [g + " ", gc], [label, nowCls(r)]], w));
    out.push(fit([], w));
  }
  const list = started();
  if (list.length && sim.runs.every(ended)) {
    const ok = list.filter((r) => r.status === "done").length;
    out.push(fit([["⏺ ", "c-text"], [`${list.length} 个子代理都结束了（${ok} 个成功），结论已汇总。`, "c-text"]], w));
    if (ui.dismissed) out.push(fit([], w), fit([["> ", "c-mauve b"], ["好，继续下一步", "c-text"]], w));
  }
  return out;
}

const rowsHtml = (rows) => rows.map((r) =>
  `<div class="row${r.click ? " click" : ""}${r.sel ? " sel" : ""}${r.cls ? " " + r.cls : ""}"${r.click ? ` data-a="${r.click}"` : ""}>${r.html}</div>`).join("");

function render() {
  const W = sideWidth(), side = $("side");
  side.style.display = W ? "flex" : "none";
  side.style.width = `${W + 1}ch`;
  const mainW = COLS - (W ? W + 1 : 0) - 2;
  if (W) {
    const { top, rest } = sideRows(W);
    $("pinned").innerHTML = rowsHtml(top);
    $("scroll").innerHTML = rowsHtml(rest);
  }
  $("log").innerHTML = mainLines(mainW).map((h) => `<div class="row">${h}</div>`).join("");
  const n = sim.runs.filter(live).length, wait = sim.runs.filter((r) => r.status === "waiting").length;
  const state = wait ? [`${wait} 个子代理等待批准`, "c-yellow"] : n ? [`${n} 个子代理运行中`, "c-blue"] : ["就绪", "c-faint"];
  $("editor").innerHTML = [
    fit([["> ", "c-mauve"], ["▌", "c-text"]], mainW),
    fit([["~/essrj · ⎇ main · opus-5.5 · ", "c-faint"], state], mainW),
  ].map((h) => `<div class="row">${h}</div>`).join("");
  $("b-next").disabled = !(started().length && sim.runs.every(ended)) || ui.dismissed;
}

// ---------- 交互 ----------
const mark = (sel, on) => document.querySelectorAll(sel).forEach((x) => x.classList.toggle("on", on(x)));
const setFollow = (v) => { sim.follow = v; $("b-follow").classList.toggle("on", v); };
const startScene = (key) => {
  loadScene(key); ui.dismissed = false; ui.doneOpen = false; setFollow(true);
  mark("[data-scene]", (x) => x.dataset.scene === key); render();
};

$("side").addEventListener("click", (e) => {
  const a = e.target.closest("[data-a]")?.dataset.a; if (!a) return;
  const [kind, v] = a.split(":");
  if (kind === "fold") ui.folded.has(v) ? ui.folded.delete(v) : ui.folded.add(v);
  if (kind === "focus") { sim.focusId = +v; setFollow(false); }
  if (kind === "done") ui.doneOpen = !ui.doneOpen;
  if (kind === "approve") approve(sim.runs.find((r) => r.id === +v));
  render();
});
document.querySelectorAll("[data-scene]").forEach((b) => (b.onclick = () => startScene(b.dataset.scene)));
document.querySelectorAll("[data-w]").forEach((b) => (b.onclick = () => { ui.widthMode = b.dataset.w; mark("[data-w]", (x) => x === b); render(); }));
document.querySelectorAll("[data-s]").forEach((b) => (b.onclick = () => { sim.speed = +b.dataset.s; mark("[data-s]", (x) => x === b); }));
$("b-restart").onclick = () => startScene(sim.scene);
$("b-next").onclick = () => { ui.dismissed = true; render(); };
$("b-fail").onclick = () => { const r = sim.runs.find((x) => x.id === sim.focusId); if (r) failRun(r); render(); };
$("b-follow").onclick = () => setFollow(!sim.follow);

loadScene("three");
let prev = performance.now();
setInterval(() => { const n = performance.now(); tick(n - prev); prev = n; render(); }, 100);
render();
