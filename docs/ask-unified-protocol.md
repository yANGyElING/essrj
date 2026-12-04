# ask/1 — tty7 × vc-ask 统一问卷协议

状态：实现前规范。适用范围：Pi `vc-ask`、Claude Code `AskUserQuestion`、Codex App Server `item/tool/requestUserInput`。

本协议只负责“问卷展示与答复”。工具权限审批、Emma stage gate、密码/密文输入继续使用各自原生流程。

## 1. 总原则

1. **一份问卷只有一个宿主。** Agent 要么交给 tty7，要么使用自己的原生 UI，不能同时展示两份。
2. **接管先确认，确认后闭环。** tty7 只有在 adapter 确认接管后才成为答复宿主；接管后不再回退到原生 UI。
3. **adapter 负责 Agent 语义，tty7 负责展示。** 原生请求 ID、session/thread ID 和答案映射留在 adapter 内，不进入公共线协议。
4. **答案按位置传递。** 题目按数组顺序，选项使用从 0 开始的索引，避免重复 ID。
5. **回退只发生在接管前。** 接管前的连接失败、未认领或无法展示，回到 Agent 原生流程；接管后的断线属于中止，不重新打开同一份原生问卷。

## 2. 传输与路由

- tty7 向受管 Agent 注入 `ASK_V1_SOCKET`：Unix 使用绝对路径的 Unix domain socket，Windows 使用 `\\.\pipe\...` named pipe。端点由 tty7 创建并绑定一个 pane 实例；pane 关闭后失效，不绑定到新 pane。端点不监听网络。当前桌面接管仅支持 Windows 本机原生 pane；Unix 传输实现不等于桌面接管已启用，SSH 和 WSL pane 保留原生问卷。
- 一条连接只承载一份问卷；并发问卷使用独立连接。端点已经确定 tty7 pane，连接已经确定一次问卷，因此线协议不重复携带 `requestId`、`paneId`、`sessionId`、`toolCallId`。adapter 内必须保留这些原生标识，用于回填正确请求。
- `ASK_V1_SOCKET` 是协议端点。消息为 UTF-8 JSON，每行一条，以 LF 分帧，单帧上限 256 KiB（按该帧 UTF-8 字节数计算，含 LF）。消息必须是 JSON 对象；未知字段忽略，已知字段类型错误或未知消息类型关闭连接。EOF 时未完成的行视为断线。
- 端点是本机受信通信。Unix 端点放在 tty7 私有运行目录；Windows named pipe 使用当前用户 ACL。协议不承担同一用户内任意进程的身份认证。

## 3. 问卷消息

```json
{
  "type": "ask",
  "agent": "pi",
  "mode": "form",
  "deadlineAt": 1796227200000,
  "questions": [
    {
      "question": "输出用哪种格式？",
      "header": "格式",
      "options": [{"label":"纯文本"},{"label":"Markdown"}],
      "recommended": [1]
    }
  ]
}
```

必填字段：`type: "ask"`、`agent`（`pi`、`claude-code`、`codex`）和 `questions`（1–12 题）。每题必填非空 `question`；选项的 `label` 必须非空且在本题内唯一。字段不使用 `null` 表示缺省。

| 字段 | 规则 |
|---|---|
| `mode` | 默认 `form`。`document` 只允许 Pi，且只能有一题；该题必须有非空 `preview` 和至少一个选项，`multiSelect` 为 `false`，`allowFreeText` 为 `false`。普通 form 即使有 `preview` 也不能推断为 document。 |
| `deadlineAt` | 可选的正安全整数，Unix 毫秒绝对时间；表示 adapter 等待答复的截止时间，不表示认领窗口。 |
| `blocking` | 默认 `true`；仅 Codex 可为 `false`。它只影响 tty7 是否主动聚焦，不改变 adapter 的消息循环。 |
| 题 `header` / `title` / `preview` | 可选的短题签、标题和 Markdown 预览。Markdown 只展示，不执行脚本或自动加载远程资源。 |
| 题 `options` | 默认 `[]`，最多 12 项。空数组表示纯文本题。 |
| 题 `multiSelect` | 默认 `false`。Codex 不发送 `true`；其他 Agent 按原生题目能力发送。 |
| 题 `allowFreeText` | 默认 `true`。为 `false` 时 tty7 不显示自由文本入口。 |
| 题 `recommended` | 仅 Pi 可用：选项索引数组，无重复、不得越界；单选最多一个。只作为可编辑预选，不能自动提交。 |
| 选项 `description` / `preview` | 可选说明和 Markdown 预览。 |

如果原生题无法无损转换，adapter 不发送 `ask`，直接保留 Agent 原生 UI。典型情况包括 Codex 密文题和 Claude 无法可靠映射的重复问题文本。

## 4. 答案消息

```json
{"type":"answer","answers":[{"choices":[1]}]}
```

- `answers[i]` 对应 `questions[i]`，长度必须与题目数相同。每项至少包含非空 `choices` 或非空白 `text`；明确未决定的题目只允许 Pi 普通 form 使用空对象 `{}`。
- `choices` 必须是整数索引数组，不得越界或重复；单选最多一个。单选题只能在 `choices` 和 `text` 中二选一。多选题可同时使用二者，但仅 Pi 允许这样做。
- `allowFreeText: false` 时不得有 `text`；纯文本题必须有 `text`。
- Pi 可选 `note`（题内备注）和顶层 `note`（全局备注）；Claude Code 和 Codex 不发送备注。Pi 普通 form 的 `{}` 表示用户明确留下该题未决定，不代表取消或同意；document、Claude Code、Codex 不接受空答案。
- adapter 完整校验答案。有效答案由 tty7 发送一次；无效答案由 adapter 返回 `rejected`，tty7 保留草稿并允许修改重试。发送 `answer` 不表示 Agent 已完成后续工具调用。

## 5. 生命周期与状态机

### 5.1 消息

| 方向 | 消息 | 含义 |
|---|---|---|
| Adapter → tty7 | `ask` | 提交一份待接管问卷。连接建立后只能发送一次。 |
| tty7 → Adapter | `claim` | tty7 找到目标 pane，并有位置立即展示；排队不发送 claim。 |
| Adapter → tty7 | `claimed` | adapter 接受 tty7 的接管。发送后不再回退原生 UI。 |
| tty7 → Adapter | `answer` | 用户提交答案。仅在 claimed 后发送。 |
| tty7 → Adapter | `cancel` | 用户明确取消。仅在 claimed 后发送。 |
| Adapter → tty7 | `rejected` | 答案格式或内容无效；问卷仍然打开。 |
| Adapter → tty7 | `closed` | 问卷终态，随后关闭连接。 |

### 5.2 接管规则

- adapter 建立连接并发送 `ask` 后，等待 tty7 `claim` 的时间为 **1 秒**；`deadlineAt` 更早时以 deadline 为准。
- tty7 发送 `claim` 后，adapter 在认领窗口内收到并接受它，即完成所有权提交，并立即发送 `claimed`。这是唯一的接管提交点；即使 `claimed` 因连接关闭未送达，adapter 也不得再打开原生 UI。
- tty7 收到 `claimed` 后才把卡片变为可交互状态。若在 `claimed` 前连接断开，释放 reservation，不发送答案。
- adapter 在认领窗口内没有接受 `claim`，或无法建立连接，回退 Agent 原生 UI；同一问卷不再尝试其他 tty7 接管通道。
- `ask` 前的 `claim`、`claimed` 前的 `answer/cancel`、重复的 `ask` 或重复的 `claim` 均为协议错误并关闭连接；迟到消息不改变已结束的问卷。

### 5.3 结束规则

```text
未接管 ──claim 被 adapter 接受──> 已接管
   │                              │
   └─超时/失败→ 原生 UI            ├─answer → closed(answered)
                                  ├─cancel → closed(cancelled)
                                  ├─deadline → closed(timeout/autopilot)
                                  └─断线/Agent 中止 → closed(disconnected/aborted)
```

- `closed.status` 为：`answered`、`cancelled`、`timeout`、`autopilot`、`disconnected` 或 `aborted`。
- `answered` 表示 adapter 已校验并接受答案，不表示工具执行成功。
- `cancelled` 只表示用户明确取消；`aborted` 表示 Agent/调用方主动中止；`disconnected` 表示连接断开；两者都不代表用户同意。
- `autopilot` 只由 Pi 在其原有无人值守策略实际选出答案时使用，并附上同格式的 `answers`。普通 timeout 不附答案。
- deadline 到达后 tty7 停止接收输入，等待 `closed`；tty7 不自行生成答案或终态。收到 `closed` 后结束问卷并关闭连接；若在截止后 1 秒仍未收到终态，则关闭连接并按断线收尾。
- claimed 后连接断开时 tty7 立即撤卡；adapter 若尚未结算，按 disconnected/aborted 结束，不重新打开同一份原生问卷。

## 6. 三种 Agent 的 adapter 约束

| 来源 | adapter 负责 | tty7 负责 |
|---|---|---|
| Pi | `vc-ask` 显式发送 `mode=document`；保留备注、Pi 部分提交、session 超时/自动选择；未接管才回 Pi 原生 UI。新协议回退时不得再次触发 tty7 普通问卷 bridge。 | 复用现有卡片；按 mode 渲染；推荐只预选；倒计时、驳回、提交和终态按协议驱动。 |
| Claude Code | `PreToolUse` 只匹配 `AskUserQuestion`；保留原生问题文本到 `updatedInput.answers` 的映射；未接管不输出 hook decision，已接管后正常结束才输出决定。hook watchdog 强杀属于 adapter 无法控制的异常边界。 | 仅接收本协议问卷；原生权限交互不改。 |
| Codex | 仅从实际 App Server 请求转发；内部维护 `thread → pane 实例 endpoint` 映射；保留原生 request/question ID 和 `user_note` 回填；密文题或无法唯一定位 pane 时保留原生。 | `blocking:false` 不主动抢焦点；普通 PTY 不解析屏幕猜题。 |

## 7. 接入与验收

- `ask/1` 是三种 Agent 问卷的唯一桌面接管协议，不提供向后兼容通道。未接管时直接回到 Agent 原生 UI，不再尝试其他桌面接管路径。
- pane 实例关闭时，关联 endpoint 和连接一起失效；pane 重建创建新 endpoint。Codex 的长寿命 App Server 必须更新内部映射，不能复用旧 endpoint。
- 两仓库使用同一组 fixtures 验收：连接失败回退、未认领回退、双 pane 并发、claim 竞态、拒绝后重试、用户取消、deadline、Pi 自动选择、断线/中止、Pi 部分提交、Claude 原生回填、Codex 自由文本限制和密文留原生。
