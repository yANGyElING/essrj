# 模型切换(Model Switching)— 双向同步设计规格

> **状态**:侧栏底部的模型切换器与思考档位 UI 已移除(`src/ui/model_bar.rs`、`src/ui/model_bar_runtime_tests.rs`、`src/ui/sidebar_brand.rs` 已删除)。Part I 仅作为历史设计记录;现行对外控制面是 config(`agent_model`/`agent_provider`/`agent_effort`/`agent_providers`)经 `src/core/provider_runtime.rs` 与 `crates/tty7-core/src/core/managed_pi.rs` 下发给 Pi,供应商设置页仍保留。受管 Pi 内 `/model` 的选择不再写回 config,即不再影响新 pane 的默认模型(B2/B7 验收标准随之作废)。

> 源码即真理(下列 Part I 路径中已删除的部分仅作历史参考):
> UI 规格 `src/ui/model_bar.rs`(本文件 Part I)、宿主 `src/ui/tab_sidebar.rs`(BOTTOM_FADE/排版语境)、动效常量 `src/ui/tab_strip.rs`(TRANSITION_MS/trailing_slot)、品牌标 `src/ui/sidebar_brand.rs`、主题梯度 `src/ui/presets.rs`
> GUI 侧 `src/ui/model_bar.rs`、`src/ui/model_bar_runtime_tests.rs`、`src/core/provider_runtime.rs`
> 发布与启动 `crates/tty7-core/src/core/managed_pi.rs`、`crates/tty7-core/src/core/agent_provider.rs`(`pi_model_payload`/`picker_models`)
> Pi 侧 `crates/tty7-core/src/core/managed_pi/{control,runtime,launcher,sdk,thinking}.mjs`
> 协议文档 `crates/tty7-core/src/core/managed_pi/README.md`
> 视觉基准(浏览器 demo,与代码互为对照):根目录 `demo-model-switcher.html`(切换器/菜单)、`demo-modelbar-fade.html`(底部渐隐带)
>
> 本文档描述**当前代码的实际行为**,目标是让一个从未见过本仓库的 Agent 按第 17 节的顺序从零复刻出同等功能,并通过第 16 节的全部验收用例。

---

# Part I — UI 交互与像素级视觉规格

> 本部分让复刻者 **1:1 还原视觉与交互**:所有 px 值、字号、颜色、留白、动效参数均摘自 `model_bar.rs` 等源码。单位规则:代码中的 `px(v)` 是**绝对逻辑像素**;`rem` = `SIDEBAR_FONT_SIZE_DEFAULT(16.0) × sidebar_scale`(sidebar_scale 是用户侧栏缩放,默认 1)。下文同时给出两种表示。

## U0. 组件全景与宿主

```
侧栏 rail(可折叠,v_flex,line-height 1.25,字号 16×scale,
 bg=workspace_surface_color,border_r 1px sidebar_border)
├── 工作区头 / 标签区 / Agents / Recent(可滚动 sections 列,relative)
│   └── [sidebar-bottom-fade] absolute bottom 渐隐带(见 U1)
└── model_bar 外层行:h_flex, w_full, items_center, gap 8, px 10, pt 4, pb 4
    ├── [model-trigger]  模型触发器(flex_1)   ← U2
    └── [think-trigger]  思考强度药丸(shrink_0) ← U3
    (两个菜单卡片均向上弹出,absolute 悬浮于窗口层:U5 模型菜单 / U6 思考菜单)
```

无 provider 时触发器文案 = `SidebarAddProvider`(点击直接打开设置-供应商页);有 provider 无模型 = `SidebarManageModels`。

### U0.1 实机截图(真实渲染参考)

以下截图来自运行中的 tty7-app(1134×735 客户区,深色主题),是复刻视觉时的**成品对照**;数值冲突时以本文件与源码为准。

**整体布局与底部 model bar(触发器未选态 + 思考药丸 "High")** —— 注意底栏在侧栏最下方、右侧是 28px 渐隐带之上的残留效果,状态栏信息不属于本组件:

![整体布局](images/model-switching-app.png)

**模型菜单展开态**(点击触发器,向上弹出):管理入口 → 分隔线 → provider 组(品牌盒 + 组名 + chevron),DeepSeek/Magpie 组展开露出树干、分支刻线与单选点(此处无可选路由,故无实心点);AnyRouter 折叠。卡片宽 = 触发器宽(≥240px),由底边锚定:

![模型菜单](images/model-switching-menu.png)

**思考菜单展开态**(点击药丸,右对齐向上弹出):标题 THINKING STRENGTH + 七档阶梯(Off→Max),每行 14px 固定色点槽;当前档 High 带 accent 光环、文字提亮;档位色见 U4 表:

![思考菜单](images/model-switching-thinking.png)

截图采集方式(复现):`scripts/capture-window.ps1`(Win32 `GetClientRect`+`CopyFromScreen` 按窗口句柄截客户区)、`scripts/click-esc.ps1`(模拟点击)、`scripts/send-esc.ps1`(模拟 Esc)。菜单截图通过点击触发器/药丸后 1.2s 截取,Esc 关闭,不点击菜单行以避免改动真实配置。

## U1. 底部渐隐带(唯一与 model bar 相邻的特效)

| 项 | 值 |
|---|---|
| 位置 | sections 列内 `absolute left_0 right_0 bottom_0`,高 **28px**(约为 80% 行高) |
| 渐变 | `linear_gradient(180°, surface.opacity(0) @0%, surface @100%)`,surface = `workspace_surface_color` |
| 关键点 | 用 surface 自身的**透明度**渐变而非叠加实色带 —— 半透明窗口主题下渐隐进自身半透明,不出现实色条 |
| 层序 | model bar 是渐隐带的**后兄弟**,永远画在其上 |
| 测试锚点 | `fade.bottom == trigger.top − 4px`(4px = model bar 外层 pt);fade 高 28px |

## U2. 模型触发器

```
h_flex id="model-trigger" relative flex_1 min_w_0 items_center
       gap 7 · px 6 · py 4 · rounded 6 · cursor_pointer
       hover → bg = Surfaces.sidebar.hover
├── 边界采集 canvas:absolute inset_0,绘制时把 bounds 写入 model_trigger_bounds(菜单锚点,U5)
├── 品牌槽:flex · shrink_0 · center · size 22px
│    ├─ provider_brand_mark(icon key, 15px, dark):icons/agents/{key}.svg,
│    │   按 dark 前景染 white/black
│    └─ 回退字母标:9×scale px · BOLD(700) · accent 色 · 侧栏字体(mark() 两字母 monogram)
├── 标签:min_w_0 · flex_1 · truncate · 0.78125rem(=12.5px)· MEDIUM(500)
│        · 色 sidebar_foreground(未配置时 muted_foreground)
└── ChevronUp 图标:12px · dim
```

点击行为:未配置 → 打开设置 Providers 分区;否则翻转 `model_menu_open`(先关思考菜单),bump `menu_anim_gen`;**首次**打开(`model_open_providers` 为空)播种展开"当前路由所在 provider 组"(无路由则第一组)——此后用户折叠状态跨开关保留,全折叠后下次再播种。菜单内选中标记规则见 Part II §6.2(Waiting 不点亮)。

## U3. 思考强度药丸

```
h_flex id="think-trigger" relative flex_shrink_0 items_center
       gap 5 · px 6 · py 3 · rounded 6 · cursor_pointer · hover → sidebar.hover
├── 边界采集 canvas → think_trigger_bounds
├── 色点:shrink_0 · 8px · rounded_full · bg = 档位色(U4)
├── 档位文本:0.625rem(=10px)· muted_foreground · 侧栏字体
└── trailing_slot():shrink_0 · 8px 方槽 · flex center(tab_strip.rs:609)
    └─ ChevronUp 11px · dim        ← 色点/文本/箭头共用一条中心线
```

点击:先关模型菜单,翻转 `think_menu_open`,bump 代数。互斥规则:三个下拉(model/think/ws)同时至多一个打开,被顶替者走退出动画。

## U4. 思考档位色阶(EFFORTS,字面值,demo 调校于深色表面)

| 档位 id | 标签 | 色(hex) |
|---|---|---|
| off | Off | `#3d434d` |
| low | Low | `#6ea8dc` |
| medium | Med | `#4fbf8a` |
| high | High | `#3aa6a0` |
| xhigh | X-High | `#e59a3c` |
| max | Max | `#e5534b` |
| minimal(特殊) | Minimal | `#6ea8dc` |

**序不变**:菜单永远按此顺序渲染,不把当前档置顶(位置可学习性优先)。药丸显示的档位 = ack 的 `effective`(裁剪后实际生效值),不是请求值。

## U5. 模型菜单(向上弹出)

**浮层与锚定**(两个菜单共用的 `menu_overlay`):

| 项 | 值 |
|---|---|
| 遮罩 | `absolute inset_0`,左键按下 → 关闭,Esc → 关闭(自身即点击关闭区) |
| 卡片定位 | 由**底边**锚定:`bottom = viewport.h − anchor.y + 4px`;`left = anchor.x`;宽 = `max(anchor.w, 240px)`(思考菜单改右对齐: `right = viewport.w − anchor.x − anchor.w`) |
| 卡片外观 | bg = `Surfaces.popover.base` · border 1px `theme.border` · rounded 6 · `shadow_lg` · `overflow_hidden` · `occlude()` |
| 模糊 | **无任何 backdrop blur** —— 卡片是实色 popover 表面 + 阴影;全 app 的 blur 只存在于窗口级半透明主题(theme.blur/presets) |
| 卡片动效 | `with_animation(("{id}-in|out", generation), 140ms, ease_out_quint)`:进入 opacity 0→1 且从 `bottom−4px` 升起 4px;退出反向沉回 4px;同一条路径双向,generation 每次开/关 +1,防跨菜单串动 |
| 关闭残影 | 关闭后卡片保留一个 140ms 退出淡出(`MenuFade`),**仅当所有菜单都关闭时**才绘制(被顶替菜单的残影立即让位,防幽灵卡截走点击) |

**列表**(`v_flex · min_w 240 · max_h 60%viewport · overflow_y_scroll · py 4`):

```
[管理入口]  h_flex gap7 mx4 min_h30 px8 rounded5 · muted → hover: sidebar.hover + 前景
            icons/settings.svg 13px dim + 文本 0.75rem truncate  →  打开设置-供应商
[分隔线]    h1 · mx8 · my4 · bg border×0.6
[Provider 组头] h_flex gap8 mx4 min_h30 px6 rounded5 · hover sidebar.hover
    ├ 品牌盒:18px · border 1px theme.border · rounded 4 · bg popover.base
    │   └ 品牌 13px / 回退 monogram 8px SEMIBOLD(600) accent 等宽字体
    ├ 组名:flex_1 truncate 0.75rem muted
    └ ChevronRight 12px(open: muted / closed: dim)
        旋转动效:0°↔90°,140ms ease_out_quint,id 带组内 reveal_gen(每次开组 +1,
        只重启本组动效);开=正向,关=反向
[模型行](组展开时) h_flex relative gap8 min_h28 pl40 pr10 · 0.75rem
    ├ 分支刻线:absolute left19 w21 h1(垂直居中 flex)· bg line
    ├ 单选点:当前 = 8px 实心 rounded_full bg accent
    │        其余 = 8px 空心 border 1px muted×0.75
    ├ 名称:flex_1 truncate · 色:当前 sidebar_foreground / 其余 muted → hover 全变前景+底色
    └ 行入场:opacity 0→1 + 从左侧 ml −6px→0 滑出树干,140ms ease_out_quint;
        stagger = min(行号×0.09, 0.3)(≈12ms/行,封顶 30% 时长);
        动画 id = (组id, 组内行号) —— 刻意不用全局行号,防上方组折叠引起下方整段重放;
        收起瞬时无退场
[树干](组展开时) absolute left19 top0 bottom6 w1 · bg line(border×0.5)· 随行 140ms 淡入
```

行点击的完整事务(Part II §7):捕获 target → 关菜单 → `save_model_selection_at` → 成功静默;失败按 §15 通知。

## U6. 思考菜单

| 项 | 值 |
|---|---|
| 定位 | 右对齐锚定(药丸窄、靠角,左对齐会出栏) |
| 卡片 | 同 U5 外观;`min_w 170 · py 4` |
| 标题 | `px10 pt4 pb4 · 0.59375rem(=9.5px) · dim · 等宽字体 · 大写` `SidebarThinkingStrength` |
| 行 | h_flex role=button aria_label · gap8 mx4 min_h30 px6 rounded5 · 0.75rem;可用时 cursor_pointer+focusable+hover;色:不可用 dim / 当前 sidebar_foreground / 其余 muted |
| 色点槽 | **固定 14px** rounded_full 居中槽:当前档外套 1px `accent×0.55` 光环,内点恒 8px 档位色 —— 槽宽固定,选中不挤动文字 |
| 文本 | flex_1 truncate |
| Tooltip | 不可用 → `ModelThinkingUnsupported`;`no_control && off` → `ModelThinkingNoControl`;`toggle_only && high` → `ModelThinkingToggle`;其余显示档位名 |
| 点击 | 仅可用档;不可点档直接 return |
| 可用性数据源 | ack.thinking.supported(Confirmed 时)/ Unmanaged·Startup shell(无会话)可编辑启动偏好(Part II §6.2) |

## U7. 颜色与字体 token 总表

| Token | 来源 | 用途 |
|---|---|---|
| `Surfaces.sidebar.hover` | presets.rs 主题梯度(Global) | 触发器/药丸/行 hover 底色 |
| `Surfaces.popover.base` | 同上 | 菜单卡片底、组头品牌盒底 |
| `ActiveAccent.0` | Global | 单选实心点、光环、字母标前景 |
| `theme().border` | gpui-component 主题 | 卡片描边、品牌盒描边;×0.6=分隔线,×0.5=树干/刻线(line) |
| `theme().sidebar_foreground` | 同上 | 主文本、当前行 |
| `theme().muted_foreground` | 同上 | 次级文本;×0.7=dim(chevron/标题) |
| EFFORTS 七色 | U4 字面值 | 药丸点、思考菜单内点 |
| 品牌 SVG | `icons/agents/{key}.svg` | dark(theme_dark=surface_is_dark)→ white 否则 black |
| 字体 | 侧栏字体(正文)/ 等宽字体(组头 monogram、思考菜单标题) | — |

字号速查(scale=1):标签 12.5 / 菜单行与组名 12 / 药丸 10 / 思考标题 9.5 / 触发器 monogram 9 / 组头 monogram 8;图标:chevron 12(菜单/触发器)· 11(药丸)· settings 13 · 品牌 15(触发器)/13(菜单)。

## U8. 动效总表(全部 140ms = `TRANSITION_MS`,`ease_out_quint`)

| 动效 | 参数 |
|---|---|
| 菜单卡片进/出 | opacity + 垂直 4px 升/沉;id `{overlay}-in/out`+generation |
| 退出残影 | 关闭后再播一轮 140ms 淡出,期间不可交互,全部菜单关闭时才绘制 |
| 组 chevron | rotate 0↔90°,per-group generation |
| 树干 | opacity 0→1 |
| 行入场 | opacity + ml −6→0;stagger `min(i×0.09, 0.3)`;collapse 无退场 |
| 侧栏折叠(宿主) | 宽度→0 + 整列 fade,140ms;内容 `overflow_hidden` 裁切防重排(model bar 随之) |

## U9. 状态与文案(交互层)

- 触发器标签优先级 = Part II §6.2 `current_model`;provider 徽标 = `current_mark/current_icon`(`··` = 无可识别路由)。
- 菜单内"当前"标记:仅 Confirmed+adopted;Waiting(刚点击待 ack)不点亮。
- 全部通知文案见 Part II §15。
- i18n key:`SidebarAddProvider/SidebarManageModels/SidebarThinkingStrength` + §15 全部(zh/en/ja 三语,`src/ui/i18n/`)。

## U10. 复刻 UI 的验收

- 尺寸断言(已有 gpui 测试可作模板):`model_menu_hides_incomplete_providers`、`picking_a_model_inside_the_menu_reaches_the_row`(点击第 2 行落位于 `anchor.y − 24px`,即 4px 间隙 + 4px 内边距之上)、`bottom_fade_dissolves_into_the_edge_above_the_model_bar`(fade 高 28、距触发器顶 4px)。
- 视觉对照:`demo-model-switcher.html` / `demo-modelbar-fade.html`(浏览器渲染,数值以代码为准)。
- 交互自查清单:两菜单互斥+残影规则;Esc/点击遮罩关闭;未配置触发器直达设置;首开播种当前组;档位不可用置灰+tooltip;药丸档位随模型 ack 变化;等待 ack 期间标记不动。

---

# Part II — 协议与实现设计

## 0. 功能一句话

左侧 Sidebar 底部的模型切换器与右侧终端里运行的 managed Pi(`tty7 pi`)之间,**以"pane 本地选择文件"为唯一权威**,实现双向、事务化、fail-closed 的模型与思考强度同步;多个标签页(pane)彼此完全隔离。

## 1. 可观察行为(验收基线)

| # | 行为 |
|---|---|
| B1 | Sidebar 模型菜单点击后,运行中的 Pi 在下一次请求(含工具 continuation)必定使用新模型;Pi 状态栏即时切换(文件 watch) |
| B2 | Pi TUI 内 `/model` 选中一个已发布模型后:Pi 立即切到该模型;Sidebar 底部标签、provider 徽标、菜单选中点在 ≤250ms 轮询 + ack 后更新;该选择同时被保存为全局默认(新 pane 的启动模型) |
| B3 | `/model` 选中**非** tty7 发布的模型(Pi 自带 provider)不生效,在下个请求边界被回退到 pane 选择 |
| B4 | 思考强度药丸:只允许选当前模型支持的档位;请求档位被裁剪时弹一次 "thinking adjusted" 通知;切换模型后支持列表自动跟随 |
| B5 | 任一 pane 的切换(菜单点击或 `/model`)只改写该 pane 的 `model-{pane}` 文件,不影响其他 pane 的既有选择;多窗口同理 |
| B6 | 无 Pi 运行的 shell pane:菜单点击保存"启动偏好"(Startup 状态),下次 `tty7 pi` 启动即用它 |
| B7 | 全局默认(`Config.agent_provider/agent_model`)只在"用户做出一次明确选择"(菜单点击或 `/model`)时更新;只影响未来新 pane,从不改写已存在 pane 的选择文件 |
| B8 | 正在飞行中的请求遇到选择/配置变更:该请求 fail-closed 报 `configuration-changed-before-send`,绝不把 A 模型的请求发给 B;外层重试自动进入新配置 |

## 2. 系统角色

```
┌────────────────────────────┐        ┌─────────────────────────────┐
│ tty7 GUI(Rust/gpui)       │        │ managed Pi(Node ≥22.19)     │
│  model_bar.rs  底部切换器   │        │  launcher.mjs  入口/参数校验 │
│  provider_runtime.rs 协议  │◀──────▶│  control.mjs   控制文件读写  │
│  watch_model_routes 轮询   │ 文件   │  runtime.mjs   虚拟路由/同步  │
│  managed_pi.rs   发布/启动 │ 协议   │  thinking.mjs  思考能力解析  │
└────────────────────────────┘        └─────────────────────────────┘
                 │                                  ▲
                 │ 写:providers.json / model-N /    │ node launcher.mjs --tty7-pane N
                 │   effort-N / selection-block-N / │   --tty7-control-dir DIR
                 │   providers.block / providers.lock│  --tty7-sdk PKG_DIR [pi args]
                 ▼                                  │ env TTY7_MANAGED_PI=1
   ~/.pi/agent/extensions/tty7/(控制目录) ───────────┘
        Pi 写:instance-N / instance-owner-N / ack-N / (model-N,仅 /model 采纳时)
```

- **GUI 进程**:渲染侧栏、写选择/发布 provider、250ms 轮询 ack 状态。
- **每个 managed Pi 进程**:一个 `Control`(身份 + 文件读写)+ 一个 `ManagedSession`(SDK 包装)。`$TTY7_PANE` 环境变量把 pane id 交给 `tty7 pi` CLI(`crates/tty7-cli/src/commands.rs`)。
- **通信介质只有文件**,原子写(临时文件 + rename,`write_atomic_private`/`writePrivateJson`,权限 0600),无 IPC、无 socket、无共享内存。
- Pi SDK 使用当前已安装的 `@earendil-works/pi-coding-agent`,只用公共导出(`InteractiveMode`、`createAgentSessionRuntime`、`ModelRuntime.registerNativeProvider/registerVirtualModel` 等),不 import 私有模块;实际兼容性由公共导出能力校验决定。

## 3. 控制目录与文件协议 v3

目录:`~/.pi/agent/extensions/tty7/`(`managed_pi.rs::control_dir`)。`N` = paneId(正整数,GUI 侧 u64)。

### 3.1 文件清单

| 文件 | 写入方 | 语义 |
|---|---|---|
| `providers.json` | GUI | 全部 provider 快照(共享,含凭据,0600) |
| `providers.block` | GUI | provider 发布事务屏障,存在即拒绝一切边界读与发送 |
| `providers.lock` | GUI | OS 文件锁,序列化发布事务(永不删除) |
| `model-N` | GUI(点击)/ Pi(`/model` 采纳) | **pane 的权威模型选择** |
| `selection-block-N` | GUI | 选择事务屏障(GUI 点击期间存在) |
| `instance-N` | Pi | 当前进程身份 |
| `instance-owner-N` | Pi | 进程所有权(pid/active,支持重启别名) |
| `instance-guard-N` | 双方 | **目录锁**:mkdir 成功者持有事务权 |
| `ack-N` | Pi | 采纳确认(公开身份,无凭据) |
| `effort-N` | GUI | 思考强度命令 |

### 3.2 `providers.json`

```jsonc
{
  "v": 3,
  "revision": "<uuid>",            // 共享快照修订,内容变化即换
  "providers": [
    {
      "providerUuid": "11111111-1111-4111-8111-111111111111",  // = GUI AgentProvider.id
      "provider":     "tty7-11111111-1111-4111-8111-111111111111", // Pi 内注册的 provider id
      "revision":     "<uuid>",     // 每 provider 的 configRevision,内容不变则跨发布保留
      "enabled": true,
      "api": "openai-completions",  // 或 openai-responses / anthropic-messages
      "baseUrl": "http://127.0.0.1:9000/v1",
      "apiKey": "<密钥>",           // 只在内存与 0600 文件中
      "contextWindow": 200000, "maxTokens": 16000,
      "compressionThreshold": "auto",   // 或绝对正整数 ≤ C-O-16384
      "name":   "Relay",            // 可选:显示名(/model 目录用)
      "models": ["a", "b"]          // 可选:GUI 勾选的模型清单 = /model 目录
    },
    { "providerUuid": "...", "provider": "tty7-...", "enabled": false, "revision": "..." }
    // 不可路由(缺 key/url/容量非法)的 provider 只写这 4 个字段的最小记录
  ]
}
```

- `name` + `models` 来自 `AgentProvider::picker_models()`(`visible_models` 勾选集优先,否则回落 `models` 手输列表),trim、去空。
- 容量约束:`C > O + 16384`;`T = C - O - 16384`(auto)或显式 `T ≤ C-O-16384`;`reserve = C - T`。

### 3.3 `model-N`(选择)

```jsonc
// GUI 点击写(无 instanceId 或绑定当前实例):
{ "v": 3, "paneId": 7, "selectionRevision": "<uuid>",
  "providerUuid": "1111-...", "id": "chosen-model" }          // + 可选 instanceId
// Pi /model 采纳写:
{ "v": 3, "paneId": 7, "selectionRevision": "<uuid>",
  "providerUuid": "1111-...", "id": "picked-model",
  "instanceId": "<进程UUID>", "source": "model-command" }
```

- `paneId` 必须是数字(字符串 paneId 场景除外);`selectionRevision` 每次写入新生成,是 ack 匹配的核心。
- `source` 是来源标记:仅 `"model-command"` 表示 Pi 内 `/model` 所写,GUI 依赖它做默认采纳(§8.4)。GUI 写的选择没有该字段。
- `instanceId` 若存在:必须等于当前实例(或重启别名 `selectionInstanceId`),否则读侧判 `stale-instance`。

### 3.4 `effort-N`

```jsonc
{ "v": 3, "paneId": 7, "revision": "<uuid>", "level": "high", "instanceId": "<可选>" }
```
level ∈ `off|minimal|low|medium|high|xhigh|max`。历史遗留:纯文本档位(如 `"high"`)只在**启动时**被接受,revision 记为 `legacy:<level>`。绑定实例后(`instanceId` 存在),只有匹配实例的命令是"活的"。

### 3.5 `ack-N`

```jsonc
{ "v": 3, "paneId": 7, "instanceId": "<进程UUID>",
  "selectionRevision": "<uuid>", "configRevision": "<provider revision>",
  "providerUuid": "1111-...", "id": "chosen-model",
  "status": "adopted",              // 或 pending / error
  "error": null,                    // 仅安全错误码
  "thinking": {                     // 可选
    "supported": ["off","low","high"], "requested": "max", "effective": "high",
    "source": "auto-catalog", "toggleOnly": false, "commandRevision": "<effort revision>"
  } }
```

**匹配规则**(`RouteTarget::matches`,provider_runtime.rs):`v`、`paneId`、`instanceId`(非空且相等)、`selectionRevision`、`configRevision`、`providerUuid`、`id` 全部相等才算 Confirmed。**任何**一项漂移(实例重启、GUI 又点了一次、provider 改了 key)都使旧 ack 失效 → 回到 Waiting。`source` 不参与匹配。`adopted` 只表示"配置已安装",不是"请求已成功"。

### 3.6 `instance-N` / `instance-owner-N` / `instance-guard-N`

- Pi `Control.start()`:持 `instance-guard-N` → 校验旧 owner(活跃且 pid 存活则拒绝 `pane-instance-already-running`)→ 旧 `model-N.instanceId` 若匹配旧实例则升级为 `selectionInstanceId` 别名 → 写 `instance-owner-N = {v,paneId,instanceId,[selectionInstanceId],pid,active:true}` 与 `instance-N`。**绝不改写 model-N**。
- `Control.close()`:持 guard,owner 匹配才清 `ack-N`/`instance-N`,owner 置 `active:false`(保留作重启别名)。
- `instance-guard-N` 是 **mkdir 目录锁**:创建成功即持有,Drop/finally 删除。GUI 选择事务(`begin_selection_update_at`)与 Pi 生命周期/`/model` 写共用它互斥。

### 3.7 屏障语义(fail-closed 的支点)

- `selection-block-N` 存在(GUI 点击事务进行中)→ Pi 一切 `read()` 抛 `selection-pending-sync`;旧 model 文件**不得**授权新发送。
- `providers.block` 存在(GUI provider 发布事务)→ 抛 `provider-configuration-pending-sync`。
- 判断"屏障不存在"**只认 ENOENT**;目录占位、权限错误等一律当存在处理。
- `providers.lock`(永不删除的锁文件 + OS 锁)序列化发布事务的 begin/finish/cancel/recover;屏障 JSON `{v:3,blocked:true,ownerPid,active}` 记录属主,恢复逻辑只认"确认已死"的属主。

### 3.8 错误码表(control.mjs / runtime.mjs 全量)

| 码 | 触发 |
|---|---|
| `selection-pending-sync` / `provider-configuration-pending-sync` | 屏障存在 |
| `selection-barrier-unavailable` / `provider-barrier-unavailable` | 屏障 stat 异常(非 ENOENT) |
| `provider-disabled` / `provider-deleted` / `duplicate-provider` | 快照查不到唯一启用 provider |
| `stale-instance` / `instance-not-current` / `instance-closed` / `pane-instance-already-running` / `pane-instance-lifecycle-busy` | 实例身份/锁问题 |
| `invalid-selection` / `invalid-selection-revision` / `invalid-provider-uuid` / `invalid-model-id` / `invalid-dispatch-provider` / `invalid-provider-snapshot` / `invalid-provider-identity` / `invalid-provider-revision` / `invalid-url` / `missing-api-key` / `unsupported-api` / `invalid-capacity` / `invalid-threshold` / `invalid-control` / `control-file-unavailable-*` / `control-file-too-large` | 文件内容校验 |
| `model-command-write-failed` / `provider-unavailable` | `/model` 采纳写失败 / provider 不在快照 |
| `configuration-changed-before-send` / `thinking-level-changed-before-send` / `thinking-capability-changed-before-send` / `thinking-command-changed-before-send` | 发送门链发现快照漂移 |
| `context-budget-exhausted-after-compaction` / `deferred-requests-unsupported` / `invalid-output-budget` / `invalid-payload` | 预算/载荷 |
| `session-disposed` / `compaction-failed-retry-prompt-or-compact` / `thinking-application-not-confirmed` / `missing-managed-request-snapshot` | 会话状态 |

错误信息**永不**携带 URL、密钥、原始 parser/服务器输出。

## 4. 核心设计原则

1. **Pane 选择权威**:一个 pane 用哪个模型只由 `model-N` 决定。Pi 的 CLI `--model` 等覆盖参数启动时即拒绝;session 内的外来 `/model` 选择在下个边界回退。
2. **文件即真相,事务序列化两个写者**:GUI 与 Pi 都能写 `model-N`,但都必须在 `instance-guard-N` 目录锁内、且对方屏障不存在时写。并发时后提交者获胜,败者收到明确错误。
3. **Fail-closed**:任何不确定(屏障状态未知、实例漂移、快照变化)都拒绝请求,绝不发陈旧凭据、绝不静默换 provider。
4. **按请求路由 + 捕获语义**:每个请求在创建时捕获 (provider, model, thinking, effortRevision);原生摘要等 `reason === "direct"` 请求**终身绑定**捕获时的物理模型(pane 后来切到 B 不影响 A 摘要重试);普通请求/continuation 每次跟随 pane 当前选择。
5. **watch 只做通知,正确性靠边界同步读**:Pi 的 `fs.watch` 仅触发 `sync()` 提速;正确性由 `prepareRequest`/`session.prompt` 前的同步重读 + 发送前 `current()` 栅栏保证,无轮询窗口。
6. **一切 pane 本地**:选择、思考、ack、实例全部按 pane 分文件;共享的只有 providers.json(只读快照)与保存的默认模型(只播种新 pane)。

## 5. 身份与修订体系

| 名称 | 生成者 | 作用域 | 变化时机 |
|---|---|---|---|
| `paneId` | GUI | 每终端 pane | pane 生命周期 |
| `instanceId` | Pi 进程(UUID) | 进程 | 每次启动 |
| `providerUuid` | GUI(`AgentProvider.id`) | 永久 | 用户删建 provider |
| `provider`(Pi id) | `tty7-{providerUuid}` | 派生 | — |
| provider `revision` | GUI 发布时 | 每条 provider 记录 | 该记录内容变化(不含 revision 自身) |
| shared `revision` | GUI 发布时 | 整个 providers.json | 任一记录变化 |
| `selectionRevision` | 写 model-N 的一方 | 每次选择写入 | 每次点击 / 每次 /model 采纳 |
| effort `revision` | GUI | 每次 effort 命令 | 每次药丸点击 |
| `snapshotKey` | Pi(内存) | 一次采纳 | `selection + configRevision + provider + thinking.fields` 的 JSON 串(含凭据,仅内存) |

## 6. GUI 状态机与显示

### 6.1 `RouteState`(`provider_runtime.rs::read_state_at`)

判定顺序(全部由文件推导,任何一步非法 → `Unavailable` 或 bail):

```
读 instance-N(非法→Err)
├─ selection-block-N 或 providers.block 存在 ────────────▶ Unavailable
├─ model-N 不存在 ── 实例也不存在 ──▶ Unmanaged(普通 shell)
│                 └─ 有实例 ────────▶ Unavailable
├─ providers.json 不存在/非法 ──────────────────────────▶ Unavailable
├─ model-N.instanceId ≠ 当前实例且非重启别名 ────────────▶ Unavailable
├─ providerUuid 无唯一匹配 / enabled≠true ───────────────▶ Unavailable
├─ 无实例 ──▶ Startup { provider_uuid, id }   ← 启动偏好,不是采纳
└─ 有实例:构造 RouteTarget(含 source)
    └─ ack-N 存在且 target.matches(ack) ──▶ Confirmed(target, ack)
       否则 ────────────────────────────────▶ Waiting(target)
```

### 6.2 显示层级(`model_bar.rs`)

底部触发器文本 `current_model`(pane 活跃时):**①** managed target(Waiting 或 Confirmed)的 `id` → **②** Startup 的 id → **③** 非托管 Pi 会话上报的 model(OSC 通道,可为空)→ 无则空。无 pane 时:Config 默认 → 第一行第一个模型。

菜单选中标记 `current_route`:**只有 Confirmed 且 `ack.status=="adopted"`** 才点亮(Waiting 是"进行中"不点亮);按 `providerUuid` 定位 provider 组,再按模型 id 定位行 —— 同一模型 id 可被多个中转服务,必须 provider+model 二元组。provider 徽标 `current_mark/current_icon` 同源(`tty7-{uuid}` 全串优先匹配 `pi_id`,再按 builtin key/名称/图标忽略大小写匹配)。

思考药丸 `current_effort`:Confirmed 且 `target.matches(ack)` 时用 ack.thinking 的 `effective`;有 managed target 但未确认 → Off;否则非托管会话/保存默认,回落 medium。`effort_available`:Confirmed 时只开 `thinking.supported` 内档位;Unmanaged/Startup 的 shell(无非托管会话)可编辑启动偏好。

### 6.3 `watch_model_routes`(250ms 轮询,app.rs 启动)

1. 采样本窗口全部本地 pane id;后台线程读各 pane 状态。
2. **epoch 检查**:轮询期间 GUI 若发生点击(epoch+1),本轮结果作废,防旧读覆盖新事务。
3. **thinking 调整通知**:Confirmed + adopted + `requested != effective`,按 `{pane:instance:selRev:cfgRev:cmdRev:requested}` 去重,每身份弹一次 `ModelThinkingAdjusted`。
4. **默认采纳**(本次新增):Confirmed + adopted + `target.source == "model-command"`,按 `{pane:selectionRevision}` 去重 → `adopt_command_selection`(§8.4);同轮多条按排序应用,保证确定性。
5. 状态变化则换入 `model_route_states` 并 `cx.notify()`。

## 7. 流程 A:Sidebar 点击(GUI → Pi)

```
GUI 点击模型行
│ 1. 捕获 target = model_instance_target_at():当前 pane + read_instance_target_at
│    (进程不存在→None 即 shell;捕获后永不重定向)
│ 2. epoch+1;states[pane]=Unavailable
│ 3. begin_selection_update_at:
│    mkdir instance-guard-N(失败→busy)→ assert_current → 写 selection-block-N
│    {v:3,paneId,selectionRevision:<新uuid>,instanceId:<期望实例>}
│ 4. Config.agent_provider/agent_model = 本次选择;try_save 失败→整体回滚报错
│ 5. publish_providers_at(快照无变化则免屏障直通)
│ 6. update.commit(provider, model):
│    assert_current(前)→ 校验 routable+model 非空 → 原子写 model-N
│    (含 instanceId 当且仅当捕获到实例)→ assert_current(后)
│    → 复读 selection-block 的 revision 必须仍是自己的 → 删除屏障
│ 7. read_state_at → Waiting(或直通 Confirmed);Drop 时释放 instance-guard
▼ (若目标是无实例 shell:到此为止,状态=Startup,弹 ModelDefaultSaved)
Pi 进程
│ 8. fs.watch 发现 model-N 变化 → sync()(通知性质)
│ 9. syncNow:prepare() 读新选择 → 注册/复用新虚拟模型
│    adoptedKey≠snapshotKey → session.setModel(虚拟模型) → Pi 状态栏更新
│ 10. 应用 effort(§9)→ 复读快照未变 → control.ack(adopted)
▼
GUI 轮询 ≤250ms 后 Confirmed → 菜单标记、徽标、药丸全部落位
```

失败分支(GUI 通知):commit 报 `Pi instance changed` / `Pi selection barrier changed` → `ModelRouteStaleSession`(实例被替换,非配置问题);Config 已保存但发布/提交失败 → `ProvidersSyncFailed`;Config 也失败 → `ProvidersSaveFailed`。任一失败 pane 置 Unavailable,旧 model-N 保持完整(写失败不改旧文件,屏障保留到重试)。

**运行时兜底**:即使 watch 丢失,下一次用户输入经过 `session.prompt → sync()`;每次请求经过 `agent.prepareRequest → sync()`;发送前 `current()` 同步复读,发现漂移即抛 `configuration-changed-before-send`,Pi 外层重试重新进门拿到新选择。

## 8. 流程 B:Pi 内 `/model`(Pi → GUI)

### 8.1 目录发布(前置条件)

providers.json 的 `models` + `name`(§3.2)。没有它们 `/model` 只能看到当前那一个模型(旧行为)。

### 8.2 注册(`runtime.mjs::prepare → registerCatalog`)

- `providerEntry(tty7-{uuid}, name)`:每个启用的 provider 注册一次 `ModelRuntime.registerNativeProvider({id, name, auth:{apiKey:{check/resolve→"tty7"}}, getModels, stream/streamSimple: dispatch})`。
- 每个目录模型 `physicalModel(record, id, resolveThinking(uuid,id))` 放入 entry.models → `registerNativeProvider` 内部的 `markProvisionallyConfigured` 使**全部模型**进入 available snapshot → `/model` picker 可见可搜(徽标显示 `tty7-{uuid}`,这是 Pi picker 的渲染方式)。
- 当前选择模型的对象始终由 `control.read()` 派发版覆盖维护(容量/思考字段实时刷新)。

### 8.3 采纳(`attach()` 里的 setModel 包装器)

```
session.setModel = async (model, options) => {
    if (model.provider !== virtualProvider        // "tty7-managed" 直通
        && this.adoptModelCommand(model)) {       // 见下
        await this.sync();                        // 切新虚拟模型 + ack
        return;                                   // 不调用原始 setModel
    }
    return setModel(model, options);              // 虚拟模型/外来选择直通
};
```

`adoptModelCommand`:非 disposed、`providers.has(model.provider)`(即 tty7 发布过的 provider;`tty7-managed` 与外来 provider 天然被排除)→ `Control.selectFromCommand`:

1. `withLifecycleLock`(instance-guard 目录锁)内:`assertCurrent`;
2. provider 必须形如 `tty7-{uuid}`;model id 非空;
3. `refuseSelectionBarriers`:`selection-block-N`(GUI 点击中)或 `providers.block`(发布中)存在 → 抛错 → 包装器捕获返回 false → **直通原始 setModel,选择在下个边界回退(GUI 事务获胜)**;
4. 读 providers.json:该 uuid 恰好一条启用记录;
5. 原子写 `model-N = {v:3, paneId(数字), selectionRevision:<新uuid>, providerUuid, id(trim), instanceId, source:"model-command"}`。

成功后 `sync()`:`prepare()` 读到新选择 → 新 selectionKey → 新虚拟 id `pane-{N}-{k}`(虚拟模型名 = 物理模型 id,Pi 状态栏直接可读)→ `setModel(虚拟)` → ack adopted。

**外来选择的回退**保留在 `syncNow`:session.model 既非当前虚拟 id 时强制 `setModel(选择模型)` —— 注释原意:"`/model` can alter Pi's local state. Pane selection remains authoritative."

### 8.4 GUI 侧消费(watch 循环)

状态机自然流转 Waiting → Confirmed(§6.1 无需任何新代码);新增的只有**默认采纳** `adopt_command_selection`:

- 解析 providerUuid;与 Config 当前默认相同 → 返回;
- provider 必须仍存在于 `agent_providers`(悬空选择不改默认,pane 显示照常);
- 写 `Config.agent_provider/agent_model` + `try_save`,失败整体回滚(后台静默,下轮或下次点击重写)。
- 去重键 `{paneId}:{selectionRevision}`:同一命令只采纳一次;跨 pane 的多条旧命令不会振荡改写默认。

## 9. 流程 C:思考强度

```
Sidebar 药丸点击 save_effort_selection_at:
  Config.agent_effort = level; try_save(失败回滚)
  └ 有 target 时 select_effort_at:instance-guard 内,前后 assert_current,
     写 effort-N {v:3,paneId,revision:<uuid>,level,instanceId?}
Pi syncNow(每次请求边界):
  command = readEffort()                                  // 实例不匹配→undefined
  requested = command.revision ≠ 已应用 revision ? command.level
             : effort.requested ?? session.thinkingLevel ?? "off"
  effective = snapshot.thinking.clamp(requested)          // 能力裁剪
  session.setThinkingLevel(effective, {persist:false});复读确认
  → ack.thinking = {supported, requested, effective, source, toggleOnly, commandRevision}
GUI:effort_available 按 supported 点亮;requested≠effective 弹 ModelThinkingAdjusted(每身份一次)
```

能力解析(`thinking.mjs::createThinkingResolver`,按 (provider, model)):用户 `thinkingOverrides`(disabled / template=映射到目录模型 / custom=profile+levels)优先;否则按模型 id 在 SDK thinking catalog 里唯一签名匹配(auto-catalog);**自定义中转的未知模型回落 OpenAI reasoning-effort 契约**(auto-relay,保证菜单可用,错误显式 surfaced);纯 toggle 型(zai/qwen/deepseek 等)收敛为 `{off, high}` 两档 `toggleOnly`。`reasoning:true` 但无线上控制能力的强制降为不可控。

Pi 内 `/think`:`effort.requested` 一旦被 GUI 命令设置过即被覆盖 —— 思考强度以 GUI 为权威(原设计,未变)。

## 10. 流程 D:新 pane 启动与播种

```
用户在 pane 内运行 `tty7 pi`(CLI 从 $TTY7_PANE 取 paneId)
└ managed_pi::run:
   1. resolve_sdk(当前已安装包,dist/index.js 存在;TTY7_PI_SDK 可显式指定)
   2. Config 加载失败 → 拒绝启动
   3. publish_providers_at
   4. initialize_managed_pane_at:
      a. selection-block 存在 → 报错让用户重选(不越权)
      b. legacy v2 选择迁移(实例已死且身份唯一才迁移;歧义报错不回落全局默认)
      c. initialize_pane_at:model-N 不存在且 Config.effective_agent_model()
         (默认 provider 存在且 routable)→ 播种;effort-N 同理(无 instanceId)
   5. model-N 仍不存在 → "configure a provider and select a model first"
   6. 安装 launcher 五件套(launcher/control/runtime/sdk/thinking.mjs,内容变化才重写)
   7. node launcher.mjs --tty7-pane N ... (TTY7_MANAGED_PI=1)
      └ 拒绝管理子命令(install/config/auth/mcp...)与 CLI 模型/凭据覆盖
      └ Control.start()(§3.6)→ 工厂:隔离 Settings(进程内 overlay,不落盘)
         → ManagedSession → prepare() → createAgentSessionFromServices
           (model=虚拟模型, thinkingLevel=effortState.requested)
         → attach(setModel 包装器/prepareRequest/prompt/compact/dispose/fs.watch)
         → sync() → ack
```

进程退出 → `close()` 清 ack/instance,owner 退休;同 pane 再启动经 `selectionInstanceId` 别名**继承原选择**(含 `/model` 写的选择),旧 ack 因实例变化自然失效 → Waiting → 新 ack。

## 11. 虚拟模型与请求管线(实现原理)

### 11.1 为什么需要虚拟模型

Pi 的会话状态、原生摘要、重试都携带"当前模型对象"。若直接把物理模型给 session,GUI 换模型就要改 session 状态且摘要会跟着新模型走。方案:注册一个**虚拟 provider `"tty7-managed"`**,每个 (providerUuid, id, selectionRevision) 三元组分配虚拟 id `pane-{N}-{k}`,session 永远持有虚拟模型;虚拟模型的 `route(request)` 在**每次请求时**解析到当前物理模型:

```js
route: async (request) => {
    // direct = 原生摘要/捕获预热:终身绑定注册时捕获的 {provider,id}
    const routed = request.reason === "direct" ? this.control.read(captured) : await this.sync();
    entry.models.set(routed.model.id, routed.model);      // 物理模型登记
    await modelRuntime.refresh({ allowNetwork: false });
    const level = routed.thinking.clamp(direct ? request.thinkingLevel
                              : effort.requested ?? session.thinkingLevel ?? "off");
    store.request = requestState(control, routed.model, level, /*effortRevision*/...);
    return { model: routed.model, thinkingLevel: level };
}
```

`resolveModel` 边界把 `store.request`(不可枚举 Symbol `REQUEST` 信封,不进 JSON/目录/persistence)贴到解析出的模型副本上,交给 dispatch。

### 11.2 发送门链(`createManagedDispatch`)

```
lazyStream 打开时:
 1. 信封存在且 provider/id 与本次模型一致(否则 missing-managed-request-snapshot)
 2. control.read(model):捕获时 UUID/ID → 刷新该 provider 最新参数(凭据/容量)
    thinkingKey 变化 → thinking-capability-changed-before-send
    生效档位与捕获不一致 → thinking-level-changed-before-send
 3. 预算:contextWindow - estimate(context) - 4096 < maxTokens → context-budget-exhausted
 4. safeOptions:apiKey=快照密钥, headers/env 清空(见 6), transport=sse,
    maxRetries=0, maxTokens≤provider 上限
 5. current() 栅链(onPayload 之后、fetch 之前各调一次):
    effort 命令 revision 漂移 → thinking-command-changed-before-send
    snapshotKey 漂移 → 先 ack(pending) 再 configuration-changed-before-send
 6. clampPayload:payload.model=选择 id;max_tokens 族 ≤ 上限;
    thinking 预算 ≤ 上限-1024;删除 fallbacks;background 请求拒绝
 7. 最终 fetch:current() → 删 authorization/x-api-key → 按 API 重写
    (anthropic-messages 用 x-api-key,其余 Bearer)→ redirect:"error"
 8. 直接调用具体 API adapter 的 streamSimple(不走 ModelRuntime,防递归回自身)
```

压缩策略:`getCompactionSettings` 只覆写 `reserveTokens = C - T`;路由被阻断时暂停新压缩,让在途响应落定;`session_before_compact` 不动。

### 11.3 物理辅助请求

非虚拟路由直达 `runtime.stream/streamSimple`(如缓存预热):无虚拟信封时当场 `requestState` 捕获 —— 请求仍受全套门链与该 provider 最新参数约束。

## 12. provider 发布事务(全文)

`providers.lock`(OS 锁)贯穿:`begin_provider_update`(创建屏障)→ 修改 Config → `finish_provider_update`(发布 + 删屏障;失败把屏障标记 `active:false` 可恢复)→ `cancel_provider_update`(仅释放自己的屏障)。`recover_provider_update` 只在属主**确认死亡**(Windows `OpenProcess/WaitForSingleObject`;Unix `kill 0 == ESRCH`)时接管。`publish_providers_at` 对**内容未变**的快照直接返回旧 revision、不立屏障(默认模型/主题保存不得打断无关请求);每条记录的 `revision` 用"去掉 revision 字段后内容相等"判定保留,避免无谓失效所有 pane 的 ack。启动/hot-reload 遇到他人失败屏障必须显式恢复,不静默绕过。

## 13. 隔离与竞争结果矩阵

| 并发场景 | 结果 |
|---|---|
| pane 1 点击 vs pane 2 任何操作 | 完全无关(分文件;测试:selections_are_pane_local…) |
| GUI 点击 vs Pi `/model` 同时 | `instance-guard-N` 互斥:先持锁者完成;后到者要么看到屏障(GUI 点击中 → /model 回退)要么被 barrier revision 检查拒绝(Pi 先写 → GUI commit 报 barrier changed → ModelRouteStaleSession) |
| GUI 点击 vs provider 发布 | 点击路径先建 selection-block;发布建 providers.block;`read_state_at` 见任一屏障 → Unavailable,事务完成后恢复 |
| `/model` vs provider 发布 | selectFromCommand 检查 providers.block → 回退 |
| 请求在途 vs 任一变更 | fail-closed(configuration-changed-before-send 等),外层重试进新配置 |
| 实例重启 vs 旧 ack | instanceId 不匹配 → Waiting,新进程重新 ack |
| 双窗口 | pane id 全局唯一;各窗口 watch 只采样自己的 pane;Config 默认为全局最后写入者(语义:用户最后一次明确选择) |

## 14. 文件-职责地图

| 文件 | 职责(本功能相关) |
|---|---|
| `src/ui/model_bar.rs` | 底部触发器/模型菜单/思考菜单 UI;`save_model_selection_at`/`save_effort_selection_at` 事务;`current_model/current_route/current_mark/current_effort/effort_available` 显示层级;`watch_model_routes` 轮询 + 调整通知 + 默认采纳(`adopt_command_selection`) |
| `src/ui/model_bar_runtime_tests.rs` | GUI 侧协议测试(多 pane/多窗口/失败屏障/默认采纳) |
| `src/core/provider_runtime.rs` | 协议读写:`RouteTarget(含 source)/RouteAck/RouteState/ThinkingAck`;`begin_selection_update_at + SelectionUpdate::commit`;`select_effort_at`;`read_state_at` 状态机 |
| `crates/tty7-core/src/core/managed_pi.rs` | `control_dir`;provider 发布事务(§12);`prepare_provider_snapshot`(含 name+models 目录);`select_model_at`;`initialize_pane_at`/迁移;launcher 安装/SDK 发现/`run()` |
| `crates/tty7-core/src/core/agent_provider.rs` | `AgentProvider`(routable/picker_models/capacity/pi_model_payload) |
| `managed_pi/control.mjs` | `Control`:实例生命周期(start/close/guard)、`read(target)`(屏障+校验+catalog)、`selectFromCommand`(/model 回写)、`refuseSelectionBarriers`、`ack`、`readEffort`;`capacity/physicalModel/providerId/snapshotKey` |
| `managed_pi/runtime.mjs` | `ManagedSession`:prepare/registerCatalog/providerEntry/adoptModelCommand;attach(setModel 包装器 + prompt/prepareRequest/compact/dispose + fs.watch);sync/syncNow(含回退分支与 effort 应用);`createManagedDispatch` 门链;`installCompactionPolicy`;`createManagedRuntimeFactory` |
| `managed_pi/launcher.mjs` | 参数解析/拒绝清单、信任解析、会话管理器选择、隔离 Settings、代理应用、interactive/print 双模式启动 |
| `managed_pi/sdk.mjs` | SDK 加载、公共导出能力校验(缺失即 `unsupported-sdk-capabilities`) |
| `managed_pi/thinking.mjs` | `createThinkingResolver`(overrides/catalog/relay/toggle)、`publicThinking` |
| `managed_pi/README.md` | 协议规范原文(与本文档互为对照) |

## 15. GUI 通知(i18n key → 触发)

| key | 触发 |
|---|---|
| `ModelDefaultSaved` | 无实例 shell 上点击:仅存默认+启动偏好 |
| `ModelRouteUnmanaged` | 非托管 Pi 会话的 pane 上点击:只存默认 |
| `ModelRouteStaleSession` | commit 报 instance changed / barrier changed(实例被换,配置没问题) |
| `ProvidersSyncFailed` / `ProvidersSaveFailed` | 发布/提交失败(Config 已存/未存) |
| `ModelThinkingAdjusted` | Confirmed 后 requested ≠ effective,每身份一次 |
| `ModelThinkingSaveFailed` | effort 写失败 |

## 16. 测试与验收清单(复刻者按此自验)

```powershell
node --test crates/tty7-core/src/core/managed_pi/managed.test.mjs          # 单元(无需 SDK)
$env:TTY7_TEST_PI_SDK='<pi-coding-agent 包目录>'
node --test crates/tty7-core/src/core/managed_pi/*.test.mjs               # 全部(含真实 SDK 集成)
cargo test -p tty7-core managed_pi                                        # 发布/迁移/屏障
cargo test --bin tty7-app model_bar                                       # GUI 协议
cargo test --bin tty7-app provider_runtime
```

必须存在的用例(名称即规格):

- [ ] `selectFromCommand validates identity and defers to GUI transactions` — 未启动/坏 uuid/空 id/未发布 provider/两种屏障拒绝;成功写入含 source/instanceId/数字 paneId
- [ ] `an in-Pi /model pick adopts a published managed model; foreign picks and busy panes revert` — 目录注册(name+全模型)、采纳全链路(文件+虚拟模型+ack)、外来选择直通不改文件、屏障期回退
- [ ] `shared_snapshot_publishes_the_model_catalog_pi_model_offers` — 勾选集优先,手输列表 trim 去空
- [ ] `model_command_selections_report_their_source` — GUI 写无 source,Pi 写有
- [ ] `model_command_selections_adopt_the_saved_default_only_for_known_providers` — 采纳默认;悬空/坏 uuid 不改
- [ ] 既有:`selections_are_pane_local…`、`two_windows_three_panes_keep_routes…`(B5)、`startup_routes_require…`(Startup 语义)、`pane_selection_barrier…`(fail-closed)、集成套件中 "continuation switch without polling; other pane keeps model"(B1/B8)

人工验收(B1–B8 逐条):两个 tab 各跑一个 managed Pi,tab A 菜单切换 + `/model` 切换,观察 tab B 不受影响、Sidebar 跟随、思考菜单档位随模型变化。

## 17. 复刻实现顺序建议

1. 协议层:control 目录 + 全部文件格式 + 原子写 + 屏障/锁语义(§3);先写 `read_state_at` 状态机与测试。
2. GUI 事务:capture → barrier → config save → publish → commit → state(§7 前半),配 ModelRouteStaleSession 等失败分支。
3. Pi 基座:launcher(参数拒绝/SDK 能力校验)+ Control 生命周期 + 隔离 Settings。
4. 虚拟路由:ManagedSession 的 prepare/sync/attach + dispatch 门链 + 压缩策略(§11),此时 B1/B8 已可用(GUI→Pi 单向)。
5. 思考强度(§9)。
6. 目录发布 + 注册(§8.1/8.2)。
7. `/model` 采纳:selectFromCommand → 包装器 → 回退规则(§8.3)。
8. GUI 消费:source 解析 + 默认采纳(§8.4),至此 B2/B3 完成。
9. 启动播种与 legacy 迁移(§10)。
10. 全量测试与 README 协议段同步。

---

*实现备注:GUI 侧 `uuid` 解析失败/悬空 provider 的采纳直接忽略而非报错 —— pane 的实时显示来自控制文件,默认模型只是"未来新 pane 的种子",两者解耦。Pi picker 的 provider 徽标渲染为 `tty7-{uuid}` 是 Pi SDK `ModelSelectorComponent` 的既定行为(按 `model.provider` 显示),模型名可搜索,不改。*
