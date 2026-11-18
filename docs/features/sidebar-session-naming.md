---
feature: sidebar-session-naming
title: Sidebar session 行：标题在上，cwd 末段在下
updated: 2026-11-18
source-task: 20261117143104_01a1e4df-2d1d-776d-8665-fe542ba3c6d3
covers:
  - src/ui/tab_sidebar.rs
  - src/ui/sidebar_motion.rs
status: stable
---

# Sidebar session 行：标题在上，cwd 末段在下

## 用户可见行为

所有 session 行同高（`ROW_HEIGHT_SESSION` = 46）：两行文字合计 34px，所以命名的行和只有目录的行在同一个盒子里。第一行按下面的优先级取名字：

1. 手动名（`TabView::name`）
2. agent 提供的动态标题（`task_title`，含自动会话标题）
3. 终端自报的 OSC 标题 —— 只有它不是路径时才算名字：`vim`、`npm run dev`；远程会话取其 `user@host` 头（`deploy@prod-01`）
4. cwd 的最后一段
5. tab 既有标签（进程名、agent 名、未命名占位）

第二行永远是 cwd 的最后一段，**即使第一行同名也照常显示**（行高不变）：

- 手动命名的会话：名字在上，目录在下。
- 有动态标题或 OSC 标题的会话：同上。
- 只有目录可说的会话（普通 shell、agent 还没出标题）：两行都是目录名（`essrj / essrj`）。
- 没有 cwd 的会话：单行，沿用既有标签。
- shell 集成的 `user@host:~/dir` 是路径，不算名字，因此不会占第一行；远程会话例外，`user@host` 是行内唯一能说出机器的位置。

第二行不再承载 agent 名、shell 名、git 分支或分屏数：分支与增删行只在 hover 卡片里，分屏数在图标槽的卡片堆叠里。

第二行只在 cwd 首次到达时淡入（200ms，`sidebar_motion` 的 `sticky`），此后无论第一行是什么都常驻，行高不变，列表里其他行不动。行高恒定这件事同时免掉了三处按行高特判的地方：分组折叠盒的高度、跨行滑动的选中 pill、split 换焦点时的行高变化。

行内文字仍按侧栏宽度截断；tooltip 展示完整 cwd（没有 cwd 时展示第一行）。

### 行高与选中态几何

- 行高 46 的来历：两行文字是固定 34px（标题 `.text_sm().line_height(px(17.))` + 标签列 `gap(px(2.))` + 目录 `.text_xs().line_height(px(15.))`），46 − 34 = 12，选中块上下各留 6px。侧栏本来就有左右各 6px 的内边距（`LIST_PAD` = 6、`ROW_PAD` = 6），所以选中块四个方向的空气一样厚。
- 行间距 `ROW_GAP` = 2 不变（hover 与选中不会粘成一块）；每行的行距（pitch）因此是 46 + 2 = 48。侧栏可视高度 518px 时一屏由 13 行变为 10 行。
- 选中块是整张列表共用的一个 absolute 元素，高度按行高算：`h(px(ROW_HEIGHT_SESSION * pill_share))`（`src/ui/tab_sidebar.rs:661`），跨行滑动时只改纵向位置，不动尺寸。
- 2026-11 之前行高是 38（pitch 40），34px 的文字把选中块挤成上下仅 2px，与左右 6px 明显不协调——这是本次把行高抬到 46 的原因。
- 边界：`ROW_HEIGHT` = 48（`src/ui/tab_sidebar.rs:56`）是另一个常量，只管空列表占位的高度和分隔条拖放区，与 session 行高无关；Recent 页的会话行另有自己的 `row_height(scale) = (40*scale + 16).max(56)` 与 `ROW_GAP` = 1（`src/ui/sidebar_recent.rs:29`、`:35`），同样不随本次改动变化。

## 实现落点

- `src/ui/tab_sidebar.rs`：`sidebar_titles` 返回 `(标题, Option<String> 第二行, tooltip)`，按上面的优先级取名；`stated_title` 判断 OSC 标题是否值得占第一行；`last_segment` 取目录名。侧栏搜索除标题/进程/分支外也匹配完整 cwd，所以显示在第二行的目录能搜到。
- `src/ui/tab_sidebar.rs:62`：`ROW_HEIGHT_SESSION`（46）是唯一的会话行高，没有第二处写死的行高，改这一处即全部跟随：选中块高度 `:661`、行位移动画的 pitch `:521`（`ROW_HEIGHT_SESSION + ROW_GAP`）、行容器 `.h(px(row_h))` `:1458`（`row_h` 取自 `:1268`）、空分组占位行 `:2200`、分组行区高度 `:2250`（`n * ROW_HEIGHT_SESSION + (n-1).max(0) * ROW_GAP`）、两处测试断言 `:4112`/`:4128`。
- `src/ui/tab_sidebar.rs:38` / `:58`：`ROW_GAP`（`:41`）与 `ROW_HEIGHT_SESSION`（`:62`）上方的注释是这两组数值的唯一说明处，数值改动时同步改注释（现有注释写的是 46 / 48px pitch、上下各 6px）。
- `src/ui/sidebar_motion.rs`：`RowMotion::observe` 记录每行是否画第二行，`second_line()` 给出第二行淡入的进度。
- `src/ui/tab_sidebar.rs` 的 `second_line`：第二行内层文本用 `.w_full().min_w_0().truncate()`，不用 `.flex_1()`。gpui 的 `truncate()` 只在拿到确定宽度时才省略（`truncate_width = known_dimensions.width.or(available_space.width 为 Definite 时)`），`flex_1` 给的 basis 0 让它量到约 0 宽，结果只剩一个 `…`。

本功能不改变共享 tab strip、`TabView::label`、重命名流程、持久化协议，也不改变行间距、字号、图标、选中块的颜色与圆角，行高同样不随字号缩放。

## 验证结论

已通过（2026-11）：

- `CARGO_INCREMENTAL=0 cargo check -p tty7 --bin tty7-app`：0 error（增量编译会 ICE）。
- `CARGO_INCREMENTAL=0 cargo test -p tty7 --bin tty7-app ui::tab_sidebar`：61 passed（含命名前后行高不变的用例，以及按 `ROW_HEIGHT_SESSION` 断言行高的用例）。
- `CARGO_INCREMENTAL=0 cargo test -p tty7 --bin tty7-app sidebar_motion`：7 passed（含第二行只淡入一次）。
- 真实窗口截图验收（2026-11-18，独立配置目录探针 `tty7-probe`，`sidebar_width` 300）：session 行第二行显示 `essrj`、`emma` 等 cwd 末段目录名；标题与第二行同名（`essrj / essrj`）时也照常显示。侧栏收窄到 180 时第二行显示 `D:\Personal\vibe-co…`，截断正常。

未做：真实窗口的肉眼验收（46 的选择依据是 demo 四栏对照 38/42/46/50，非实机截图）。`cargo fmt` 另在 `src/ui/tab_sidebar.rs:1020` 与 `crates/tty7-core/src/core/agent_hooks.rs` 报格式差异，这两处在本改动之前的 HEAD 就存在，非本次引入。整体测试套件另有 17 个失败，全部在终端输入/远程写入/面板几何等本次未触及的路径上；其中 `pane_header_tests` 与 `document_column` 的失败涉及工作区里未提交的其他改动。

行内始终只显示 cwd 的最后一段（`last_segment`），没有唯一化：两个同名目录的 session 显示同一个目录名，靠图标和状态点区分。早期"按最短唯一后缀命名"的描述已作废，对应的函数也已删除。
