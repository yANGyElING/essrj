# Issue: sidebar group 确认关闭后不应再确认子 tab

## Signal

- 用户预期：group 的关闭确认覆盖全部成员，确认后直接关闭；单独关闭 tab 的确认保留。
- 用户现象：group 确认后，子 tab 显示与 group 相同的行内 ✓/✗ 二次确认，不是弹窗。
- 用户明确要求依据当前仓库做静态核查，不要求安装或运行复现；当前正在使用的版本不是问题所指版本，不再以本机运行版本推断本问题。
- 范围：src/ui/tab_sidebar.rs、src/ui/app.rs、src/ui/sidebar_tabs.rs。

## Evidence

- 当前 HEAD 104478d，Cargo 版本 26.9.3；group 确认重新取当前成员，调用 close_sidebar_group_tabs。
- close_sidebar_group_tabs（app.rs:5510）对非 warn-SSH tab 调用 close_tab_inner(index, true)，普通确认被绕过；warn-SSH 成员被直接跳过，并不会在这里弹窗。
- group ✓ on_click 中 stop_propagation；父 header 只取消 group 确认/折叠，没有关闭子 tab 的调用。Explorer 独立核查一致。
- group 确认提问清除 sidebar_close_confirm；没有逐个确认队列。
- 提交 57c0a8d（2026-09-25）引入此 group close 函数时就已使用 true 和 SSH 跳过规则；没有证据表明当前链路曾调用普通 close_tab。
- 本机 Get-Process tty7-app：两个进程路径均为 C:\Users\YangYeLing\AppData\Local\Programs\essrj\tty7-app.exe；文件版本 26.8.4，LastWriteTime 2026/9/17 18:13:46。不能据此认定用户当时操作的就是此版本，也不能认定旧版本是根因。仓库 debug 普通 exe 为26.9.3，2026/9/29构建。
- 已运行 cargo test -p tty7 --bin tty7-app closing_a_repo_rechecks_membership_after_confirmation --locked --offline -- --nocapture：1 passed。
- 已新增诊断测试（没有产品逻辑更改）：src/ui/tab_sidebar.rs 中 report_close_state、confirming_a_repo_closes_pi_tabs_without_child_confirmation、confirming_a_repo_closes_warn_ssh_tabs_without_child_confirmation。
- 通过真实 DaemonMsg::Agent(Pi) / SshStatus(Connected) 向 quiet_test_pane stream 注入状态；先证明单 tab close 会提问，再执行 group 确认。
- 已运行 cargo test -p tty7 --bin tty7-app confirming_a_repo_closes_ --locked --offline -- --nocapture：Pi 测试通过（包括不连续组成员和其他组保留）；SSH 测试失败，断言 group confirmation must cover warn-SSH tabs too。1 passed / 1 failed。日志 C:/Users/YangYeLing/AppData/Local/Temp/essrj-group-close-regression.log。

## Diagnosis

Status: unresolved（用户报告的二次确认）；confirmed（当前源码确认 group 后仍保留 warn-SSH tab）
Fix scope: in-repo（SSH行为缺口）；用户原始现象尚待关联证据。

- 已排除当前 group handler 直接重入普通 Pi/tab 提问：静态调用链和 GPUI 测试均显示不重入。
- 已排除源码层面的 group click 冒泡到父 header 关闭子 tab；未执行真实 GUI 点击回放。
- SSH 跳过可以解释确认后仍有子 tab 留存，但不能独立解释自动弹出二次确认。
- 版本差异是线索，不是已确定根因。
- 已补充 GPUI 完整鼠标交互测试 clicking_repo_confirmation_does_not_open_a_child_confirmation：3个Pi tab，2个目标group，另1个其他group，模拟点击group ×再✓，目标成员关闭、其他组保留、无子tab确认；测试通过（日志 C:/Users/YangYeLing/AppData/Local/Temp/essrj-group-close-click.log）。
- 静态核查 sidebar_tabs.rs：子tab行内✓/✗由 sidebar_close_confirm 按稳定TabId过滤后决定；group状态是独立字段，不会联动子tab显示。唯一生成子tab确认的实际入口是 ask_before_closing；group confirmed=true不进入此入口。
- 本机安装版本不足以判定用户原始现象原因；用户已澄清版本不对应，不再要求用户截图/安装复现。
- 当前静态结论：无法确认当前源码存在“group确认后自动出现子tab行内确认”的机制；不能把SSH跳过误称为该症状根因。

## Potential Fix

若确认实施“group 确认覆盖全部成员”行为：为 close_sidebar_group_tabs 增加明确的 confirmed 参数，group ✓ 传 true、Scratch 无确认批量关闭传 false；仅在未确认时保留 warn-SSH 跳过规则。已确认 group 全部使用 close_tab_inner(index, true)。保留 Scratch、关闭其他/右侧 tab 的既有保护，保留 worktree 删除等独立破坏性操作提示。该修复针对用户要求的统一语义，不宣称已找到二次确认根因。

独立Expert确认：正常group链路不会重入子tab确认；ChildExited旁路虽然会调用close_tab(false)，但按EntityId查找已同步移除成员时直接返回，无法连成原症状根因。quiet harness未安装生产ChildExited订阅，是测试覆盖边界，后续可用直接调用退出处理检验已关闭成员不再次触发确认。

验收：group 确认一次关闭当前全部成员，不弹子 tab 提示；单 tab 提示保留；取消 group 不关闭；确认时重新计算成员；其他组不受影响。

用户已在诊断 gate 选择 fix，批准上述“已确认group覆盖全部成员，未确认批量关闭及单tab保护不变”范围。已退出 Hunt 普通执行。已实施：app.rs 的 close_sidebar_group_tabs 增加 confirmed 参数，仅未确认时跳过warn-SSH；tab_sidebar.rs group ✓传true，sidebar_tabs.rs Scratch传false。没有改变单tab、close-other/right、worktree删除提示。

验证结果：
- 修复前 SSH 用例红；修复后变绿。
- cargo test -p tty7 --bin tty7-app ui::tab_sidebar:: --locked --offline -- --nocapture：22/22通过，包括Pi、SSH、真实按钮点击、取消、成员变化及其他组隔离。
- cargo test -p tty7 --bin tty7-app close --locked --offline -- --nocapture：40/40通过，包括单pane prompt、tab/tree关闭等。
- cargo check -p tty7 --bin tty7-app --locked --offline：通过，只有既有警告。
- git diff --check：通过。
- 独立Reviewer已派发（仅本任务3个Rust文件），结果待收集。
- 不宣称原始二次确认根因已经确认；未安装/重启用户运行程序，未提交。
