# 终端面板右侧 6px 外留白

## 范围与维护契约

本次已确认完成的调整仅涉及 `src/ui/app.rs` 中终端工作区的三处逻辑：可用宽度预算、外层右侧 padding、背景框右边。目标是在整个终端面板右侧保留 **6px 外留白**，与既有上下外留白统一；不改内部文字间距，也不增加或调整左侧外留白。

复用 `src/ui/pane_header.rs:13` 的 `pub(crate) const INSET: f32 = 6.;`。本轮没有修改该常量，也没有修改终端网格自身的 padding。外间距应继续引用此常量，避免渲染边框、布局盒与宽度预算使用不同数值。

## 实现与宽度预算

### 1. 先从可用宽度中扣除右侧外留白

`src/ui/app.rs:9742-9773` 中：

```rust
let available = (viewport.width.as_f32()
    - sidebar_w
    - panel_w
    - document_w
    - crate::ui::pane_header::INSET)
    .max(0.);
let tree_width = if local_chrome {
    available.max(render_tree.minimum_width(leading, trailing))
} else {
    available
};
```

即 `available = max(视口宽度 - sidebar_w - panel_w - document_w - 6, 0)`。右侧外留白在工作区总预算中扣除一次，不是给每个分屏分别减去 6px。

沿用既有规则：启用 `local_chrome` 时，树宽度不小于 `render_tree.minimum_width(leading, trailing)`，必要时仍可横向滚动；未启用时树宽度等于 `available`。既有横向偏移限制继续使用 `(available - tree_width).min(0.)` 至 `0.`。因此同步缩减 `available`，而不是只画一条右边框，才能让树宽度与可视区域预算一致。

左侧定位仍为 `x: sidebar_w + scroll_x`；垂直定位仍为 `y: INSET`，高度仍为 `max(视口高度 - 2 * INSET, 0)`。这些既有公式没有作为本轮调整目标。

### 2. 外层布局实际保留右侧空间

`src/ui/app.rs:9884-9893` 的 `terminal-workspace` 外层保留原有 `.py(px(crate::ui::pane_header::INSET))`，新增：

```rust
.pr(px(crate::ui::pane_header::INSET))
```

该 padding 位于终端工作区外层，而非终端文字或单个 pane 内部；没有对应新增的左侧 padding。

### 3. 背景框补齐右边

`src/ui/app.rs:9894-9903` 的绝对定位背景框沿用上下边框，新增：

```rust
.border_r(px(crate::ui::pane_header::INSET))
```

边框颜色继续使用 `crate::ui::pane_surface::workspace_color(cx)`。此层只绘制外框，不用整块不透明背景覆盖透明终端下的壁纸或材质。布局 padding 与背景边框分别负责空间占位和绘制，不应将边框再作为第二次宽度扣减。

## 验证记录与限制

本次交接材料报告：

- `git diff --check` 通过。
- 4 组宽度预算检查及定向源码断言通过。
- Reviewer `991835c7-6c5f-430` 评审通过，无本轮阻塞缺陷。

归档时已核对上述三处实现与 `INSET = 6` 的源码对应关系；未重新执行测试或 git 命令。交接材料未附四组预算检查的具体输入与输出，因此不补写场景或数值。

**未完整编译，未进行 GUI 验收，不能称视觉已验证。** 真实窗口中的右侧留白、背景衔接，以及窄窗口、分屏、横向滚动和不同侧栏/面板状态的呈现仍需 GUI 回归确认；源码公式与定向检查不替代这些验收。本次代码尚未提交，不关联提交号或发布版本。

## 变更边界

本归档仅覆盖 `src/ui/app.rs:9742-9747` 的预算扣减、`src/ui/app.rs:9893` 的右侧 padding、`src/ui/app.rs:9902` 的右侧边框。前后文中的最小树宽、滚动与坐标公式仅用于解释同步预算的维护约束，不表示本轮重写了这些机制。

不归档先前光标修复、标题栏几何或其他大量未提交改动；也不继承其他功能文档中既有的编译、打包或测试通过结论。
