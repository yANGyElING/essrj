# Windows 标题栏几何与安装包归档

> 本文归档本轮 Windows 顶部标题栏几何统一、右侧详情面板 chrome 归属修复，以及基于最新源码重建安装包的结果。它是后续修改 app chrome 时的维护契约；不记录本任务范围外的工作树清理或诊断演示。

## 维护结论

- app titlebar 的唯一几何基准是 **40px 行高**，其中包含 **1px 底边规则**；内容中心线是 `(40 - 1) / 2 = 19.5px`，即 `TITLE_STRIP_CENTRE`。
- 所有把元素放进这条 title strip 的新代码，优先调用 `TitleStripRow::title_strip_row`，不要重新组合 `.h(px(40.))`、`.items_center()`、`.border_b_1()` 和额外 padding。
- app-level theme、menu、right-panel toggle 和 Windows native controls 由窗口 root 负责统一摆放。Windows 左侧布局打开详情面板时，右侧面板只能保留一个 40px 的拖拽/占位行，不能再次渲染 app chrome。
- `TitleStripRow` 解决的是盒模型，不只是视觉样式：GPUI/taffy 按 border box 计算尺寸；vendor `TitleBar` 自带 1px 底边。因此 40px 盒子实际用于内容的高度是 39px，中心必须落在 19.5px。各处手写等价链容易出现重复规则、缺少规则或半像素垂直偏移。

## 几何契约与复用入口

### 基准常量

实现位于 `src/ui/app.rs:240-312`：

- `TITLE_BAR_HEIGHT: f32 = 40.`：titlebar row 的总高度。
- `TITLE_BAR_BORDER: f32 = 1.`：底边占用的盒模型高度；透明 ink 仍然要保留这 1px 的几何占位。
- `TITLE_STRIP_CENTRE: f32 = (TITLE_BAR_HEIGHT - TITLE_BAR_BORDER) / 2.`：内容中心为 19.5px；`title_strip_centre()` 对外提供像素值。
- `title_strip_rule_and_pad(rule)`：将请求的规则拆成 `border = min(rule, 1px)` 与 `pad = 1px - border`。请求完整 1px 规则时由 border 消耗这 1px；请求更细规则时由 padding 补齐剩余盒高。
- `TitleStripRow::title_strip_row(self, rule, ink)`：统一设置 `h(40px)`、`items_center()`、底边规则、规则颜色和补偿 `pb`。这也是标题栏行的单一 owner。

`title_strip_row` 的三个 root 分支在 `src/ui/app.rs:9710-9755`：

1. `local_window_controls` 在 native controls 可绘制时使用 vendor `TitleBar::new()`，并通过 `title_strip_row` 让透明规则与 vendor 自带规则占用同一几何。
2. native controls 不绘制时使用普通 `div().flex()` 的 fallback row；fullscreen 仍保留 titlebar row，而不是把这一行删掉。
3. 左侧 panel 折叠后的 `local_leading_controls` 使用同一 trait，确保 leading chrome 与右侧 chrome 同线。

同一入口还被 sidebar 与详情面板的拖拽行复用：`src/ui/tab_sidebar.rs:575-578`、`src/ui/right_panel.rs:567-591`。任何新 title strip row 都应沿用这个入口，而不是复制手写的 40px 链。

### 尾部 tile 的宽度契约

- `tile_trailing_inset()` 位于 `src/ui/app.rs:346-350`，定义为 `(CONTENT_INSET - TILE_PAD).max(TILE_EDGE_GAP)`；它是 tile 右侧边距的唯一来源。
- `trailing_chrome_tiles_w()` 位于 `src/ui/tab_strip.rs:712-718`，计算为 `tile_trailing_inset() + 3 * titlebar_tile_width() + 2 * 2px`。它同时用于实际 titlebar row 的 reservation，不能再恢复旧的 Windows-only `4px` 特例。
- `titlebar_tile_width()` 在 Windows 取 `WINDOW_CONTROLS_W / 3`，所以 theme/menu/right-panel 这三个 app tile 与系统控制区共享相同的 tile 宽度；`chrome_tile_sized` 再设置 tile 的实际宽高。
- root 在 `src/ui/app.rs:9710-9738` 通过 `trailing_chrome_w()` 固定右侧 chrome 的绝对区域；文档 header 在 `src/ui/app.rs:9760-9778` 只在没有详情面板时向右避让这块区域，避免 app chrome 和文档 header 抢同一空间。

## 调用点与布局规则

### Sidebar 首行

`src/ui/tab_sidebar.rs:575-615` 的首行现在直接走 `title_strip_row`。新增 tab 与折叠按钮的 wrapper 必须保持 `.flex()`、`.h_full()`、`.flex_shrink_0()`：GPUI 的普通 block wrapper 会按 baseline 参与布局，导致按钮整体出现约 3px 的垂直偏移；flex wrapper 才能让 tile 的 39px 内容盒与 theme/menu/native controls 对齐。

这条规则也适用于 `src/ui/tab_strip.rs:1359-1445` 的 appearance/menu wrapper：wrapper 的 debug bounds 应与 button bounds 完全重合，按钮不能因 block baseline 在 wrapper 内向下落。

### Root chrome 的唯一归属

`local_window_chrome` 位于 `src/ui/app.rs:4893-4897`，只在 Windows、有 tab、且 `TabBarPosition::Left` 时为 true。root 在 `src/ui/app.rs:9707-9755` 生成 `local_window_controls`，把 `window_chrome()` 放到窗口右上角的固定 reservation 中；因此右侧详情面板开关不会因为 dock 开关而换坐标系。

`window_chrome()` 的 app-global tile 集合位于 `src/ui/app.rs:10209-10233`，包含 right-panel toggle，并由同一个 root/app chrome 归属调用。theme/menu 的具体 wrapper 位于 `src/ui/tab_strip.rs:1364-1445`。

### 右侧详情面板

`src/ui/right_panel.rs:559-604` 的 Windows/local-chrome 路径只插入 `right-panel-local-chrome` 的 40px `title_strip_row` 拖拽行，供内容从 app titlebar 下方开始并支持移动窗口；它不再调用 `window_chrome()`，否则会把 theme/menu/native controls 复制一份并形成第二套坐标系。

macOS 的既有例外仍在 `src/ui/right_panel.rs:583-604`：panel 自己的 titlebar drag row 同时承载 panel tabs 和 `window_chrome()`，因为 macOS 的 local-window-chrome 条件不会走 Windows root overlay。这是平台归属差异，不应把这条 macOS 路径复制到 Windows。

## 回归保护

`src/ui/pane_header_tests.rs:8-58` 的 Windows-only headless 测试 `custom_titlebar_buttons_fill_the_system_control_row` 覆盖：

- 仅编译/运行于 Windows。
- 依次检查 `TabBarPosition::Left` 与 `TabBarPosition::Top`。
- appearance/menu button 宽度均为 `WINDOW_CONTROLS_W / 3`；两者高度和顶部相同。
- button bounds 与各自 wrapper bounds 完全重合；按钮高度为 `TITLE_BAR_HEIGHT - TITLE_BAR_BORDER = 39px`。
- 仅在 Left 布局下切换详情面板关闭/打开两态；两态都断言 sidebar collapse button 的 top/height 与 appearance button 相同，`sidebar-titlebar-row` 总高为 40px。
- 测试恢复原始详情面板状态，避免污染后续 Top 布局断言。

这组断言保护的是几何归属与 panel 开关稳定性，不替代真实 Windows 桌面上的颜色、DPI、鼠标 hover 和拖拽验收。

## 尚未统一的历史调用点

以下是后续债务，不应在本次归档中误写为已完成统一：

- `src/ui/app.rs:9989-10014`：Top 布局主 title bar 仍依赖 vendor `TitleBar` 自带的 1px 底边；它与本轮 root overlay 结果相容，但尚未改为显式共享同一 helper。
- `src/ui/settings.rs:3111`：设置层关闭按钮仍有约 0.5px 的中心偏差。
- `src/ui/code_editor.rs:1363`：手写等价的 `TITLE_BAR_HEIGHT` 几何。
- `src/ui/diff_overlay.rs:674`：手写等价的 `TITLE_BAR_HEIGHT` 几何。

这些调用点需要单独验证所属窗口、vendor border 语义和交互 hit target 后再迁移，不能仅做机械替换。

## Windows 安装包重建与验证

本轮基于最新源码执行并通过：

- `cargo test --locked --target x86_64-pc-windows-msvc --bin tty7-app pane_header_tests`：6 passed。
- `cargo build --release --locked --target x86_64-pc-windows-msvc -j 1`：0 errors。
- `bundle-windows.ps1`：通过。
- `verify-windows-package.ps1`：通过。
- 生成安装包：`dist/tty7-26.9.3-windows-x64-setup.exe`。
- 生成压缩包：`dist/tty7-26.9.3-windows-x64.zip`。
- staged 与 release 的 `tty7-app.exe` SHA-256 均为 `b3e14c92dd14f80c0aa4fc488a35b9eac198960e54fcd309f6aec86a704c6f87`。

### 已知限制

- 本机内存不足曾使 release build 在 name resolution 阶段连续失败，原始错误为 `memory allocation of 2097040 bytes failed`。重试必须使用 `-j 1`，并确保有足够可用内存。
- 打包仍缺 `bundled-server/tty7-server-linux-x86_64-musl`；该安装包不能为 WSL 发行版提供服务。
- 本轮尚未完成真实 Windows 实机视觉验收；测试与包验证证明了源码几何和产物一致性，但不宣称 DPI/主题下的最终像素验收已完成。

## 变更边界

本归档只覆盖 `src/ui/app.rs:240-312,4893-4897,9707-9778,9989-10014`、`src/ui/tab_sidebar.rs:575-615`、`src/ui/tab_strip.rs:712-718,1359-1445`、`src/ui/right_panel.rs:559-604`、`src/ui/pane_header_tests.rs:8-58` 所表达的标题栏几何、chrome 归属、回归保护与安装包验证结果。工作树中既有的 `.emma/` 删除、`.pi/settings.json` 修改、未跟踪的 `.t7ref/` 诊断脚本和 `demo-titlebar-alignment/` 演示页均不属于本功能文档。
