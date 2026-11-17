// Mock data for demo-todo-workbench.html. One idea = one ~/.emma/ideas/<uuid>.md file:
// `title` is the clarified understanding (card title), `body` the verbatim original text.
const KINDS = {
  feature: { label: 'Feature', ink: 'var(--feature)' },
  bug: { label: 'Bug', ink: 'var(--bug)' },
  enhance: { label: 'Enhance', ink: 'var(--enhance)' },
  refactor: { label: 'Refactor', ink: 'var(--refactor)' },
  docs: { label: 'Docs', ink: 'var(--docs)' },
};
const PRIORITY = { high: { label: '高', bars: 3 }, medium: { label: '中', bars: 2 }, low: { label: '低', bars: 1 } };
const PROJECTS = {
  essrj: { name: 'essrj', path: 'D:\\Personal\\vibe-coding\\essrj', av: 'ES' },
  emma: { name: 'emma', path: 'D:\\Personal\\vibe-coding\\emma', av: 'EM' },
  pi: { name: 'pi-tty7', path: 'C:\\Users\\YangYeLing\\.pi\\agent\\extensions\\tty7', av: 'PI' },
};
// Emma idea status: pending, running, paused, implemented, discarded. Implemented and
// discarded share 已关闭; discarded keeps a label and strikethrough.
const COLUMNS = [
  { id: 'pending', title: '待办', match: ['pending'] },
  { id: 'running', title: '进行中', match: ['running'] },
  { id: 'paused', title: '已暂停', match: ['paused'] },
  { id: 'closed', title: '已关闭', match: ['implemented', 'discarded'] },
];
const VISIBLE_PER_COLUMN = 4;

const newId = () => Array.from({ length: 8 }, () => '0123456789abcdef'[Math.floor(Math.random() * 16)]).join('');
const today = () => `${new Date().getMonth() + 1}月${new Date().getDate()}日`;

let ideas = [
  { id: 'a1f0c2d8', title: '子目录启动时解析项目根', body: 'pi 在 essrj/src 里启动时 emma:status.v1 查不到 title，需要先用 ideaProject 求根目录。', kind: 'bug', priority: 'high', project: 'emma', status: 'pending', created: '11月7日' },
  { id: '5b7e19c4', title: '任务标题由模型概括', body: '现在 title 只是 intent 前 15 个字符，改为调用模型生成「动作 + 对象」的短标题。', kind: 'enhance', priority: 'medium', project: 'emma', status: 'pending', created: '11月7日' },
  { id: '0d92ab6f', title: 'Recent 支持搜索', body: '侧栏 Recent 列表超过 20 条后很难找，加一个过滤输入框。', kind: 'feature', priority: 'low', project: 'essrj', status: 'pending', created: '11月6日' },
  { id: 'e4c7813a', title: '修复 17 个 app 测试', body: 'sidebar 改版后 fold_tests、pane_header 几何测试没跟着更新。', kind: 'bug', priority: 'medium', project: 'essrj', status: 'pending', created: '11月6日' },
  { id: '7a63d2e9', title: '统一状态点配色文档', body: '把 working / waiting / done 的色值写进 DESIGN.md。', kind: 'docs', priority: 'low', project: 'essrj', status: 'pending', created: '11月5日' },
  { id: '2f8b06d1', title: 'Todo 工作台', body: '侧栏顶部增加 Todo，右侧用 Rust 原生看板替换终端区域，数据读写 ~/.emma/ideas。', kind: 'feature', priority: 'high', project: 'essrj', status: 'running', created: '11月7日', tab: 'tab-2', since: '4 分钟', session: '.emma/sessions/20261107091201_todo-wb' },
  { id: 'c9d34e57', title: 'pi 扩展转发任务标题', body: '订阅 emma:workflow_changed.v1，查询 status.v1 后用 agent-hook 转发。', kind: 'enhance', priority: 'medium', project: 'pi', status: 'running', created: '11月7日', tab: 'tab-3', since: '12 分钟', waiting: true, session: '.emma/sessions/20261107085430_title-hook' },
  { id: '83b6f0a2', title: '模型切换器动效', body: '下拉进入/退出动效和 motion system 对齐。', kind: 'enhance', priority: 'low', project: 'essrj', status: 'paused', created: '11月4日', session: '.emma/sessions/20261104163012_model-switch' },
  { id: '6e05c9b3', title: '移除 agents 分组', body: '侧栏不再区分 agents 分组，统一按最近会话排序。', kind: 'refactor', priority: 'medium', project: 'essrj', status: 'implemented', created: '11月3日', session: '.emma/sessions/20261103101544_agents-group' },
  { id: '3c7e55b1', title: '旧版 resume.json 迁移', body: '决定不做，由 runtime 统一迁移。', kind: 'refactor', priority: 'low', project: 'emma', status: 'discarded', created: '11月2日' },
];

const tabs = [
  { id: 'tab-1', title: 'essrj', status: null },
  { id: 'tab-2', title: 'Todo 工作台', status: 'running' },
  { id: 'tab-3', title: 'pi 扩展转发任务标题', status: 'waiting' },
];
