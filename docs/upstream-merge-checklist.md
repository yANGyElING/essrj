# 上游更新合入清单

## 文档冲突跟进（2026-10-15，已合入本地main）

本轮以 `fb872e5c` 为基线，只重试全量台账中15项“冲突路径仅文档”的提交，并非15项纯文档变更。用户批准冲突文档直接采用对应上游版本，不按fork能力改写文案；生产代码不手解冲突、不做适配。已验证产品树 `4e63719a`，逐项来源与原轮事实见 [完整台账](upstream-integration-ledger.md)。

- 12项已合入，包含：SCM变更过滤/树形列表、Empryo/Prime识别与Prime/Antigravity hooks能力、滚轮默认不缩放、AppImage ARGV0清理，以及README/官网首页修复组。
- 排除 `27483e89`：Config导入前置缺失，首轮实际编译E0425；排除 `e94c0d39`：bash登录启动不保证读取.bashrc、超时后读取线程仍无界。按批准策略从基线重建，没有补写上游生产代码。
- `241b91d7`历史发行按用户选择跳过，Cargo版本不变；最终无临时诊断MDX。
- 最终Windows locked workspace check（含tests）与build通过；app2203通过/2忽略、core1341通过/3忽略、CLI161通过、updater18通过、精确Pi SDK1.1.0全部37通过；17个变更Rust文件格式、差异及app无VC runtime检查通过。
- app首轮键盘压力测试超时，同版本全套重跑与定向复跑通过；没有宣称已修复或证明基线同现。Linux/macOS、真实GUI/SSH/AppImage与Mintlify托管运行未执行。
- 完整独立产品复评通过，R1/R2/R3关闭，干净候选已ff-only晋升。隔离hooks安装/更新/卸载/用户内容保留通过；40份MDX编译、38个导航目标及19个landing资源引用检查通过，不等于托管部署或真实GUI体验。
- 新增C盘编译目录及Tester临时依赖/探针已清理：删除6.20GiB逻辑文件，C盘实际可用23.22→28.67GiB；清理时D盘24.27GiB不变。保留旧target/debug和运行应用。未安装、推送、发布或重启真实会话。
- **README/CHANGELOG/文档可能描述本地未合入的Search Everywhere、tab hibernation等功能，并可能删除原fork说明。这是用户选择的文档策略，不是本地功能或完整上游发行的验收证据。** 以下较早批次为历史记录，不追溯改写。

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

## 第二批：会话可靠性（2026-10-14 已合入三项）

基线 `dd9b0d95`；备份分支 `backup/pre-upstream-reliability-20261014`。继续保留原作者、提交正文及 `cherry-pick -x` 上游来源。

| 内容 | 上游提交 | 本地提交 | 合入方式 |
|---|---|---|---|
| daemon 自动恢复保留活会话与诊断日志 | `009e1d51` / #1153 | `f49bb586` | 无手工改动自动合入，新增/删除行与上游一致；range-diff 仅显示 fork 原有 native SSH 参数上下文差异 |
| 长会话重挂接恢复 kitty keyboard flags | `ac4b3568` / #1103 | `c655e937` | 保留 KeyboardStacks、ring head tracker、replay prelude 与测试；冲突处沿用 fork 的 Sender replay 接口，补入上游 is_on 查询，不带入颜色协议 |
| 窗口缺失 tab 不再推断成用户关闭 | `7b375787` / #1125 | `3e119d0c` | 保留上游 explicit close intent、unaccounted 保护与三个回归测试；沿用 fork 的 closing_id、本地关闭历史与 kill 路径，不带入休眠/服务端最近关闭协议 |
| 上游测试与 fork Tab 字段适配 | — | `fdff2e60` | 新测试使用现有 sidebar_group 字段，不引入 group/last_auto/hibernated 持久化结构 |

冲突解决只针对本次补丁，未用上游完整文件替换 fork。CHANGELOG 的 Unreleased 只增加实际合入的 kitty 修复描述，没有复制其他未合入功能的发布记录。

### 第二批验证

- `cargo test --locked -p tty7-core --lib -- --test-threads=1`：1332 通过、3 忽略，包含活但无响应 daemon 的隔离进程保护测试、日志轮转测试与 kitty 栈/回放测试。
- `cargo test --locked -p tty7 --bin tty7-app --target x86_64-pc-windows-msvc -- --test-threads=1`：2171 通过、2 忽略，包含清空窗口不关 tab、主动关闭仅关指定 tab，以及实际本地 Alacritty 对 kitty 回放的比较测试。
- `cargo build --locked --workspace --target x86_64-pc-windows-msvc`：通过。
- CLI 单元测试：160 通过；CLI 隔离 daemon 端到端测试：15 通过、1 失败，重跑仍为 capture_tail_trims_a_real_panes_answer 的超时。合入前 dd9b0d95 的独立 worktree 复现相同失败；抓取内容显示六次 echo 均已执行，测试使用的真实 shell 含多行 Starship 提示符。这是已在基线复现的测试限制，本轮未修改 shell 配置、capture 逻辑或测试断言，不能将 CLI e2e 标为全绿。
- 本轮 12 个 Rust 文件的独立 rustfmt 检查通过；diff whitespace 检查通过。全仓此前 workload.rs 格式问题未处理。
- Windows app 与 CLI 的 assert-no-vcruntime 检查通过。
- 初次独立评审发现上游补丁两个边界：R1 关闭意图被乐观 mirror 提前清除，发送失败后无法重试；R2 ring 头位于备用屏、后续退出再进入时未恢复备用屏 kitty 栈。后续独立本地修复保留意图直到关闭 ACK 或权威拉取确认不存在；重建两套 keyboard stack 和 ring 头屏幕，并取消 emulator 测试跳过切点，新增退出再进入场景。修复提交 `1c842e86`。复评确认 R1/R2 已关闭，另发现 R3：旧重建批次的关闭 ACK 可清除较晚的用户关闭意图；独立提交 `3b50daf3` 为每次 CloseIntent 分配 token 并在批次派发时冻结身份，仅清理匹配身份的 ACK，新增晚到关闭意图重试测试。上游提交保留不改写。最终独立复评通过，R3 已关闭；非阻断建议是补充实际 intend_close/pump ACK 路径的交互测试，当前 token 测试覆盖身份保留和重拉 diff，但没有模拟真实异步发送回调。
- 边界修复后的显式 Windows target core 串行测试再次 1332 通过/3 忽略，CLI 单元测试 160 通过；应用套件首次 2170 通过/1 input_active 就绪断言失败/2 忽略，无并发完整重跑 2171 通过/2 忽略。未修改输入就绪测试，也不据重跑声称它没有时序风险。
- token 修复后应用完整 Windows 串行测试 2172 通过/2 忽略，Windows workspace 再次构建通过；updater 显式 Windows target 测试 18 通过。
- 未验证 Linux/macOS、真实用户会话重启或 GUI 点击；没有重启真实应用/daemon、安装或推送。

## 第三批：Disconnect 与标题重绘（已合入）

基线 `e7477bd9`；备份分支 `backup/pre-upstream-ui-fixes-20261014`。本轮只包含以下两项，不扩入全屏重绘或其他 SSH 更新。

| 内容 | 上游提交 | 本地提交 | 合入方式 |
|---|---|---|---|
| 主机菜单 Disconnect 延迟到窗口更新结束，避免重复借用导致整个应用中止 | `523d834e` / #1162 | `751e223c` | 保留上游源代码与原回归测试；仅解决测试插入点冲突，不引入上下文中的无关布局测试 |
| Agent 标题仅改变旋转状态符时不触发 pane/root 无效重绘 | `e7e53e69` / #1114 | `ec8b32dc` | Rust 代码原样合入；CHANGELOG 仅搬入该修复描述，不引入其他未合入发布记录 |
| 保护 fork 的 Agent 状态与镜像更新 | — | `2a9d7823` | 只增加回归测试，覆盖 Pi Working/Waiting/Error/Done 不被抑制，spinner-only facts 仍落入镜像 |

两个上游提交都保留原作者、正文、共同作者（若有）及 `cherry-pick -x` 来源；没有修改上游生产逻辑。range-diff 的 Rust 差异只涉及 fork 原有上下文，所有 Rust 增删行与上游一致；稳定 patch-id 因上下文不同并不一致，不据此声称 patch-id 相同。没有修改 managed Pi、Emma RECENT、侧栏状态规则、终端快照或本地 vendor/Cargo 补丁。

### 第三批验证

- Windows 应用完整串行测试：2177 通过、2 忽略，包括上游 Disconnect 回归、标题去重测试与新增 Pi 状态保护测试。
- Windows core 完整串行测试：1333 通过、3 忽略；CLI 单元测试 160 通过，updater 测试 18 通过。
- Windows workspace 编译通过；app 与 CLI 的 assert-no-vcruntime 检查通过。
- 本轮五个 Rust 文件 rustfmt 检查与提交差异 whitespace 检查通过；未重排无关文件。
- 独立 Reviewer 静态评审通过，无阻断问题；核验上游代码/来源、Disconnect 延迟调用链、真实 Agent 状态不被去重、镜像和 sync_window 仍更新。评审未独立执行测试；上述回归数量为主代理实际运行结果。受审新增测试与 `2a9d7823` 提交内容相同。
- 未执行真实桌面 Disconnect 点击、SSH 对端测试、性能帧数测量或 Linux/macOS 验证；未安装、推送、重启真实应用或 daemon。测试证明分流和状态保留，不等于已量化实际重绘收益。
- 本轮不重跑已在第二批基线复现失败的 CLI capture-tail e2e；既有测试限制仍按第二批记录保留。

## 第四批：全范围兼容跟进（已合入）

本轮不再按价值筛选：冻结上游 `main@8c5ea523`，从本地 `b11abb66` 对共同基点之后全部215个提交逐项扫描，并在独立 worktree 按上游原顺序自动 `cherry-pick -x`。最终28个提交经验证、完整独立评审及复评通过，使用 `--ff-only` 合入本地 `main`，代码交付点 `d38c6639`。备份为 `backup/pre-upstream-bulk-20261014`。

完整结果及映射见 [全范围台账](upstream-integration-ledger.md) 与 [JSON](upstream-integration-ledger.json)：28本轮合入、9此前已有（6等效、3适配）、171文本冲突、5不兼容/依赖排除、2源空提交。包括CHANGELOG在内的文本冲突均未手解；本轮没有生产适配。以下旧“高价值/暂缓”分类仅保留为历史调查记录，不再决定跟进范围。

实际引入：空IME预编辑与Nerd Font回退渲染、Agent切换清除旧session ID、OpenCode 2.x桥接、实际shell集成及名称、CLI capture模式继承、整数主题颜色、switcher名称/排序/重试按钮、split diff新增/删除文件、SSH默认用户名、macOS进程枚举与文件描述符上限、依赖锁文件、CI缓存与macOS签名脚本以及测试/文档。用户批准的远端粘贴上传最终仍因不满足fork输入顺序/generation合同排除，未启用；手机功能没有因隐私文档入库而变为已实现。

验证：Windows locked workspace build通过；应用2191通过/2忽略、core1337通过/3忽略、CLI单元161、updater18；managed Pi SDK 1.1.0完整套件37通过/无跳过。Tester隔离CLI e2e两轮16/16，当前基线同环境16/16；server Windows集成16与main1通过。实测SHA为 `790e1e51`，最终 `d38c6639` 仅排除12个诊断MDX，其他产品/测试/构建输入完全一致，因此沿用结果而非宣称新SHA重跑。26个Rust文件格式、差异空白、macOS脚本语法与Windows无VC runtime检查通过。

独立评审R1缺失搜索前置、R2上传输入生命周期、R3接管旧快照、R4已知MDX解析问题均通过移出对应源提交关闭，最终复评通过。不是声称修复了上游缺陷。host-boundary候选及基线均失败、归一化输出相同；全仓旧格式限制保留。Linux/macOS、Unix cfg测试、真实GUI/SSH/公证及live全屏capture没有验证。历史Starship tail超时本轮隔离环境未复现，不宣称已修复。未推送、安装、重启真实应用或daemon，未执行签名发布。

## 历史候选：尚未合入

这些候选需要检查前序提交与 fork 的接口差异；不能因为某个三方合并没有文本冲突，就省略编译、行为与回归验证。

| 优先级 | 内容 | 上游提交 | 移植关注点 |
|---|---|---|---|
| P1 | daemon handoff 保留终端 private modes | `a39d97d5` / #1145 | 与 kitty flags/replay 状态修复一起核对依赖；平台适用范围 |
| P1 | 全屏程序首屏被历史环淘汰后重新挂接时触发重绘 | `27374131` / #1136 | PTY resize、限流与多客户端行为 |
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
