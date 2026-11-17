// Sidebar session item demo · 两侧共用同一份数据，操作会同步到“当前”和“建议”。
const SVG = {
  claude: '<svg viewBox="0 0 32 32" fill="none" stroke="currentColor" stroke-width="3" stroke-linecap="round"><path d="M16 4v24M4 16h24M7.5 7.5l17 17M7.5 24.5l17-17"/></svg>',
  codex: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linejoin="round"><path d="M12 3l7.8 4.5v9L12 21l-7.8-4.5v-9z"/><path d="M9 10l2.5 2L9 14m4 0h3"/></svg>',
  pi: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"><path d="M5 7h14M9 7v11M15 7v8.5a2 2 0 0 0 3 1.7"/></svg>',
  shell: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m5 8 4 4-4 4m7 0h7"/></svg>',
  close: '<svg viewBox="0 0 10 10" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"><path d="M1.5 1.5l7 7m0-7l-7 7"/></svg>',
  split: '<svg viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.2"><rect x="1" y="2" width="10" height="8" rx="1.5"/><path d="M6 2v8"/></svg>',
  search: '<svg viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.4"><circle cx="5" cy="5" r="3.6"/><path d="m8 8 3 3" stroke-linecap="round"/></svg>',
};
const BRAND = { claude: '#D97757', codex: '#111111', pi: '#6E56CF' };
const CYCLE = ['working', 'waiting', 'done', 'error'];

const state = {
  active: 1,
  splitInMeta: false,
  nextId: 7,
  entering: null,
  changed: new Set(),
  rows: [
    { id: 1, agent: 'claude', task: '优化侧边栏会话条目', dir: 'essrj', proc: 'claude', status: 'working', unread: 0, panes: 2 },
    { id: 2, agent: 'codex', task: '修复 Windows 安装程序', dir: 'terminal-tools', proc: 'codex', status: 'waiting', unread: 0, panes: 1 },
    { id: 3, agent: 'pi', task: '整理任务状态提示', dir: 'agent-workspace', proc: 'pi', status: 'done', unread: 2, panes: 1 },
    { id: 4, agent: null, task: null, dir: 'essrj', proc: 'PowerShell', status: null, unread: 0, panes: 1 },
    { id: 5, agent: 'claude', task: '运行数据库迁移脚本', dir: 'backend', proc: 'claude', status: 'error', unread: 0, panes: 1 },
    { id: 6, agent: null, task: null, dir: 'app', proc: 'deploy@prod-01', status: null, unread: 0, panes: 3, ssh: true },
  ],
};

function avatar(r) {
  if (!r.agent) {
    return `<div class="avatar shell">${SVG.shell}${r.ssh ? '<i class="ssh"></i>' : ''}</div>`;
  }
  const edge = BRAND[r.agent] === '#111111' ? ' edge' : '';
  return `<div class="avatar${edge}" style="--brand:${BRAND[r.agent]}">${SVG[r.agent]}</div>`;
}

function status(r) {
  if (!r.status) return '';
  const body = r.status === 'done' && r.unread > 0
    ? `<span class="unread">${Math.min(r.unread, 9)}</span>`
    : `<i class="dot ${r.status}"></i>`;
  return body;
}

function rowHtml(r, v) {
  const next = v === 'next';
  const title = r.task || r.dir;
  // 当前：第二行永远是目录；没有任务标题时和标题重复。建议：此时改显示进程/主机。
  let meta = next ? (r.task ? r.dir : r.proc) : r.dir;
  const splitMeta = next && state.splitInMeta && r.panes > 1;
  if (splitMeta) meta += ` · <span class="split">${SVG.split}${r.panes}</span>`;
  const cls = ['row'];
  if (r.id === state.active) cls.push('active');
  if (r.status === 'waiting') cls.push('waiting');
  if (next && state.entering === r.id) cls.push('entering');
  const changed = next && state.changed.has(r.id) ? ' changed' : '';
  return `<div class="${cls.join(' ')}" data-id="${r.id}">
    ${avatar(r)}
    <div class="labels"><div class="title">${title}</div><div class="meta">${meta}</div></div>
    ${r.status ? `<span class="slot${changed}">${status(r)}</span>` : ''}
    ${r.panes > 1 && !splitMeta ? `<span class="panes" title="分屏数">${r.panes}</span>` : ''}
    <span class="close"><button type="button" aria-label="关闭会话">${SVG.close}</button></span>
  </div>`;
}

function placePill(list, animate) {
  const pill = list.querySelector('.pill');
  const row = list.querySelector('.row.active');
  if (!row) { pill.style.opacity = '0'; return; }
  pill.style.opacity = '';
  if (!animate) pill.style.transition = 'none';
  pill.style.top = row.offsetTop + 'px';
  pill.style.height = row.offsetHeight + 'px';
  if (!animate) { void pill.offsetTop; pill.style.transition = ''; }
}

// 行在做高度动画时，选中块逐帧跟随。
function trackPill(ms) {
  const until = performance.now() + ms;
  const step = () => {
    document.querySelectorAll('.list').forEach((l) => placePill(l, false));
    if (performance.now() < until) requestAnimationFrame(step);
  };
  requestAnimationFrame(step);
}

function render(animatePill = true) {
  document.querySelectorAll('.rail').forEach((rail) => {
    const v = rail.dataset.variant;
    const list = rail.querySelector('.list');
    list.querySelectorAll('.row').forEach((el) => el.remove());
    list.insertAdjacentHTML('beforeend', state.rows.map((r) => rowHtml(r, v)).join(''));
    placePill(list, animatePill);
  });
  state.entering = null;
  state.changed.clear();
}

function closeRow(id) {
  const idx = state.rows.findIndex((r) => r.id === id);
  if (idx < 0) return;
  if (state.active === id) {
    const n = state.rows[idx + 1] || state.rows[idx - 1];
    state.active = n ? n.id : null;
  }
  // 当前：立即消失，下方行直接跳上来。建议：160ms 收起。
  document.querySelectorAll(`.v-current .row[data-id="${id}"]`).forEach((el) => el.remove());
  document.querySelectorAll(`.v-next .row[data-id="${id}"]`).forEach((el) => el.classList.add('leaving'));
  document.querySelectorAll('.v-current .list').forEach((l) => placePill(l, true));
  trackPill(170);
  setTimeout(() => {
    state.rows.splice(state.rows.findIndex((r) => r.id === id), 1);
    render(false);
  }, 165);
}

function addRow() {
  const id = state.nextId++;
  state.rows.push({ id, agent: 'claude', task: null, dir: 'essrj', proc: 'claude', status: 'working', unread: 0, panes: 1 });
  state.active = id;
  state.entering = id;
  render(true);
  trackPill(200);
  // Agent 出概述后，标题从目录名换成任务标题。
  setTimeout(() => {
    const r = state.rows.find((x) => x.id === id);
    if (r) { r.task = '新会话：梳理需求'; render(false); }
  }, 1400);
}

function advance() {
  state.rows.forEach((r) => {
    if (!r.agent) return;
    const next = CYCLE[(CYCLE.indexOf(r.status) + 1) % CYCLE.length];
    r.status = next;
    r.unread = next === 'done' ? 1 : 0;
    state.changed.add(r.id);
  });
  render(false);
}

document.addEventListener('click', (e) => {
  const closeBtn = e.target.closest('.close button');
  const row = e.target.closest('.row');
  if (closeBtn && row) { e.stopPropagation(); closeRow(Number(row.dataset.id)); return; }
  if (e.target.closest('.panes')) return;
  if (row && !row.classList.contains('leaving')) {
    state.active = Number(row.dataset.id);
    render(true);
  }
});

document.getElementById('theme').onclick = () => document.body.classList.toggle('light');
document.getElementById('advance').onclick = advance;
document.getElementById('add').onclick = addRow;
document.getElementById('split').onchange = (e) => { state.splitInMeta = e.target.checked; render(false); };
document.querySelectorAll('.search').forEach((s) => { s.innerHTML = `${SVG.search}<span>搜索会话</span>`; });
render(false);
