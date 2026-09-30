# Implementation Plan · RECENT 改读 Emma sessions

## Approach

换数据源不动骨架：`app.rs` 的刷新/缓存/选中/双击链路（`recent_workspace_key` → `refresh_recent_sessions` → `show_recent_sessions` → `open_recent_session`）原样保留，只把 `RecentSession` 结构和扫描实现换掉。`RecentSession` 增加一个 `stage: EmmaStage` 枚举字段（`Shape/Plan/Build/Hunt/Direct/Stashed/Completed`），`id` 改存 pi session id（Emma 目录名 `_` 后缀），`cwd` 不再需要（扫描的就是当前 workspace），`updated_at` 语义改为「阶段文件时间戳，兜底目录名时间戳」。渲染层 `sidebar_recent.rs` 只改 leading 槽和尾部圆点两处，tooltip 从 cwd 改为阶段文案 + title。

## Steps

### T1 新扫描器 + EmmaStage 模型（替换 Pi 扫描）

- Change: 重写 `src/ui/recent_sessions.rs`：删除 `pi_session_folder`、`collect_files`、`read_session_edges*`、`parse_session`、`message_text`、`first_line`、`timestamp_value`、`parse_iso_timestamp`、`days_from_civil`（Pi jsonl 解析全部退役）；`scan_for_workspace` 改为枚举 `<workspace>/.emma/sessions` 下 `^\d{14}_` 目录。
- 每目录读取顺序：`status.json`（`command` 优先、退回 `status`，映射 `EmmaStage`；`updatedAt` ISO→unix 秒，解析失败退回文件 mtime）；无则 `resume.json`（stage=Stashed，`stashedAt`，tooltip 附 `lastCommand` 对应的阶段）；再无则跳过该目录（正在创建中的目录无状态文件）。`completed` 由 `status.json` 的 `status: "completed"` 得出。
- title：`status.json`/`resume.json` 的 `intent` 首行（`\r?\n` 分割、压空白、120 字符截断，对齐 workflow.cjs `titleFromIntent`）；空则读 `prd.md` 首个 `# ` 行；再退回阶段名。ISO 时间解析保留一个最小实现（只需 `updatedAt`/`stashedAt` 的 `2026-09-29T10:21:05.623Z` 形态，比 Pi 版简单：无毫秒差异聚合逻辑）。
- 排序：`updated_at` 倒序，`MAX_RECENT_SESSIONS = 20` 截断。`RecentSession` 去掉 `cwd` 字段；id 校验沿用 `valid_session_id`（pi id 格式相同）。
- Files and reuse: `src/ui/recent_sessions.rs` 全量重写；`src/ui/app.rs` 中 `session.cwd` 的引用（`open_recent_session` 的 workspace 校验改为直接用 `recent_workspace_key` 已确认的当前 workspace）同步调整。
- Verify: 单元测试（tempdir 造 status.json/resume.json/prd.md 样本）：stashed 无 status.json 仍被收进、completed 映射、intent 缺失时 prd 标题退回、时间兜底目录名、倒序截断、非 `^\d{14}_` 目录忽略。`cargo test -p <crate> recent`。
- Depends on: —

### T2 状态图标资产 + 渲染改造

- Change: 新增 7 个 Lucide 图标 SVG 到 `assets/icons/`（compass、list-checks、package、search 复用现有、zap、archive、circle-check，路径取 demo.html 中已用的 Lucide 描边源），在 `src/ui/assets.rs` 的 `agent_icon` 注册。`sidebar_recent.rs`：leading 槽 clock.svg 换成按 `session.stage` 选择的图标（14px、18px 槽不变，入场动画保留）；颜色按阶段：`Completed → cx.theme().success`，`Stashed → muted`，五个进行中阶段走主题派生（`presets.rs` 的 `ansi_seed`/`clear_ink`，具体种子映射实现时定，须过对比度下限）；尾部圆点 child 删除（tooltip 的目标从 cwd 改挂到行或图标上时不变 API）。tooltip 文案 = 阶段名（stashed 附 lastCommand，如「Emma · 已暂存 · 规划」）。title 颜色两档：active（该 pi session 有终端在跑，沿用现有 `agent_session()` 比对）→ sidebar_fg，否则 muted。
- Files and reuse: `src/ui/assets.rs`、`src/ui/sidebar_recent.rs`、`src/ui/presets.rs`（如需新增 stage 色 helper）、demo.html 图标源。
- Verify: `cargo check`；手动/截图核对 dark、light 主题下 7 个阶段行的图标颜色与 tooltip。
- Depends on: T1（EmmaStage 枚举与数据）。

### T3 i18n + 双击行为 + 空态文案

- Change: `src/ui/i18n/{mod,en,ja,zh}.rs` 新增 7 个阶段 tooltip key（及 stashed 前缀 key 复用阶段名）；`open_recent_session` 中 `pi --session {id}` 保持（id 已是 pi session id，Emma runtime 在 session_start 重绑，即 adopt 入口），删去失效的 cwd 相关校验分支；空态文案 `SidebarNoRecentSessions` 改为指向 Emma（en "No Emma sessions yet." / ja / zh）。
- Files and reuse: i18n 四文件、`src/ui/app.rs::open_recent_session`。
- Verify: 切语言看 tooltip 与空态文案；`cargo test`（i18n key 完整性如有测试）。
- Depends on: T2。

## Risks

- `.emma/sessions` 目录可能存在无 status.json 且无 resume.json 的瞬态目录（adopt 迁移中）：跳过即可，60s TTL 缓存会自愈。
- Windows 下 `updatedAt` 的 ISO 串与文件 mtime 混用可能造成排序抖动：统一「ISO 优先、都缺才用目录名时间戳」的三级兜底，同一来源内排序稳定。
- 双击后 Emma 绑定依赖 pi session id 与目录名后缀一致——这是 workflow.cjs `latestSessionDirectory` 的既有契约，不新增假设。

## Final Verification

- [ ] RECENT 显示 Emma sessions（含 stashed/completed），图标 + 颜色 + tooltip 正确 — 本仓库真实数据手动核对
- [ ] 完成态绿色、stashed 灰、进行中五阶段可区分且明暗主题可读 — 13 主题抽查（走主题机制）
- [ ] 双击恢复对应 pi 会话且 Emma 重绑 — 手动：双击一个 stashed session，观察新终端
- [ ] 远程/无 `.emma` 为空态不报错 — 手动
- [ ] `cargo check` + `cargo test` 通过 — 命令
