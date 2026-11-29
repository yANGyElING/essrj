# 左侧 Sidebar：分屏品牌图标叠放与动效复刻规范

## 任务与范围

按 essrj 原生应用复刻 **左侧 Sidebar 会话行最左边的 pane 卡片堆叠**：默认叠放、指针进入/离开时扇开与收拢，以及切换 pane 时原卡片移到最前。目标平台可用不同渲染框架，但应保留下面的状态、坐标、时间和交互。这里不是 Sidebar 整体折叠、会话行拖拽、选中背景 pill 或模型菜单的 provider logo。

以 `src/ui/sidebar_panes.rs` 和 `src/ui/sidebar_motion.rs` 为准。`demo-sidebar-stack-hover.html` 的 **B · 级联收尾** 最接近成品，适合看感觉，**不能直接照搬它的计时**：demo 给后卡拉长到 360/420ms 并立即起动；原生是先等 60/120ms，再各跑完整的 300ms。两者结束时刻相同，中间帧不同。原生没有 C 的加宽/下沉，也没有 D 的指针位置磁吸。

## 1. 从 pane 树到卡片顺序

- 一行对应一个 tab/session；一张卡对应一个 pane **叶节点**。不要按品牌去重，同品牌的两块分屏仍是两张卡。行用稳定 `tabId`，卡用稳定 `paneId`（原生 `EntityId`），不得以数组下标、品牌名或当前 rank 当卡片 key。
- 基础顺序来自 pane split tree 的叶顺序，每个 split 先遍历 `a` 再遍历 `b`。当前 tab 优先用最大化 pane；否则优先实际聚焦的叶子，再回退到该 tab 上次聚焦的叶子（找不到则取第一叶）。将这个叶子摘出放到 rank 0，其他叶子保持原先树序。图标不表达分屏方向，也不改变 pane 树。例如树序 `[A,B,C,D]`、聚焦 C → `[C,A,B,D]`；随后聚焦 B → `[B,A,C,D]`，不是按最近使用排序。
- **1 pane**：使用和多 pane 前卡一样的 `20px` plate、同一个锚点，保持 `0°`，不扇开，点击交给普通会话行；图标自身有 pane tooltip。变成 **2 pane** 时不换槽、不推文本，只进入 split 角度规则。变回单 pane 时立即把幸存卡落到 rank 0 并清掉残留的换位动画。
- **2/3 pane**：画 2/3 层；**4+ pane**：静止时仍只画前三层，右下 badge 写 **总数**（例如 5，不是 `+2`）。保留其余 pane 的身份和 rank，隐藏 pane 从 picker 被选中时才有位置可供动画起步。

## 2. 几何与绘制

会话行领先槽固定 **28 × 24 逻辑 px**，不受卡片数量、扇开或 badge 影响。下面坐标相对槽左上角，针对 plate（不含 ring、未旋转）。`k` 是这一帧的浮点 rank，`f` 是该卡从深度槽读取的展开进度 `[0,1]`。

```text
side = round(20 - 2*k)      // 边长取整；x 和角度不要取整
x    = k * (6 + 3*f)
y    = (24 - side) / 2
radius = 0.27 * side

front  = -4   - 2*f
middle =  3   + 3.4*f
back   =  8   + 4.4*f
angle  = front                         if k <= 0
         front + (middle-front)*k      if 0 < k <= 1
         middle + (back-middle)*(k-1)  if k > 1
alpha  = clamp(3-k, 0, 1)   // 单 pane 特判 angle=0、alpha=1
```

| split rank | side | y | 静止 x / 角度 | 展开 x / 角度 | 从 hover 事件起算完成时刻 |
|---|---:|---:|---:|---:|---:|
| 0 | 20 | 2 | `0 / −4°` | `0 / −6°` | 300ms |
| 1 | 18 | 3 | `6 / +3°` | `9 / +6.4°` | 360ms |
| 2 | 16 | 4 | `12 / +8°` | `18 / +12.4°` | 420ms |

- 前卡只改变倾角，不做横移。后卡横移、加深倾角，垂直仍居中。未旋转 plate 的静止右边缘为 `20 / 24 / 28px`，全展开为 `20 / 27 / 34px`。**槽宽不随扇开而变，也不要在槽内裁掉露出的卡边或 badge**。动画中 rank 大于 2 时自然淡出，`k >= 3` 跳过绘制，不另做淡入淡出计时器。
- **按这帧的浮点 rank 从大到小画**，最小 rank 画在最上面。原生稳定排序，rank 精确相同时按这帧输入顺序绘制。不要按目标 rank 在点击瞬间把被选卡直接抬到顶层。
- 每卡由外层 **1px row-surface ring**、不透明 plate、按主题需要的内侧 **1px hairline**、SVG mark 组成。ring 的外盒为 `(x-1, y-1, side+2, side+2)`，外圆角是 `radius+1`；hairline 沿 plate 内缩 `0.5px` 的路径画。整张卡围绕 plate 自身中心旋转，ring/plate/hairline 同角度；不要用一个不旋转的底色边框垫在后面。ring 用行当帧合成后的表面色（默认、等待底色、hover、按压、选中），不是固定背景色；所有卡用同一个行 surface 值。若要逐像素匹配，参见 `tab_sidebar.rs` 的 `stack_fill`。
- **品牌资产**：用 `CLIAgent::icon_path()` 对应的原始 SVG（通常在 `assets/icons/agents/`），按单色 mask 上色，保持宽高比。plate/ink 取 `card_paint()`：Claude `#D97757 / #FFF4EC`，mark 比例 `.62`；Codex `#F4F4F2 / #111214`，`.60`；Pi 同 Codex 配色，`.50`；其他 `mark_geometry().scale * .78`，并读取该函数的光学偏移 `(dx,dy)`，按 `side` 换算。原本纯黑底白字的组合翻成 Codex 浅底（例如 Grok）；不是把所有深色牌翻白。Shell/连接中用 `#17171A / #ECEAE4` 和 `assets/icons/tty7-terminal-card.svg`，chevron 内建偏移，不再缩放或挪位。品牌 glyph 与 plate 同角度，绕同一中心缩放，再应用光学偏移。
- Hairline 色规则：对 plate 的 0–1 sRGB 通道取 `luma=.2126*r+.7152*g+.0722*b`。`luma<.16`：暗 rail 向白混 11%，亮 rail 不画；`luma>.8`：暗 rail 向白混 7%，亮 rail 向黑混 9%；其余：暗 rail 不画，亮 rail 向黑混 6%。色值按通道混合并四舍五入，不额外用半透明阴影替代。
- **角标**：badge 画在卡之上，固定锚在槽 `right:-5px / bottom:-3px`，不跟卡滑或旋转；内 chip 最小宽 `13px`、高 `13px`、横 padding `3px`、圆角 `7px`，数字 `9px` medium/tabular，外面 `1.5px` 行底色 ring。暗 rail chip 以 base 向白混 10%，亮 rail 向黑混 7%；文字用选中行文字色。没有 count badge 时，若最前 pane 有 SSH 连接标记，画直径 `6px` 的连接点，固定槽内 `(16,18)`、1px 行底色边；换位途中从当前最小浮点 rank 查所属 pane，不提前切到目标前卡。count badge 和 SSH 点互斥。

## 3. 动画：两套独立的数值通道

两套通道共用 **归一化临界阻尼曲线**（无过冲，保留后段可见移动），但 key、时间和目标各自独立。不使用线性、CSS `ease`、带回弹的物理弹簧或逐帧 `lerp(current,target,固定系数)`。

```js
function sticky(t) {
  if (t <= 0) return 0;
  if (t >= 1) return 1;
  return (1 - Math.exp(-7 * t) * (1 + 7 * t)) / (1 - 8 * Math.exp(-7));
}
// 一个 scalar 持有：from, target, startedAt（静止时为 null）, duration, delay。
function value(s, now) {
  if (s.startedAt == null) return s.target;
  return s.from + (s.target - s.from) * sticky((now - s.startedAt - s.delay) / s.duration);
}
function retargetOnEvent(s, target, now) {
  s.from = value(s, now);  // 先取样旧曲线，再改目标和起点
  s.target = target;
  s.startedAt = now;
}
```

用单调时钟（Web 用 `performance.now()` / rAF 同时基），从绝对时间取样；在 delay 内保持 `from`，结束落到准确的 `target`。反转保连续的是**位置，不是速度**；会按新的延迟和完整时长重新走一拍。事件触发重绘，随后仅在仍处于任一动画的 `delay + duration` 内继续请求下一帧，不要每帧重新设目标。

### A. Hover 扇开 / 收拢：按深度槽存进度

1. split stack 的 hover 事件绑定在图标堆叠触发器上，不绑整行、不绑单张卡。布尔 hover 边缘才触发：进入 `target=1`，离开 `target=0`，不读指针坐标。普通会话行底色的短 hover 动画是另一件事。
2. `fan[i]` 以**目标顺序数组下标** `i` 为 key，不以 pane ID，也不以四舍五入后的浮点 rank 为 key。`duration=300ms`，`delay=i*60ms`。进入和离开用相同节拍：第 0 层 0–300ms，第 1 层 60–360ms，第 2 层 120–420ms。第 60ms 第 1 层刚起步仍在原位，第 120ms 第 2 层同理。420ms 是第三层全部到位的时刻，不是把所有层的时长设成 420ms。原生也为隐藏深度分配槽，所以若有隐藏层同时运动，总循环可以更久；这不改变前三层的时钟。
3. 快速划过或中途反向，分别采样每一层自身的当前进度，再重开该层的时钟；不要把进度先归零、共用进度或只按一个总进度倒放。从未建立过的深度槽直接初始化到当前 hover 目标，不补放进场动画。

### B. 切换 pane：按 pane ID 存浮点 rank

1. 对该 tab 的每个 pane 持有独立 `rank[paneId]`。新的 pane 首次出现即在其目标 rank；移出 pane 树的项清掉。所有 pane 都有 rank，不能只记可见的前三张。
2. 顺序变化时，对目标 rank 真正变化的项（原生差值阈值 `> .001`）从当前绘制 rank 启动新的 **380ms、0 延迟** sticky 动画。一个顺序只设一次目标，不因每帧渲染重启。换位还没结束又切换，仍从此刻的浮点 rank 接着走。焦点立即切，视觉之后到位。
3. 每帧针对目标顺序 `panes[i]`，取 `k=rank[panes[i].id]`、`f=fan[i]`，共同送进几何公式。Hover 的错峰不会拖慢换位时钟；换位时 x、边长、角度和透明度都从这帧的 `k` 算。例 `[A,B,C,D] → [D,A,B,C]`：刚切时 D 仍在 `k=3 / alpha=0`，C 仍在 `k=2 / alpha=1`；D 往前浮现，C 往后淡出，最终 D 在顶、C 不再绘制。不是拿 A 的卡换上 D 的 SVG。
4. **Reduced motion**：hover 扇开/收拢和 pane 换位都即时落目标；保留单张/多张的造型、切换、picker 和键盘入口。落定 rank 并取消旧 travel，恢复 motion 不重播已经发生的换位。

## 4. 点击与键盘

- **露出的后卡**：在当前绘制状态 `k > .5 && alpha > .5` 才可点，按绘制堆叠做命中，不让被前卡覆盖的区域意外切后卡。按稳定 pane ID 聚焦/显示真实分屏；如果是其他 tab 先激活，若有最大化挡住目标则解除。点击后根据新的聚焦 pane 触发换位，不直接改品牌或只动局部 UI。原生后卡交互挂在 plate + ring 的外盒上，旋转的是绘图；无需另做逐像素的旋转路径命中。已移除的 pane ID 不重定向到别的 pane。
- **前卡 / 堆叠触发器其余区域 / 总数 badge**：打开或收起 transient Pane Picker，badge 要挡住下方后卡的命中。鼠标打开后台 tab 的 picker 时先激活它；堆叠按下给行按压反馈，但不启动行拖拽，不让卡片切换点击再冒泡成行点击。单卡没有堆叠 picker 入口。
- split 触发器可 Tab 聚焦；`Enter`/`Space` 打开 picker，picker 要能选择所有 pane（包括不可见的后排）并能用 `Esc` 关闭。完整 picker 布局不属于卡片动效；要复刻焦点返回和菜单交互，可查 `sidebar_panes.rs` 的 `open_pane_picker_with`、`close_pane_picker`、`picker_key`。

## 5. 交付验收

- [ ] 1→2→3→5 panes：槽始终 28×24，行高和标题起点不变；单卡直立，双/三卡符合几何表，5 panes 显示前三层和总数 `5`。两张同品牌卡仍可独立聚焦。
- [ ] 固定时钟检查 hover：`t=0/60/120/300/360/420ms`；0/60/120 分别是三层的起步点，300/360/420 分别是到位点。检查进入和离开，不只录完整打开。只划过行正文不扇开。
- [ ] 150ms 时反向：三层各自取当帧值，无瞬跳；反向后后两层仍有 60/120ms 延迟。检查快速划过、移出再进入。
- [ ] 静止 `[A,B,C]` 选 C：第 0 帧 `[C,A,B]` 各卡仍以 `k=[2,0,1]` 绘制，380ms 后才落到 `[0,1,2]`；半途选 B 应连续。再从 picker 选隐藏第 4 张，检查 `alpha=clamp(3-k,0,1)` 的进出与动态叠放。
- [ ] 点后卡切 pane、点前卡/badge 开 picker、能用键盘选不可见 pane。动画中拆回单 pane，不保留倾角或旧 rank；开启 reduced motion 测一遍即时版。
- [ ] 明暗主题和行按压/hover/选中状态下，ring 没有残留错误底色；旋转时无未旋转的边框露角，扇开也没裁掉可见 sliver。

## 源码索引

- `src/ui/sidebar_panes.rs:41` — `Trigger` hover/fan 状态；`:89` — `RankTravel`。
- `src/ui/sidebar_panes.rs:162` — 布局及时间常量；`:249` — `card_metrics` / `card_tilt`；`:296` — `card_paint` / `card_edge`；`:433` — `stack_card`；`:571` — count badge。
- `src/ui/sidebar_panes.rs:623` — `tab_pane_faces` 计算顺序；`:670` — 每帧绘制、层级、后卡点击；`:776` — `pane_stack` 入口；`:1031` — `choose_picker_pane`。
- `src/ui/sidebar_motion.rs:44` — 时间 token；`:73` — sticky 曲线；`:126` — `StickyValue`。
- `src/ui/tab_sidebar.rs:1353` — 行底色合成；`:2027` — 会话行接入；`src/ui/tab_strip.rs:1308` — 平台 motion 开关。
- `crates/tty7-core/src/core/cli_agent.rs:541` — 品牌颜色；`:606` — 光学校正；`:633` — SVG 路径；`src/ui/presets.rs:749` — plate 默认值。
- `src/ui/sidebar_panes.rs:1575`、`:1618`、`:1675`、`:1735` — 静态布局、点击和 badge 的集成测试；`:1894`–`:2016` — 角度、错峰、反转、换位的固定时钟/数值测试。注意测试模式默认关 UI motion，逐帧细节由数值测试覆盖；验证新实现的视觉效果时另开 motion。
