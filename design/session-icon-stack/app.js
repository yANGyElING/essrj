const PRESETS = {
  rex:     { slot: 28, gap: 6, tile: 20, step: 4, shrink: 2, label: 'Rex 原样 · 28px' },
  compact: { slot: 24, gap: 8, tile: 18, step: 3, shrink: 2, label: '紧凑 · 24px' },
};
const START = [
  { title: '优化 Sidebar 分屏展示', dir: 'essrj', panes: ['claude', 'claude'], focus: 0 },
  { title: '修复终端渲染', dir: 'terminal-engine', panes: ['claude'], focus: 0 },
  { title: '检查构建与测试', dir: 'essrj', panes: ['claude', 'terminal'], focus: 0, wait: true },
  { title: 'Codex 复核 PR #42', dir: 'essrj', panes: ['codex', 'claude', 'terminal'], focus: 0 },
  { title: '重构 Session 状态管理', dir: 'essrj', panes: ['claude', 'claude', 'pi', 'terminal'], focus: 0 },
  { title: 'zsh', dir: '~/sites', panes: ['terminal'], focus: 0 },
];
const MAX_LAYERS = 3;
const state = { rows: structuredClone(START), sel: 0, preset: 'rex', open: -1, grid: true };

const SPLIT = '<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3"><rect x="1.5" y="2.5" width="13" height="11" rx="2"/><path d="M8 2.5v11"/></svg>';
const esc = (s) => s.replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));

// Focused pane first, then the rest in pane order.
function order(row) {
  return [row.focus, ...row.panes.map((_, i) => i).filter((i) => i !== row.focus)];
}

function stackHtml(row, p, extra = '') {
  const ids = order(row);
  const cards = ids.slice(0, MAX_LAYERS).map((pane, k) => {
    const a = row.panes[pane];
    return `<span class="card ${a}" style="--k:${k}">${ICONS[a]}</span>`;
  }).join('');
  const more = row.panes.length > MAX_LAYERS ? `<span class="more">${row.panes.length}</span>` : '';
  const tip = row.panes.map((a) => AGENT_NAMES[a]).join(' / ');
  return `<div class="stack ${extra}" style="--tile:${p.tile}px;--step:${p.step}px;--shrink:${p.shrink}px" title="${row.panes.length} 个分屏：${tip}">${cards}${more}</div>`;
}

function popHtml(row, i) {
  const items = row.panes.map((a, pane) => `
    <div class="it" data-row="${i}" data-pane="${pane}">
      <div class="slot" style="--slot:18px">${stackHtml({ panes: [a], focus: 0 }, { tile: 16, step: 0, shrink: 0 })}</div>
      <span>${AGENT_NAMES[a]} · 分屏 ${pane + 1}</span>${pane === row.focus ? '<b>当前</b>' : ''}
    </div>`).join('');
  return `<div class="pop">${items}</div>`;
}

function rowHtml(row, i, mode) {
  const p = PRESETS[state.preset];
  const n = row.panes.length;
  const lead = mode === 'before'
    ? `<div class="slot"><span class="plain ${row.panes[row.focus]}">${row.panes[row.focus] === 'terminal' ? `<span>${ICONS.terminal}</span>` : ICONS[row.panes[row.focus]]}</span></div>`
    : `<div class="slot" data-stack="${i}" style="--slot:${p.slot}px">${stackHtml(row, p)}</div>`;
  const chip = mode === 'before' && n > 1 ? `<span class="pane-chip">${SPLIT}${n}</span>` : '';
  const pop = mode === 'after' && state.open === i ? popHtml(row, i) : '';
  return `<div class="row ${state.sel === i ? 'sel' : ''}" data-sel="${i}" style="${mode === 'after' ? `--gap:${p.gap}px` : ''}">
    ${lead}
    <div class="text"><div class="title">${esc(row.title)}</div><div class="sub"><span>${esc(row.dir)}</span>${chip}</div></div>
    <span class="dot ${row.wait ? 'wait' : ''}"></span>${pop}
  </div>`;
}

function render() {
  for (const mode of ['before', 'after']) {
    document.getElementById(mode).innerHTML =
      '<div class="label"><span>SESSIONS</span><span>＋</span></div>' +
      state.rows.map((r, i) => rowHtml(r, i, mode)).join('');
  }
  const p = PRESETS[state.preset];
  const row = state.rows[state.sel];
  const lens = document.getElementById('lens');
  lens.classList.toggle('grid', state.grid);
  lens.innerHTML = `<div class="slot" style="--slot:${p.slot}px">${stackHtml(row, p, 'still')}</div>`;
  document.getElementById('lens-cap').textContent = `${row.title} · ${row.panes.length} 个分屏 · 6×`;
  const visible = p.step - 1;
  document.getElementById('specs').innerHTML = [
    ['前卡（当前焦点分屏）', `${p.tile}px · 圆角 27%`],
    ['后卡每层', `缩小 ${p.shrink}px · 右移 ${p.step}px`],
    ['可见露边', `${visible}px / 层`],
    ['卡片间隔', '1px 行底色环'],
    ['最多层数', `${MAX_LAYERS} 层，超出显示总数`],
    ['图标槽 / 图文间距', `${p.slot}px / ${p.gap}px`],
  ].map(([k, v]) => `<li><span>${k}</span><code>${v}</code></li>`).join('');
  document.querySelectorAll('[data-preset]').forEach((b) => b.classList.toggle('on', b.dataset.preset === state.preset));
  document.querySelectorAll('[data-theme]').forEach((b) => b.classList.toggle('on', document.body.classList.contains('light') === (b.dataset.theme === 'light')));
  document.getElementById('grid').classList.toggle('on', state.grid);
}

document.addEventListener('click', (e) => {
  const t = e.target.closest('[data-pane],[data-stack],[data-sel],[data-preset],[data-theme],#add,#reset,#grid');
  if (!t) { if (state.open !== -1) { state.open = -1; render(); } return; }
  if (t.dataset.pane) {
    const r = state.rows[+t.dataset.row];
    r.focus = +t.dataset.pane; state.open = -1;
  } else if (t.dataset.stack) {
    const i = +t.dataset.stack;
    state.sel = i; state.open = state.open === i ? -1 : i;
  } else if (t.dataset.sel) {
    state.sel = +t.dataset.sel; state.open = -1;
  } else if (t.dataset.preset) {
    state.preset = t.dataset.preset;
  } else if (t.dataset.theme) {
    document.body.classList.toggle('light', t.dataset.theme === 'light');
  } else if (t.id === 'add') {
    const r = state.rows[state.sel];
    const cycle = ['claude', 'terminal', 'codex', 'pi'];
    if (r.panes.length >= 6) { r.panes = [r.panes[r.focus]]; r.focus = 0; }
    else r.panes.push(cycle[r.panes.length % cycle.length]);
  } else if (t.id === 'reset') {
    state.rows = structuredClone(START); state.sel = 0; state.open = -1;
  } else if (t.id === 'grid') {
    state.grid = !state.grid;
  }
  render();
});

render();
