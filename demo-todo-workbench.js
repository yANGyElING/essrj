// Rendering + motion for demo-todo-workbench.html. Data lives in demo-todo-workbench.data.js.
const $ = s => document.querySelector(s);
const $$ = s => [...document.querySelectorAll(s)];
const esc = s => String(s).replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
const state = { view: 'todo', activeTab: null, project: 'all', kind: 'all', query: '', expanded: {} };
const EASE = 'cubic-bezier(.16, 1, .3, 1)';
const reduced = () => matchMedia('(prefers-reduced-motion: reduce)').matches;

// One stroke family (24px grid, 2px round stroke) for every glyph.
const PATHS = {
  play: '<path d="M7 4.5v15l12-7.5z" fill="currentColor" stroke="none"/>',
  pause: '<rect x="6" y="4.5" width="4" height="15" rx="1"/><rect x="14" y="4.5" width="4" height="15" rx="1"/>',
  check: '<path d="M20 6 9 17l-5-5"/>',
  x: '<path d="M18 6 6 18M6 6l12 12"/>',
  edit: '<path d="M16.5 3.5a2.1 2.1 0 1 1 3 3L8 18l-4 1 1-4z"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  more: '<circle cx="5" cy="12" r="1.3" fill="currentColor"/><circle cx="12" cy="12" r="1.3" fill="currentColor"/><circle cx="19" cy="12" r="1.3" fill="currentColor"/>',
  search: '<circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/>',
  sun: '<circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/>',
  moon: '<path d="M20 14.5A8 8 0 1 1 9.5 4a6.5 6.5 0 0 0 10.5 10.5z"/>',
  term: '<rect x="3" y="5" width="18" height="14" rx="2.5"/><path d="m7.5 10 3 2-3 2M13 15h3.5"/>',
  chat: '<path d="M21 11.5a8.5 8.5 0 0 1-8.5 8.5H5l-3 2v-7.5A8.5 8.5 0 0 1 10.5 6H13"/><path d="M16 3v6M13 6h6"/>',
  cal: '<rect x="3.5" y="5" width="17" height="15.5" rx="3"/><path d="M8 3v4M16 3v4M3.5 10h17"/>',
  resume: '<path d="M7 4.5v15l12-7.5z"/>',
};
const ico = (name, cls = '') => `<svg class="i ${cls}" viewBox="0 0 24 24" aria-hidden="true">${PATHS[name]}</svg>`;
const bars = n => `<svg class="i" viewBox="0 0 12 12" aria-hidden="true">${[0, 1, 2].map(i =>
  `<rect x="${1 + i * 4}" y="${8 - i * 3}" width="2.2" height="${3 + i * 3}" rx="1" fill="currentColor" stroke="none" opacity="${i < n ? 1 : .28}"/>`).join('')}</svg>`;

function toast(msg) {
  const t = $('#toast');
  t.innerHTML = ico('check') + '<span>' + esc(msg) + '</span>';
  t.classList.add('show');
  clearTimeout(toast.t);
  toast.t = setTimeout(() => t.classList.remove('show'), 2600);
}

// A count that changes rolls its new value in from below.
function tick(el, value) {
  if (!el) return;
  const next = String(value);
  if (el.textContent === next) return;
  const first = el.textContent === '';
  el.textContent = next;
  if (first) return;
  el.animate(reduced()
    ? [{ opacity: .2 }, { opacity: 1 }]
    : [{ transform: 'translateY(70%)', opacity: 0 }, { transform: 'none', opacity: 1 }],
    { duration: 260, easing: EASE });
}

// ── sidebar. New tab rows are revealed left-to-right: the session the task just became.
const seenTabs = new Set();
function renderSide() {
  const open = ideas.filter(t => ['pending', 'running', 'paused'].includes(t.status)).length;
  tick($('#todo-count'), open);
  $('#nav-todo').classList.toggle('on', state.view === 'todo');
  $('#tabs').innerHTML = tabs.map(t => `
    <div class="tab${state.view === 'term' && state.activeTab === t.id ? ' on' : ''}" data-tab="${t.id}" role="button" tabindex="0">
      ${ico('term')}<span class="label">${esc(t.title)}</span>${t.status ? `<span class="dot ${t.status}" title="${t.status === 'running' ? '运行中' : '等你操作'}"></span>` : ''}
    </div>`).join('');
  $$('[data-tab]').forEach(el => {
    const id = el.dataset.tab;
    if (seenTabs.has(id)) return;
    if (seenTabs.size) {
      el.animate(reduced()
        ? [{ opacity: 0 }, { opacity: 1 }]
        : [{ opacity: 0, clipPath: 'inset(0 100% 0 0 round 6px)', background: 'var(--active)' },
           { opacity: 1, clipPath: 'inset(0 0 0 0 round 6px)', background: 'var(--active)', offset: .7 },
           { opacity: 1, clipPath: 'inset(0 0 0 0 round 6px)', background: 'transparent' }],
        { duration: 900, delay: 220, easing: EASE, fill: 'backwards' });
    }
    seenTabs.add(id);
  });
}

// ── workbench header: title + live summary on the left, search + create on the right, filters below
function visible() {
  const q = state.query.trim().toLowerCase();
  return ideas.filter(t => (state.project === 'all' || t.project === state.project)
    && (state.kind === 'all' || t.kind === state.kind)
    && (!q || (t.title + t.body + t.id).toLowerCase().includes(q)));
}
function fchip(group, value, label, ink) {
  const on = state[group] === value;
  return `<button class="fchip${on ? ' on' : ''}" data-f="${group}" data-v="${value}" aria-pressed="${on}">${ink ? `<i class="dot" style="background:${ink}"></i>` : ''}${esc(label)}</button>`;
}
function summaryHtml() {
  const n = s => ideas.filter(t => t.status === s).length;
  const waiting = ideas.filter(t => t.status === 'running' && t.waiting).length;
  return `<span><i class="dot running"></i><b data-n="running">${n('running')}</b> 进行中</span>`
    + (waiting ? `<span style="color:var(--wait)"><i class="dot waiting"></i><b data-n="waiting">${waiting}</b> 等你操作</span>` : '')
    + `<span><b data-n="pending">${n('pending')}</b> 待办</span><span><b data-n="paused">${n('paused')}</b> 已暂停</span>`;
}
function renderHead() {
  return `<div class="wb-head">
    <div class="wb-top">
      <div class="wb-title"><h1>Todo</h1><div class="summary" id="summary">${summaryHtml()}</div></div>
      <label class="search-wrap">${ico('search')}<input class="search" id="search" placeholder="搜索任务、编号…" value="${esc(state.query)}"></label>
      <button class="btn" data-act="new" title="新建任务（N）">${ico('plus')}新建任务</button>
    </div>
    <div class="wb-filters">
      <div class="fgroup">${fchip('project', 'all', '全部项目')}${Object.entries(PROJECTS).map(([k, p]) => fchip('project', k, p.name)).join('')}</div>
      <span class="fsep"></span>
      <div class="fgroup">${fchip('kind', 'all', '全部类型')}${Object.entries(KINDS).map(([k, t]) => fchip('kind', k, t.label, t.ink)).join('')}</div>
    </div>
  </div>`;
}

// ── cards
function footerOf(t) {
  const p = PROJECTS[t.project];
  const left = `<span class="av">${p.av}</span><span>${esc(p.name)}</span><span class="tid">#${t.id}</span><span class="sp"></span>`;
  switch (t.status) {
    case 'pending': return left;
    case 'running': return left + (t.waiting
      ? `<span class="state" style="color:var(--wait)"><i class="dot waiting"></i>等你操作</span>`
      : `<span class="state" style="color:var(--run)"><i class="dot running"></i>${t.since || '刚刚'}</span>`)
      + `<button class="btn sm act ghost-keep" data-act="open" data-id="${t.id}" title="打开 pi 标签页">${ico('term')}</button>`;
    case 'paused': return left + `<button class="btn sm act" data-act="continue" data-id="${t.id}">${ico('resume')}继续</button>`;
    case 'implemented': return left + `<span class="state" style="color:var(--done)">${ico('check')}已完成</span>`;
    case 'discarded': return left + `<span class="state">${ico('x')}已废弃</span>`;
  }
}
function card(t) {
  const ty = KINDS[t.kind], pr = PRIORITY[t.priority];
  const closed = t.status === 'implemented' || t.status === 'discarded';
  return `<div data-status="${t.status}" class="card${closed ? ' closed-card' : ''}${t.status === 'discarded' ? ' discarded' : ''}" draggable="true" data-card="${t.id}" tabindex="0">
    <button class="menu-btn" data-act="menu" data-id="${t.id}" aria-label="更多操作">${ico('more')}</button>
    <div class="chips">
      <span class="chip type" style="color:${ty.ink}">${ty.label}</span>
      <span class="chip" style="${t.priority === 'high' ? 'color:var(--bug)' : ''}">${bars(pr.bars)}${pr.label}</span>
      <span class="chip">${ico('cal')}${t.created}</span>
    </div>
    <div class="ct">${esc(t.title)}</div>
    ${t.body ? `<div class="cs">${esc(t.body)}</div>` : ''}
    <div class="cf">${footerOf(t)}</div>
    ${t.status === 'pending' ? `<div class="card-actions">
      <button class="btn sm act ghost-keep" data-act="chat" data-id="${t.id}" title="澄清目标，不授权实施">${ico('chat')}聊一聊</button>
      <button class="btn sm act" data-act="start" data-id="${t.id}" title="确认目标后授权实施">${ico('play')}开始</button>
    </div>` : ''}
  </div>`;
}

const EMPTY = {
  pending: ['没有待办', '把想到的事情记成 Emma idea；先「聊一聊」澄清目标，确认后再「开始」。', '新建任务', 'new'],
  running: ['没有进行中的任务', '在待办里点「开始」，pi 会在新标签页里按 idea 干活。'],
  paused: ['没有暂停的任务', '暂停 = Emma stash：pi 写好 handoff 后现场被暂存，可以随时继续。'],
  closed: ['还没有关闭的任务', 'Emma 会话 completed / released 后进入这里，已废弃的 idea 也收在这列。'],
};
function emptyCard(col) {
  const [h, p, btn, act] = EMPTY[col];
  return `<div class="empty">
    <div class="illus"><i style="left:14px;top:14px;width:58px;height:76px"></i><i style="left:80px;top:14px;width:58px;height:52px"></i>
      <i style="left:146px;top:14px;width:58px;height:34px"></i><b>${ico('plus')}</b></div>
    <h4>${h}</h4><p>${p}</p>${btn ? `<p><button class="btn sm" data-act="${act}">${ico('plus')}${btn}</button></p>` : ''}
  </div>`;
}
function boardHtml() {
  const list = visible();
  return COLUMNS.map(c => {
    const items = list.filter(t => c.match.includes(t.status));
    const open = state.expanded[c.id];
    const shown = open ? items : items.slice(0, VISIBLE_PER_COLUMN);
    const rest = items.length - shown.length;
    return `<div class="col" data-col="${c.id}">
      <div class="col-head">${c.title}<span class="n">${items.length}</span><span class="sp"></span>
        <button class="more" data-act="colmenu" data-col="${c.id}" aria-label="列操作">${ico('more')}</button></div>
      <div class="cards">
        ${items.length ? shown.map(card).join('') : emptyCard(c.id)}
        ${rest > 0 ? `<button class="more-row" data-act="expand" data-col="${c.id}">还有 ${rest} 个</button>` : ''}
        ${open && items.length > VISIBLE_PER_COLUMN ? `<button class="more-row" data-act="expand" data-col="${c.id}">收起</button>` : ''}
      </div></div>`;
  }).join('');
}

// ── render with motion
// FLIP: snapshot card rects, re-render, then play each card from where it was.
// A card that changed column travels as a lifted ghost above the board (columns clip their own overflow).
const cssVar = n => getComputedStyle(document.body).getPropertyValue(n).trim();
function snap() {
  const m = new Map();
  $$('[data-card]').forEach(el => m.set(el.dataset.card, el.getBoundingClientRect()));
  return m;
}
function counts() {
  const m = {};
  $$('.col[data-col]').forEach(c => { m['col:' + c.dataset.col] = c.querySelector('.n').textContent; });
  $$('[data-n]').forEach(b => { m['sum:' + b.dataset.n] = b.textContent; });
  return m;
}
function rollCounts(prev) {
  const roll = (key, el) => {
    if (!el || prev[key] === undefined || prev[key] === el.textContent) return;
    const next = el.textContent; el.textContent = prev[key]; tick(el, next);
  };
  $$('.col[data-col]').forEach(c => roll('col:' + c.dataset.col, c.querySelector('.n')));
  $$('[data-n]').forEach(b => roll('sum:' + b.dataset.n, b));
}
function ring(el) {
  const c = cssVar('--focus');
  el.animate([{ boxShadow: `0 0 0 2px ${c}` }, { boxShadow: `0 0 0 2px ${c}`, offset: .5 }, { boxShadow: '0 0 0 2px transparent' }],
    { duration: 1100, easing: 'ease-out' });
}
function flip(before, focusId) {
  if (focusId) document.querySelector(`[data-card="${focusId}"]`)?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  $$('[data-card]').forEach(el => {
    const id = el.dataset.card, a = before.get(id), b = el.getBoundingClientRect();
    if (!a) {
      if (!before.size) return;
      el.animate(reduced() ? [{ opacity: 0 }, { opacity: 1 }]
        : [{ opacity: 0, transform: 'translateY(8px) scale(.98)' }, { opacity: 1, transform: 'none' }],
        { duration: 320, easing: EASE });
      if (id === focusId) ring(el);
      return;
    }
    const dx = a.left - b.left, dy = a.top - b.top;
    if ((Math.abs(dx) < 1 && Math.abs(dy) < 1) || reduced()) { if (id === focusId) ring(el); return; }
    if (Math.abs(dx) < 40) { // same column: slide into the gap
      el.animate([{ transform: `translateY(${dy}px)` }, { transform: 'none' }], { duration: 320, easing: EASE });
      return;
    }
    const ghost = el.cloneNode(true);
    Object.assign(ghost.style, { position: 'fixed', left: b.left + 'px', top: b.top + 'px', width: b.width + 'px', height: b.height + 'px',
      margin: 0, zIndex: 25, pointerEvents: 'none' });
    $('.win').appendChild(ghost);
    el.style.visibility = 'hidden';
    const lift = cssVar('--lift'), rest = cssVar('--shadow');
    ghost.animate([
      { transform: `translate(${dx}px, ${dy}px)`, boxShadow: rest },
      { transform: `translate(${dx * .45}px, ${dy * .45 - 10}px) scale(1.03) rotate(${dx > 0 ? 1 : -1}deg)`, boxShadow: lift, offset: .45 },
      { transform: 'none', boxShadow: rest },
    ], { duration: 620, easing: EASE }).onfinish = () => { ghost.remove(); el.style.visibility = ''; ring(el); };
  });
}
function enterBoard() {
  if (reduced()) return;
  $$('.wb-head, .col').forEach((el, i) => el.animate(
    [{ opacity: 0, transform: 'translateY(8px)' }, { opacity: 1, transform: 'none' }],
    { duration: 380, delay: i * 45, easing: EASE, fill: 'backwards' }));
}
function keepScroll(fn) {
  const x = $('#board')?.scrollLeft || 0;
  const ys = Object.fromEntries($$('.col[data-col]').map(c => [c.dataset.col, c.querySelector('.cards').scrollTop]));
  fn();
  if ($('#board')) $('#board').scrollLeft = x;
  $$('.col[data-col]').forEach(c => { c.querySelector('.cards').scrollTop = ys[c.dataset.col] || 0; });
}
function renderCards(focusId) {
  const before = snap(), prev = counts();
  keepScroll(() => { $('#board').innerHTML = boardHtml(); $('#summary').innerHTML = summaryHtml(); });
  rollCounts(prev);
  flip(before, focusId);
}
function render(opts = {}) {
  renderSide();
  const wasTodo = !$('#view-todo').classList.contains('hidden') && $('#board');
  $('#view-todo').classList.toggle('hidden', state.view !== 'todo');
  $('#view-term').classList.toggle('hidden', state.view !== 'term');
  if (state.view !== 'todo') return;
  if (!wasTodo) {
    $('#view-todo').innerHTML = renderHead() + `<div class="board" id="board">${boardHtml()}</div>`;
    wireSearch();
    return enterBoard();
  }
  if (opts.head) { // filter chips: rebuild the header in place, cards animate to their new places
    const before = snap(), prev = counts();
    keepScroll(() => { $('#view-todo').innerHTML = renderHead() + `<div class="board" id="board">${boardHtml()}</div>`; });
    wireSearch(); rollCounts(prev); return flip(before);
  }
  renderCards(opts.focus);
}
function wireSearch() {
  $('#search').oninput = e => { state.query = e.target.value; renderCards(); };
}

// ── status transitions (what each action is allowed from). Emma owns implemented;
// tty7 only starts, continues, stashes (pause) and discards.
const ACTIONS = [
  { id: 'chat', icon: 'chat', label: '聊一聊', from: ['pending'], hint: '不授权实施' },
  { id: 'start', icon: 'play', label: '开始', from: ['pending'] },
  { id: 'continue', icon: 'resume', label: '继续', from: ['paused'] },
  { id: 'open', icon: 'term', label: '打开', from: ['running'], hint: '定位标签页' },
  { id: 'pause', icon: 'pause', label: '暂停', from: ['running'], hint: 'Emma stash' },
  { id: 'discard', icon: 'x', label: '废弃', from: ['pending', 'running', 'paused'] },
];
function setStatus(t, status, msg) {
  const tab = tabs.find(x => x.id === t.tab);
  if (tab) tab.status = status === 'running' ? 'running' : null;
  t.status = status; delete t.waiting;
  render({ focus: t.id });
  if (msg) toast(msg);
}

// ── layer: popovers scale from their anchor; everything leaves faster than it arrived
function closeLayer() {
  $$('#layer > .pop:not(.out)').forEach(el => {
    el.classList.add('out');
    if (reduced()) return el.remove();
    el.animate([{ opacity: 1 }, { opacity: 0, transform: 'scale(.97)' }], { duration: 100, easing: 'cubic-bezier(.4,0,1,1)', fill: 'forwards' })
      .onfinish = () => el.remove();
  });
  $$('#layer > .scrim:not(.out)').forEach(s => {
    s.classList.add('out');
    setTimeout(() => s.remove(), 140);
  });
}
function popMenu(anchor, html) {
  closeLayer();
  const r = anchor.getBoundingClientRect();
  const el = document.createElement('div');
  el.className = 'pop'; el.innerHTML = html;
  $('#layer').appendChild(el);
  const w = el.offsetWidth, h = el.offsetHeight;
  const below = r.bottom + 4 + h < innerHeight;
  el.style.left = Math.max(8, Math.min(r.right - w, innerWidth - w - 8)) + 'px';
  el.style.top = (below ? r.bottom + 4 : r.top - h - 4) + 'px';
  el.style.transformOrigin = below ? 'top right' : 'bottom right';
  el.animate(reduced() ? [{ opacity: 0 }, { opacity: 1 }]
    : [{ opacity: 0, transform: `scale(.96) translateY(${below ? -4 : 4}px)` }, { opacity: 1, transform: 'none' }],
    { duration: 180, easing: EASE });
}
function cardMenu(anchor, t) {
  popMenu(anchor, `<div class="it" data-act="edit" data-id="${t.id}">${ico('edit')}编辑<span class="k">双击卡片</span></div><div class="sep"></div>`
    + ACTIONS.map(a => `<div class="it${a.id === 'discard' ? ' danger' : ''}${a.from.includes(t.status) ? '' : ' off'}" data-act="${a.id}" data-id="${t.id}">${ico(a.icon)}${a.label}${a.hint ? `<span class="k">${a.hint}</span>` : ''}</div>`).join(''));
}
function openModal(html, onClick) {
  closeLayer();
  const scrim = document.createElement('div');
  scrim.className = 'scrim';
  scrim.innerHTML = `<div class="modal" role="dialog" aria-modal="true">${html}</div>`;
  scrim.addEventListener('click', e => onClick(e, scrim));
  $('#layer').appendChild(scrim);
  return scrim;
}
function closeModal(scrim) {
  scrim.classList.add('out');
  setTimeout(() => scrim.remove(), 140);
}

// ── new / edit dialog
function seg(name, options, current) {
  return `<div class="seg" data-seg="${name}">${Object.entries(options).map(([k, o]) =>
    `<button type="button" class="opt${k === current ? ' on' : ''}" data-v="${k}" style="${o.ink ? `--ink:${o.ink}` : ''}">${o.ink ? `<i style="background:${o.ink}"></i>` : ''}${o.bars ? bars(o.bars) : ''}${o.label}</button>`).join('')}</div>`;
}
function openEditor(t) {
  const draft = t ? { ...t } : { title: '', body: '', kind: 'feature', priority: 'medium', project: state.project === 'all' ? 'essrj' : state.project };
  const scrim = openModal(`
    <h3>${t ? '编辑想法 · #' + t.id : '新建想法'}</h3>
    <div class="field"><label for="f-body">原文</label>
      <textarea id="f-body"${t ? ' readonly' : ''} placeholder="想到什么就写什么，原文会原样存进 ~/.emma/ideas。例如：Recent 列表超过 20 条后加一个过滤输入框">${esc(draft.body)}</textarea>
      <div class="hint">${t ? '原文只读；可以更新理解、类型、项目和优先级。' : '保存后原文不再改写；目标还不清楚时，可以先保存并聊一聊。'}</div></div>
    <div class="field"><label for="f-title">梳理后的理解</label><textarea id="f-title" placeholder="留空时先用原文，聊清楚后再整理目标与验收标准">${esc(draft.title)}</textarea></div>
    <div class="field"><label>类型</label>${seg('kind', KINDS, draft.kind)}</div>
    <div class="row2">
      <div class="field"><label for="f-project">关联项目</label><select id="f-project">${Object.entries(PROJECTS).map(([k, p]) =>
        `<option value="${k}"${k === draft.project ? ' selected' : ''}>${p.name} — ${p.path}</option>`).join('')}</select></div>
      <div class="field" style="flex:0 0 auto"><label>优先级</label>${seg('priority', PRIORITY, draft.priority)}</div>
    </div>
    <div class="actions"><button class="btn ghost" data-m="cancel">取消</button>
      ${t ? '' : `<button class="btn ghost" data-m="save-chat">${ico('chat')}保存并聊一聊</button>`}<button class="btn" data-m="save">保存</button></div>`,
  (e, scrim) => {
    if (e.target === scrim) return closeModal(scrim);
    const opt = e.target.closest('.opt');
    if (opt) {
      draft[opt.parentElement.dataset.seg] = opt.dataset.v;
      opt.parentElement.querySelectorAll('.opt').forEach(o => o.classList.toggle('on', o === opt));
      return;
    }
    const m = e.target.closest('[data-m]')?.dataset.m;
    if (!m) return;
    if (m === 'cancel') return closeModal(scrim);
    draft.body = t ? t.body : scrim.querySelector('#f-body').value;
    const understanding = scrim.querySelector('#f-title').value;
    draft.title = understanding.trim() ? understanding : draft.body;
    draft.project = scrim.querySelector('#f-project').value;
    if (!draft.body.trim()) {
      const f = scrim.querySelector('#f-body'); f.focus();
      if (!reduced()) f.animate([{ transform: 'translateX(0)' }, { transform: 'translateX(-4px)' }, { transform: 'translateX(4px)' }, { transform: 'translateX(0)' }], { duration: 240 });
      return toast('先写一点原文');
    }
    closeModal(scrim);
    if (t) { Object.assign(t, draft); render({ focus: t.id }); return toast('演示：已保存想法，原文保留'); }
    const created = { ...draft, id: newId(), status: 'pending', created: today() };
    ideas.unshift(created);
    state.expanded.pending = state.expanded.pending || false;
    render({ focus: created.id });
    if (m === 'save-chat') setTimeout(() => confirmChat(created), 180); else toast(`已添加到待办 · #${created.id}`);
  });
  scrim.querySelector('#f-body').focus();
}

// ── clarification is not execution: keep the idea pending and use a separate tab.
function confirmChat(t) {
  if (t.chatTab && tabs.some(tab => tab.id === t.chatTab)) return showTerminal(t.chatTab);
  openModal(`
    <h3>先聊一聊 · ${esc(t.title)}</h3>
    <div class="preview">${promptFor(t)}

<span class="k">boundary</span>  只澄清目标、范围和验收标准。
不修改项目文件，不启动实施；聊清楚后回到 Todo 更新理解，再点「开始」。</div>
    <div class="hint" style="margin:-6px 0 14px">想法仍留在待办。这次对话不授权实施，也不会增加新的 Emma 状态。</div>
    <div class="actions"><button class="btn ghost" data-m="cancel">取消</button><button class="btn" data-m="chat">${ico('chat')}打开澄清对话</button></div>`,
  (e, scrim) => {
    const m = e.target.closest('[data-m]')?.dataset.m;
    if (e.target === scrim || m === 'cancel') return closeModal(scrim);
    if (m !== 'chat') return;
    closeModal(scrim);
    t.chatTab = 'chat-' + t.id;
    tabs.push({ id: t.chatTab, title: t.title + ' · 聊一聊', status: null });
    showTerminal(t.chatTab);
  });
}

// ── start / continue: show exactly what pi receives, then launch it in a new tab
function promptFor(t) {
  const p = PROJECTS[t.project];
  return `<span class="k">cwd</span>      ${esc(p.path)}
<span class="k">command</span>  tty7 pi
<span class="k">idea</span>     #${t.id} · ${KINDS[t.kind].label} · ${PRIORITY[t.priority].label} · ${esc(p.name)}
<span class="k">prompt</span>
${esc(t.title)}

${esc(t.body || t.title)}`;
}
function confirmRun(t, resume) {
  openModal(`
    <h3>${resume ? '继续执行' : '交给 pi 执行'} · ${esc(t.title)}</h3>
    <div class="preview">${resume ? `<span class="k">session</span>  ${esc(t.session || '（尚无关联会话）')}\n<span class="k">cwd</span>      ${esc(PROJECTS[t.project].path)}` : promptFor(t)}</div>
    <div class="hint" style="margin:-6px 0 14px">${resume ? '恢复该 idea 关联的 Emma 会话。' : '点「开始执行」才授权实施：将在新标签页启动 pi，idea 标为 running。'}</div>
    <div class="actions"><button class="btn ghost" data-m="cancel">取消</button><button class="btn" data-m="go">${ico('play')}${resume ? '继续执行' : '开始执行'}</button></div>`,
  (e, scrim) => {
    const m = e.target.closest('[data-m]')?.dataset.m;
    if (e.target === scrim || m === 'cancel') return closeModal(scrim);
    if (m !== 'go') return;
    closeModal(scrim);
    let tab = tabs.find(x => x.id === t.tab);
    if (!tab) { tab = { id: 'tab-' + (tabs.length + 1) + '-' + t.id, title: t.title, status: 'running' }; tabs.push(tab); t.tab = tab.id; }
    tab.status = 'running'; t.since = '刚刚';
    setStatus(t, 'running', resume ? `已继续 Emma 会话：${t.title}` : `pi 已在新标签页启动：${t.title}`);
  });
}

function showTerminal(tabId) {
  state.view = 'term'; state.activeTab = tabId;
  const tab = tabs.find(x => x.id === tabId);
  const t = ideas.find(x => x.tab === tabId || x.chatTab === tabId);
  const clarifying = t && t.chatTab === tabId;
  $('#view-term').innerHTML = t
    ? `<span class="d">PS ${esc(PROJECTS[t.project].path)}&gt;</span> tty7 pi
<span class="p">pi</span> <span class="d">· claude-opus-5-5 · emma${clarifying ? ' · 澄清模式 · 未授权实施' : ''}</span>

<span class="g">›</span> [${KINDS[t.kind].label}] ${esc(t.title)}
  ${esc(t.body || '')}

${clarifying
  ? `<span class="p">先不改代码。你最希望解决的问题是什么？哪些现有行为需要保持？</span>
<span class="d">聊清楚后回到 Todo 更新理解，点「开始」才授权实施。想法仍在待办。</span>`
  : '<span class="d">● 正在阅读代码…</span>'}`
    : `<span class="d">PS D:\\Personal\\vibe-coding\\essrj&gt;</span> git status
On branch main
<span class="d">（普通终端标签页：${esc(tab.title)}）</span>`;
  render();
  $('#view-term').animate([{ opacity: 0 }, { opacity: 1 }], { duration: 160, easing: 'ease-out' });
}

// ── wiring
const byId = id => ideas.find(t => t.id === id);

document.addEventListener('click', e => {
  if (e.target.closest('.scrim')) return;
  if (e.target.closest('[data-view]')) { state.view = 'todo'; closeLayer(); return render(); }
  const tabEl = e.target.closest('[data-tab]');
  if (tabEl) { closeLayer(); return showTerminal(tabEl.dataset.tab); }
  const f = e.target.closest('[data-f]');
  if (f) { state[f.dataset.f] = f.dataset.v; return render({ head: true }); }
  const a = e.target.closest('[data-act]');
  if (!a || a.classList.contains('off')) { if (!e.target.closest('.pop')) closeLayer(); return; }
  const t = byId(a.dataset.id);
  const act = a.dataset.act;
  const action = ACTIONS.find(x => x.id === act);
  if (action && (!t || !action.from.includes(t.status))) return;
  if (act !== 'menu' && act !== 'colmenu') closeLayer();
  switch (act) {
    case 'new': return openEditor();
    case 'edit': return openEditor(t);
    case 'menu': return cardMenu(a, t);
    case 'colmenu': return popMenu(a, `<div class="it" data-act="new">${ico('plus')}新建任务</div><div class="it" data-act="expand" data-col="${a.dataset.col}">${ico('more')}${state.expanded[a.dataset.col] ? '收起' : '展开全部'}</div>`);
    case 'expand': state.expanded[a.dataset.col] = !state.expanded[a.dataset.col]; return render();
    case 'chat': return confirmChat(t);
    case 'start': return confirmRun(t);
    case 'continue': return confirmRun(t, true);
    case 'open': return showTerminal(t.tab);
    case 'pause': return setStatus(t, 'paused', '已请求 pi 暂存：handoff 完成后进入已暂停');
    case 'discard': return setStatus(t, 'discarded', '已废弃：idea 文件保留，可随时编辑');
  }
});
document.addEventListener('dblclick', e => {
  const c = e.target.closest('[data-card]');
  if (c && !e.target.closest('button')) openEditor(byId(c.dataset.card));
});
document.addEventListener('keydown', e => {
  if (e.key === 'Escape') return closeLayer();
  if (e.key === 'Enter' && e.target.matches('[role="button"]')) return e.target.click();
  if (e.key === 'n' && !e.target.closest('input,textarea,select') && state.view === 'todo' && !$('.scrim')) { e.preventDefault(); openEditor(); }
});

// Drag a card onto a column: the drop maps to the same transitions as the menu.
// Only running (start/continue) and paused (stash) are user-driven; closed comes from Emma.
let dragId = null;
document.addEventListener('dragstart', e => { const c = e.target.closest?.('[data-card]'); if (c) { dragId = c.dataset.card; c.classList.add('dragging'); } });
document.addEventListener('dragend', () => { dragId = null; $$('.dragging,.drop').forEach(x => x.classList.remove('dragging', 'drop')); });
document.addEventListener('dragover', e => {
  const col = e.target.closest?.('.col[data-col]'); if (!col || !dragId) return;
  e.preventDefault(); $$('.col.drop').forEach(x => x !== col && x.classList.remove('drop')); col.classList.add('drop');
});
document.addEventListener('drop', e => {
  const col = e.target.closest?.('.col[data-col]'); const t = dragId && byId(dragId); if (!col || !t) return;
  e.preventDefault();
  $$('.dragging,.drop').forEach(x => x.classList.remove('dragging', 'drop'));
  const target = col.dataset.col;
  if (COLUMNS.find(c => c.id === target).match.includes(t.status)) return;
  if (target === 'running') {
    if (t.status === 'pending') return confirmRun(t);
    if (t.status === 'paused') return confirmRun(t, true);
    return toast('只有待办或已暂停的 idea 能开始');
  }
  if (target === 'paused') return t.status === 'running' ? setStatus(t, 'paused', '已请求 pi 暂存：handoff 完成后进入已暂停') : toast('只有进行中的 idea 能暂停');
  toast(target === 'closed' ? '关闭状态由 Emma 会话决定，不能手动拖入' : '这个状态不能直接拖过去');
});

function paintTheme() {
  const light = document.body.classList.contains('light');
  $('#theme').innerHTML = light ? ico('moon') + '深色' : ico('sun') + '浅色';
}
$('#theme').onclick = () => { document.body.classList.toggle('light'); paintTheme(); };
paintTheme();
render();
