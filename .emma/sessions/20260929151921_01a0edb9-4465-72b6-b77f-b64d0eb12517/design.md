# Design

## Direction

六项都收敛在「左侧 sidebar tab 行的活动徽章与行内交互」一个界面区域内，按用户列出的顺序逐项优化，先出静态+可交互 demo HTML 供确认：

1. **Working 徽章改为 loading 动画**：现状是 `working_dot_on` 半秒翻转把圆点 opacity 在 1↔0.55 之间呼吸（`sidebar_row_status_dot`），视觉上变成半透明。改为旋转弧线（spinner 环）动画：圆点位置换成一个小圆环，一段亮弧绕圈转，底色不再透明呼吸。实现上用 `with_animation(...).repeat()`（仅在有 agent working 的行上，放弃现有的半秒 tick 方案，因为要逐帧旋转）。
2. **计数徽章强调**：现状 15px 圆片用 `cx.theme().warning/success/danger` 直接当背景，语义色本身是为文字对比度调过的墨色、观感发灰不够鲜艳。改为：取对应语义色的 *fill*（更饱和的版本）或对 ink 提饱和度后做纯实底（无 alpha），外加一圈更宽的对比 ring、数字加粗放大（11px），并带一次性 pop（scale 0.6→1）入场动画。
3. **Ask 状态行高亮 + 已读交互**：现状 ask-glow 是 `warning.opacity(0.32)` 遮罩呼吸，且绑定的是原始 Waiting 状态（回答后消失，但点击行不清除计数）。改为：行背景做高亮闪动（明暗脉动，比现有遮罩更明确），同时计数徽章放大显示；**点击 tab 行或该终端获得焦点时**清除未读（计数归零、高亮停止），复用现有 `agent_attention_count` 的已读机制——把行高亮从未读 attention 派生，而不是从原始 Waiting 状态派生。
4. **tab 右键菜单加「在文件管理器中打开」**：`tab_context_menu`（tab_strip.rs）在「复制工作目录」附近增加 `RepoMenuOpenInExplorer` 文案项（i18n 三语已有），点击调 `open_in_file_manager(cwd)`；远程 tab（SSH/WSL）不显示，与 repo 菜单的 `local` 判定一致。
5. **菜单加图标**：repo/group 菜单已有图标（pencil/plus/folder-open/terminal/Close）。tab 菜单逐项补：Rename=pencil、Mark Unread=eye、New Worktree=git-branch、Fork=copy、Split Right/Down=panel、Copy cwd=copy、Copy Session Id=info、Close 组=Close。图标全部用 assets/icons 现有 svg。
6. **关闭按钮留白 + 二次确认**：行关闭按钮现挂在 `left(-8) top(-8)` 的命中区上贴到行边缘，视觉背景无右边距；给按钮背景与行右缘留出 ~6px 空隙。且行内 ✕ 点击不再直接 `close_tab`，改为走已有的 `SidebarCloseConfirm` 内联确认（✓/✗），与 group 关闭一致。

## Constraints

- 所有颜色继续走主题 token（demo 里固定 hex 只作沟通），亮色主题也要成立。
- 性能约束：现有代码刻意避免 60fps 动画（working_dot_on 半秒 tick）。第 1 条的旋转动画只挂在 working 行上、且项目内已有 `with_animation` 先例；接受这一处例外，其余不动。
- 远程 tab 的 cwd 在远端，不能本地打开 explorer。

## Rejected Alternatives

- **Working 用三点跳动（ellipsis）动画**：22px 图标角上放不下三点，单环旋转辨识度更高。
- **计数徽章用纯色 + 数字反色描边**：描边在 10-11px 数字上糊，改为实底+加宽 ring。
- **关闭确认用模态弹窗**：项目已有行内 ✓/✗ 确认组件，模态更重且打断。

## Risks

- 第 3 条「点击即已读」如果用户只是想扫一眼其它 tab 再回来，会误清未读——与聊天类应用一致，可接受；后续可加回 `Mark as Unread`（菜单已有此项）。
- 旋转动画在低端机上多行同时 working 时的帧成本；以现有 animation 基建评估，风险低。

## Technical Design

（demo 确认后由 plan 阶段细化，涉及 `src/ui/sidebar_tabs.rs`、`src/ui/tab_strip.rs`、`src/ui/app.rs`、`src/ui/presets.rs`。）

## Demo

`.emma/sessions/20260929151921_01a0edb9-4465-72b6-b77f-b64d0eb12517/demo.html` —— 六项优化各自一屏演示，可直接点按体验第 3、6 条交互。
