// Mock data + renderers for demo-sidebar-recent-redesign.html.
const SVG = {
  shape: '<circle cx="12" cy="12" r="8" opacity="0.28"/><path d="M12 4 A8 8 0 0 1 20 12"/>',
  build: '<circle cx="12" cy="12" r="8" opacity="0.28"/><path d="M12 4 A8 8 0 0 1 20 12 A8 8 0 0 1 12 20 A8 8 0 0 1 4.6 15.5"/>',
  hunt: '<circle cx="12" cy="12" r="8" opacity="0.28"/><path d="M12 4 A8 8 0 0 1 20 12"/><circle cx="12" cy="12" r="2.2" fill="currentColor" stroke="none"/>',
  stash: '<circle cx="12" cy="12" r="8" opacity="0.25" stroke-dasharray="2.4 2.4"/><path d="M12 4 A8 8 0 0 1 20 12" opacity="0.8"/>',
  done: '<circle cx="12" cy="12" r="7.6" stroke="none" fill="currentColor"/><polyline points="8.4 12.4 10.9 14.9 15.6 9.6" stroke="#16171b"/>',
  bulb: '<path d="M9 18h6"/><path d="M10 21h4"/><path d="M12 3a6 6 0 0 0-4 10.5c.7.6 1 1.4 1 2.5h6c0-1.1.3-1.9 1-2.5A6 6 0 0 0 12 3z"/>',
  term: '<rect x="3" y="5" width="18" height="14" rx="2"/><path d="m7 10 3 2-3 2"/><path d="M13 15h4"/>',
  chev: '<path d="m9 6 6 6-6 6"/>',
};
const INK = { shape: 'var(--shape)', build: 'var(--build)', hunt: 'var(--hunt)', stash: 'var(--stash)', done: 'var(--done)', bulb: 'var(--muted)' };
const STAGE = { shape: '方案与计划', build: '实施与验证', hunt: '问题排查', stash: '已暂停', done: '已完成' };
const icon = (k, size = 15, ink = INK[k] || 'currentColor') =>
  `<svg class="ico" style="width:${size}px;height:${size}px;color:${ink}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round">${SVG[k]}</svg>`;

// live: the Pi session is open in a tab right now (status of that tab).
const sessions = [
  { stage: 'build', title: '修复任务标题同步', intent: '修复左侧 sidebar session title 没有根据 pi 执行的任务动态生成的问题', ago: '2m', seq: 41, tags: [['Bug', 'danger'], ['UI', 'build']], live: 'working' },
  { stage: 'shape', title: '重设计 Recent', intent: '帮我重新设计一下左侧 sidebar recent 中的整体设计', ago: '6m', seq: 42, tags: [['UI', 'build']], live: 'waiting' },
  { stage: 'hunt', title: '排查 OOM 编译失败', intent: 'cargo test 编译 tty7-app 时 rustc-LLVM ERROR: out of memory', ago: '3h', seq: 39, tags: [['Bug', 'danger'], ['Perf', 'hunt']] },
  { stage: 'stash', from: 'build', title: '侧栏图标尺寸', intent: '统一 sidebar session icon 尺寸，对齐 demo v9', ago: '1d', seq: 37, tags: [['UI', 'build'], ['Refactor', 'shape']] },
  { stage: 'build', title: '模型切换器动效', intent: '模型切换器下拉的进入/退出动效与 motion system 对齐', ago: '2d', seq: 35, tags: [['Feature', 'info'], ['UI', 'build']] },
];
const closed = [
  { stage: 'done', title: '状态点配色', intent: 'apply status dot palette', ago: '1d', seq: 40 },
  { stage: 'done', title: '移除 agents 分组', intent: 'remove agents group from sidebar', ago: '2d', seq: 38 },
  { stage: 'done', title: '运行中 tab 样式', intent: 'match running tab demo', ago: '3d', seq: 36 },
];
const ideas = [
  { title: 'Recent 支持搜索', ago: '4h' },
  { title: '任务标题由模型概括', ago: '1d' },
  { title: '子目录启动时解析项目根', ago: '1d' },
];
const tabs = [
  { title: '修复任务标题同步', dot: 'working', on: true },
  { title: '重设计 Recent', dot: 'waiting' },
  { title: 'essrj', dot: null },
];
const DOT = { working: 'var(--working)', waiting: 'var(--waiting)', done: 'var(--done)' };

const tabList = () => `<div class="tabs"><div class="cap"><span>SESSIONS</span></div>${tabs.map(t =>
  `<div class="tab${t.on ? ' on' : ''}">${icon('term', 14, 'var(--muted)')}<span class="grow">${t.title}</span>${t.dot ? `<span class="dot" style="background:${DOT[t.dot]}"></span>` : ''}</div>`).join('')}</div>`;

// ── 现状：标题 + 来源切换 + 进行中/已关闭切换 + 两行行（#序号 + 推测标签）
function renderOld() {
  const rows = sessions.map((s, i) => `
    <div class="old-row" style="${i === 1 ? 'background:var(--active)' : ''}">
      <span style="width:18px;display:grid;place-items:center">${icon(s.stage, 18)}</span>
      <div class="lines">
        <div class="t">${s.intent}</div>
        <div class="meta"><span class="num">#${s.seq}</span>${(s.tags || []).map(([l, c]) =>
          `<span class="chip" style="color:var(--${c});background:color-mix(in srgb, var(--${c}) 14%, transparent)">${l}</span>`).join('')}</div>
      </div>
      <span class="time">${s.ago}</span>
    </div>`).join('');
  document.getElementById('old').innerHTML = tabList() + `
    <div class="recent">
      <div class="cap"><span>最近</span>${icon('chev', 12, 'var(--dim)').replace('class="ico"', 'class="ico" style="transform:rotate(90deg)"')}</div>
      <div class="seg">
        <div class="groove"><div class="cell on">${icon('term', 12, 'var(--text)')}</div><div class="cell">${icon('bulb', 12, 'var(--muted)')}</div></div>
        <div class="groove"><div class="cell on">● 进行中 <span class="n">5</span></div><div class="cell">✓ 已关闭 <span class="n">3</span></div></div>
      </div>
      <div style="overflow:hidden">${rows}</div>
    </div>`;
}

// ── 新方案：一行标题；进行中在上、已完成折叠在底；单行 30px；在开 tab 的显示状态点
let showIdeas = false, closedOpen = false;
function tipOf(s) {
  const stage = s.stage === 'stash' && s.from ? `已暂停 · 暂停于${STAGE[s.from]}` : STAGE[s.stage];
  const live = s.live ? '\n已在标签页中打开 · 单击切换过去' : '\n单击恢复会话';
  return `${s.title}\n${stage} · ${s.ago} 前\n${s.intent}${live}`;
}
const newRow = s => `
  <div class="row tip${s.live ? ' live' : ''}${s.stage === 'stash' ? ' paused' : ''}" data-tip="${tipOf(s)}">
    ${icon(s.stage)}<span class="grow">${s.title}</span>
    ${s.live ? `<span class="live-dot" style="background:${DOT[s.live]}"></span>` : `<span class="time">${s.ago}</span>`}
  </div>`;
function renderNew() {
  const body = showIdeas
    ? ideas.map(i => `<div class="row tip" data-tip="${i.title}\n想法 · 待实现\n单击用这个想法开一个新任务">${icon('bulb')}<span class="grow">${i.title}</span><span class="time">${i.ago}</span></div>`).join('')
    : sessions.map(newRow).join('') + `
      <div class="fold${closedOpen ? ' open' : ''}" id="fold">${icon('chev', 11, 'var(--dim)').replace('class="ico"', 'class="ico chev"')}已完成 ${closed.length}</div>
      <div class="closed${closedOpen ? ' open' : ''}">${closed.map(newRow).join('')}</div>`;
  document.getElementById('new').innerHTML = tabList() + `
    <div class="recent">
      <div class="cap"><span>${showIdeas ? '想法' : '最近'}</span>
        <span class="tools"><span class="iconbtn${showIdeas ? ' on' : ''}" id="ideas" title="${showIdeas ? '回到最近会话' : '查看想法'}">${icon('bulb', 13, 'currentColor')}</span>
        ${icon('chev', 12, 'var(--dim)').replace('class="ico"', 'class="ico" style="transform:rotate(90deg)"')}</span></div>
      <div style="overflow:auto">${body}</div>
    </div>`;
  document.getElementById('ideas').onclick = () => { showIdeas = !showIdeas; renderNew(); };
  const fold = document.getElementById('fold');
  if (fold) fold.onclick = () => { closedOpen = !closedOpen; renderNew(); };
}

document.getElementById('notes').innerHTML = `
  <h3>现状的问题</h3>
  <ol>
    <li><span class="bad">控件叠了三层</span>：标题 → 来源切换（会话/想法）→ 进行中/已关闭切换，内容之前就占了约 60px。</li>
    <li><span class="bad">第二行信息价值低</span>：<code>#41</code> 是磁盘上的创建序号，用户不会用它找任务；Bug/UI 等标签是按关键词猜的，而且 Refactor、UI 借用了阶段色，和左侧阶段图标撞色。</li>
    <li><span class="bad">和标签页脱节</span>：已经开着的会话在列表里看不出来，双击总是新开一个 tab，同一个会话会重复打开。</li>
    <li><span class="bad">交互藏起来了</span>：单击只是"选中"，没有任何效果，双击才打开。</li>
    <li>48px 两行行高，底部区域通常只放得下 3～4 条。</li>
  </ol>
  <h3>新方案</h3>
  <ul>
    <li><span class="good">一层标题</span>：最近 + 灯泡（切到想法）+ 折叠箭头。去掉两个分段开关。</li>
    <li><span class="good">一个列表</span>：进行中/暂停的任务在上；已完成收进底部的「已完成 N」折叠行，默认收起。</li>
    <li><span class="good">单行 30px</span>：阶段图标 + 15 字 canonical 标题 + 右侧时间。标题和 tab、pane header 完全一致。</li>
    <li><span class="good">在开的会话显示状态点</span>（蓝=运行中、橙=等你操作），取代时间；单击切到那个 tab，不再重复打开。</li>
    <li><span class="good">单击即打开</span>，和上方 tab 行一致；完整 intent、阶段、暂停来源放进 tooltip。</li>
    <li>颜色只留给阶段图标和状态点，去掉标签 chip。</li>
  </ul>
  <h3>实现影响</h3>
  <ul>
    <li><code>RecentSession.id</code> 就是 pi session id，和 tab 的 <code>agent_session().session_id</code> 直接比对即可得到"在开"。</li>
    <li>删掉 <code>BucketGeometry</code> / <code>SourceGeometry</code> 两套分段控件、<code>recent_selected</code>、<code>classify_tags</code> 和 <code>seq</code>。</li>
    <li>保留现有的折叠、滚动、入场动画。</li>
  </ul>`;

renderOld();
renderNew();
