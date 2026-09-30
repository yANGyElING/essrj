# 执行记录

## 第 1 轮 · 完成

### 改动
左侧 sidebar 每个 tab 行的状态原点（活动徽章）从行尾的 trailing slot 移到行首 icon tile 的右下角，按 demo 的设计。
- `src/ui/sidebar_tabs.rs`：
  - 新增 `sidebar_row_status_dot(status, attention, cx)`，渲染原点本体：普通终端为灰色（muted 0.75 透明度），Working/Waiting/Done/Error 取各自主题色；有未读 attention 时渲染带数字的圆盘（min_w/h 14，白字加粗）。原点以 `absolute().right(-3).bottom(-3)` 钉在 22px icon tile 右下角，并带 1px 工作区表面色描边（与 SSH 状态点同款），避免压在 tile/行背景上糊成一团。
  - 行构建处把该原点作为 icon tile 的子节点挂上；SSH 连接状态点改到 tile 的**左下**角（`left(-3).bottom(-3)`），因为原点现在每行都有（无 agent 时也是灰点），两者不再争右下角。
  - `sidebar_row_trailing` 去掉 status/attention 参数：⌘N 提示数字与确认按钮逻辑不变；无这两者时尾部 slot 只剩 hover 才出现的关闭按钮（新增 `sidebar_row_close_slot`），原点不再随 hover 淡出——它现在在行的另一端，与关闭按钮不再互相替换。
  - 删除旧的 `sidebar_row_status`。
  - `row_metrics::TRAILING` 的注释同步更新（数值仍是 20，保持标题省略行为不变；注释原本提到的 attention 圆盘已不在行尾）。
- 可观察结果：sidebar 每行的彩色状态点出现在左侧图标圆的右下角，右侧尾部在 hover 前留白、hover 时出 ✕；SSH tab 的连接状态点在图标左下角。

### 验证
- `cargo build -p tty7`：成功（debug profile，11m16s）。改动文件无新增 warning/clippy lint（仓库既有 lint 未动）。
- `cargo fmt -p tty7 --check`：通过。
- 未执行：图形界面人工目检（依赖本机构建产物运行窗口）。建议确认点：普通终端行右下角灰点、agent 运行行彩色点、未读数字盘（14px，盖住图标右下部分）以及 SSH 行左下角连接点的实际观感。

### 问题处理
评审（独立只读，`emma_review`）结论：**通过**。覆盖范围：全部 5 个 hunk + 对照源文件逐行核对，`tab_strip::trailing_slot`、`sidebar_recent.rs`、全仓 grep 残留引用。核验项：
- tile 无 `overflow_hidden`，-3px 越界不裁切；越界几何落在行内（下探至 31px < 34px 行高，右侧探入 8px gap），dot 为 absolute 不影响 icon 居中；z 序中 dot 在 tile 末位、绘制于 ask-glow veil 之上，无遮挡回归。描边色与 SSH 点同为 `workspace_surface_color`。
- 旧 `sidebar_row_status` 与 `sidebar-dot` id 全仓无残留引用；hover group `tab-row-{i}` 仍由关闭按钮消费。
- ⌘N hint 分支、confirm 分支、关闭按钮的 hover 交互逐行未变。
- `text_budget` 公式未动；`TRAILING=20` 仍是安全上界。
- `sidebar_activity_on` 对 Working 点的呼吸透明度切换逐字保留。

未决项（不阻断通过）：
- A：14px 数字盘与 22px icon 在右下象限实质重叠（圆盘覆盖 x∈[11,25]，居中 brand glyph 占 4..18），需人工目检确认观感，必要时缩小圆盘。几何证据支持报告中此待办。
- B：`src/ui/sidebar_recent.rs` 第 135–137 行注释仍称 tab 行的点在行尾，本次改动后已过时；且 recent 列表的点仍在行尾，与新设计分道——需确认 recent 列表是否也迁移（本次范围未覆盖该文件）。
- C（信息性）：close-confirm 期间 dot 与 confirm 按钮现在同时可见，与“活动信号常驻”意图一致。

### 待做
- 人工目检 A：数字盘在图标角的实际观感。
- B 的设计决定：recent 列表的点是否也迁到 icon 角；若保留行尾，至少修正其注释措辞。
- SSH 点左下角与数字盘观感受用户确认。
