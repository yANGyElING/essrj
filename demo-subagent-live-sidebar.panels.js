/* SUBAGENTS / CHANGES / 页脚 面板（demo-subagent-live-sidebar） */

const ui = { widthMode: "auto", folded: new Set(), doneOpen: false };
const SPIN = ["◐", "◓", "◑", "◒"];
const KIND_C = { Explore: "c-sky", general: "c-pink", Bash: "c-peach" };
const spin = () => SPIN[Math.floor(performance.now() / 160) % 4];
const glyph = (r) =>
  r.status === "running" ? [spin(), "c-blue"] : r.status === "waiting" ? ["!", "c-yellow b"] :
  r.status === "done" ? ["✓", "c-green"] : r.status === "fail" ? ["✗", "c-red"] : ["↳", "c-faint"];
const nowCls = (r) => (r.status === "waiting" ? "c-yellow" : r.status === "fail" ? "c-red" : r.status === "done" ? "c-faint" : "c-ov");
const started = () => sim.runs.filter((r) => r.status !== "queued");

/** 一个子代理的行：第一行状态+类型+标题+用时，detail 为真时加第二行「此刻在做什么」 */
function runRows(r, detail) {
  const [g, gc] = glyph(r), sel = r.id === sim.focusId, click = `focus:${r.id}`;
  const cls = r.status === "waiting" ? "wait" : "";
  const rows = [{ click, sel, cls, html: (w) => lr([[g + " ", gc], [r.kind + " ", KIND_C[r.kind] || "c-sub"], [r.title, sel ? "c-text b" : "c-sub"]], fmtT(elapsed(r)), w) }];
  if (detail) rows.push({ click, sel, cls, html: (w) => fit([["  ⎿ ", "c-faint"], [r.now, nowCls(r)]], w) });
  return rows;
}

/**
 * 密度随数量变化：
 *   2~4 个 → 每个两行；≥5 个 → 每个一行，只有关注/等待批准/失败的带第二行，已完成的折成一行
 */
function subagentsPanel(W) {
  const list = started(), dense = list.length >= 5;
  const done = list.filter((r) => r.status === "done");
  const content = [];
  const collapse = dense && done.length >= 2 && !ui.doneOpen;
  for (const r of list) {
    if (collapse && r.status === "done" && r.id !== sim.focusId) continue;
    const detail = !dense || r.id === sim.focusId || r.status === "waiting" || r.status === "fail";
    content.push(...runRows(r, detail));
  }
  const hidden = collapse ? done.filter((r) => r.id !== sim.focusId).length : 0;
  if (hidden) content.push({ click: "done:toggle", html: (w) => lr([["✓ ", "c-green"], [`已完成 ${hidden} 个`, "c-faint"]], "▸ 展开", w) });
  else if (dense && ui.doneOpen && done.length >= 2) content.push({ click: "done:toggle", html: (w) => fit([["▴ 收起已完成", "c-faint"]], w) });

  const n = (s) => list.filter((r) => r.status === s).length;
  const all = list.length && list.every(ended);
  const parts = [n("running") && `${n("running")} 运行`, n("waiting") && `${n("waiting")} 待批准`, n("done") && `${n("done")} 完成`, n("fail") && `${n("fail")} 失败`].filter(Boolean);
  const title = all ? `SUBAGENTS · 回顾` : `SUBAGENTS · ${list.length}`;
  return panel("mauve", "subagents", title, parts.join(" · "), content, W, ui.folded);
}

/** 固定宽度且没有子代理时的空状态 */
function emptyPanel(W) {
  const content = [
    { html: (w) => fit([["○ ", "c-faint"], ["没有子代理在运行", "c-ov"]], w) },
    { html: (w) => fit([["  主代理派出 Task 后在这里显示", "c-faint"]], w) },
  ];
  return panel("mauve", "subagents", "SUBAGENTS", "空闲", content, W, ui.folded);
}

const tailTrunc = (s, w) => {
  if (vw(s) <= w) return s;
  const chars = [...s]; let out = "";
  while (chars.length && vw(out) + cellW(chars[chars.length - 1]) <= w - 1) out = chars.pop() + out;
  return "…" + out;
};

/** CHANGES：子代理改过的文件；同一文件被多个子代理改 → ⚠ 并标出是谁 */
function changesPanel(W) {
  const list = changes();
  if (!list.length) return [];
  const conflicts = list.filter((c) => c.by.size > 1).length;
  const content = list.map((c) => {
    const hot = c.by.size > 1;
    const right = `+${c.add} −${c.del}`;
    const who = hot ? " " + [...c.by].map((id) => `#${id}`).join(" ") : "";
    return { html: (w) => {
      const room = w - vw(right) - 1 - 2 - vw(who);
      return lr([[hot ? "⚠ " : "M ", hot ? "c-yellow b" : "c-green"], [tailTrunc(c.file, room), hot ? "c-yellow" : "c-sub"], [who, "c-yellow"]], right, w, "c-ov");
    } };
  });
  const summary = `${list.length} 个文件${conflicts ? ` · ${conflicts} 处重叠` : ""}`;
  return panel("peach", "changes", `CHANGES · ${list.length}`, summary, content, W, ui.folded);
}

/** 页脚一行汇总，代替单独的 STATS 面板 */
function footerRow(W) {
  const list = started();
  const tools = list.reduce((a, r) => a + r.tools, 0), tok = list.reduce((a, r) => a + ctxOf(r), 0);
  const all = list.length && list.every(ended);
  const segs = all
    ? [["✓ 全部结束", "c-green"], [" · 下一条消息后收起", "c-faint"]]
    : [[`${tools} 次工具 · ${fmtK(tok)} tok`, "c-faint"]];
  return [{ html: fit([[" ", ""], ...segs], W) }];
}
