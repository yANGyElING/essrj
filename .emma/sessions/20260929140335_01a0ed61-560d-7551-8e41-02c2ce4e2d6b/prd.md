# PRD · RECENT 区块改读 Emma sessions

## Goal

左侧 sidebar 的 RECENT 区块从「Pi 的历史对话」（`~/.pi/agent/sessions/--<cwd>--/*.jsonl`）改为「Emma 的
sessions」（项目内 `.emma/sessions/<时间戳>_<pi-session-id>/`）。Emma session 才是一次工作的真实单位
（有明确 intent、阶段、产物与终止态），Pi 历史里一次随手测试也是一条记录，噪音大。

方向已在 shape 阶段确认（见本 session `design.md` 与 `demo.html`）：单行布局、裸图标状态（A1）、
图标挂 tooltip、完成态绿色。

## Scope

### In

- 数据源替换：新扫描器读 `.emma/sessions`，替代现有 Pi jsonl 扫描（含旧扫描代码清理）。
- 行渲染：leading 状态图标（14px 于 18px 槽）+ 颜色；title + 紧凑相对时间；去掉尾部状态圆点。
- 状态集合：shape / plan / build / hunt / direct / stashed / completed（与 `.emma/runtime/workflow.cjs` 对齐）。
- 图标 tooltip（en/ja/zh 三语），符合 `.emma/specs/frontend/ui-foundations.md`「含义不直观的图标提供 tooltip」。
- 「进行中」信号：当前有打开终端绑定该 pi session 的行 title 提亮（sidebar_fg），其余 muted。
- 双击行为：走 Emma resume 体系（用户已确认 adopt 方向）。
- 空态文案随数据源改写（见 Decisions，gate 时再确认）。

### Out

- caption 折叠/展开动画、单击选中、滚动等现有交互：不变。
- `.emma/sessions` 的写入/管理：不变（仍由 Emma runtime 负责）。
- 远程工作区：本地无 `.emma`，区块为空（与今天一致）。

## Requirements

1. 扫描器枚举 `<workspace>/.emma/sessions` 下 `^\d{14}_` 目录：有 `status.json` → 阶段（`command` 优先，
   退回 `status`）+ `updatedAt`；否则 `resume.json` → stashed + `stashedAt`；时间兜底用目录名时间戳。
2. title = `intent` 首行（压空白、120 字符上限，对齐 `titleFromIntent`）；无 intent 时退回 `prd.md`
   的 `# ` 标题；再退回阶段名。
3. 倒序、截断 `MAX_RECENT_SESSIONS = 20`。
4. 状态图标用 Lucide 风格 SVG：compass / list-checks / package / search / zap / archive / circle-check；
   尺寸统一 14px，坐现有 18px 槽；颜色走主题机制（ansi/semantic 种子 + 对比度下限），不硬编码 hex。
5. completed 用 `cx.theme().success`（绿）；stashed 压低（muted）；进行中五阶段用可区分的种子色。
6. 双击行：在 workspace 根目录开新终端，运行 `pi --session <pi-session-id>`（id 取自 Emma 目录名
   `_` 后缀）——Pi 恢复该会话的完整上下文，Emma runtime 在 session_start 时按 pi session id 重新绑定
   该 Emma session，等价于 continue/adopt 的入口。
7. 单击选中、hover、选中底色、入场动画沿用现有实现。

## Acceptance Criteria

- 本项目（有多个 Emma session：shape/plan/direct/hunt/stashed 等真实样本）侧栏 RECENT 显示这些 session，
  每行 leading 图标 + 颜色表达阶段，title 为 intent 首行，时间为相对时间。
- 悬停状态图标出现 tooltip（当前语言的阶段名）。
- 完成态行图标为绿色 circle-check；stashed 行为灰色 archive，tooltip 含 lastCommand 信息。
- 双击一行打开新终端并恢复对应 pi 会话（Emma 绑定随 session_start 重建）。
- 远程工作区或无 `.emma` 目录时区块为空态，不报错。
- 13 个内置主题（明暗）下图标颜色可读（走 `clear_ink`/对比度下限机制，非硬编码）。
- `cargo check`、`cargo test` 通过（新扫描器有单元测试覆盖 stashed/completed/时间兜底/title 退回链）。

## Decisions

- 双击行为：**adopt/continue 方向**（用户本轮确认）。实现为 `pi --session <pi-id>` + Emma runtime
  自动重绑；不开新的空 Emma session。
- 空态文案：建议随数据源改写（如「暂无 Emma 会话」/ "No Emma sessions yet."），gate 时确认。
- 旧 Pi 扫描代码（`parse_session`、`read_session_edges`、`pi_session_folder` 等）随数据源替换删除，
  不保留双源。
