# 为 essrj 输入窗口增加右键行为配置项：可配置右击自动粘贴剪贴板内容，或右击弹出菜单

## Goal

为终端窗格（shell 输入区域）增加右键行为配置项：用户可选择右击直接粘贴剪贴板内容，或保持现状弹出上下文菜单。

## Scope

### In

- 终端窗格右键行为的配置项（config 字段 + 设置窗口 UI + en/zh/ja 三语文案 + 搜索关键词）
- 右键粘贴走已有的 `TerminalView::paste` 路径，复用剪贴板读取（含图像转路径、远程粘贴等既有逻辑）

### Out

- 文本输入框（搜索框、SSH 表单等 gpui `Input`）的右键行为——维持库默认菜单，不在本次范围（用户已确认 Q1=terminal-only）
- mouse-reporting 模式（vim/tmux 全屏应用占用鼠标时）的右键归属——维持 #251 设计：右键归应用所有，Shift 为逃生舱，本配置不改变该场景

## Requirements

1. 新增配置项（枚举：`menu` / `paste`，默认 `menu`，即现状不变）。
2. 配置为 `paste` 时，在终端窗格右击直接粘贴剪贴板内容，行为与触发 `PasteText` 动作一致（含剪贴板图像→路径、远程窗格路径转译、bracketed paste 等）。
3. mouse-reporting 激活时（`should_show_context_menu` 为 false 的场景），右键仍转发给应用，配置不覆盖。
4. 设置窗口"鼠标"分组新增该设置，支持搜索，三语文案齐全。

## Acceptance Criteria

1. 默认配置下行为与现在完全一致：右击弹菜单。
2. 配置为 `paste` 后，普通终端窗格右击直接把剪贴板文本粘贴到 shell；无菜单弹出。
3. 配置为 `paste` 后，在 vim/tmux 等鼠标上报模式下右击仍由应用处理，不粘贴。
4. 设置窗口可切换该选项并持久化；重启后生效；设置搜索（中英文关键词）能找到它。
5. `cargo test` 相关既有测试（`should_show_context_menu` 系列）不回归，并为新路由逻辑补充测试。

## Decisions

- Q1 范围：仅终端窗格（用户确认 terminal-only）。
- Q2 默认值：默认弹菜单，右键粘贴为可选（用户未显式选择，按保守默认；见风险）。
- Q3 mouse-reporting 场景维持现状（推荐被接受，无异议）。
- Q4 配置形式：设置窗口 UI + 三语文案 + config 字段（推荐被接受，无异议）。
