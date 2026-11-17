# tty7 与 Emma 统一任务标题：交给 Emma 实现的 handoff

## 背景
用户希望当前正在执行的任务显示一个不超过 15 个字符的短标题，并且以下位置使用同一标题：

- tty7 左侧终端 tab / session item
- tty7 右侧终端 pane title
- Emma 左侧 Recent Sessions 的 session item

目标是类似 Claude Code：标题概括当前任务意图，创建后保持稳定；运行状态（working / waiting / done / error）与标题分开显示。

## 已确认的分工

### Emma 负责

1. 在任务第一次建立、或第一次拿到明确用户意图时生成 canonical task title。
2. 标题限制为最多 15 个 Unicode 字符；去掉 Markdown、换行、前缀性客套话和状态词，保留动作 + 对象的核心意图。
3. 标题只在任务尚未有标题时生成一次。后续 turn 不应因为用户继续补充上下文而自动改名；只有用户显式重命名时才更新。
4. 将标题持久化到 Emma session 的 `status.json`，字段名固定为：

```json
{
  "title": "修复终端标题同步"
}
```

5. 让 Recent Sessions 扫描逻辑优先使用 `status.json.title`。旧 session 没有该字段时继续使用现有 `prd.md` / intent fallback，不破坏兼容性。
6. 向 tty7 发送同一个 canonical title，使 tty7 不需要自行调用模型或自行总结出第二个版本。

### tty7 负责

1. 接收 Emma 发来的标题并校验：非空、最多 15 个 Unicode 字符、无控制字符、无换行；非法或缺失时拒绝更新。
2. 将标题保存到 `AgentSessionState.title: Option<String>`，并随 daemon 状态发送给 UI。
3. 将标题加入共同的 `TabView` label 数据源，使 pane header、终端 tab 和 tty7 sidebar 复用同一个 label ladder。
4. 不把任务标题写入 `TerminalView.title`，也不覆盖 shell / OSC 的程序标题字段；任务标题必须与 OSC title 分开保存。
5. Emma 标题尚未到达时，可以使用首条 `PromptSubmit.prompt` 做临时 fallback；canonical title 到达后覆盖该 fallback。若无法生成 fallback，使用现有默认标题。

## 建议的跨进程协议

优先复用 tty7 已有的 agent OSC 通道，而不是增加第二套 socket：

```text
ESC ] 777;notify;tty7://cli-agent;{"v":1,"agent":"emma","event":"task-title","session_id":"<agent-session-id>","title":"修复终端标题同步"} BEL
```

协议要求：

- `v`：版本号，当前为 `1`。
- `agent`：使用 `emma`，或由 tty7 现有 agent slug 映射表中约定的固定 slug；不要让每个 UI 自己猜来源。
- `event`：固定为 `task-title`。
- `session_id`：与当前 agent / Emma task 的关联 id；如果 Emma 没有 agent id，至少发送可稳定关联到当前 pane 的 task id。
- `title`：已经由 Emma 限制到 15 个 Unicode 字符的 canonical title。

Emma 需要确认当前运行时能否向承载 agent 的 PTY 写入这条 OSC。若 Emma 不能直接写入 PTY，则采用共享文件 fallback：Emma 写入 `.emma/sessions/<task_dir>/status.json` 的 `title`，tty7 根据当前 pane 的 cwd 和 session/task 关联读取并监听该文件；两种传输的字段和校验规则保持一致。

不要让 Emma 通过修改终端 OSC `title`（`ESC ] 0;...`）实现此功能，因为那会与 shell / 程序标题竞争，且无法稳定驱动 tty7 的 sidebar 数据。

## Emma 侧待实现位置与检查项

请先在 Emma 仓库确认真实路径，再修改对应实现；下面是行为要求，不假定路径一定存在：

- session 创建 / 首次 prompt 处理：生成 title 的唯一入口。
- `status.json` 的序列化与恢复：加入可选 `title` 字段；旧文件缺失时按旧逻辑运行。
- Recent Sessions 扫描：`status.json.title` 优先，旧数据 fallback。
- runtime / hook / PTY 通道：发送 `task-title` 事件。
- 测试：首条 prompt 生成一次；标题长度按 Unicode 字符计数；多字节中文不被截断成非法字符串；换行和控制字符被清理；恢复 session 后标题不变；没有 title 的旧 session 仍能显示。

## tty7 侧对应改动提示

当前 tty7 已有这些事实和入口：

- `crates/tty7-core/src/core/agent_hooks.rs:97-161` 构造 agent hook 的 OSC 事件，并从输入中提取首条 prompt。
- `crates/tty7-core/src/core/cli_agent.rs:941-956` 定义 `AgentEvent`，当前已有 `prompt` 字段。
- `crates/tty7-core/src/core/cli_agent.rs:773` 定义 `AgentSessionState`，目前没有 `title` 字段。
- `crates/tty7-core/src/daemon/pane.rs:3286-3378` 应用 agent 事件并通知 UI。
- `src/ui/app.rs:723-763` 构造共同的 `TabView` label 数据。
- `src/ui/pane_header.rs:52-75` 构造 pane label。
- `src/ui/sidebar_recent.rs:250-259` 读取 Emma Recent Session 的 `RecentSession.title`。
- `src/ui/recent_sessions.rs:307-333` 定义并扫描 Emma session；`src/ui/recent_sessions.rs:421-427` 生成 `RecentSession.title`。

当前 tty7 改动应新增一个明确的事件分支或字段，而不是把 `task-title` 当成 `Notification`，否则会错误地把 pane 状态变成 waiting。

## 不在本次范围内

- 不修改 shell 的 OSC title 语义。
- 不为每次 turn 重新生成标题。
- 不让 tty7 和 Emma 各自调用模型生成两个可能不一致的标题。
- 不删除或重命名现有 `.emma/sessions` 字段。
- 不覆盖工作区中与本任务无关的未提交修改；当前已知 `src/ui/app.rs`、`src/ui/sidebar_recent.rs`、`src/ui/i18n/ja.rs` 存在未提交修改。
- 不提交、推送或发布代码，除非用户另行授权。

## 验收标准

1. 新建 Emma 任务后，Emma Recent Sessions 和 tty7 当前终端 tab 显示完全相同的 title。
2. title 不超过 15 个 Unicode 字符，中文、emoji 等多字节字符不会被破坏。
3. title 在后续 turn、等待权限、工具调用、完成和恢复后保持不变。
4. 只有状态图标 / 状态文本随 agent 状态变化；任务 title 不被 waiting message 或 shell title 覆盖。
5. 关闭并重新打开 tty7 或恢复 Emma session 后，三处仍使用同一个持久化 title。
6. 旧 session 没有 `title` 时仍能按照原有 fallback 展示。

## 下一步

1. Emma 先确认 session 结构和运行时能否向 PTY 发送 OSC；确定使用直接 OSC 还是共享 `status.json` 监听。
2. Emma 实现 canonical title 的生成、持久化、恢复和 Recent Sessions fallback，并补测试。
3. tty7 实现 `task-title` 事件解析、session title 状态传播和统一 label 展示。
4. 联调真实 Claude / Emma session，验证首次生成、恢复、旧数据和状态切换。
5. 最后再决定是否把首条 prompt fallback 保留为兼容路径。
