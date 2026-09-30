# 实现计划：终端窗格右键行为配置项

## 上下文

用户希望在终端窗格右击时可以直接粘贴剪贴板内容，而不是弹上下文菜单；作为可配置项保留两种行为。已确认：仅终端窗格；默认弹菜单；vim/tmux 鼠标上报场景不受配置影响；配置进设置 UI。

## 已核实代码事实

- 右键菜单门：`src/terminal/view.rs` 的 `should_show_context_menu(mouse_mode, shift) -> bool`（约 :7751），`TerminalView::render` 在右 mouse-down 时 latch `context_menu_allowed`（约 :7339-7345），`.context_menu(...)` 回调（约 :7415）在 `!context_menu_allowed` 时返回空菜单（不渲染）。
- `TerminalElement::register_mouse_handlers`（`src/terminal/element.rs` 约 :1912）与上述谓词互斥路由：`mouse_mode && !shift` 时右键转发给应用。
- 粘贴路径：`TerminalView::paste(&mut self, text: String, cx)`（`src/terminal/view.rs` :3154）；`PasteText` action 已含剪贴板读取（文本/图像→路径、`remote_paste_spec` 远程转译、`paste_bytes` bracketed 逻辑）。
- 配置结构：`crates/tty7-core/src/core/config.rs`，`mouse_hide_while_typing: bool`（:340）等；`#[serde(default…)]` 模式。
- 设置 UI：`src/ui/settings.rs`（键名映射 :904-912、脏检查 :1063-1068、`render_settings_input` :7204 起，鼠标分组内 switch 用法）；`src/ui/app.rs` 的 `set_*`/defaults 重置（:6434 附近）。
- i18n：`src/ui/i18n/mod.rs` 枚举 + `en.rs`/`zh.rs`/`ja.rs` 三处文案与搜索关键词。
- 现有测试：`src/terminal/view.rs` 内 `should_show_context_menu` 系列测试（:9280 起）。

## 推荐方案

新增枚举配置 `terminal_right_click: RightClickBehavior { Menu, Paste }`（默认 `Menu`）。在终端窗格的右 mouse-down 处（`TerminalView::render` 的 latch 监听器）读取配置：为 `Paste` 且 `should_show_context_menu(mouse_mode, shift)` 为 true（即这次右键本会归 tty7 处理）时，latch 一个"本次右键消费为粘贴"标记；在 `.context_menu` 回调里据此返回空菜单，并在 mouse-down 监听器内直接触发与 `PasteText` 相同的粘贴逻辑。mouse-reporting 分支不读该配置，路径不变。

被否备选：改 `should_show_context_menu` 谓词本身——它同时被 element.rs 的转发分支共享，加参数会连 mouse-reporting 路由一起改动，违背 Q3 范围，且破坏"一次点击只归一个消费者"的既有测试不变量；故只在 tty7 侧消费点分流。

## 相关契约

- `should_show_context_menu` 语义不变：mouse-reporting 下右键归应用（#251）。
- 粘贴复用 `PasteText` 的完整管线（图像、远程、bracketed paste），不另写剪贴板读取。

## 关键文件

- `crates/tty7-core/src/core/config.rs` — 新增枚举与字段（含 serde default）
- `src/terminal/view.rs` — 右键路由 + 粘贴触发 + 测试
- `src/ui/settings.rs` — 设置项 UI、键名映射、脏检查、搜索
- `src/ui/app.rs` — `set_terminal_right_click`、默认值重置分支
- `src/ui/i18n/{mod,en,zh,ja}.rs` — 文案与关键词

## 步骤

1. **config 层**：`config.rs` 新增 `RightClickBehavior` 枚举（`menu`/`paste`，serde 默认 `menu`）与 `terminal_right_click` 字段。验证：`cargo test -p tty7-core`（config 序列化/默认值测试如有）。
2. **终端路由**：`view.rs` 右 mouse-down 监听器内按配置+`should_show_context_menu` 判定：`paste` 时调用粘贴（与 `PasteText` action handler 相同的现有函数），并 latch 阻止菜单；否则现状。验证：单测覆盖（menu/paste × mouse_mode × shift 的路由矩阵，断言"一次点击只归一个消费者"仍成立）。
3. **设置 UI**：settings.rs 鼠标分组加下拉/切换项，app.rs 加 setter 与 defaults 重置分支。验证：`cargo check` + 手动设置窗口切换。
4. **i18n**：三语文案 + 搜索关键词（如 "右键 right click paste menu 粘贴"）。验证：`cargo test` i18n 完整性测试（如有）。
5. **整体验证**：`cargo test` 全量 + 手动验收（默认弹菜单；切 paste 后普通窗格右键粘贴、vim 内右键仍归 vim；重启后配置保留）。

## 风险

- gpui-component 的 `ContextMenu` 元素在右 mouse-down 时即开始介入：需确认"返回空菜单"足以抑制弹出（现有 `context_menu_allowed=false` 路径已证明可行），且粘贴在 mouse-down 里触发不与菜单元素冲突——步骤 2 手动验证覆盖。
- `PasteText` handler 可能依赖 action 上下文；若不能直接复用，提取其公共粘贴函数为内部方法（小重构，行为不变）。
- Q2 默认值用户未显式确认（gate 仅选了 Q1）；按"默认 menu"保守处理，PRD 已记录，gate 确认时再次向用户展示。
