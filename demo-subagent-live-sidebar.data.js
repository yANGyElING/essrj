/* 剧本数据（demo-subagent-live-sidebar） */

// 单元格宽度：CJK / 全角 = 2 列
const cellW = (ch) => {
  const c = ch.codePointAt(0);
  return (c >= 0x1100 && c <= 0x115f) || (c >= 0x2e80 && c <= 0xa4cf) || (c >= 0xac00 && c <= 0xd7a3) ||
    (c >= 0xf900 && c <= 0xfaff) || (c >= 0xfe30 && c <= 0xfe4f) || (c >= 0xff00 && c <= 0xff60) ||
    (c >= 0xffe0 && c <= 0xffe6) ? 2 : 1;
};

/*
 * steps：think 思考 / tool 工具（file+add+del 记入 CHANGES）/ ask 等待批准 / say 输出 / done 结束
 */
const S_EVENTS = {
  kind: "Explore", title: "梳理子代理事件流", model: "haiku-5.5", tokens: 61000,
  steps: [
    { think: "先找子代理快照从哪里推进来", dur: 1400 },
    { tool: "Grep", arg: "SubagentSnapshot", dur: 900, res: "14 处 · 6 个文件" },
    { tool: "Read", arg: "src/agents/bridge.rs", dur: 700, res: "412 行" },
    { think: "bridge 按 seq 批量推 part，sidebar 只读 store", dur: 1600 },
    { tool: "Read", arg: "src/ui/sidebar_agents.rs", dur: 800, res: "638 行" },
    { tool: "Grep", arg: "fn on_part|PartKind::", dur: 900, res: "9 处" },
    { say: "事件流已有 tool_start / tool_end / text 三种 part，侧栏只缺按 run 订阅尾部的视图。" },
    { done: "找到 3 个接入点" },
  ],
};
const S_WIDTH = {
  kind: "Explore", title: "终端宽度与分栏策略", model: "haiku-5.5", tokens: 44000,
  steps: [
    { think: "终端 pane 的列数从哪里算", dur: 1200 },
    { tool: "Glob", arg: "src/terminal/**/*.rs", dur: 600, res: "23 个文件" },
    { tool: "Grep", arg: "fn resize|cols =", dur: 1000, res: "7 处" },
    { tool: "Read", arg: "src/terminal/pane.rs", dur: 900, res: "905 行" },
    { tool: "Edit", arg: "src/terminal/pane.rs", file: "src/terminal/pane.rs", add: 14, del: 3, dur: 900, res: "+14 −3" },
    { tool: "Bash", arg: "cargo check -p terminal", dur: 4200, res: "ok · 0 warnings" },
    { say: "侧栏占 36 列时主区需 ≥110 列，否则退到 28 列。" },
    { done: "宽度规则可直接复用" },
  ],
};
const S_BUILD = {
  kind: "general", title: "实现侧栏并自检", model: "sonnet-5.5", tokens: 142000,
  steps: [
    { think: "先搭面板骨架，再接事件流", dur: 1500 },
    { tool: "Write", arg: "src/ui/subagent_live.rs", file: "src/ui/subagent_live.rs", add: 186, del: 0, dur: 1300, res: "+186 行" },
    { tool: "Edit", arg: "src/terminal/pane.rs", file: "src/terminal/pane.rs", add: 6, del: 2, dur: 1000, res: "+6 −2" },
    { ask: "Bash", arg: "rm -rf target/tmp/wt", dur: 5000 },
    { tool: "Bash", arg: "rm -rf target/tmp/wt", dur: 800, res: "ok" },
    { tool: "Bash", arg: "cargo test -p ui subagent_", dur: 3600, res: "失败 · 2 failed", fail: true },
    { think: "宽字符截断差一列，修 fit()", dur: 1200 },
    { tool: "Edit", arg: "src/ui/subagent_live.rs", file: "src/ui/subagent_live.rs", add: 9, del: 4, dur: 900, res: "+9 −4" },
    { tool: "Bash", arg: "cargo test -p ui subagent_", dur: 3000, res: "ok · 41 passed" },
    { say: "侧栏已接上事件流，宽字符截断已修。" },
    { done: "实现完成 · 41 测试通过" },
  ],
};
const quick = (kind, title, tool, arg, res, extra = {}) => ({
  kind, title, model: "haiku-5.5", tokens: 12000 + title.length * 900,
  steps: [
    { think: `看一下${title}`, dur: 900 + title.length * 40 },
    { tool, arg, dur: 1400 + title.length * 120, res, ...extra },
    { done: res },
  ],
});
const S_MANY = [
  quick("Explore", "状态点样式", "Grep", "tdot|BADGE_WORKING", "31 处"),
  quick("Explore", "折叠动画曲线", "Grep", "TRANSITION_MS", "4 处"),
  quick("Bash", "跑 sidebar 单测", "Bash", "cargo test -p ui sidebar_", "38 passed"),
  quick("Explore", "主题色板来源", "Read", "src/theme/palette.rs", "220 行"),
  quick("general", "补 i18n 文案", "Edit", "locales/zh.toml", "+12 −0", { file: "locales/zh.toml", add: 12, del: 0 }),
];

// 场景：runs 的剧本与派发时刻，intro 是左侧主对话
const SCENES = {
  idle: {
    label: "空闲",
    runs: [],
    intro: [
      [["> ", "c-mauve b"], ["把 sidebar 的行距调小一点", "c-text"]],
      [],
      [["⏺ ", "c-green"], ["Read", "c-text b"], ["(src/ui/tab_sidebar.rs)", "c-sub"]],
      [["  ⎿ ", "c-faint"], ["读取 412 行", "c-ov"]],
      [],
      [["⏺ ", "c-green"], ["Edit", "c-text b"], ["(src/ui/tab_sidebar.rs)", "c-sub"]],
      [["  ⎿ ", "c-faint"], ["+3 −3", "c-ov"]],
      [],
      [["⏺ ", "c-text"], ["行高从 34 改成 30，间距同步收紧。没有派子代理，右侧侧栏不出现。", "c-text"]],
    ],
  },
  one: {
    label: "1 个",
    runs: [[S_BUILD, 1200]],
    intro: [
      [["> ", "c-mauve b"], ["实现子代理实时侧栏", "c-text"]],
      [],
      [["⏺ ", "c-text"], ["这件事比较独立，派一个 general 子代理去做。", "c-text"]],
      [],
    ],
  },
  three: {
    label: "3 个",
    runs: [[S_EVENTS, 1200], [S_WIDTH, 1600], [S_BUILD, 7800]],
    intro: [
      [["> ", "c-mauve b"], ["子代理执行时，把它们的实时过程放到终端右侧", "c-text"]],
      [],
      [["⏺ ", "c-text"], ["先并行派两个 Explore 摸清事件流和分栏宽度，再派一个 general 实现。", "c-text"]],
      [],
    ],
  },
  many: {
    label: "8 个",
    runs: [[S_EVENTS, 800], [S_WIDTH, 1000], [S_BUILD, 1400], ...S_MANY.map((s, i) => [s, 1600 + i * 700])],
    intro: [
      [["> ", "c-mauve b"], ["全面梳理侧栏相关代码并补齐测试", "c-text"]],
      [],
      [["⏺ ", "c-text"], ["拆成 8 个子任务并行处理。", "c-text"]],
      [],
    ],
  },
};
