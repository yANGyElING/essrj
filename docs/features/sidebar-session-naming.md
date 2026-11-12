# Sidebar session 行：默认单行，有名字才两行

## 用户可见行为

每一行默认只占一行（34px），第一行按下面的优先级取名字：

1. 手动名（`TabView::name`）
2. agent 提供的动态标题（`task_title`，含自动会话标题）
3. 终端自报的 OSC 标题 —— 只有它不是路径时才算名字：`vim`、`npm run dev`；远程会话取其 `user@host` 头（`deploy@prod-01`）
4. cwd 的最后一段
5. tab 既有标签（进程名、agent 名、未命名占位）

第二行永远是 cwd 的最后一段，并且**只在第一行不是它的时候**才出现（行高 46px）：

- 手动命名的会话：名字在上，目录在下。
- 有动态标题或 OSC 标题的会话：同上。
- 只有目录可说的会话（普通 shell、agent 还没出标题）：单行，第二行不画，避免 `essrj / essrj`。
- 没有 cwd 的会话：单行，沿用既有标签。
- shell 集成的 `user@host:~/dir` 是路径，不算名字，因此不会占第一行；远程会话例外，`user@host` 是行内唯一能说出机器的位置。

第二行不再承载 agent 名、shell 名、git 分支或分屏数：分支与增删行只在 hover 卡片里，分屏数在图标槽的卡片堆叠里。

会话中途拿到名字时，行高从 34 长到 46，第二行淡入，下方行随弹簧曲线一起下移；名字消失时反向收回。行高动画走 `sidebar_motion` 的 `sticky`（临界阻尼弹簧，300ms，无过冲）。

行内文字仍按侧栏宽度截断；tooltip 展示完整 cwd（没有 cwd 时展示第一行）。

## 实现落点

- `src/ui/tab_sidebar.rs`：`sidebar_titles` 返回 `(Option<String> 第二行, 标题, tooltip)`，按上面的优先级取名；`stated_title` 判断 OSC 标题是否值得占第一行。
- `src/ui/tab_sidebar.rs`：`ROW_HEIGHT_ONE_LINE`（34）/ `ROW_HEIGHT_TWO_LINE`（46）决定行高；分组的折叠高度按组内实际行高求和，不再假设每行 46。
- `src/ui/sidebar_motion.rs`：`RowMotion::observe` 记录每行是否画第二行，`lines()` 给出行高变化的弹簧进度；关闭一行时下方行的位移量改为按被关闭行实测高度 + 间距计算（行高不再统一）。

本功能不改变共享 tab strip、`TabView::label`、重命名流程或持久化协议。

## 验证结论

已通过（2026-11）：

- `cargo check -p tty7 --bin tty7-app`：0 error。
- `cargo test -p tty7 --bin tty7-app tab_sidebar`：55 passed（含新增的行高用例：目录行 34px，命名后 46px）。
- `cargo test -p tty7 --bin tty7-app sidebar_motion`：7 passed（含"行拿到第二行时只长一次"）。

未做：真实窗口的肉眼验收。整体测试套件另有 17 个失败，全部在终端输入/远程写入/面板几何等本次未触及的路径上；其中 `pane_header_tests` 与 `document_column` 的失败涉及工作区里未提交的其他改动。

此前 "按最短唯一后缀命名" 的描述已作废：行内始终只显示 cwd 的最后一段，`sidebar_path_labels` 的唯一化结果没有进入渲染。
