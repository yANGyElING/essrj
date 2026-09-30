# 执行记录

## 第 1 轮 · 完成

### 改动

`src/ui/sidebar_tabs.rs` 两处，把 sidebar 的角标圆点与关闭确认对对齐到目标态 demo（`sidebar-demo-v11.html`，几何值取自旧会话记录）：

1. `sidebar_row_status_dot` — 圆点由 8px/外溢 3px/1px 环改为 `BOX×0.42`（9.24px）/ `−(d×0.22)`（−2.03px）/ `border_2`；计数盘由 14px/−3px/9px 字改为 `BOX×0.72`（15.84px）/ `−((nd−d)/2 + d×0.22)`（−5.33px）/ 10px 字。常数以 `row_metrics::BOX` 表达并注释来源。

2. `sidebar_group_confirm_tail` 与 `sidebar_row_confirm` 的 `h_flex` 加 `.mr(px(-row_metrics::ROW_PAD))`（−8px）：确认对右缘与 ✕ 的 24px 命中区右缘共线（行与 band 的右内边距均为 `ROW_PAD=8`，✕ 命中区 `left(-8).size(24)` 外溢到容器右缘）——✗ 落在 ✕ 原位、红 ✓ 向左延伸，消除点击时的 8px 左跳。

可观察结果：tab 行图标右下圆点更大、更贴角、描边环更明显；计数盘更外挂、数字更大；点 group/tab 的 ✕ 后确认按钮不再左移。

### 验证

- `cargo check`：通过（exit 0），仅剩与本次无关的既有警告（i18n / palette / settings 的 dead code 与冗余 clone）。
- 人工核对：未执行（需运行应用并目视；本轮改动为纯几何常数与一个负边距，编译期已确认布局链路不变）。

### 待做

需人工运行应用确认两处观感：角标圆点尺寸/位置/环宽、点 ✕ 后 ✗ 原位出现且红 ✓ 在其左侧。
