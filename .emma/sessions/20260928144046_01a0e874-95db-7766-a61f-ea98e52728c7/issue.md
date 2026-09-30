# Issue: sidebar tab 的角标圆点位置/大小、以及 group 关闭确认对的右缘，与 demo 设计不符

## Signal

用户原话：「左侧sidebar的tab，icon右下角的原点图标的位置，以及大小，都没有对齐demo设计！然后点击group的关闭按钮，还是发生了便宜！应该右侧对齐！」

- Trigger: 打开应用看左侧 sidebar 的 tab 行；点击 group 标题栏（band）上的 ✕
- Expected: 角标圆点钉在 22px 图标砖右下角（9.24px 直径、外溢 2.03px、2px 描边环）；确认按钮对（✓/✗）右缘与原 ✕ 命中区右缘共线，✗ 落在 ✕ 原位、红 ✓ 向左延伸
- Actual: 圆点 8px、外溢 3px、1px 环；确认对整体左移 8px
- Scope: `src/ui/sidebar_tabs.rs` 的 `sidebar_row_status_dot` / `sidebar_group_confirm_tail` / `sidebar_row_confirm`
- Reproduce: 运行应用，观察 tab 行图标右下角；对任一 group 的 ✕ 悬停并点击

## Evidence

参考设计 `sidebar-demo-v11.html`（用户确认过的目标态 demo，原文件在 `D:/Personal/vibe-coding/tty7/sidebar-demo-v11.html`，tty7 清理后已不在磁盘，几何值取自 tty7 会话记录 `2026-09-22T05-30-41-264Z_01a0c798-*.jsonl` 中该文件的完整 CSS）：

```css
--lead: 22px;  --slot: 20px;
.act { position:absolute; right:-2.03px; bottom:-2.03px; width:9.24px; height:9.24px; border:2px solid #1d2026; }
.act.count { right:-5.33px; bottom:-5.33px; width:15.84px; height:15.84px; border-width:1px; font-size:10px; font-weight:700; color:#fff; }
.confirm { position:absolute; right:0; top:50%; transform:translateY(-50%); gap:3px; height:22px; }
.confirm .cy { background:var(--bad); } .confirm .cn { background:var(--raised); }  /* 22×22 */
```

当前实现（`src/ui/sidebar_tabs.rs`）：

- `sidebar_row_status_dot`（~L1509）：圆点 `.right(-3).bottom(-3).size(8).border_1()`；计数盘 `.right(-3).bottom(-3).min_w(14).h(14).text_size(9).border_1()`
- band 尾槽（~L1136）：`trailing_slot()`（8px）+ 关闭区 `.absolute().left(-8).top(-8).size(MIN_TARGET=24)` → ✕ 命中区右缘落在 band 宽 W（外溢整段右内边距），图标中心 W−12
- `sidebar_group_confirm_tail` / `sidebar_row_confirm`：`h_flex().flex_shrink_0().items_center().gap(2)` + 两个 `hit_target`（24×24）= 50px 宽，**在流中**作为 band/行最后一个子节点 → 右缘在 W−8，✗ 中心 W−20
- 图标砖（~L715）：`.size(BOX=22).border_1().rounded_full()`，与 demo 的圆形 avatar 同形；`workspace_surface_color`（theme.rs L472）返回 `theme.sidebar` = rail 底色，与 demo 的 `--rail` 描边环含义一致
- 负边距在本仓库可用：`sidebar_tabs.rs:869` 已用 `.mt(px(-ROW_GAP))`，`model_bar.rs:973` 用 `.ml(px(-6.))`

## Diagnosis

Status: confirmed
Fix scope: in-repo

**原因 1（圆点）**：上一会话把状态点从尾槽挪到图标砖右下角时，几何常数是凭描述推算的（8/−3/1px），与 demo 的 9.24/−2.03/2px（圆点）、15.84/−5.33/10px（计数盘）不一致。这组 demo 数值恰好等于 `BOX×0.42`、偏移 `−(d×0.22)`、盘 `BOX×0.72`、偏移 `−((nd−d)/2 + d×0.22)`。

| | demo | 现在 | 视觉后果 |
|---|---|---|---|
| 圆点直径 | 9.24 | 8 | 小一圈 |
| 外溢 | −2.03 | −3 | 更往外吊 |
| 描边环 | 2px | 1px | 环薄一半，像缺口 |
| 计数盘直径 | 15.84 | 14 | 小 |
| 计数盘外溢 | −5.33 | −3 | 盘缩回砖内，角没「挂」住 |
| 盘内数字 | 10px | 9px | 小 |

**原因 2（确认对偏移）**：确认对是普通流式 `h_flex`（port 时写成），右缘只到内容框右缘 W−8；而静止 ✕ 的 24px 命中区外溢到 W。于是点击后最右按钮的右缘从 W 跳到 W−8、图标中心从 W−12 跳到 W−20，整体左移 8px。demo 用 `position:absolute; right:0` 把确认对钉在 ✕ 所在的槽右缘，故零位移。

**已排除的替代解释**：不是确认对宽度挤占导致（✕ 本身 24px 与确认对同宽，宽度不是位移来源，右缘锚点才是）；不是主题或缩放问题（常数在代码里写死，与主题无关）。

**未消除的不确定性**：demo 的尾槽是 20px、✕ 内缩在槽内（右缘 W−8），本实现是有意外溢 8px 以获得 24px 命中区。本次修复把确认对对齐到 ✕ 的实际右缘（W），而非 demo 字面的 W−8——保持「所见即所点」不变。若还要让 ✕ 本身也内缩到 demo 的 W−8，需同时改 ✕ 命中区与所有尾槽列（折叠箭头/⌘N 徽标），范围更大，用户未要求。

## Fix

两处改动，都在 `src/ui/sidebar_tabs.rs`，行为局部、不触碰布局其它列：

1. `sidebar_row_status_dot`：圆点改 `size(BOX*0.42)`、偏移 `−(d*0.22)`、`border_2`；计数盘改 `BOX*0.72`、偏移 `−((nd−d)/2 + d*0.22)`、字 10px（环色 `ring` 不变）。常数以 BOX 表达并注释来源 demo。
2. `sidebar_group_confirm_tail` 与 `sidebar_row_confirm` 的 `h_flex` 加 `.mr(px(-row_metrics::ROW_PAD))`（−8px），让确认对右缘与 ✕ 命中区右缘共线：✗ 落在 ✕ 原位，红 ✓ 向左延伸。

- Verify: `cargo build`（或 `cargo check -p essrj`）；运行后人工核对：tab 行图标右下圆点更大更贴角、描边环更明显；点 group ✕ 后 ✗ 不再左跳、红 ✓ 出在其左侧。

## Approval

2026-09-28：用户经 gate 批准上述修复，范围限 `src/ui/sidebar_tabs.rs` 两处（角标圆点常数 + 确认对右缘锚点），不含 ✕ 命中区尺寸/圆点配色/尾槽列宽的调整。交接 Direct 执行。
