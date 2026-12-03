# tty7-ask/v1 — 基于 OSC 7501 的双向 ask 协议

状态层复用 OSC 7501 rev 0.4；交互层用三个私有文件把完整题面和答案放在文件里，OSC 只带指针。这样多题、选项、markdown 预览都不必塞进有界的转义序列。

## 1. 适用与现状

- **Claude `AskUserQuestion`**：`PreToolUse` hook（`ask-block`）阻塞，写请求、等答案、在 stdout 打印 `hookSpecificOutput` 决定。状态只走 777 `question-asked`；Claude 不发 7501。
- **Pi 原生 ask**：`ctx.ui.select/confirm/input` 被 bridge 包装（`core/ask_ui_bridge.mjs`），写同样的请求文件、等答案。状态既发 777 `question-asked`（`confirm` 发 `permission-request`），也发 7501 `blocked`（`app=pi` 被采纳）。
- **Emma ask 工具 / stage gate**：bridge 把 `emma:ask-user:prompt` 映射成同一份请求文件（`presentation` 保留原 gate 语义），答案仍经 `emma:ask-user:answer` 回灌。

三类来源共用同一套文件格式和卡片 UI；只有各自的“回灌给 agent”这一步不同。

## 2. 状态层

起：

```
OSC 7501;state=blocked:kind=question:id=ask-<id>:app=pi ST
```

灭：

```
OSC 7501;state=clear:id=ask-<id> ST
```

- `kind` 用标准值 `question` / `permission` / `auth`。
- `id=ask-<id>` 借用 7501 record path；20 字节（`ask-` + 16 位 hex），低于 32 字节上限。
- `clear` 带 `id` 只删该子 record（`program_status.rs:213-222`），不动 root。
- `Store::apply` 会存下任何子 record，但只有 `pending_ask()` 采纳 `app=pi` 且 `id=ask-*` 的 blocked 记录；daemon 的 `effective_agent_session` 在 `taken || root` 成立时见到它就置 `Waiting`，并把 `message` 设成同样的 notice。
- Claude 侧 7501 被过滤，所以它的等待靠 777 `question-asked`（`apply_event_status`）承载。

## 3. 双向层

```
请求文件 ask-request-<id>.txt
  v=1:pane=<pane>:req=<id>:tool=<b64 toolCallId>:q=<b64 title>
      :opts=<b64 JSON questions>:view=<b64 JSON presentation, 可选>
      :expires=<unix ms, 可选>:permission=<b64 JSON description, 可选>
claim 文件 ask-claim-<id>.txt
  1
答案文件 ask-answer-<id>.txt
  v=1:pane=<pane>:req=<id>:tool=<b64 toolCallId>:cancel=0|1
      [:ans=<b64 JSON answers>][:note=<b64 全局备注>]
```

- 语法沿用 7501：`key=value` 以 `:` 分隔；值一律 base64（`:` 不会出现在 base64 里），未知 key 忽略。**`tool` 也是 base64**（toolCallId 可能含 `:` 或空格）。
- `opts`：`[{index, header, title, question, preview, multiSelect, options:[{index,label,description,preview}]}]`（camelCase，等同 `EmmaAskQuestion`）。
- `view`：可选的完整 `EmmaGateRequest`（camelCase）。存在时 UI 直接用它渲染，保留 gate 的 `kind`/`stage`/`options`；缺席时由 `opts` 合成单题视图。
- `permission`：仅供桌面权限卡展示的 `{tool?, summary, detail?}`，不是答案字段。Pi `confirm(title, message)` 用标题和正文生成描述，没有独立工具名，不会从标题猜测，也不会用 `toolCallId` 填充；原 `q`、`opts` 和 `tool` 不变。旧读者忽略该字段，新读者遇到缺失或格式错误则按原题面展示。Claude 的 `PermissionRequest` 仍走原生权限交互，不新增接管路径。
- `ans`：`[{questionIndex, optionIndexes, text, notes}]`（camelCase）。
- `cancel=1` 时忽略 `ans`。
- `expires`：生产者预期的硬截止。Claude hook 为 now+590s，Pi 原生 ask 为 now+timeout（590s），Emma/Pi gate 为 now+30min（gate 无硬超时，但被杀后不该永久挂卡）。UI 的 lease 读到已过期就撤卡并清掉该 ask 的三个文件。
- 一个 ask 一个请求文件、一个答案文件（按 request id 分文件，不再用 per-pane 单槽，多 ask 不互相覆盖）。
- 原子写（tmp + rename），0600。

## 4. 生命周期

生产者（hook / bridge）：

1. 写 `ask-request-<id>.txt`（含 `expires`）。
2. 发 777 `question-asked`（Pi `confirm` 发 `permission-request`），message = `TTY7_ASK_V1|<pane>|<id>`，并带 `tool_call_id`；Pi 另发 7501 `blocked:id=ask-<id>`。Claude 不发 7501（其状态由 777 承载）。
3. 等 UI 写 `ask-claim-<id>.txt`，最多 5s。
   - 等不到：删请求，**回退到原生 prompt**（不发决定）。GUI 不在时不会被挂住。
4. 被 claim 后轮询 `ask-answer-<id>.txt`（150ms），直到答案、取消或超时（590s，低于 Claude 默认 600s hook 超时）。
   - 请求文件 15s 未被 touch（UI lease）视为 UI 已死：删请求、回退原生 prompt（Pi 另发 7501 `clear`）。
5. 拿到答案：校验身份与索引 → 删请求/答案/claim → 发 777 `tool-complete`（同 `tool_call_id`）；Pi 另发 7501 `clear:id=ask-<id>` → 把答案交给 agent。

消费者（tty7 卡片）：

1. 收到 `question-asked` 或 `permission-request`，且 message 是 `TTY7_ASK_V1|` 或 `TTY7_GATE_V1|`：这是被认领的 ask。Windows 上即使窗口聚焦也弹卡（阻塞型 ask 不守“非聚焦才通知”；普通 `Waiting` 仍遵守）；其他平台无卡，会走 5s claim 超时回退。
2. 读请求文件，核对 `pane` 与 `expires`；卡片真正上屏（sheet 或列表打开）时才写 `ask-claim-<id>.txt`。排在另一张卡后面的 ask 不 claim：生产者 5s 后回退原生 prompt，lease 随即移除排队的卡片。
3. lease 循环每 4s `touch` 请求文件，保持其 mtime 新鲜。
4. 用户作答：先 `validate` 再写答案文件；卡片进入 `Done`。
5. 移除卡片时删除 claim 文件（V1）；取消按钮与 claim 也只存在于 V1 卡。

失败路径：

- **用户取消**：答案 `cancel=1`（只有 V1 卡片有 Cancel 按钮；窗口关闭时 lease 分支也写 `cancel=1`）。生产者回 `permissionDecision: deny` 并清状态。
- **UI 消失**：请求文件 mtime 变旧（>15s；Emma gate 为 30s）→ 生产者回退/取消；Rust hook 与 Pi 桥都有这个检查。非法答案在 Rust 侧和 Pi 桥都立即回退到原生 prompt，不会反复读取同一个文件直到超时。
- **生产者被强杀**：来不及删文件，但请求里的 `expires` 到期后 UI 的 lease 撤卡，删除请求/claim；答案文件若已在最后一个 poll tick 写出则保留（避免删掉用户刚写的答案）。

## 5. adapter 差异

| 来源 | 写请求 | 发状态 | 答案回灌 |
|---|---|---|---|
| Claude `AskUserQuestion` | `PreToolUse` `ask-block` hook | 777 `question-asked`（7501 被过滤） | stdout `hookSpecificOutput.updatedInput.answers`（键=问题原文） |
| Pi 原生 ask | `ask_ui_bridge.mjs` 包装 `ui.*` | 777 + 7501 `blocked` | 包装方法直接返回选择/文本/布尔 |
| Emma gate | bridge 的 `emma:ask-user:prompt` | 777 + 7501 `blocked` | `emma:ask-user:answer` + `answer-result` ack |

## 6. 安全

- 文件字段不受 7501 的单行限制，`question`/`preview` 可以是多行；只有走 OSC 的 `msg` 摘要受 7501 的长度与控制字符约束。长度硬上限（请求/答案 256 KiB）。
- 文件 0600、原子写；`pane`/`req`/`tool` 三方一致才接受答案，防串 pane。
- 单题/多选约束在两端都校验：UI 写前 `validate`，hook 读后 `validate`，非法答案丢弃并回退原生 prompt。
- Claude 的 `updatedInput.answers` 以问题原文为键；同一次提问出现重复问题文本时不下决定（回退原生 prompt），避免静默丢答案。

## 7. 边界与未决

- `id=ask-*` 用于关联请求是 7501 record path 的语义借用，规范允许但非原意。
- Pi 原生包装只覆盖 `select`/`confirm`/`input`；`editor`/password/auth 不接管，仍走 Pi 原生，避免泄漏。
- 卡片只在 Windows 接线：非 Windows 上被认领的 ask 不弹 toast、不 claim，5s 后回退原生 prompt。Windows 上窗口最小化/不可见时卡片只在窗口内，不额外发系统通知。
- Claude hook 安装项显式写 `"timeout": 660`，覆盖 590s 的等待；超时则由 Claude 丢弃输出、回退原生 prompt。
- 生产者被强杀后的卡片清理依赖 `expires`：Claude/Pi 原生 ask 最坏 590s，Emma/Pi gate 最坏 30min。
