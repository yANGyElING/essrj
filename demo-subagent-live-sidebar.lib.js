/* 文本单元格工具 + 面板框（demo-subagent-live-sidebar） */

const vw = (s) => { let n = 0; for (const ch of s) n += cellW(ch); return n; };
const trunc = (s, w) => {
  if (vw(s) <= w) return s;
  let out = "", n = 0;
  for (const ch of s) { const cw = cellW(ch); if (n + cw > w - 1) break; out += ch; n += cw; }
  return out + "…" + " ".repeat(Math.max(0, w - 1 - n));
};
// 定宽包裹：中文包成 2ch 块，箭头/符号类包成 1ch 块。
// 浏览器回退字体里这些字形不一定正好是 1/2 个英文宽，不包的话右边框会错位。
const isSymbol = (c) => c >= 0x2190 && !(c >= 0x2500 && c <= 0x259f);
const cellHtml = (s) => {
  let h = "";
  for (const ch of s) {
    const e = ch === "&" ? "&amp;" : ch === "<" ? "&lt;" : ch;
    const wide = cellW(ch) === 2;
    h += wide ? `<span class="w2">${e}</span>` : isSymbol(ch.codePointAt(0)) ? `<span class="w1">${e}</span>` : e;
  }
  return h;
};

/** segs: [[text, cls], ...] → 恰好 width 列（超出截断加 …，不足补空格） */
const fit = (segs, width) => {
  let left = width, html = "";
  for (const [text, cls] of segs) {
    if (left <= 0) break;
    let t = text;
    if (vw(t) > left) t = trunc(t, left);
    left -= vw(t);
    html += cls ? `<span class="${cls}">${cellHtml(t)}</span>` : cellHtml(t);
  }
  return html + " ".repeat(Math.max(0, left));
};
/** 左侧内容 + 右对齐的短文本 */
const lr = (left, right, w, rcls = "c-faint") => fit(left, w - vw(right) - 1) + " " + fit([[right, rcls]], vw(right));

const wrap = (s, w) => {
  const out = []; let cur = "";
  for (const ch of s) { if (vw(cur + ch) > w) { out.push(cur); cur = ""; } cur += ch; }
  return cur ? [...out, cur] : out;
};
const fmtT = (ms) => {
  const s = Math.max(0, Math.floor(ms / 1000));
  return s >= 60 ? `${Math.floor(s / 60)}m${String(s % 60).padStart(2, "0")}s` : `${s}s`;
};
const fmtK = (n) => (n >= 1000 ? `${(n / 1000).toFixed(n >= 100000 ? 0 : 1)}k` : `${n}`);

/** 进度条：█ 实心 + 暗色轨道，过 70% 变黄、85% 变红（同 pi-sidebar 阈值） */
const bar = (ratio, w) => {
  const full = Math.round(Math.min(1, ratio) * w);
  const c = ratio >= 0.85 ? "c-red" : ratio >= 0.7 ? "c-yellow" : "c-blue";
  return [["█".repeat(full), c], ["█".repeat(w - full), "c-track"]];
};

/**
 * 面板：W ≥ 36 画圆角框「╭─ ✦ NAME ──╮」，28 列只画「✦ NAME ───」标题线。
 * content: [{ html: (w) => string, click?, sel?, cls? }]
 */
function panel(role, key, title, summary, content, W, folded) {
  const boxed = W >= 36, tint = `t-${role}`, click = `fold:${key}`;
  if (folded.has(key)) {
    const lead = boxed ? "── " : "";
    return [{ click, html: fit([[lead, tint], [`▸ ${title}`, `c-${role} b`], [summary ? ` · ${summary}` : "", "c-faint"], [" " + "─".repeat(W), tint]], W) }];
  }
  if (!boxed) {
    return [{ click, html: fit([[`✦ ${title}`, `c-${role} b`], [" " + "─".repeat(W), tint]], W) },
      ...content.map((c) => ({ ...c, html: c.html(W) }))];
  }
  const head = trunc(`✦ ${title}`, W - 6);
  const top = { click, html: fit([["╭─ ", tint], [head, `c-${role} b`], [" " + "─".repeat(Math.max(1, W - 5 - vw(head))), tint], ["╮", tint]], W) };
  const body = content.map((c) => ({ ...c, html: `<span class="${tint}">│ </span>${c.html(W - 4)}<span class="${tint}"> │</span>` }));
  return [top, ...body, { html: fit([["╰" + "─".repeat(W - 2) + "╯", tint]], W) }];
}
