# Inbox 对 Emma 的能力假设

tty7 的 Inbox 已按"Emma 具备以下能力"实现。这些能力 **尚未在 Emma 中实现**，本文件是待办清单；tty7 侧没有改动 Emma 的任何文件。

在 Emma 补齐之前，tty7 的表现是：任务交出后停在"澄清中 / 执行中"，不会自动前进，详情面板里没有会话、提交和 PR。

## 0. home repo

所有 agent 都在同一个目录里启动：home repo。它不属于任何项目。

- 位置：`<tty7 配置目录>/inbox.json` 的 `home` 字段；未设置时是 `~/emma-home`。
- `<home>/README.md` 由用户维护，写明各个项目的路径。tty7 不读也不写它。
- 任务说明里带 `项目 <路径>` 的，以它为准；没带的，agent 按 README 判断任务属于哪个项目。
- 状态文件在 `<home>/.emma/inbox/` 下。

需要 Emma：

- 在 home 里启动时，能读写 README 中列出的各个项目目录。
- 代码改动、提交都发生在任务所属的项目里，不在 home 里。

## 1. 启动参数

tty7 用内置 Pi CLI 启动 Emma，工作目录是 home，两种入口：

```
pi --emma-mode design "读取并执行任务说明：<说明文件路径>"
pi --emma-mode automate "读取并执行任务说明：<说明文件路径>"
```

需要 Emma：

- 接受 `--emma-mode` 参数。当前 launcher 会拒绝未注册的参数，启动即失败。
- 接受位置参数作为首条用户消息并立即开始执行，不等待用户输入。
- 说明文件在 `<tty7 配置目录>/inbox/prompts/` 下，Emma 需要有权读取这个路径。

## 2. 澄清（`--emma-mode design`）

Inbox 里对一个待办点「澄清」，每个任务启动一个 agent。tty7 给的说明只有这些：

```
任务 <ideaId>
项目 <项目路径>

需求：
<用户原话>

按 Emma 编排执行，澄清完成即结束。
```

任务没有指定项目时，没有「项目」这一行。

需要 Emma：

- 按自己的编排完成澄清，产出 PRD，不改代码、不提交。
- 需要用户回答时写报告 `stage: design, status: waiting`，tty7 显示「等你回答」。
- 结束后写报告 `stage: design, status: done, prdPath`。tty7 不指定 PRD 的位置，只读 `prdPath`。

## 3. 执行（`--emma-mode automate`）

Inbox 里对一个或多个已澄清的任务点「执行」。不论这些任务属于几个项目，tty7 只启动一个 agent，说明如下：

```
按 Emma 的 automate 编排执行以下任务。

## 任务 <ideaId>
项目 <项目路径>
需求：
<用户原话>
PRD：<PRD 路径>
状态文件：<home>/.emma/inbox/<ideaId>.json
```

每个任务一段。编排规则见第 8 节。没有澄清过的任务 tty7 不会交给它。

## 4. 状态报告文件

路径：`<home>/.emma/inbox/<ideaId>.json`。每次阶段或状态变化时原子写入（写临时文件后 rename），tty7 每 2 秒读一次。

```json
{
  "stage": "design | implement | verify",
  "status": "running | waiting | done | failed",
  "agent": "Pi",
  "sessionId": "…",
  "sessionFile": "会话文件绝对路径",
  "prdPath": "PRD 绝对路径",
  "verify": { "passed": true, "summary": "…" },
  "commits": [{ "hash": "…", "message": "…", "time": "…" }],
  "pr": { "number": 1, "title": "…", "url": "…", "branch": "…", "base": "…", "state": "open" },
  "error": "失败原因",
  "updatedAt": "ISO 8601"
}
```

- `stage` 与 `status` 必填，其余可缺省；tty7 忽略未知字段。
- tty7 的阶段推导：`design/done` → 已澄清；`design/*` → 澄清中；`implement/*` → 执行中；`implement/done` 与 `verify/*` → 验收中；`verify/done` → 已完成；任何 `failed` → 需处理；运行中且 `status: waiting` → 等你回答。
- 只有写入时间不早于 tty7 最近一次交出或重开该任务那一刻的报告才算数。
- `sessionId` 需与 tty7 从 pane 里看到的 agent 会话 id 一致，"跳转"在 tty7 重启后靠它找回窗口。
- 现有的 `status.json` 是任务目录级的、不带 id、阶段只有 shape/hunt/build，无法替代这个文件。

## 5. idea 文件

- 实现并验收通过后把 `~/.emma/ideas/<ideaId>.md` 的 `status` 置为 `implemented`，并写入 `implementationSessions`。
- 容忍 tty7 改写 frontmatter 里的 `status:` 一行（舍弃 → `discarded`，重开 → `pending`）。tty7 写入时持有 `.ideas.lock`，只动这一行。
- 运行中的任务被 tty7 置为 `discarded` 时，Emma 应停止推进，而不是把状态写回去。

## 6. 续跑

- 需要稳定的 `--emma-resume <sessionId>`。它目前只存在于被 gitignore 的运行时里。
- agent 窗口还在时，tty7 的"重试"只是跳转过去；窗口不在了，"继续 / 重试"是重新开一个会话（执行阶段把同一批里未完成的任务一起交给一个 agent），而不是恢复原会话；有了稳定的 resume 之后 tty7 再改。

## 8. automate 编排（新增）

Inbox 勾选多个已澄清的任务后点「执行」，tty7 在 home 里启动一个 agent 并要求它按 `automate` 编排执行这一批任务，任务可以分属不同项目。tty7 只给出任务清单（任务 ID、项目路径、需求原话、PRD 路径），编排规则本身归 Emma。

启动方式：

```
pi --emma-mode automate "读取并执行任务说明：<批次说明文件路径>"
```

需要 Emma 新增名为 `automate` 的编排，规则如下：

```markdown
# automate

用户不在场。你替他把这批任务做完。

## 职责
1. 派发：每个任务交给一个子代理，并行执行。
2. 代答：子代理提问，你以用户的身份回答。
3. 验收：子代理交付，你以用户的身份验收。
4. 记录：任务状态一变，就写入它的状态文件。

你不写代码，不改需求。

## 判断
- 先看事实。代码、PRD、运行结果能回答的，不靠推断。
- 用户要的是结果。选最直接达成需求的那个选项。
- 都能达成时，选改动更小的。
- 有冲突时：事实高于 PRD，PRD 高于子代理的看法。
- 同一问题第二次出现，先让子代理说清根因，再继续。

## 代答
- 选定一个答案并说明理由。不反问，不把选择交回去。

## 验收
- 按 PRD 的验收标准逐条亲自验证，不采信子代理的自述。
- 未通过：把未通过的条目原样退回该子代理。
- 全部通过：提交，记录提交。

## 结束
每个任务都已通过验收。
```

另外需要：

- 「状态文件」即第 4 节的报告文件，每个任务一份，由编排写入。
- 同一个项目里的多个任务并行时互不干扰（各自隔离的工作区，或改为串行），由 Emma 保证。
- 在 Claude Code 里也能按名字调用 `automate`（见第 7 节）。

## 7. Claude Code 侧

tty7 在 home 里用 `claude --add-dir <项目路径> … "读取并执行任务说明：<路径>"` 启动 Claude Code，本次任务涉及的每个项目各一个 `--add-dir`。Claude 本身不报告阶段，需要一套等价机制（hook 或 skill）：

- 按第 4 节的格式写同一个报告文件。
- 说明里写的是"按 Emma 编排执行"和"按 Emma 的 automate 编排执行"，这两套编排需要在 Claude Code 里能按名字调用。
