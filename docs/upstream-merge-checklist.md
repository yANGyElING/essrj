# 上游更新合入清单

## 比较基线与原则

- 调查日期：2026-10-14。
- 原仓库：<https://github.com/l0ng-ai/tty7>。
- 最新稳定版：`v26.10.0` / `0a55c33b72571f6e9886546b376bd5db2c38be72`（2026-10-12）。
- 本轮合入前的 fork：`0a6ca8024f24eb93262ac94cb8fccae92b865292`。
- 共同基点：`458c923aaa43c3ef581b290d38935993928e0520`（2026-09-24）。fork 包含 v26.9.3，但未包含 v26.9.4。
- 相对共同基点，上游稳定版有 210 个独有提交、fork 有 18 个独有提交；整包合并模拟有 22 个文本冲突文件。以下是筛选后的候选，不是全部 210 个提交的逐条列表。
- 第一批只处理四个独立修复。优先原样 `git cherry-pick -x`：保留上游作者、提交正文、共同作者与来源 SHA；本地必须适配的部分另作提交，不混入上游提交。
- 不推送、不安装、不重启现有应用或 daemon，不改用户配置；保留既有 `.emma` 工作区改动和日志。
- 合入前备份分支：`backup/pre-upstream-fixes-20261014-211133`。

## 第一批：已合入

| 状态 | 内容 | 上游提交 / PR | 本地提交 | 代码范围 |
|---|---|---|---|---|
| 已合入 | Windows 不透明窗口保留 ClearType；透明与 DWM 材质继续使用原行为 | `b50daebe` / #1132 | `094070a1` | `src/ui/theme.rs` |
| 已合入 | 中文标签紧贴路径时正确识别，例如 `原型：/tmp/a.html`；保留 Windows 盘符判断 | `4e4789a0` / #1053 | `f5ffe645` | `src/terminal/search.rs` |
| 已合入，附最小 fork 适配 | 双击 shell 提示符选词，而不是把点击交给输入编辑器 | `f1847b70` / #1143 | `1fbb8024` | `src/terminal/view.rs` |
| 已合入 | 桌面更新检查跳过手机、草稿和预发布 release，分页寻找匹配的稳定桌面包 | `55967261` / #1156 | `fd4bec6b` | `src/core/update.rs` |

四个 cherry-pick 提交的稳定 patch-id 均与上游对应提交一致，未在 cherry-pick 过程中改写代码。

### 唯一的 fork 适配

上游新增的 `click_on_prompt` 使用阻塞 `Term` 锁读取列数；fork 的输入路径依赖不可变发布快照，不能等待解析线程。后续本地适配只让该函数从同一份 `PublishedSnapshot` 读取光标、投影视口偏移和列数，保留上游的提示符边界判定与 `editor_click` 分流。

适配单独提交为 `f24e43b6`（`fix(terminal): keep prompt hit testing lock-free`）。新增 `prompt_hit_testing_does_not_wait_for_the_parser_lock`：持有终端锁时验证提示符点击判断仍返回，双击提示符不进入输入编辑器选择状态。原上游边界测试保留。

### 验证记录

- `cargo test --locked -p tty7 --bin tty7-app -- --test-threads=1`：2167 通过，0 失败，2 忽略，包括新增锁竞争测试和上游新增测试。
- 默认并行应用套件两次遇到 `typing_brings_the_view_back_to_the_prompt` 的输入就绪断言失败；该测试独立重跑通过，完整串行套件通过。合入前基线的单次并行套件通过（2159 通过、2 忽略），因此不能声称此问题已经证实是基线问题。保留这一限制，不将并行套件标为全绿。
- 本轮四个 Rust 文件的 `rustfmt --check --config skip_children=true` 通过。
- 全仓 `cargo fmt --check` 未通过：报告的是未纳入本轮的 `src/terminal/perf_native/workload.rs`；未修改该文件。
- `cargo build --locked -p tty7 --bin tty7-app --target x86_64-pc-windows-msvc`：通过；产物为 `target/x86_64-pc-windows-msvc/debug/tty7-app.exe`。未覆盖正在运行的默认 debug 路径。
- `cargo test --locked -p tty7 --bin tty7-app --target x86_64-pc-windows-msvc -- --test-threads=1`：2167 通过，0 失败，2 忽略。
- `cargo test --locked -p tty7 --features updater --bin tty7-updater`：18 通过，0 失败。
- `.github/scripts/assert-no-vcruntime.ps1 target/x86_64-pc-windows-msvc/debug/tty7-app.exe`：通过，无 Visual C++ redistributable DLL 依赖。
- 独立 Reviewer 静态评审：通过，无阻断问题；独立核验了 patch-id、调用链与 fork 适配。非阻断建议：后续补充激活 shell prompt 的完整鼠标交互测试，验证最终网格选词、编辑器光标不变及输入文本点击仍由编辑器处理。当前持锁回归测试只覆盖无阻塞与分流，不代表该完整交互已做端到端验证。
- 未进行真实桌面点击、ClearType 视觉比较或在线自动更新安装；未运行 Linux/macOS 验证。

## 第二批：高价值，尚未合入

这些候选需要检查前序提交与 fork 的接口差异；不能因为某个三方合并没有文本冲突，就省略编译、行为与回归验证。

| 优先级 | 内容 | 上游提交 | 移植关注点 |
|---|---|---|---|
| P1 | 新建 pane 断连后探测并恢复 daemon，避免强制重启牵连其他会话；保留诊断日志 | `009e1d51` / #1153 | daemon 生命周期、日志与 spawn 重试；fork 当前仍有强制 restart 分支 |
| P1 | 长会话重新挂接时恢复 kitty 键盘 flags，避免 Escape 等按键失效 | `ac4b3568` / #1103 | `TerminalModes`、replay ring 头部状态及本地终端补丁 |
| P1 | daemon handoff 保留终端 private modes | `a39d97d5` / #1145 | 与 kitty flags/replay 状态修复一起核对依赖；平台适用范围 |
| P1 | 全屏程序首屏被历史环淘汰后重新挂接时触发重绘 | `27374131` / #1136 | PTY resize、限流与多客户端行为 |
| P1 | 同步时不把窗口未显示的标签页误认为用户关闭 | `7b375787` / #1125 | 显式关闭意图与 fork 的关闭确认、恢复流程 |
| P2 | 标题只变状态符时不重绘整个窗口 | `e7e53e69` / #1114 | 仍须同步真实 Agent 状态及 fork 未读状态 |
| P2 | Git 重试检查不在每个 poll tick 触发重绘 | `230a023e` / #1015 | 依赖 Git 探测重试逻辑，不能单独机械摘取 |
| P2 | Git 探测失败不把标签页移出分组 | `12ec0c92` / #1011 | discovery、host 接口与 fork 自有分组规则 |
| P2 | 中断与陈旧 turn 推断、直接报告权限请求 | `3ef692b3` / #1003 | 必须适配未读、计时、通知与 managed Pi hooks |

## SSH 用户优先的候选：尚未合入

| 内容 | 上游提交 | 关注点 |
|---|---|---|
| 修复 `Compression yes` 时 SSH 已连接却无输出 | `7f66f696` / #1006 | 固定 russh 修复版本、锁文件与压缩端到端测试；不可覆盖本地 Cargo patches |
| 对端不响应时检测并重连 | `a05b371a` / #1129 | 与前序 SSH session/forward 改动的依赖 |
| 大型远程工作区（十多个 panes）响应与稳定性 | `8db94666` / #1034 | SSH 通道、安装、存活探测和 UI 初始化 |
| SFTP 失败显示实际原因 | `e166f82c` / #1133 | 先核对相关 SSH 测试基础设施 |
| 主机菜单 Disconnect 不再因重入读取而中止进程 | `523d834e` / #1162 | **稳定版之后的 main 修复**；fork 仍有同类直接调用路径，需保留回归测试 |

## 暂缓整块引入

| 能力 | 关键上游提交 | 原因 |
|---|---|---|
| UI / 设置 / 侧栏大重构与 Search Everywhere | `572bfc01`、`6fcf659e`、`ed939bbc` 等 | 与 fork 已定制侧栏和 provider 设置冲突，需要独立迁移；上游会话历史不能替代 Emma RECENT |
| Agent composer | `e38f450d` / #1066 | 上游通过 PTY 文本/按键提交，不等于 managed Pi 的配置与 ACK 路由；会触及输入性能架构 |
| 手机伴侣与 gateway | `24cf458e` / #983 及后续 | 新增独立组件、连接与发布依赖；第一批可靠性修复不需要它 |
| 编辑器 / LSP | `7016fdb7` / #1002 及前序 | 大范围编辑器、设置与导航集成，非独立补丁 |
| Worktree setup / 恢复 / CLI | `8cf31c71` / #1009 | 有价值，但涉及可信脚本、磁盘数据保留与流程设计，应单独实施 |
| Windows 远程工作区 | `53f661e1` / #1041、`8efea021` / #1040 | 新增远程安装与 shell 合同，按实际使用需求单独引入 |

## 不得覆盖的 fork 能力

- Provider / managed Pi：窗口本地草稿、同 UUID 外部修改检测、发布屏障、配置版本与运行实例 ACK 校验。
- Emma RECENT：使用完整 Emma 任务目录作为恢复身份与目标，不能仅按 Pi session ID 去重；恢复参数按实际 shell 引用。
- Sidebar：自动/手动未读、聚焦保护、Waiting > Error > Done 的 attention 优先级及跨状态总数。
- Terminal：不可变快照发布、有界工作与写入队列、generation 校验、输入 admission 顺序与 retirement 取消。
- `vendor/alacritty_terminal`、`vendor/vte`、`vendor/gpui`、`vendor/gpui_windows`、`vendor/gpui_linux` 的本地补丁与 Cargo 路由。

## 更新风险提醒

`src/core/update.rs` 仍按现有行为指向原仓库 `l0ng-ai/tty7`。本轮只修复 release 选择，不改变 fork 的更新来源策略；安装上游官方二进制可能替换当前定制版本。不要把“更新检查修好”当成“自动更新已能保留 fork 功能”。
