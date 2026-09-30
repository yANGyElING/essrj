# Design

## Direction

把左侧 sidebar 的 **RECENT** 区块从「Pi 的历史对话」改为「Emma 的 sessions」。

- **数据源**：从 `~/.pi/agent/sessions/--<cwd>--/*.jsonl`（当前工作区的 Pi 会话历史）换成项目内的
  `.emma/sessions/<时间戳>_<pi-session-id>/`。Emma 的 session 才是一次工作的真实单位——有明确的
  `intent`、阶段、产物与终止态；Pi 历史对话里一次随手测试就是一条记录，噪音大。
- **行布局**：单行，`左侧状态图标 → title → time`，行高 32px。状态由**统一尺寸的裸图标 +
  颜色**表达（14px 线性图标坐在现有 18px 槽里，不加底色）：
  compass=方向、list-checks=规划、package=构建、search=排查、zap=执行、archive=暂存、
  circle-check=完成。不用文字标签——标签长短不一，在窄侧栏里挤占 title 且不齐整。
  图标无文字自解释，故**必须挂 tooltip**（「含义不直观的图标提供 tooltip」
  是 .emma/specs/frontend/ui-foundations.md 的硬性要求）。
- time 沿用现有的紧凑相对时间（`now` / `12m` / `1h` / `2d`），等宽字体。
- **状态集合**（来自 `status.json` / `resume.json`，与 `.emma/runtime/workflow.cjs` 对齐）：
  shape（方向）、plan（规划）、build（构建）、direct（执行）、hunt（排查）、stashed（暂存）、completed（完成）。
  前五个是进行中的阶段，stashed 用灰色压低，**completed 用绿色**——
  direct 与 completed 同属绿色家族，靠图形（zap vs circle-check）区分「进行中 / 已完成」。
  暂存行统一显示 archive 图标（不按 lastCommand 变色），tooltip 里带出 lastCommand
  （如「暂存 · 规划」）——暂存是状态而非阶段，颜色压低已经足够区分。
- **「进行中」的额外信号**：当前 pi session 绑定的那条 Emma session（status.json 存在且最新）title 用
  sidebar_fg 提亮，其余用 muted_foreground。不再保留尾部状态圆点——信息已由状态图标承载。

## Constraints

- 侧栏默认 220px、最小 180px。单行放下状态图标 + time 后，220px 下 title 约 130px、180px 下约 90px，
  对中文长 intent 可读（文字标签方案同期只有约 75px / 35px）。
- 颜色必须走主题机制（`presets` 的 ansi/semantic seed + 对比度下限），13 个内置主题、明暗皆可读；
  demo 里用的是代表性数值，实现时不能硬编码 hex。
- 界面图标只用 Lucide 风格的 SVG，不用 emoji。
- 远程工作区在本地没有 `.emma`，该区块为空——与今天 Pi 扫描的限制一致。
- 保留现有交互：caption 折叠/展开及其动画、单击选中、双击打开。

## Rejected Alternatives

- **只过滤 Pi 历史而不换源**：Pi 的 session 不是工作单位，标题/意图信息也来自 Emma，过滤仍治标不治本。
- **文字标签（pill）表示状态**：标签宽度随文案长短变化（Done ~38px、Stashed ~56px），在窄侧栏里
  既挤占 title 又显得参差；图标尺寸统一、更友好。代价是可发现性，用 tooltip 补。
- **标签内嵌图标**：仍带文字，宽度问题不变。
- **双行 meta（title 一行、标签+时间一行）**：title 可读性最好，但行高 42px、可见行数下降；
  图标方案下单行已够用，无需牺牲密度。
- **彩底徽章（A2）**：图标落在 20px 淡彩底方块里、完成态实心绿——颜色收得更齐，但加了行内视觉
  重量；RECENT 区块定位比 tab 列表更轻量，裸图标与这个定位一致。
- **状态沿用圆点**：7 个状态无法仅靠色相区分（也不利于色觉障碍读者）。

## Risks

- stashed 的 session **没有 `status.json`**，要读 `resume.json`（`status: "stashed"`、`stashedAt`、
  `lastCommand`），否则会漏掉整整一类。
- `.emma/sessions` 每个 pi session 一个目录，会累积；沿用 `MAX_RECENT_SESSIONS = 20`，按时间倒序截断。
- title 取 intent 首行（对齐 `titleFromIntent` 的 120 字符上限），无 intent 时退回阶段名 / prd 标题。
- 图标无文字自解释，** learnability 靠 tooltip**：实现时状态图标须挂 tooltip（符合 frontend spec）；
  首次使用者需悬停才知道含义，这是采用图标的固有代价。
- **待定（留给 plan）**：双击一行该做什么？今天是 `pi --session <id>`；对 Emma session 更自然的是
  resume/adopt（`continue` 体系）。demo 不覆盖该交互。
- 空态文案（`SidebarNoRecentSessions`）是否要随数据源改写，留给 plan。

## Technical Design

- 新扫描器 `scan_emma_sessions(workspace_root)`：枚举 `.emma/sessions` 下 `^\d{14}_` 目录，
  `status.json` → 阶段 + `updatedAt`；否则 `resume.json` → `stashed` + `stashedAt`；
  title = intent 首行 / prd 摘要 / 阶段名；时间兜底用目录时间戳。倒序、截断 20。
- `sidebar_recent.rs`：尾部圆点取消；leading 由 clock 换成状态图标（14px，18px 槽），颜色取主题种子；
  挂 tooltip；title 颜色按 liveness 分两档。
- i18n：新增阶段 tooltip 文案 key（en/ja/zh），如「Emma · 方向选择」。
- Demo：`.emma/sessions/20260929054846_01a0ebb1-97d5-7551-8e41-02c0821274c8/demo.html`，
  含现状对照、A1（裸图标，已选定）、A2（彩底徽章）、浅色 + 中文 tooltip、180px 压力测试。
