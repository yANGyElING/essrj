# ask 状态闭环修复清单

这些是 daemon / bridge 层的 bug 修复，独立于 `docs/ask-protocol.md`。不做完这些，协议上线后状态仍会残留。

实现状态（2026-11-30）：第 1、2、3 项已落地并通过 `cargo test -p tty7-core`（1494 passed / 4 ignored）；第 4 项经核对原已满足，无需改动；第 5 项实现路径有调整，见下。

## 1. Pi 的"灭"要成对 — 已实现

现状（修复前）：

- `agent_hooks.rs` 的 `ui_prompt_end` 发的是 `turn`；`turn` 在空闲会话里是 `"session-start"`。
- `pane.rs` 的 `hook_wait` 清除名单不含 `session-start`。
- 结果：空闲会话被 ask 打断后，`ui_prompt_end` 灭不掉状态。

实现：

- `ui_prompt_start` 生成并记住 `tool_call_id`（`ui-prompt:<seq>`），随 `question-asked` / `permission-request` 发出。
- `ui_prompt_end` 先发同 id 的 `tool-complete` 释放 wait，再发 `turn` 保留回合边界（关闭 `/model` 不让侧栏误读 working）。两个事件都要，缺一不可。
- `StateDetails` 增加 `tool_call_id`，`emitHost` 原样透传到 OSC 777。

## 2. `finishGate()` 补发收尾 — 已实现

现状（修复前）：`finishGate()` 回答 / 取消时只删文件，不发任何 `emit`；被 claim 的 gate 绕过 `emma:user-input` 的 `tool-complete`，`question-asked` 建立了 wait 却没有结束事件。

实现：`finishGate()` 在其所有出口（answer / cancel / stale lease / ack 失败 / shutdown）统一发一次带 `pending.toolCallId` 的 `tool-complete`。这是"ask 已处理但标签页一直黄"的直接根因修复。

## 3. `hook_wait` 带 `tool_call_id` — 已实现

现状（修复前）：`HookWait` 只存 `message`；`ToolComplete` 无条件清 wait，任何工具的完成都会误清 ask；批量合并会让 UI 收不到中间 Waiting。

实现：

- `AgentEvent` 与 `HookWait` 增加 `tool_call_id`。`build_hook_sequence` 从 payload 取 `tool_use_id` / `tool_call_id`，`parse_agent_event` 解析。
- `ToolComplete` 只在双方都带 id 且 id 相同时清 wait；任一方无 id 保持旧行为（兼容旧 hook）。`PromptSubmit` / `Stop` / `StopFailure` / `SessionEnd` 作为回合边界无条件清。
- 新增两个回归测试：`a_tool_complete_for_another_call_does_not_close_the_wait`、`a_tool_complete_without_ids_still_closes_the_wait`。

## 4. `Program` 分支识别 ask 的 clear — 原已满足，无需改动

核对 `pane.rs` 的 `AgentSignal::Program` 分支：`report.state == State::Clear` 时无条件清 `hook_wait`，对带 id 和不带 id 的 clear 都成立。普通 `working` report 不清。目标已达成，无代码改动。

## 5. tty7 收到答案时主动发 `clear` — 实现路径调整

原计划：新增 UI→daemon 的 `ClientMsg`，在答案写入成功后由 UI 发 7501 `state=clear:id=ask-*`。

核对后的决定：**不新增该通道**。理由：

- 走 tty7 弹框的 ask（Claude `AskUserQuestion` / Emma gate）状态由 777 `hook_wait` 承载，不受 7501 record 影响。第 1、2 项的 `tool-complete` 已让它们闭环，不需要 7501 clear。
- Pi 原生 dialog 不是 tty7 弹的，tty7 无从知道用户何时答完；这个信号只能由 Pi 自己发 7501 report，新增 UI→daemon 通道对它无效。
- 本仓库没有 `id=ask-*` 的 7501 report 发射方，凭空加 clear 没有对应的 record 可清。

因此第 5 项不作代码改动。协议文档里"tty7 主动发 clear"的描述待下一轮随协议双向层一起修订。

## 验证

单元 / 集成（`cargo test -p tty7-core`，全部通过）：

- `a_tool_complete_for_another_call_does_not_close_the_wait` — 不同 id 的完成不清 wait。
- `a_tool_complete_without_ids_still_closes_the_wait` — 无 id 时保持旧行为。
- `owned_file_contents_carry_marker_and_exe` — bridge 的 `ui_prompt_end` 同时发 `tool-complete` 与 `turn`。
- `a_native_clear_takes_an_open_hook_wait_with_it` — 7501 clear 清 wait（原有测试）。

端到端（需要真实 agent 环境，尚未验证）：

- Emma gate 回答后黄条与圆点立即消失。
- 空闲会话的 Pi ask 回答后黄条消失。
- Claude `AskUserQuestion` 答完后状态回 Working / Done。
- 关窗、杀 UI、杀 agent 三种中断下无残留卡片 / 黄条。

命令：

- `cargo test -p tty7-core` — 已执行，通过。
- `cargo test`（工作区）— 待执行。
