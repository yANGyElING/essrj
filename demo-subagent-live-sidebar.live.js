/* LIVE 面板：关注对象的实时执行流（demo-subagent-live-sidebar） */

function eventLines(ev, w, isLast, r) {
  const L = (segs, click) => ({ h: fit(segs, w), click });
  if (ev.type === "think") {
    const on = isLast && r.status === "running";
    return wrap(ev.text, w - 2).map((l, k) => L([[k ? "  " : "· ", "c-faint"], [l, "c-ov"], [on && k === 0 ? " " + spin() : "", "c-blue"]]));
  }
  if (ev.type === "tool") {
    const [g, gc] = ev.state === "run" ? [spin(), "c-yellow"] : ev.state === "ok" ? ["✓", "c-green"] : ["✗", "c-red"];
    const time = ev.state === "run" ? fmtT(sim.t - ev.at) : (ev.dur / 1000).toFixed(1) + "s";
    const head = { h: lr([[g + " ", gc], [ev.name + " ", "c-yellow b"], [ev.arg, "c-sub"]], time, w) };
    if (ev.state === "run") return [head];
    return [head, L([["  └ ", "c-faint"], [ev.res, ev.state === "fail" ? "c-red" : "c-faint"]])];
  }
  if (ev.type === "ask") {
    if (ev.approved) return [L([["✓ ", "c-green"], ["已批准 · ", "c-faint"], [`${ev.name} ${ev.arg}`, "c-faint"]])];
    if (ev.denied) return [L([["✗ ", "c-red"], ["未批准 · ", "c-faint"], [`${ev.name} ${ev.arg}`, "c-faint"]])];
    return [
      L([["! ", "c-yellow b"], ["等待批准", "c-yellow b"], [`  ${fmtT(sim.t - ev.at)}`, "c-faint"]]),
      L([["  ", ""], [ev.name + " ", "c-yellow"], [ev.arg, "c-text"]]),
      L([["  ", ""], ["[ 批准 ]", "c-green b"], ["  点此或回主窗口确认", "c-faint"]], `approve:${r.id}`),
    ];
  }
  if (ev.type === "say") return wrap(ev.text, w).map((l) => L([[l, "c-text"]]));
  if (ev.type === "done") return [L([["✓ 完成 · ", "c-green b"], [ev.text, "c-green"]])];
  if (ev.type === "err") return [L([["✗ ", "c-red b"], [ev.text, "c-red"]])];
  return [];
}

/** 头部：只有一个子代理时带标题行（此时没有 SUBAGENTS 列表），否则只留模型和上下文 */
function liveHeader(r, w, solo) {
  const ctx = ctxOf(r), ratio = ctx / CTX_WINDOW, [g, gc] = glyph(r);
  const pct = `${fmtK(ctx)}/${fmtK(CTX_WINDOW)} ${Math.round(ratio * 100)}%`;
  const barW = Math.max(4, w - vw(pct) - 5);
  const rows = [];
  if (solo) rows.push({ h: lr([[g + " ", gc], [r.kind + " ", KIND_C[r.kind] || "c-sub"], [r.title, "c-text b"]], fmtT(elapsed(r)), w) });
  rows.push({ h: lr([[r.model, "c-sub"], [` · ${r.tools} 次工具`, "c-faint"]], solo ? "" : `#${r.id}`, w) });
  rows.push({ h: fit([["ctx ", "c-faint"], ...bar(ratio, barW), [" " + pct, ratio >= 0.85 ? "c-red" : ratio >= 0.7 ? "c-yellow" : "c-ov"]], w) });
  rows.push({ h: fit([["─".repeat(w), "c-rule"]], w) });
  return rows;
}

/** rows = 面板可用的总行数（含边框）；内容只保留尾部，顶上提示被省略的行数 */
function livePanel(W, rows, solo) {
  const r = sim.runs.find((x) => x.id === sim.focusId);
  const boxed = W >= 36, inner = boxed ? W - 4 : W;
  const avail = Math.max(1, rows - (boxed ? 2 : 1));
  if (!r) return panel("blue", "live", "LIVE", "", [], W, ui.folded);

  const head = liveHeader(r, inner, solo);
  let body = [];
  r.events.forEach((ev, k) => body.push(...eventLines(ev, inner, k === r.events.length - 1, r)));
  const t = tail(r);
  if (r.status === "running" && t && t.type !== "think" && !(t.type === "tool" && t.state === "run")) body.push({ h: fit([[spin(), "c-blue"]], inner) });

  const room = Math.max(1, avail - head.length);
  if (body.length > room) body = [{ h: fit([[`↑ 更早的 ${body.length - room + 1} 行`, "c-faint"]], inner) }, ...(room > 1 ? body.slice(-(room - 1)) : [])];
  while (body.length < room) body.push({ h: " ".repeat(inner) });

  const title = solo ? "SUBAGENT · LIVE" : `LIVE · ${r.kind}`;
  const content = [...head, ...body].map((l) => ({ html: () => l.h, click: l.click }));
  return panel("blue", "live", title, r.now, content, W, ui.folded);
}
