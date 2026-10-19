# 供应商(Providers)设置页 — 1:1 复刻设计规格

> 依据:`de7e318 feat(providers): rebuild settings page from compact demo`
> 源码即真理:`src/ui/settings_providers.rs`、`settings_providers/{view,detail,picker,thinking,model,motion,clipped_overlay}.rs`、`src/ui/i18n/{zh,en,ja}.rs`。
> 本文档描述**当前代码的实际几何与颜色**,不是 `demo-providers.html` 的数值(两者不同,见 §13)。

---

## 1. 坐标系与缩放规则(必须先读)

| 概念 | 规则 |
|---|---|
| 基准单位「demo px」 | 设计稿 px 值,对应界面字号 **16px**(`UI_FONT_SIZE_DEFAULT = 16.0`,`crates/tty7-core/src/core/config.rs:1386`) |
| 换算函数 | `ui_px(v) = rems(v / 16)`;**1rem = 界面字号**(`window.rem_size()`),所以整页随界面字号线性缩放 |
| 界面字号范围 | `UI_FONT_SIZE_MIN = 12.0` … `UI_FONT_SIZE_MAX = 24.0`(12 → 整页 ×0.75,24 → ×1.5) |
| 局部缩放因子 | `scale = rem_size / 16` |
| 命中区下限 | `hit_size = px(max(24 * scale, 24))` — **绝对像素,永不低于 24px** |
| 命中区补白 | `hit_margin(occupied) = px((occupied * scale - hit_size) / 2)` — 用作 `my()`,给高 `occupied` 的可视元素套一个 ≥24px 的垂直命中盒(负值即扩张) |
| 排版 | 默认行高 `1.5 × 字号`;少数位置覆写(见 §5) |
| 字体 | 正文 `Segoe UI`;等宽 `Cascadia Code`(输入框、模型 ID、模板 ID);品牌首字母 `Consolas` |
| 文本测量 | 分段控件宽度用 `measure_text(font("Segoe UI"), 11*scale, label)/scale` 反算 demo px |

**禁止**使用 transform/zoom 缩放或单独缩小字体/图标来"适配"。

---

## 2. 页面在设置窗口中的位置(宿主几何)

设置窗口 = 标题栏(40px,`TITLE_BAR_HEIGHT = 40.`) + 横向 flex 行:

```
┌─ 标题栏 40px ───────────────────────────────────────────────┐
├─ 设置导航 220px │ 内容列 (viewport_w - nav) ─────────────────┤
```

| 项 | 值 |
|---|---|
| 导航宽度 | `220 * max(scale,1)`,可被压缩至下限 `176 * max(scale,1)`,结果 `round()`;窗口越窄越向 176 靠 |
| 内容列宽度 | `viewport_w - nav`(**不减 PAGE_PAD**)——供应商页是内容列内的全出血页面 |
| 内容列 | `flex_1, min_w_0, min_h_0, h_full, pt(40px)`,**自己不做滚动**(列表/详情各自滚动) |
| 供应商页内部宽度换算 | `width = (viewport_w - nav) / scale`(demo px),据此判定断点 |

**断点(基于上述 demo px 宽度)**

| 名称 | 条件 | 效果 |
|---|---|---|
| `compact` | `width <= 880` | 列表宽 198(demo px),表单内边距 16,字段标签列 76,control_width 减 86 |
| `small` | `width <= 605` | 列表移到上方(整宽、`border_b`、`max-h 168`)、页面纵向滚动、详情面板改为文档流、标签置于控件上方 |
| 其余 | `> 880` | 列表宽 232,表单内边距 24,标签列 88,control_width 减 100 |

（对照参考:1400px 窗口 → nav 220 → width = 1180 → 全尺寸布局;720px 窗口 → nav≈220(按 slack 收缩)→ width≈500 → `small`。）

---

## 3. 页面骨架(精确盒模型)

```
providers-page                      size_full, flex_col, bg=bg, text_color=fg
├── page-head                       高 64(small 55) | px 22(small 14) | border_b 1 line | justify_between | gap 14
│   ├── 标题「供应商」               17px, SEMIBOLD
│   └── 右簇 gap 8
│       ├── [重试同步]               仅当 editor 为空 且 同步被阻塞
│       └── [＋ 添加供应商]           secondary action,flex_row_reverse(文字在左、图标在右)
└── provider-body                    id="provider-body-scroll", relative, flex_1, min_h_0
                                    非 small: row + overflow_hidden;small: col + overflow_y_scroll
    ├── provider-list-panel         非 small: w 232/198, flex_shrink 0, border_r 1 line
    │   │                           small: w_full, flex_none, border_b 1 line
    │   ├── list-toolbar            flex_col, gap 7, px 12(14), pt 12(10), pb 8, flex_shrink 0
    │   │   ├── 搜索框              高 32, px 8, border 1 line, radius 6, bg=raised, gap 6
    │   │   │                       └ search.svg 15px(utility_icon) + 输入(12px, lh 18, h 30, px 0)
    │   │   └── 计数「{n} 个供应商」  11px, px 2, muted
    │   ├── provider-list           id="providers-list", flex_col, gap 2, overflow_y_scroll
    │   │                           非 small: flex_1, px 8;small: flex_none, max_h 168, px 10, mb 10
    │   └── list-note               仅非 small: 11px/lh 16, muted, mt_auto, px 14, pt 18, pb 14
    │                               「点击供应商查看配置。开关只控制启用状态,不打开配置。」
    └── detail-panel (仅当有 editor) 见 §6
```

`window.request_animation_frame()` 在以下任一动画运行时每帧请求:detail_motion、icon_motion、model_motion、hover_motion(任一)、switch_motion(任一);分段滑块在自己运行中请求。

---

## 4. 颜色

### 4.1 亮色(全部硬编码,不取主题)

| token | 值 | 用途 |
|---|---|---|
| bg | `#ffffff` | 页面底、输入框底(暗色例外) |
| raised | `#f5f5f5` | 列表搜索框、弹层底、选项 hover |
| hover | `#ebebeb` | 图标按钮 hover、骨架条、思考面板 chip 底 |
| selected | `#edf3ff` | 列表行选中、focus_visible 底色 |
| line | `#e4e4e4` | 所有分隔线/边框(列表、表头、footer) |
| fg | `#242424` | 正文 |
| muted | `#666666` | 标签、提示、次要文字(utility_icon 也用它) |
| accent | `#2167e8` | 焦点环、dirty 文案、选中边框、可点链接文字 |
| on | `#2167e8` | primary 按钮底、开关打开色 |
| on_fg | `#ffffff` | primary 按钮文字 |
| ok | `theme.success` | (当前行不使用状态点) |
| danger | `#b42318` | 错误文案 |
| segment | `#ffffff` | 分段控件滑块 |
| segment_fg | `#242424` | 分段选中文字 |
| tile | `#ffffff` | 品牌方块底 |
| edge | `#dddddd` | 品牌方块边框、复选框未选边框 |
| icon_hover | `#ebebeb` | 品牌/图标选项 hover 底 |
| input | `#f1f1f1` | 输入框底 |
| input_edge | `#dedede` | 输入框边框 |
| button | `#ffffff` | 次级按钮底 |
| button_edge | `#d6d6d6` | 次级按钮边框 |
| primary_hover | `#1558cf` | primary 按钮 hover |
| segment_bg | `#ededed` | 分段控件槽底 |
| checked | `#164ea8` | 已选模型 ID 文字 |
| switch_off | `#b8b8b8` | 开关关闭色 |
| switch_thumb | `#ffffff` | 开关圆点 |

另有亮色下三个**内联字面量**(picker 专用):
`输入框外层边框 #d9d9d9`、`触发器 hover #eaeaea`、`筛选选中底 #ececec`、`错误条底 #fff5f4`。

品牌上色(仅亮色;暗色统一用 `fg`):

| 图标 | `symbol()`(方块/图标弹层/列表) | `icon()`(详情标题图标) |
|---|---|---|
| claude | `#a0441a` | `#9c4a2d` |
| gemini / deepseek / zhipu | `#3558c3` | `#3658b6` |
| qwen | `#7640a5` | `#6b469a` |
| kimi / pi | `#15614c` | `#226b5a` |
| 其它/空 | `#333333` | `#293641` |

### 4.2 暗色(全部取主题 token)

| token | 来源 |
|---|---|
| bg | `theme.background` |
| raised | `theme.secondary` |
| hover | `theme.secondary_hover` |
| selected | `theme.list_active` |
| line | `theme.border` |
| fg | `theme.foreground` |
| muted | `theme.muted_foreground` |
| accent / on | `theme.primary` |
| on_fg | `theme.primary_foreground` |
| ok | `theme.success` |
| danger | `theme.danger` |
| segment | `theme.secondary_active` |
| segment_fg | `theme.secondary_foreground` |
| tile / button / segment_bg | `theme.secondary` |
| edge / input_edge / button_edge | `theme.input` |
| icon_hover | `theme.secondary_hover` |
| input | `theme.background` |
| primary_hover | `theme.primary_hover` |
| checked | `theme.foreground` |
| switch_off | `theme.muted_foreground` |
| switch_thumb | `theme.primary_foreground` |
| symbol/icon | 恒为 `fg`(不再分品牌) |

**颜色动画**:所有 hover/选中变化用 `blend(from, to, delta)` 逐通道线性插值(含 alpha)。

---

## 5. 排版表

| 用途 | 字号 | 行高 | 字重 | 颜色 |
|---|---|---|---|---|
| 页面标题「供应商」 | 17 | 1.5× | SEMIBOLD | fg |
| 详情标题(供应商名) | 14 | 20.3 | SEMIBOLD | fg |
| 列表行名称 | 12 | 16 | SEMIBOLD | fg |
| 列表行元信息(域名 · n 个模型) | 10 | 14 | normal | muted |
| 字段标签 | 12 | 1.5× | normal | muted |
| 分段控件项 / 模型 ID / 开关标签 | 11 | 16 | normal | segment_fg / muted |
| 列表计数、列表说明、footer 反馈、hint、思考标题、picker 详情 | 11 | 16.5(hint/footer) | normal | muted |
| 卡片/弹层次要文案(选项标签、手动、缓存状态、picker 提示、模式 chip) | 10 | 14–16.5 | normal | muted |
| 按钮文字 | 12 | 16 | normal(primary 也可 SEMIBOLD) | on_fg / fg |
| 详情次要动作(删除/另存自定义) | 10 | 14.5 | normal | fg |
| 品牌首字母 mark | 11 | 1 | SEMIBOLD | icon 色,字体 Consolas |
| 模型 ID / URL / Key / 模板 ID | 11 | 18(输入框)/16.5(选项) | normal | fg,字体 Cascadia Code |

---

## 6. 详情面板(detail-panel)

### 6.1 容器与进出场

| 属性 | 非 small | small |
|---|---|---|
| 定位 | `absolute; top 0; bottom 0; left = list_width + offset; right = -offset; border_l 1 line` | `relative; left = offset; flex_1; min_h_0` 且 `min_h 480`,`flex_shrink 0` |
| 底色/内容 | `occlude`, `flex_col`, `bg=bg`, `opacity = motion.0` | 同 |
| 事件 | `on_mouse_down` 阻止冒泡;`on_scroll_wheel` 在 disabled 时 `prevent_default` | 同 |
| 子节点 | `detail_fields`(可滚动) + `footer` | 同 |
| disabled(退出中) | 额外覆盖一层 `occlude, absolute, inset 0`,吞掉左键与滚轮 | 同 |

**动效**:`Surface`,`hidden = (opacity 0, offset 24)`;打开 → `(1, 0)`;在"切换供应商"且动画未运行时起点改用 `(0, 6)`,即 6px 轻推;时长 240ms。`small` 时面板出现在列表下方(整体页面滚动)。

### 6.2 表单(form)

```
max_w 780, mx_auto, w_full,
px 24(compact 16 / small 14), pt 18(compact|small 16), pb 22(compact|small 16)
```

**表单头行**:`relative, flex, flex_wrap, items_center, justify_between, gap 10, mb 17(small 16)`

- 左簇:`flex, min_w_0, items_center, gap 6`
  1. 供应商名 `14px/20.3 SEMIBOLD`,超长省略
  2. 图标按钮容器:`flex, flex_shrink 0, gap 10`,并 `track_focus(icon_group)`
     - 按钮:`size = hit_size(24)`,`my = hit_margin(20.3)`,`radius 4`,文字色 muted;图标 15px(`icons/package.svg` 或 `icons/agents/{icon}.svg`)
     - 交互:`id="provider-detail-icon"`,cursor pointer,`role=Button`,`aria_label="选择图标"`,`aria_expanded`
     - 状态:`icon_open` 时 `border_color=accent, bg=icon_hover`;内置供应商忽略点击
  3. 次要动作(见 6.3)
- 右侧:`11px muted` 文案「配置只在保存后生效」

### 6.3 次要动作(标题右侧)

| 条件 | 文案 | 行为 |
|---|---|---|
| 内置供应商 | 「另存自定义」 | 用当前草稿复制成新的自定义供应商(新 UUID,`enabled=false`,`builtin=None`)并打开 |
| 自定义 | 「删除」 | 走删除确认(见 §11) |

尺寸:`10px/14.5`,`min_h = h = hit_size`,`my = hit_margin(20.3)`,`px 4, py 2`,`border 0`,`bg transparent`,`文字 fg`。

### 6.4 图标选择弹层

`occlude, absolute, top 28, left = motion.1(0 → 8 的水平位移), w 300, max_w_full, p 12, border 1 line, radius 9, bg raised,
 shadow = rgba(#06090d44) offset(0,12) blur 30, opacity = motion.0, on_mouse_down 阻止冒泡`

- 标题「选择图标」`12px muted, mb 10`
- 网格:`flex, flex_wrap, gap 6`;每项
  - `min_w 48, w 50, flex_grow 1, flex_col, items_center, gap 5, py 8, px 3`
  - `border 1 (selected ? accent : edge)`,`radius 6`,`bg (selected ? icon_hover : tile)`,`cursor pointer`,`role=Button`
  - 图标区 `h 23`:空图标 → `mark` 文字(11px Consolas SEMIBOLD,`icon("")` 色);否则 `icons/agents/{icon}.svg` 23px(`symbol(icon)` 色)
  - 标签 `10px muted`
- 10 个选项(顺序固定):`""→默认`、`openai→OpenAI`、`claude→Claude`、`gemini→Gemini`、`deepseek→DeepSeek`、`qwen→Qwen`、`kimi→Kimi`、`grok→Grok`、`zhipu→智谱`、`pi→Pi`
- 打开时把焦点移到"当前图标所在项";点击外部(`on_mouse_down_out`)关闭;Esc 关闭并回到触发按钮

### 6.5 字段行通用(`field()`)

| 属性 | 非 small | small |
|---|---|---|
| 布局 | row | column |
| gap | compact 10 / 24px 级 12 | 5 |
| 下外边距 | 12 | 14 |
| 标签 | `12px muted`,`w = compact?76:88`,`text_right`,`pt 7`,`flex_shrink 0` | `12px muted`(不右对齐、不 pt) |
| 控件列 | `flex_1, min_w_0` | 同 |

容量类字段(`capacity_field`)覆写 `mb 10`;small 下为「标签 w 88 + gap 5 + 控件」的单行。

字段顺序与标签:

| # | 标签(中文) | 控件 |
|---|---|---|
| 1 | 名称 | 32px 输入盒(见 6.6) |
| 2 | API(不翻译) | 分段控件:Chat Completions / Responses / Anthropic Messages |
| 3 | Base URL(不翻译) | 输入盒 + 复制 |
| 4 | API 密钥 | 输入盒 + 眼睛 + 复制(默认掩码) |
| 5 | 模型 ID | 内联多选选择器(§7),该字段 `mb 0` |
| — | 分隔线 | `h 1, bg line, my 16` |
| 6 | Context size(不翻译) | 分段:自动降级见 §6.7 |
| 7 | 压缩阈值 | 分段 |
| 8 | 最大输出 | 分段 |

> 注:当前表单**没有** URL、Key 以外的说明性 hint 段落(与 demo 不同)。

### 6.6 输入盒

**通用**(URL / Key):`id="provider-input-{url|key}"`

```
flex, items_center, min_w_0, border 1 input_edge, h 32, min_h 26, flex_shrink 0,
radius 6, bg input, overflow_hidden, 聚焦时套焦点环
内层 Input: h 30, px 8, py 6, 11px/lh 18, 字体 "Cascadia Code", 颜色 fg
```

- 名称字段用同一 32px 盒型(无等宽、无按钮):`h 32, border 1 input_edge, radius 6, bg input, overflow_hidden + 焦点环`,内层 Input 为非等宽 12px。
- 眼睛(仅 Key):`id="provider-reveal-key"`,`size = hit_size`,`eye.svg 14px`(utility_icon),`role=Button`,`aria_label="API 密钥"`,hover 底 `selected`;切换 Input 的 masked。
- 复制:`id="provider-copy-{url|key}"`,`size = hit_size`,`copy.svg 14px`,hover 底 `selected`;写入剪贴板并把 footer 反馈设为「已复制。」
- 视觉元素最小高度 26,但外围命中盒 ≥24px 且两侧各留 ≥1px(测试 `minimum_font_reveal_hitbox_survives_the_input_clip` 在 12px 字号下断言)。

### 6.7 分段控件(API / Context / 压缩阈值 / 最大输出)

布局算法(必须照抄,否则换行与滑块位置不一致):

```
padding       = small ? 7 : 9
每项宽        = measure_text("Segoe UI", 11*scale, label)/scale + padding*2
               (capacity 字段再取 max(宽度, 54))
group_width   = min(Σ宽 + 2*(n-1) + 6, available.max(64))
排布          : x=3, y=3;若 x>3 且 x+宽 > group_width-3+0.1 → x=3, y+=28
```

| 部件 | 尺寸/样式 |
|---|---|
| 容器 | `relative, flex, flex_wrap, gap 2, p 3, w=group_width, min_h 32, radius 6, bg segment_bg` |
| 滑块 | 绝对定位 `left=pose.x, top=pose.y, w=pose.width, h 26, radius 4, bg segment`,`shadow rgba(0x20202012) offset(0,1) blur 3` |
| 项 | `w=该项宽, h 26, flex_shrink 0, 居中, px=padding, py 4, radius 4, 11px/lh 16`,颜色 `选中?segment_fg:muted`,`cursor_pointer`,`role=RadioButton`,`aria_label=label`,`aria_toggled`,`tab_index = 选中?0:-1`,焦点环 |
| 键盘 | `→/↓` 下一项,`←/↑` 上一项,`Home` 首项,`End` 末项(环形) |

`available` = `control_width`(非 small)/ `content_width - 93`(small),其中

```
content_width  = min(pane_width - (small ? 0 : list_width + 1), 780) - (small?28 : compact?32 : 48)
control_width  = content_width - (small ? 0 : compact?86 : 100)
```

**标签值**

| 字段 | 候选(demo px 基准) | 显示映射 |
|---|---|---|
| API | 索引 0/1/2 | `Chat Completions` / `Responses` / `Anthropic Messages` |
| Context size | `200k`, `1m`(标准 2 项) | `200000→200k`,`1000000→1m` |
| 压缩阈值 | `auto`, `200000`, `400000`, `1000000`(标准 4 项) | `auto→自动`,`200000→200k`,`400000→400k`,`1000000→1m` |
| 最大输出 | `16000`, `32000`, `64000`(标准 3 项) | `16000→16k`,`32000→32k`,`64000→64k` |

超出标准项数的"未知/遗留"值追加为末项,显示为 **`当前:{value}`**。
内置供应商:`API` 与 `Context size` 不可改;压缩阈值/最大输出可改。

### 6.8 底部动作条(footer)

```
flex, flex_wrap, items_center, gap 8,
px 24(small 14), py 12, min_h 56, flex_shrink 0, border_t 1 line
```

| 位置 | 内容 |
|---|---|
| 左 | 反馈文字 `11px/lh 16.5`,`flex_1, min_w_0`(small 另加 `flex_none, w_full`);脏 → 颜色 accent,否则 muted |
| 右(retry) | 「重试同步」次级按钮,仅当同步被阻塞 |
| 右 | 「取消更改」次级按钮 → 关闭并丢弃草稿 |
| 右 | 「保存配置」primary 按钮 |

**按钮(通用 `action()`)**:`flex, 居中, gap 6, min_h 30, px 10, py 6, border 1, radius 6, 12px/lh 16`;primary → `bg on / 文字 on_fg / 边框 on`;次级 → `bg button / 文字 fg / 边框 button_edge`;disabled → `opacity 0.5` 且无 pointer 与焦点;hover 用 `blend` 过渡 `bg / 文字 / 边框`;`role=Button` + `aria_label` 并带焦点环。图标按钮在文字右侧(`flex_row_reverse`)。

---

## 7. 模型选择器(内联多选,非浮层)

```
外层: border 1(暗色 input_edge / 亮色 #d9d9d9), radius 6, bg bg, overflow_hidden
      id="provider-model-picker", track_focus(model_group)
├── 触发器            
└── 面板(仅 model_open 时)
下方 helper: 11px/lh 16.5, mt 5, muted —「已选模型直接在列表中标记,不再单独堆叠标签。」
```

### 7.1 触发器

`id="provider-model-trigger"`,`flex, items_center, justify_between, gap 8, h 34, px 9, py 7, bg input`,`role=Button`,`aria_label="选择模型"`,`aria_expanded`

| 子元素 | 样式 |
|---|---|
| 摘要 | `11px` Cascadia Code,省略,`flex_1, min_w_0`;空 → 「选择模型」;否则前 2 个模型用 `", "` 连接,多于 2 个追加 **` 等 {count} 个`** |
| 计数 | `10px muted, flex_shrink 0` —「已选 {n}」 |
| 箭头 | `chevrons-up-down.svg` 15px, muted |

hover:亮色 `#eaeaea` / 暗色 `hover`;`focus_visible` 底 `selected`。

### 7.2 面板(从上到下)

1. **搜索行**:`flex, items_center, gap 7, px 9, py 7`;输入聚焦且可用时内顶边高光 `accent inset, offset(0,-2) blur 0`
   - `search.svg` 15px muted
   - 输入盒 `id="provider-model-search"`:`flex_1, min_w_0, h 24`,内层 Input `h 24, px 0, py 0, 11px/lh 16.5` Cascadia Code
   - 刷新 `id="provider-refresh-models"`:`min_h 24, min_w 24, gap 5, p 5, radius 4, 12px muted`;`refresh.svg` 15px;文案 = 查询中 ? 「正在查询模型...」 : 「刷新」;`disabled||loading` 时 `opacity 0.5`
2. **筛选行**:`flex, items_center, gap 4, px 8, pb 6`
   - chip `id="provider-filter-all"` / `"provider-filter-selected"`:`px 7, py 3, radius 4, 11px/lh 16, h hit_size(24), min_w 24, my hit_margin(22)`;选中 → 底 `segment_bg`(亮色 `#ececec`)+ SEMIBOLD,文字 fg;未选 → 文字 muted;`role=Button`,`aria_toggled`
   - 文案:「全部」/「已选 {n}」
   - 右侧缓存状态 `10px muted, flex_1, text_right`:`有目录 → 「缓存 {n} 个」`;否则 `查询中 → 「正在查询模型...」`;否则 `「尚未获取列表」`
3. **错误/状态条**(当该供应商有 `model_status`):`11px, px 9, py 7`;颜色 `muted`(仅"空目录 + 未返回模型")否则 `danger`;背景:空目录情形无背景,否则亮色 `#fff5f4` / 暗色 `blend(bg, danger, 0.08)`
4. **选项区** `id="provider-model-dropdown"`:`max_h 190`(small 210),`overflow_y_scroll, px 5, pb 5`
   - 加载骨架(加载中且无目录):`p 9`,`role=Status`;3 条 `h 10` 圆角 3 底 `hover` 的条,宽 75% / 56% / 66%,`my 8`
   - **选项行**:`id=("provider-model-option", index)`,`flex, items_center, gap 8, min_h 30, px 6, py 4, radius 4`;`role=CheckBox`,`aria_label=模型ID`,`aria_toggled`;hover 底 `raised`;键盘 active 项底 `raised`
     1. 复选框 `14×14`,边框 1(`选中?accent:edge`),圆角 3,底(`选中?accent:button`);选中时内嵌 `circle-check.svg` 13px,色 `on_fg`
     2. 模型 ID:`11px` Cascadia Code,lh 16.5,`flex_1, min_w_0`,色 `选中?checked:fg`
     3. 「手动」标记:当该值不在缓存目录中,`10px muted, flex_shrink 0`
     4. 思考齿轮:`id=("provider-thinking-model", index)`,`size hit_size`,`my hit_margin(21)`,radius 4,`role=Button`,`aria_label="思考能力 {value}"`,`aria_expanded`;`settings.svg` 15px,色 muted;hover 底 `hover`;`on_mouse_down` 阻止冒泡(避免顺带勾选)
   - 空态(无候选且不在加载):`text_center, px 10, py 17`,`12px muted`;文案优先级:有筛选/有关键词 → 「暂无候选模型。」;无目录 → 「尚未获取列表」;否则 → 「未返回模型,已选模型保持不变。」;当"无目录 + 空关键词 + 非已选筛选"时追加「刷新」按钮(`mt 8`,`id="provider-fetch-models"`)
   - 手动新增行(条件:非"已选"筛选 + 关键词非空 + 既不在已选也不在目录中):`id="provider-create-model"`,`min_h 30, px 6, py 4, radius 4, 11px/lh 16.5`,色 accent,文案 **「+ 添加「{model}」」**
5. **面板底行**:`flex, items_center, justify_between, gap 8, border_t 1 line, px 9, py 6`
   - 提示 `10px muted, flex_1, min_w_0` —「勾选连续多选,不关闭列表」
   - 收起 `id="provider-collapse-models"`:`居中, h hit_size, min_w 24, my hit_margin(14.5), 10px accent`,文案「收起」
6. **思考能力编辑器**(当 `thinking_model` 有值时追加在最后,Q1) — 见 §8

**候选来源**:`缓存目录(按连接身份过滤) ∪ 已选模型`,按关键词大小写不敏感过滤,去重;"已选"筛选只留已选。
**行为**:勾选/取消**不关闭**面板;Enter:面板关闭 → 打开;有键盘 active 项 → 切换该项;否则关键词非空 → 作为手动模型加入;重复添加反馈「该模型已在列表中。」;`↑/↓/Home/End` 在搜索框聚焦时移动 active 并滚动到该项。
**缓存键**:`(base_url, api_key, API 格式)`;任一变化 → 目录立即失效(显示"尚未获取列表"),并且清空进行中的查询与状态;异步查询结果用 generation UUID 校验,过期直接丢弃。

---

## 8. 思考能力编辑器(thinking)

打开方式:模型选项行尾齿轮(内联展开在 picker 面板底部),**不需要先勾选该模型**;再点一次或「收起」关闭。

容器:`p 10, border_t 1 line, bg raised`

| 区块 | 细节 |
|---|---|
| 头部 | `flex, items_center, justify_between, gap 8`;标题 `11px` Cascadia Code,`flex_1, min_w_0`,文案 **「思考能力 / {model}」**;收起按钮 `id="provider-thinking-collapse"`,`h hit_size, min_w 24, my hit_margin(18.5)`,11px accent,border 1 透明,焦点时边框 accent |
| 模式行 | `flex, flex_wrap, gap 5, mt 7`;4 个 chip `id="provider-thinking-mode-{0..3}"`:`px 6, py 3, min_h hit_size, min_w 24, radius 4, border 1 透明, bg (选中?segment:hover), 10px/lh 15`,色 `选中?segment_fg:muted`;`role=RadioButton`,`aria_toggled`;禁用 `opacity 0.5` |
| 模式文案 | 0「自动」1「禁用控制」2「SDK 模板」3「自定义」 |
| 模板块(模式 2) | `mt 8`;标签「模板供应商 ID」`11px muted` + 盒(`border 1 line, radius 4, bg bg`,内层等宽 Input);标签「模板模型 ID」+ 盒;再一行 API 格式标签 `11px muted` |
| 自定义块(模式 3) | 标签「发送格式」`11px muted, mt 8` + 8 个 chip `id="provider-thinking-profile-{0..7}"`,文字:`Responses`、`Chat`、`OpenRouter`、`Zai`、`Qwen`、`DeepSeek`、`anthropic-budget`、`anthropic-adaptive`(10px);与当前 API 不匹配的 profile **锁定置灰**;标签「支持档位」+ 档位 chip `id="provider-thinking-level-{level}"`,文字:关闭/最低/低/中/高/超高/最高;toggle-only profile 只保留「关闭」「高」;「关闭」恒锁定 |
| 提示 | `hint()` = `11px/lh 16.5, mt 5, muted`;toggle-only 时显示「此格式只支持关闭/启用;高代表启用,而非强度。」;声明非法时显示 danger 色「思考能力声明无效,请检查模板身份、API 和支持档位。」;末尾恒显示「仅声明思考能力,不更改请求路由,也不探测服务器。无控制能力时 Off 不发送指令,不能保证服务器关闭思考。」 |

`chip` 通用样式与模式 chip 相同(`thinking_choice`)。

---

## 9. 列表行(provider-row)

| 部件 | 规格 |
|---|---|
| 行 | `id="provider-row-{id}"`,`flex, items_center, gap 8, min_h 52(small 48), flex_shrink 0, px 6, py 3, radius 5` |
| 行底色 | 选中 `selected`;hover 由 `transparent → raised` 插值(选中行保持 `selected`) |
| 打开区 | `id="provider-open-{id}"`,`flex, items_center, gap 9, flex_1, min_w_0, py 5, radius 4`,`cursor_pointer`,`focusable`,`role=Button`,`aria_label=name`,`aria_selected`,焦点环 |
| 品牌方块 | `28×28`,`flex_shrink 0`,`border 1 edge`,`radius 6`,`bg tile`;图标 20px(`size<=28 → 20`,否则 22);无图标 → `mark` 11px Consolas SEMIBOLD,色 `icon(icon)` |
| 文本簇 | `flex_1, min_w_0`;名称 `12px/16 SEMIBOLD` 省略;元信息 `10px/14, mt 2, muted` 省略,内容 **`{域名} · {n} 个模型`**(无 URL → 「尚未配置地址」) |
| 开关 | 外盒 `id="provider-toggle-{id}"`,`w 27, h hit_size, min_w 24, flex_shrink 0, radius 4`,`role=Switch`,`aria_label=name`,`aria_toggled`,`cursor_pointer`,`focusable`,焦点环 |
| 开关轨道 | `w 27, h 16, p 2, radius_full`,底 `blend(switch_off, on, progress)` |
| 开关圆点 | `12×12, radius_full`,底 `switch_thumb`,水平位移 `progress * 11`(= 行程 11px) |

**行为**:点打开区 → 打开详情;点开关 → 切换启用(不打开详情),启用前先校验(缺 Key/无模型/URL 非 http 会报错);**关闭**开关或删除会先弹确认框(见 §11)。行点击/开关点击都触发动画重采样。

---

## 10. 阴影 / 圆角 / 边框总表

| 元素 | 圆角 | 边框 | 阴影 |
|---|---|---|---|
| 列表行 | 5 | 无 | — |
| 打开区 / 开关外盒 / 思考 chip | 4 | 无(思考 chip 为 1px 透明占位) | — |
| 品牌方块 / 图标选项 | 6 | 1px `edge` | — |
| 搜索框 / 输入盒 / 分段容器 / 按钮 / 开关轨道 / 模型选择器外层 | 6(分段容器 6、滑块 4) | 1px `line` / `input_edge` / `button_edge` | — |
| 选择器选项行 / 筛选 chip / 手动新增行 | 4 | 无 | — |
| 复选框 | 3 | 1px | — |
| 图标弹层 | 9 | 1px `line` | `rgba(0x06090d44)` 0 12px 30px |
| 分段滑块 | 4 | 无 | `rgba(0x20202012)` 0 1px 3px |
| 焦点环(全站) | 跟随元素 | — | 双层:`accent` spread 3px blur 0 + `bg` spread 1px blur 0(形成 1px 间隙) |
| 输入聚焦(模型搜索行) | — | — | `accent` inset,offset(0,-2),blur 0 |
| 设置窗口(参考) | 12 | 1px `line` | `#06090d66` 0 24px 80px |

---

## 11. 动效规范

| 项 | 值 |
|---|---|
| 时长 | `240ms`(`motion::DURATION`) |
| 缓动 | `cubic-bezier(0.22, 0, 0.36, 1)`(P1=(0.22,0),P2=(0.36,1),数值解反求 x→t,输出 `1-(1-t)³`) |
| 详情面板 `Surface` | `hidden = (0, 24)`;开 → `(1, 0)`;切换供应商且未运行 → 起点 `(0, 6)`;offset 用于水平位移(24px),opacity 用于淡入 |
| 图标/模型弹层 `enter_popover` | 起点 `(0, 8)` → `(1, 0)`,即 8px 位移 + 淡入;每次关闭后重开会重播 |
| 开关 `Toggle` | 圆点平移 0 → 11px,轨道底色 `switch_off → on` 插值 |
| 分段 `Segment` | 滑块 x / y / width 三值插值到目标位(换行跨行时 y 也动) |
| hover | `blend(from[bg,fg,border], to[...], delta)` 逐通道插值;列表行、按钮、品牌、图标选项、复制/眼睛按钮、开关外盒 |
| 反转 | 任意时刻反转都从**当前采样值**继续,不跳变;同目标重复设置是 no-op |
| 减弱动效 | `badge_motion_enabled()` 为假(reduced motion)时:直接落到目标帧(`from = to`),但重开弹层仍按规则重播 |
| 驱动 | `window.request_animation_frame()` 或 `on_next_frame`;`Surface` 带 `generation`,过期回调丢弃 |
| 退出时序 | 关闭时 `store.closing = true` 挡住交互,动画跑完才真正 `store.hide()` 并清空 `exit_snapshot` |

**明确不做**:列表几何(宽度/位置)不做过渡;"添加供应商"等动作不做位移反馈。

---

## 12. 交互、焦点与无障碍

**焦点环**:所有可聚焦元素用统一双层 shadow(见 §10);禁用元素不注册焦点且 `tab_index(-1)`。

| 元素 | role | 关键 aria |
|---|---|---|
| 列表打开区 | `Button` | `aria_label=name`,`aria_selected` |
| 开关 | `Switch` | `aria_label=name`,`aria_toggled` |
| 分段项 / 思考 chip | `RadioButton` | `aria_label`,`aria_toggled` |
| 模型选项 | `CheckBox` | `aria_label=模型ID`,`aria_toggled` |
| 选择器触发器 | `Button` | `aria_label="选择模型"`,`aria_expanded` |
| 图标按钮 / 图标选项 | `Button` | `aria_label="选择图标 [label]"`,`aria_expanded` / `aria_toggled` |
| 加载骨架 | `Status` | `aria_label="正在查询模型..."` |
| footer 反馈 | 纯文本(宿主传给 `role=status` 语义) | — |

**键盘**

| 位置 | 键 | 行为 |
|---|---|---|
| 模型搜索框 | `Enter` | 面板关 → 打开;否则切换 active/首个候选;否则把输入作为手动模型加入 |
| 模型搜索框 | `↑ ↓ Home End` | 移动 active 行并 `scroll_to_item`(在 view 层 `capture_key_down` 拦截并 `stop_propagation`) |
| 分段控件 | `← → ↑ ↓ Home End` | 环形切换,焦点随选中项移动 |
| 页面 | `Esc` | 逐层关闭:图标弹层 → 思考面板(模型面板仍开时)→ 模型面板 → 关闭编辑器(丢弃草稿) |

**进入/离开页面**

- 打开供应商:`reconcile(config)` → 载入/复用草稿 → 清空瞬态(icon/model 面板、搜索词、已选筛选、掩码、反馈)→ 首次或非切换时自动展开模型面板 → 详情滑入 → 名称输入 `set_value` 并聚焦(Key 重新掩码)。
- 切换供应商:保存当前草稿到窗口本地 drafts(不写盘),保留各自草稿状态;重复打开同一 id 为 no-op。
- 离开页面(点导航/关窗/`Esc` 于页面级)且有未保存:弹警告框,标题 `SettingsUnsavedTitle`,正文「放弃未保存的供应商草稿?不会自动保存。」,选项 [放弃修改, 继续编辑];取消则留在页面。
- 导航到其它设置页:调用 `hide_for_navigation()`(收起编辑器、清空思考/图标/模型面板与动画)。

**确认框**(删除/禁用开关)

| 场景 | 标题 | 正文 |
|---|---|---|
| 关闭开关 | 「禁用供应商?」 | 「这会影响所有窗口中使用此供应商的受管会话。已发出的模型请求和执行中的工具可完成,之后不再向其发送新模型请求,不自动切换供应商。」 |
| 删除 | 「删除供应商?」 | 同上 |
| 按钮 | 「禁用」/「删除」+ 「取消」 | — |

---

## 13. 与 `demo-providers.html` 的差异(不要照抄 demo 的数值)

demo 是本页的**交互演示稿**,代码已在 `de7e318` 上重新紧凑化;以本文档为准。主要差异:

| 项 | demo | 现行代码 |
|---|---|---|
| 列表宽 | 280px(≤1050 时 210) | **232 / 198(≤880)**,`small` 时整宽且 max-h 168 |
| 列表行高 | min-height 80 | **52 / 48(small)** |
| 品牌方块 | 34×34,图标 22 | **28×28,图标 20** |
| 姓名/元信息字号 | 14 / 12 | **12 / 10** |
| 开关 | 34×20,行程 14(≤767 时 12) | **27×16,行程 11** |
| 行内 credential 列 + 状态点 | 有 | **无**(列表只有名称 + 域名·模型数) |
| 详情滚动内边距 | 25px 28px(≤1050 22px 16px;≥1600 28px 40px) | **px 24 / 16 / 14,pt 18 / 16,pb 22 / 16,表单 max_w 780 居中** |
| 字段行 | grid 86px + gap 16,mb 22 | **row,标签 88 / 76,mb 12(field)/10(capacity),small 变上下排列** |
| 输入框 | padding 9px 11px,13px | **h 32(内层 30),px 8,11px 等宽** |
| 分段 | `.api-tabs` padding 3、按钮 padding 5px 9px、capacity min-width 58 | **padding 9/7,capacity min 54,滑块 26 高并 MP 位移** |
| 模型编辑 | 已选模型卡片列表 + 删除按钮 + 底部输入 | **内联多选(复选框行 + 全部/已选筛选 + 缓存状态 + 思考齿轮)**,面板底行有「收起」 |
| 思考能力 | 无 | **完整编辑器**(§8) |
| 页头 | padding 20px 24px,无副标题 | **h 64(small 55),px 22(14);右侧按条件出现「重试同步」** |
| 主题 | 完整 light/dark token 集(暗色 `#191b20` 系) | 亮色为硬编码灰阶(§4.1),暗色走主题 token |
| 文案 | 与代码有出入(如 API 选项 `OpenAi Response`) | 以 §14 的 i18n 表为准 |

---

## 14. 文案(i18n,zh-CN 实际取值)

| key | 文案 | 出现位置 |
|---|---|---|
| `SettingsNavProviders` | 供应商 | 导航项 |
| `ProvidersBadge` | 新增 | 导航徽标 |
| `ProvidersAdd` | 添加供应商 | 页头按钮 |
| `ProvidersSearch` | 搜索名称或域名... | 列表搜索占位 |
| `ProvidersCount` | {count} 个供应商 | 列表计数 |
| `ProvidersNoMatches` | 没有匹配的供应商,请更换关键词。 | 列表空态 |
| `ProvidersListNote` | 点击供应商查看配置。开关只控制启用状态,不打开配置。 | 列表底部 |
| `ProvidersMissingUrl` | 尚未配置地址 | 行元信息 |
| `ProvidersMissingKey` | 未配置密钥 | (保留) |
| `ProvidersModelCount` | {count} 个模型 | 行元信息 |
| `ProvidersName` | 名称 | 字段标签 |
| `ProvidersKey` | API 密钥 | 字段标签 + 眼睛 aria |
| `ProvidersModels` | 模型 ID | 字段标签 |
| `ProvidersCompression` | 压缩阈值 | 字段标签 |
| `ProvidersOutput` | 最大输出 | 字段标签 |
| `ProvidersChooseIcon` | 选择图标 | 图标弹层标题/aria |
| `ProvidersDefaultIcon` | 默认 | 图标选项 |
| `ProvidersEffectiveAfterSave` | 配置只在保存后生效 | 表单头右侧 |
| `ProvidersSaveCustom` | 另存自定义 | 内置供应商次要动作 |
| `ProvidersModels` | 模型 ID | 字段标签 |
| `ProvidersModelSearch` | 搜索模型,或输入完整 ID... | 模型搜索占位 |
| `ProvidersSelectModels` | 选择模型 | 触发器(空态/aria) |
| `ProvidersModelSummaryMore` | ` 等 {count} 个` | 摘要后缀(注意前导空格) |
| `ProvidersSelectedCount` | 已选 {count} | 触发器计数 + 筛选 chip |
| `ProvidersAllModels` | 全部 | 筛选 chip |
| `ProvidersCachedCount` | 缓存 {count} 个 | 缓存状态 |
| `ProvidersCatalogMissing` | 尚未获取列表 | 缓存状态/空态 |
| `ProvidersQueryLoading` | 正在查询模型... | 刷新按钮/缓存状态/骨架 aria |
| `ProvidersQueryEmpty` | 未返回模型,已选模型保持不变。 | 空目录状态条/空态 |
| `ProvidersManualModel` | 手动 | 非目录模型标记 |
| `ProvidersPickerHint` | 勾选连续多选,不关闭列表 | 面板底行提示 |
| `ProvidersCollapse` | 收起 | 面板/思考收起 |
| `ProvidersModelsHelper` | 已选模型直接在列表中标记,不再单独堆叠标签。 | 选择器下方提示 |
| `ProvidersRefresh` | 刷新 | 刷新按钮 + 空态按钮 |
| `ProvidersAddModel` | `+ 添加「{model}」` | 手动新增行 |
| `ProvidersDuplicateModel` | 该模型已在列表中。 | footer 反馈 |
| `ProvidersEmptyCandidates` | 暂无候选模型。 | 选项空态 |
| `ProvidersNoModels` | 还没有模型,请在下方添加。 | (保留) |
| `ProvidersRemoveModel` | 移除模型 | (aria 保留) |
| `ProvidersCopied` | 已复制。 | 复制反馈 + 复制按钮 aria |
| `ProvidersDirty` | 有未保存的修改。 | footer 反馈(accent) |
| `ProvidersUnchanged` | 没有未保存的更改 | footer 反馈(muted) |
| `ProvidersSaved` | 已保存。 | footer 反馈 |
| `ProvidersSave` | 保存配置 | primary 按钮 |
| `ProvidersCancel` | 取消更改 | 次级按钮 |
| `ProvidersNew` | 新供应商 | 新增行占位名 |
| `ProvidersSaveFailed` | 保存失败,配置未改变,草稿已保留。 | footer 反馈 |
| `ProvidersSyncFailed` | 已保存,但同步失败。请重试同步。 | footer 反馈 |
| `ProvidersRetrySync` | 重试同步 | 页头/footer 按钮 |
| `ProvidersSyncPublished` | 已发布,待会话采纳。 | footer 反馈 |
| `ProvidersSyncRetryFailed` | 暂无法同步,请求仍被阻止。 | footer 反馈 |
| `ProvidersConflict` | 供应商已被其他位置修改。草稿已保留;取消并重新打开可载入已保存版本。 | footer 反馈 |
| `ProvidersResolveDraft` | 请先保存或取消此供应商的草稿,再修改启用状态。 | footer 反馈 |
| `ProvidersReadOnly` | 内置连接元数据只读,可另存为自定义后修改。 | footer 反馈 |
| `ProvidersInvalidName` | 请填写供应商名称。 | 校验反馈 |
| `ProvidersInvalidUrl` | 请输入有效的 http:// 或 https:// 地址。 | 校验反馈 |
| `ProvidersKeyRequired` | 启用供应商前请填写 API 密钥。 | 启用校验 |
| `ProvidersModelRequired` | 启用供应商前请至少选择一个模型。 | 启用校验 |
| `ProvidersInvalidCapacity` | 容量组合无效:输出须为正数,压缩阈值不得超过上下文减输出再减 16,384 tokens。 | 校验反馈 |
| `ProvidersDeleteTitle` | 删除供应商? | 确认框 |
| `ProvidersDisableTitle` | 禁用供应商? | 确认框 |
| `ProvidersDisable` | 禁用 | 确认框按钮 |
| `ProvidersGlobalImpact` | 这会影响所有窗口中使用此供应商的受管会话。已发出的模型请求和执行中的工具可完成,之后不再向其发送新模型请求,不自动切换供应商。 | 确认框正文 |
| `ProvidersDiscardBody` | 放弃未保存的供应商草稿?不会自动保存。 | 离开确认框正文 |
| `ProvidersAuto` | 自动 | 压缩阈值/思考模式 |
| `ProvidersCurrentValue` | 当前:{value} | 非标准容量值 |
| `ProvidersAdded` | 已添加 | (保留) |
| `ProvidersThinkingEdit` | 思考能力 | 齿轮 aria + 思考标题 |
| `ProvidersThinkingAuto` | 自动 | 思考模式 |
| `ProvidersThinkingDisabled` | 禁用控制 | 思考模式 |
| `ProvidersThinkingTemplate` | SDK 模板 | 思考模式 |
| `ProvidersThinkingCustom` | 自定义 | 思考模式 |
| `ProvidersThinkingProvider` | 模板供应商 ID | 模板块 |
| `ProvidersThinkingModel` | 模板模型 ID | 模板块 |
| `ProvidersThinkingProfile` | 发送格式 | 自定义块 |
| `ProvidersThinkingLevels` | 支持档位 | 自定义块 |
| `ProvidersThinkingHint` | 仅声明思考能力,不更改请求路由,也不探测服务器。无控制能力时 Off 不发送指令,不能保证服务器关闭思考。 | 思考底部 |
| `ProvidersThinkingToggleHint` | 此格式只支持关闭/启用;高代表启用,而非强度。 | toggle profile |
| `ProvidersThinkingInvalid` | 思考能力声明无效,请检查模板身份、API 和支持档位。 | 校验(danger) |
| `ProvidersThinkingOff/Minimal/Low/Medium/High/XHigh/Max` | 关闭/最低/低/中/高/超高/最高 | 档位 chip |
| `ProvidersAgents` | 智能体 | (保留) |

**非 i18n 的字面量**(多语言下不变):`API`、`Base URL`、`Context size`、`Chat Completions`、`Responses`、`Anthropic Messages`,以及品牌名 `OpenAI/Claude/Gemini/DeepSeek/Qwen/Kimi/Grok/Pi`、`智谱`、`Responses/Chat/OpenRouter/Zai/Qwen/DeepSeek/anthropic-budget/anthropic-adaptive`。

---

## 15. 图标资源

| 路径 | 尺寸 | 位置 |
|---|---|---|
| `icons/search.svg` | 15 | 列表搜索、模型搜索 |
| `icons/plus.svg` | 15 | 添加供应商 |
| `icons/package.svg` | 15 | 详情图标按钮默认 |
| `icons/agents/{openai,claude,gemini,deepseek,qwen,kimi,grok,zhipu,pi}.svg` | 20(列表)/23(弹层)/15(详情按钮) | 品牌 |
| `icons/eye.svg` | 14 | 密钥显示 |
| `icons/copy.svg` | 14 | 复制 URL / Key |
| `icons/refresh.svg` | 15 | 刷新模型 |
| `icons/chevrons-up-down.svg` | 15 | 选择器触发器 |
| `icons/settings.svg` | 15 | 思考齿轮 |
| `icons/circle-check.svg` | 13 | 复选框勾 |

除详情按钮(15)外,列表与弹层的品牌图标为**当前色**(`symbol()/icon()` 决定),不保留原色。

---

## 16. 状态与数据语义(复刻视觉时必须同时复刻的行为)

1. **窗口本地草稿**:页面持有 `records`(已保存快照)、`drafts`(按 id 的草稿)、`catalogs`(按 id 的目录缓存)、`selection`、`editor`、`pending`(尚未落盘的新增项)。编辑只改草稿,不回写 Config。
2. **脏判定**:草稿 ≠ 由 `AgentProvider` 重建的快照 → 脏(footer 文案与 accent 色由此决定)。
3. **保存**:构造候选 → `validate_for_save`(名称/URL/密钥/模型/思考声明/容量)→ 建立 managed-Pi 更新屏障 → 写入 → 成功后 `finish`;写盘失败则撤销屏障、`Config` 不变、草稿保留并提示「保存失败,配置未改变,草稿已保留。」;同步阶段失败提示「已保存,但同步失败。请重试同步。」并保留重试入口。
4. **冲突检测**:保存/删除前比对同一 UUID 的当前值;不一致 → 反馈「供应商已被其他位置修改…」,草稿保留。
5. **内置供应商**:连接元数据只读——名称与 Base URL 禁用输入框,API 与 Context size 分段项锁定;其余(Key、模型、压缩阈值、最大输出、开关)可改;可「另存自定义」。
6. **新增**:点「添加供应商」(或"新供应商"占位)创建禁用态空记录(新 UUID,context `200k`,`max_output = NEW_PROVIDER_MAX_OUTPUT`),进入编辑器;取消并丢弃时删除该临时项。
7. **删除**:写盘前先确认;若该供应商是当前全局路由(`agent_provider`/`agent_model`),删除后一并清空。
8. **离开保护**:有未保存草稿时离开页面需确认;导航切换保留各供应商草稿。
9. **保存后同步的屏障判定**:`providers.block` 存在或本地屏障未完成 → 页头/表单 footer 出现「重试同步」。

---

## 17. 验收清单(建议复刻后用来自检)

1. 列表宽 232(≤880 demo px 时 198);行高 52(≤605 时 48);`small` 时列表在上、max-h 168、页面整体滚动。
2. 开关 27×16、行程 11px、轨道色随开关状态插值而**不是**瞬间跳变。
3. 详情面板是覆盖在列表右侧(非重排),滑入 24px + 淡入;切换供应商时 6px。
4. 表单 780 居中;字段标签列 88(紧凑 76);分隔线 1px + 上下 16。
5. 分段控件的滑块会随换行同时改变 x 与 y,且宽度跟着项宽变化。
6. 模型选择器:勾选两项后仍在展开态;筛选切到「已选」后只显示已选;缓存状态文案三态正确。
7. 思考齿轮在未勾选该模型时也能打开编辑器;toggle-only profile 只留「关闭/高」。
8. 焦点环是 accent 3px + bg 1px 的双层;12px 字号下眼睛/复制按钮命中区仍 ≥24px 且不超出父级裁剪。
9. reduced motion 下全部瞬时到位,无残留动画帧。
10. Esc 的四级关闭顺序、Enter 的三分支行为、离开页面的草稿确认都与 §12 一致。