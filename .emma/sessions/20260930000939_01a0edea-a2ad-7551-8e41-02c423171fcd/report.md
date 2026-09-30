# 报告（追加）

## 本轮：终端右键行为配置项施工

### 交付
- `crates/tty7-core/src/core/config.rs`：新增 `RightClickBehavior` 枚举（`menu`/`paste`，kebab-case serde，默认 `Menu`）与 `Config::terminal_right_click` 字段（`de_lenient` 容错）。
- `src/terminal/view.rs`：右 mouse-down 监听器按配置分流——`paste` 且 tty7 拥有该点击且非 Shift 时直接 `paste_from_clipboard`（复用完整粘贴管线），latch `context_menu_allowed=false` 抑制菜单；新增路由不变量测试 `right_click_paste_claims_only_a_click_tty7_owns`。
- `src/ui/app.rs`：`set_terminal_right_click` setter + 恢复默认分支。
- `src/ui/settings.rs`：设置窗口"键盘与鼠标"分组新增 segmented 控件（id `term-right-click`，唯一）；键名映射 `terminal_right_click`；脏检查；搜索条目。
- `src/ui/i18n/{mod,en,zh,ja}.rs`：`SettingsRightClick/Desc/Menu/Paste` 四键 + `SettingsSearchRightClickKeywords`，三语齐全。

### 自查发现并修复的问题
- 初版 paste 模式下 Shift+右键也会粘贴，违背既有"Shift 逃生舱打开 tty7 菜单"契约（#251）与新增三语文案。已修复：`!ev.modifiers.shift` 纳入判定，修复后测试全绿。

### 验证
- `cargo fmt` 通过（本 session 相关 8 文件）。
- `cargo test --lib`：1300 passed / 0 failed。
- `cargo test --bin tty7-app`：1954 passed / 0 failed（含既有 `should_show_context_menu` 系列与新路由测试）。
- 验收标准 1–3、5 已由测试与代码覆盖；标准 4 的 UI 交互与重启持久化为常规 config 持久化路径（update_config），建议用户手动体验确认。

### 评审
- `emma_review(task=true)` 连续 14 次失败（EMMA_REVIEW_FAILED: Stream ended without finish_reason，基础设施故障，含带 diff / 不带 diff / 精简 scope 多种形式）。
- 用户经 gate 明确选择**跳过评审**并记录（本节即记录）。已完成自查替代：segmented id 唯一性、i18n 三语覆盖对齐、借用与 latch 正确性、路由互斥不变量、serde 兼容（默认值不变，旧配置文件无该字段时回落 menu）。
- 手动验收（右击粘贴实际体验、vim 内右键归属）未执行，属于用户侧操作。

### 遗留
- 工作区存在其他 session 的无关改动（`src/ui/recent_sessions.rs`、`src/ui/sidebar_recent.rs`），提交时需按 commit skill 挑拣，不在本轮范围。
- demo-right-click.html（根目录）为演示文件，可按需保留或删除。
