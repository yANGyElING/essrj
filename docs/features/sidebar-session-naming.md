# Sidebar session 行：默认单行，有名字才两行

## 用户可见行为

所有 session 行同高（38px）：两行文字合计 34px，所以命名的行和只有目录的行在同一个盒子里。第一行按下面的优先级取名字：

1. 手动名（`TabView::name`）
2. agent 提供的动态标题（`task_title`，含自动会话标题）
3. 终端自报的 OSC 标题 —— 只有它不是路径时才算名字：`vim`、`npm run dev`；远程会话取其 `user@host` 头（`deploy@prod-01`）
4. cwd 的最后一段
5. tab 既有标签（进程名、agent 名、未命名占位）

第二行永远是 cwd 的最后一段，并且**只在第一行不是它的时候**才出现（行高不变）：

- 手动命名的会话：名字在上，目录在下。
- 有动态标题或 OSC 标题的会话：同上。
- 只有目录可说的会话（普通 shell、agent 还没出标题）：单行居中，第二行不画，避免 `essrj / essrj`。
- 没有 cwd 的会话：单行，沿用既有标签。
- shell 集成的 `user@host:~/dir` 是路径，不算名字，因此不会占第一行；远程会话例外，`user@host` 是行内唯一能说出机器的位置。

第二行不再承载 agent 名、shell 名、git 分支或分屏数：分支与增删行只在 hover 卡片里，分屏数在图标槽的卡片堆叠里。

会话中途拿到名字时，第二行在 200ms 内淡入（`sidebar_motion` 的 `sticky`），行高不变，列表里其他行不动；名字消失时第二行直接消失（此刻它的文字已经等于第一行，淡出反而更乱）。行高恒定这件事同时免掉了三处按行高特判的地方：分组折叠盒的高度、跨行滑动的选中 pill、split 换焦点时的行高变化。

行内文字仍按侧栏宽度截断；tooltip 展示完整 cwd（没有 cwd 时展示第一行）。

## 实现落点

- `src/ui/tab_sidebar.rs`：`sidebar_titles` 返回 `(标题, Option<String> 第二行, tooltip)`，按上面的优先级取名；`stated_title` 判断 OSC 标题是否值得占第一行；`last_segment` 取目录名。侧栏搜索除标题/进程/分支外也匹配完整 cwd，所以显示在第二行的目录能搜到。
- `src/ui/tab_sidebar.rs`：`ROW_HEIGHT_SESSION`（38）是唯一的会话行高；分组的折叠高度按行数 × 行高 + 间距计算。
- `src/ui/sidebar_motion.rs`：`RowMotion::observe` 记录每行是否画第二行，`second_line()` 给出第二行淡入的进度。

本功能不改变共享 tab strip、`TabView::label`、重命名流程或持久化协议。

## 验证结论

已通过（2026-11）：

- `CARGO_INCREMENTAL=0 cargo check -p tty7 --bin tty7-app`：0 error（增量编译会 ICE）。
- `CARGO_INCREMENTAL=0 cargo test -p tty7 --bin tty7-app tab_sidebar`：55 passed（含命名前后行高不变的用例）。
- `CARGO_INCREMENTAL=0 cargo test -p tty7 --bin tty7-app sidebar_motion`：7 passed（含第二行只淡入一次）。

未做：真实窗口的肉眼验收。整体测试套件另有 17 个失败，全部在终端输入/远程写入/面板几何等本次未触及的路径上；其中 `pane_header_tests` 与 `document_column` 的失败涉及工作区里未提交的其他改动。

行内始终只显示 cwd 的最后一段（`last_segment`），没有唯一化：两个同名目录的 session 显示同一个目录名，靠图标和状态点区分。早期"按最短唯一后缀命名"的描述已作废，对应的函数也已删除。
