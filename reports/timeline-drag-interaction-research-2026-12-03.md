# 时间线素材拖动交互研究：剪映 vs Arcline

**日期:** 2026-12-03（v2，含复测修正）
**Arcline 基线:** `458aed5`（feat/timeline-zoom-phase2b）
**剪映版本:** 剪映专业版 11.9.3.14945（`D:\Program Files\JianyingPro\JianyingPro.exe`）
**性质:** 仅行为研究与技术方案，未修改任何代码，未提交 Git。

> **v2 修正说明：** v1 草稿中「剪映拖动永远不新建轨道」的判断是**错误的**。复测（`jy2_*`、
> `jy_newtrack_*`、`jy_belowstack_*`、`jy_farup_*`、`x_above_*`、`z_below2_*`）证明：拖到轨道栈
> **之外**的空白处松手**会**新建一条轨道（上、下都会）。真正与剪映不同的是 Arcline 的**插入触发条件**，
> 不是"能不能建轨"这一概念本身。§3/§4/§5/§6/§7/§8 已按此重写。

---

## 0. 研究方法与边界

- 在剪映中新建独立草稿「12月3日」（**未触碰用户的「11月28日」工程**），导入 `assets/demo` 的
  `city_street.mp4` 与 `ocean_cliffs.mp4`，全部操作用 Win32 合成鼠标/键盘完成，整屏抓屏记录。
- 合成输入只作用于剪映主窗口（HWND 4590096）；模态框用 `PostMessage(WM_CLOSE)` 关闭。
- 每个拖动按 20–30 步匀速移动并在中途抓屏（每 `Steps/6` 步一张），因此能区分「拖动过程中的实时
  反馈」与「松手后的落点」。
- 除肉眼观察外，还对截图做了**像素级测量**（纵向/横向扫描）来确认轨道边界、间隙宽度、是否存在
  横向插入线、落点竖线的精确 x 位置。所有"轨道数变化"都用轨道头列的图标行数交叉验证。
- 截图存于 `reports/screenshots/capcut-drag/`（48 张，`jy_*` 为首轮，`jy2_*` 为本次复测）。

> 说明：抓屏是整屏 `CopyFromScreen`，因为剪映的拖动浮层（ghost）不在 `PrintWindow` 的绘制层里。

**实测到的剪映轨道几何（像素）:**

| 项 | 实测值 |
|---|---|
| 主轨道高度 | 76 px（y 786–861） |
| 其上的叠加视觉轨高度 | 54 px（y 730–783） |
| 轨间空隙 | **2–4 px**（y 784–785）——不是早期草稿写的 ~30 px |
| 拖动时轨道底色 | 42/47 → **55**（整体提亮，与 Arcline 的 `lane_bg_lifted` 一致） |

> 关键含义：剪映的轨间隙只有 2–4 px，和 Arcline 的 `LANE_GAP = 4.0` **几乎相同**。所以两边的差异
> 不在几何，而在"指针不明确落在某条轨道上时如何兜底"。

---

## 1. 剪映场景一：同一轨道内，B 向左拖过 A

**初始状态:** 主轨道依次为 `ocean_cliffs`（0–5.17s）与 `city_street`（5.17s 之后，画面右侧）。

| 阶段 | 观察 |
|---|---|
| 按下 | 被拖素材整体轻微抬起，原位置仍保留一个半透明占位 |
| 拖动中 | **浮动缩略图 ghost 始终跟随鼠标**，水平位置 = 鼠标位置减去按下点的抓取偏移（1:1 跟手，不吸附、不跳格）；垂直方向也跟随鼠标，不被拉回轨道中心 |
| 越过 A | A 不变形、不闪烁；ghost 直接压在 A 上显示，**不出现"轨道插入"提示**，不出现任何上下轨道候选 |
| 落点提示 | 落点由 **ghost 自身的位置**表达；在目标轨道带内另有一条 2–3 px 的细竖线标出落点时间（像素扫描确认只跨目标轨道带的高度），**没有任何横向的"轨道间隙插入线"** |
| 松手 | 不发生重叠：被拖素材落在落点，原占位者被**推到右侧第一个空位**（push/ripple），轨道数量不变 |
| 轨道数量 | 保持 1，**同轨拖动中从不新建轨道** |

截图：`jy_ovl_10.png`（拖动中，ghost 在 A 上方）、`jy_ovl_beforeup.png`（落点竖线）、
`jy_ovl_afterup.png`（松手后 B 在前、A 被推到右侧）、`jy_push_20/25/beforeup/afterup.png`
（反向：左侧素材向右拖入邻居区间，同样是推挤而不是报错）。

**结论（场景一）:** 同轨拖动是纯粹的「时间轴平移」，垂直方向不参与判定；冲突由**推挤**解决，
而不是报错，也不是新建轨道。

---

## 2. 剪映场景二：跨轨道拖动

### 2a. 从媒体面板拖到主轨道下方的空白区

- ghost 从素材面板出发，全程跟随鼠标（`jy_cross_12.png` 中 ghost 位于预览区下方 ~672,516）。
- 主轨道已有素材、拖到主轨道**下方**的空白处松手：**新开一条轨道**，且新轨道出现在**主轨道之上**
  （`jy_cross_20.png` 拖动中、`jy_cross_afterup.png` 松手后：ocean 在新轨、city 仍在主轨）。
  落点时间 = 鼠标所在时间。
- 复测（`jy2_panel_to_empty.png`）在空时间线上拖入：素材直接落到主轨，**不新建轨道**。
- 全程没有「插入线」提示，也没有"将创建轨道"的文案——新轨道是**落点结果**，不是拖动中的可选状态。

### 2b. 已有两条轨道时，从上层轨道拖到主轨道（时间位置已被占用）

- 拖动中 ghost 连续跟随鼠标，垂直方向**自由**；经过轨道分界时不"吸"到任何一条轨道。
- 上层轨道保持原样，主轨道上的占位素材也不变形；**两条轨道的底色同时被提亮**（42→55）。
- 落点竖线只在主轨道带内出现（`jy_conflict_beforeup.png`，x≈604–606，仅 y 786–861 一行可见）。
- 松手后：**不新建轨道**；上层轨道变空后**自动回收**；被拖素材落到主轨道，原占位者被推到右侧空位
  （`jy_conflict_afterup.png`：主轨道为 city_street + 右侧的 ocean）。
- 另一次落点更靠前的复测（`jy2_swap_drag/beforeup/afterup.png`，落点 ~0.4s，完全落在 city 的跨度内）
  结果不同但性质相同：**被拖的 ocean 占据主轨该时段，原主轨的 city 被移到上面那条轨**——相当于两条轨
  互换，**依然不新建轨道、不报错**。

> 由此可知剪映的冲突消解**不是单一规则**：落点在占位者之后 → 推挤（push）；落点落在占位者跨度内且
> 有一条相邻轨可用 → 换轨（swap）。两者都**不会**退化成"新建轨道"。本轮只记录该差异，不在 Arcline
> 复刻 push/swap（Engine 无 ripple/swap 命令）。

### 2c. 拖到两条轨道的间隙

- `jy_gap_12.png` / `jy_gap_beforeup.png`：ghost 在间隙附近仍然**自由跟随**；落点竖线只在**目标轨道
  带的高度内**出现（像素扫描：`jy_conflict_beforeup` 中 x≈604–606 只在 y=800 的轨道带内出现，
  上下方的 x≈702 是播放头，不是落点线）；松手后素材留在**离鼠标最近的那条轨道**，不新建轨道。

### 2d. 拖到轨道栈**之外**（上 / 下）——复测新增

| 实验 | 拖动 | 结果 |
|---|---|---|
| `x_above_*` | 媒体面板 → (1000, 690)，主轨道上方的空白区 | **新建一条轨**；轨道头 1 行 → 2 行（y 730–783 新增一条 54 px 轨，主轨仍在 y 786–861） |
| `jy_newtrack_*` | 主轨道素材 → 上方空白 | 同上：轨道头 1 行 → 2 行（像素确认 y 730–783 新增一条 54 px 轨） |
| `jy_belowstack_*` | 主轨道素材 → 下方空白 (300, 905)，指针在主轨**之下** | **只新建 1 条，且新轨出现在主轨之上**（轨道头 1 行 → 2 行；新轨在 y 730–783，主轨仍在 y 786–861 并保留 city，ocean 落到新轨） |
| `z_below2_*` | 已有两条轨（上叠视觉轨 + 主轨）时，把**主轨**素材拖到 y=950 | 轨道头 2 行 → **3 行**：原有上叠轨、**新插到主轨正上方的轨**（承接被拖的 city）、以及**变空但仍保留在最底部的主轨** |
| `jy_farup_*` | 拖到预览区里（y=560，远在轨道栈外） | 与拖到紧邻上方结果相同：只新建 1 条，**不会按拖远距离叠出多条** |
| `jy_aboveexisting_*` | 已有一条视觉轨时，拖到该轨**之上**的空白 | 不新建——那里已有视觉轨，素材落在它上面 |
| `y_join_*` / `w_conflict_*` | 上层轨 → 主轨 | 不新建轨道（见 2b） |

**规则（已用三组独立实验交叉验证）：**

- 指针在任意已有轨道带 / 轨间缝隙内 → **永不新建**。
- 指针**离开整条轨道栈**（无论在上方还是下方）→ **新建且只新建 1 条**。
- 新轨的位置**与指针在上还是在下无关**：视觉轨永远插在**主轨道正上方**（主轨道保持最底部），
  拖多远都不会叠加出第二条。

> 这一条很关键：剪映的"下方新建"并不产生一条主轨之下的视觉轨，而是把新轨插到主轨之上。
> 所以"上/下"在剪映里**不改变结果**，只是两种"离开轨道栈"的手势。

### 2e. 媒体面板素材直接拖到已有素材上

- 会弹出「替换」模态框（本次复测中把 ocean 拖到已被 city 占用的主轨上时复现：模态框标题
  「替换」，按钮为「替换片段 / 取消」），不是插入、不是新建轨道。这是剪映对"面板素材 → 时间线"
  的独立规则，与"时间线内拖动"不是同一套逻辑。

截图：`jy_cross_12/20/afterup.png`、`jy_move1_4/12/20/beforeup/afterup.png`、
`jy_cross2_beforeup/afterup.png`、`jy_conflict_20/beforeup/afterup.png`、
`jy_gap_12/beforeup/afterup.png`、`now3.png`（两轨初始状态）、
`jy2_panel_to_empty.png`、`jy2_one_clip_state.png`、
`jy2_above_stack_beforeup/afterup.png`（x_above）、
`jy_newtrack_beforeup/afterup.png`、`jy_belowstack_beforeup/afterup.png`、
`jy_farup_beforeup/afterup.png`、`jy_aboveexisting_beforeup/afterup.png`、`jy_twoclips_one_track.png`。

---

## 3. 剪映行为汇总（已修正）

1. 拖动中只有一种视觉状态：**ghost 跟手 + 一条竖直落点线**；轨道底色整体提亮，但**没有横向插入线**。
2. **垂直位置只决定"落在哪条已有轨道"**，按轨道中线分区判定；**2–4 px 的轨间缝隙归最近轨道**，
   不存在"缝隙 = 无轨道"的中间态。
3. **新建轨道只在指针离开整条轨道栈时才发生**：
   - 指针在任意一条轨道带上 → 落在该轨道，**永不新建**；
   - 指针在轨间缝隙 → 归最近轨道，**永不新建**；
   - 指针在轨道栈上方的空白 → **新建 1 条**；
   - 指针在轨道栈下方的空白 → **同样新建 1 条**；
   - **无论从上方还是下方离开，新轨都插在主轨道正上方**（主轨道保持最底部），拖得再远也**只新建 1 条**。
4. 同轨/跨轨的时间冲突由**推挤（push）或换轨（swap）**消解，不报错、不覆盖，也**不会退化成新建轨道**。
5. 轨道变空后**自动回收**（与 Arcline 现有 `with_reclaims` 一致）。
6. 没有"插入线"这一概念，也没有"类型不兼容 → 在 80 pt 半径内找最近合法间隙"这一层回退：
   类型不兼容的轨道在剪映里根本不允许素材落上去。

---

## 4. 剪映与 Arcline（`458aed5`）行为对照

| 观察点 | 剪映 | Arcline 当前实现 | 差异性质 |
|---|---|---|---|
| 拖动中跟手 | ghost 与鼠标 1:1，含抓取偏移 | `x = clip.start + delta_frames*zoom`，y 取**轨道中心**或**间隙中心** | 水平跟手、**垂直不跟手** |
| 垂直判定 | 轨道中线分区，2–4 px 缝隙归最近轨道 | `lane_at_y` 严格区间（`top<=y<bottom`），缝隙/轨道外 = `None` | Arcline 有"无轨道"状态 |
| 缝隙行为 | 归最近轨道，正常落位 | 进入"新建轨道插入"分支 | **这是"自动插入"的直接来源** |
| 同轨横向移动 | 纯平移，冲突靠推挤 | 同轨 + 类型兼容 → 不插入（有守卫）；但指针一旦离开该轨道的严格区间就进入插入搜索 | 守卫只覆盖"指针仍在本轨" |
| 目标时间被占用 | 推挤（push）或换轨（swap）占位者 | `lane_candidate_free` 失败 → 改为"找最近合法插入间隙" | **冲突被转化成建轨** |
| 类型不兼容 | 不允许落到该轨（轨道本身有类型） | 找最近的合法插入间隙（半径 80 pt） | Arcline 用建轨代替拒绝 |
| 新建轨道 | **只在指针离开轨道栈时**新建 1 条 | 在**任意缝隙/任意被占用轨道**上都会触发插入线 + 虚拟轨道 | **触发条件完全不同**（不是"能不能建"） |
| 插入提示 | 无 | 间隙中心 2 pt 横向线（`#C8CCD2`） | 视觉与语义都不同 |
| 落点提示 | 目标轨道带内的细竖线 + ghost 自身位置 | 竖直磁吸辅助线（仅磁吸时）+ 横向插入线 | 剪映的竖线是"落点"，Arcline 的竖线是"磁吸" |
| 轨道底色 | 拖动时整体提亮 | `lane_bg_lifted` 整体提亮 | **一致** |
| 空轨回收 | 自动 | 自动（`with_reclaims`） | 一致 |
| 跨轨拖动体感 | 自由、连续 | 被拉向轨道中心/间隙中心，且目标在多个候选间跳变 | **"被轨道吸住"** |

---

## 5. Arcline 问题根因（基于 `458aed5` 代码）

> 结论先行：**"插入 = 新建轨道"这个概念本身和剪映是一致的**（剪映也会在轨道栈外新建轨道）。
> 真正的问题是 **Arcline 的插入触发条件太宽**——它把"缝隙"和"被占用的轨道"都当成了插入信号，
> 并且用一个 80 pt 的搜索半径在两条缝隙之间来回跳。

### 根因 1：垂直命中用"严格区间 + 无轨道状态"，4 px 缝隙被当成新轨道信号

`crates/arc-app/src/timeline/mod.rs:294`

```rust
fn lane_at_y(rows: &[Rect], y: f32) -> Option<usize> {
    rows.iter().position(|row| y >= row.top() && y < row.bottom())
}
```

轨道之间是 `LANE_GAP = 4.0`（`model.rs:641`），与剪映实测的 2–4 px 同量级。鼠标只要落在这 4 pt 里，
`lane` 就是 `None`，`update_move_drag`（`mod.rs:2420`）随即把 `lane = None` 交给
`resolve_insertion_for`，后者把"指针到间隙中心的距离"当作插入评分——距离为 0，必然命中。
**于是"同轨水平移动时手指轻微上下抖动 4 pt"就会变成"新建轨道"**，这正是"右侧素材向左移动时
自动进入上下轨道插入"的直接机制。

剪映在同位置的处理是"归最近轨道"，根本不产生 `None`。

### 根因 2：插入搜索半径 80 pt ≈ 一条完整轨道高，目标可在两条缝隙间跳变

`mod.rs:2495`

```rust
let max_jump = model::LANE_GAP + max_lane_height(&self.model.tracks); // 4 + 76 = 80
```

视频轨高 76（`model.rs:49-55`）。相邻两条缝隙的中心相距 80 pt，因此**指针停在一条 76 pt 轨道的
正中时，上下两条缝隙都在 80 pt 半径内**。选中哪一条只由 `direction` 的符号决定（`mod.rs:2499`），
指针一抖就翻转。这是拖动时插入线来回跳、素材"被吸住"的第二个来源。

### 根因 3：把"目标时间被占用"错误地降级为"新建轨道"

`mod.rs:2472-2484`：指针在一条类型兼容的轨道上时，只有当 `lane_candidate_free` 为真才走普通移动；
否则继续往下找插入缝隙。

```rust
if fits && self.lane_candidate_free(drag, lane, pointer_dx, raw_delta) {
    return None;                       // 普通移动
}
// 否则：落到下面"找最近合法插入间隙"
```

而 `lane_candidate_free` 只接受**完全无冲突**的落点。于是"向左移动、目标位置被邻居占用"这一最常见的
操作，被系统解读为"这里放不下 → 给你开一条新轨"。剪映在同一情形下是**推挤或换轨**，从不建轨。

### 根因 4：预览矩形锚在轨道/间隙中心，而不是鼠标

`mod.rs:323-339`

```rust
let center_y = if let Some(insertion) = drag.insertion {
    gap_centre_y(lane_rows, insertion.view_gap.min(lane_rows.len()))
} else {
    lane_rows.get(position)?.center().y
};
```

ghost 的垂直位置被强制放到目标轨道中心（或虚拟轨道中心），**完全丢弃了鼠标在轨道内的相对位置**。
配合 `mod.rs:953` 的 `dx = delta_frames / fps * zoom`（取整后的帧偏移），ghost 在水平方向也会在
磁吸生效时落后于鼠标。两个方向叠加，就是"素材像被轨道吸住，无法自然跟随鼠标"。

### 根因 5：没有推挤/交换，冲突只能表现为"红框 + 禁止光标"

`resolve_lane_preview`（`mod.rs:2546-2557`）在 Engine 拒绝时直接

```rust
drag.valid = false;
drag.validation_error = Some(user_facing_move_error(&error));
```

Engine 本身不做 ripple（`check_moves` 拒绝重叠）。既然"放在已占用的位置"必然失败，代码只好用
"新建轨道"给出一个总能成功的出口——插入逻辑本质上是**为绕开冲突而设计的**，不是剪映那种自然交互。

### 根因 6：`target_track` 与 `insertion` 是两套坐标，状态在两者间来回切换

`mod.rs:2429-2441`：有插入时 `target_track = insertion.view_gap.min(len-1)`（缝隙索引截断成轨道索引），
无插入时 `target_track = lane`。两者语义不同却共用同一个字段，`move_covers_track`（`mod.rs:361`）、
音频控件隐藏、落点提交（`finish_move_drag` 的 `shift` 计算）都依赖它，导致拖动中"当前目标轨道"
在概念上不稳定。

---

## 6. 建议的拖动状态机

```
Idle
 └─(按下素材体/音频区)──> Pressed        // 记录 grab_offset = pointer - clip_rect.min，未产生任何预览
      ├─(位移 < 3 pt)──────────────> 松开 = 单击选择
      ├─(Esc)──────────────────────> Idle（无变化）
      └─(位移 ≥ 3 pt)──────────────> Dragging

Dragging
 每帧：
   1. hover = hover_band(pointer.y)
        // 轨道中线分区，2–4 pt 缝隙归最近轨道；只有离开整条轨道栈才是 Outside
   2. time  = 由 pointer.x 推出帧偏移，走现有 8 pt 磁吸（只影响 x）
   3. 目标 = 由 hover 直接决定（sticky：仅在越过中线时改变，无候选搜索、无半径）
   4. 落点判定：
        Outside(Above / Below)          → CreateTrack(主轨道正上方)  // 唯一会新建轨道的状态
        Inside(lane) 类型兼容 且时间空闲 → OrdinaryMove
        Inside(lane) 类型兼容 但时间被占用 → Occupied（红框 + 提示；本轮不推挤）
        Inside(lane) 类型不兼容        → Rejected（禁止光标 + 提示，不建轨）
   5. 没有 InsertGap 状态。新建轨道只由 Outside 触发，恒为 1 条。
```

关键点：

- **拖动中只有在指针离开轨道栈时才新建轨道**，且恒为 1 条——与剪映一致。
- **缝隙归最近轨道**，不再产生"无轨道"中间态，因此"同轨水平移动"永远不会误触发建轨。
- **垂直只决定轨道，不决定时间**；水平只决定时间。
- **目标轨道按中线判定并保持 sticky**，消除 4 pt 抖动导致的来回切换。
- ghost 位置 = `pointer - grab_offset`（垂直做一次软钳制：ghost 中心不超出目标轨道带 ±8 pt），
  水平不再用取整后的 `delta_frames` 反推，而是用 `pointer_dx` 直接画；磁吸只影响**落点竖线**。
- 落点提示改为**竖直落点线**（与剪映一致）；不再画横向插入线。

---

## 7. 目标轨道判定规则（可直接实现）

```
fn hover_band(rows, y) -> Target:
    if rows.is_empty(): return Outside(Below)      // 空时间线：落一条新轨
    if y <  rows[0].top()  - GAP/2: return Outside(Above)
    if y >= last.bottom()  + GAP/2: return Outside(Below)
    // 内部：按相邻两轨中线分区，缝隙归最近
    for i in 0..rows.len():
        lo = if i == 0 { -inf } else { (rows[i-1].bottom + rows[i].top) / 2 }
        hi = if i+1 == len { +inf } else { (rows[i].bottom + rows[i+1].top) / 2 }
        if y >= lo and y < hi: return Inside(i)
```

规则表：

| 指针位置 | 目标 | 是否新建轨道 |
|---|---|---|
| 轨道带内、类型兼容、时间空闲 | 该轨道普通移动 | 否 |
| 轨道带内、类型兼容、时间占用 | 该轨道普通移动 + 冲突提示 | 否 |
| 轨道带内、类型不兼容 | 拒绝（禁止光标 + 提示） | 否 |
| 轨间缝隙（2–4 pt） | **归最近轨道**，按上面三条处理 | 否 |
| 轨道栈上方空白 | 在**主轨道正上方**新建 1 条并落位 | **是（1 条）** |
| 轨道栈下方空白 | 同上（剪映实测：下方离开也插在主轨之上） | **是（1 条）** |
| 空时间线 | 落到主轨（已有主轨）；无主轨时新建 1 条 | 视情况 |

> 注意：`Outside` 的判定边界是"轨道栈外 `GAP/2`"，与剪映一致——离开栈边缘 2 pt 就算外面，
> 这样在轨道带内不可能误判成 Outside。

---

## 8. 修改方案与影响面

### 改动清单

| # | 位置 | 改动 |
|---|---|---|
| 1 | `mod.rs:294 lane_at_y` | 改为中线分区的 `lane_band_at_y`，返回 `Target { Inside(i) \| Outside(Above) \| Outside(Below) }`；缝隙归最近轨道 |
| 2 | `mod.rs:2452 resolve_insertion_for` | **删除 80 pt 半径搜索与 `legal_insertion` 的缝隙枚举**；插入只在 `Outside` 时产生，`view_gap` 只取 `main_index`（视觉素材）或 `main_index + 1`（音频素材）——即"紧邻主轨"的那一条 |
| 3 | `mod.rs:2420-2441 update_move_drag` | 目标轨道 = `lane_band_at_y`（sticky）；`insertion` 与 `target_track` 分离为独立状态 |
| 4 | `mod.rs:323 preview_target_rect` | ghost 改为 `pointer - grab_offset` 锚定；仅 Outside 时用相邻外侧轨道中心 |
| 5 | `MoveDrag`（`mod.rs:191`） | 新增 `grab_offset: Vec2`、`hover: Target`、`state: DragTarget`（Move/Occupied/Rejected/CreateAbove/CreateBelow） |
| 6 | `mod.rs:940 draw_drag_overlay` | 水平用 `pointer_dx` 直接绘制；画竖直落点线（仅在目标轨道带内，与剪映一致）；不再画横向插入线 |
| 7 | `mod.rs:2920-2953 lanes` | 保留整体提亮（与剪映一致）；删除横向插入线绘制 |
| 8 | `mod.rs:2638 finish_move_drag` | Outside → `insert_track_and_move`（视觉素材 `core_index = main` 的 core 序号，音频素材 `= main + 1`）；其余走 `apply_moves` |

### 不动的部分

- Engine：`check_moves` / `dry_run` / `insert_track_and_move` / `with_reclaims` 全部保留。
- 时间磁吸：8 pt 半径、`SNAP_GUIDE`、候选缓存逻辑不变（只影响 x）。
- 撤销重做、稳定 ID、保存重开、空轨回收、视频/图片统一视觉轨、主轨唯一、视觉轨在上/音频轨在下。
- 不引入推挤/ripple（Engine 无此命令，属于后续独立阶段）。

### 需要同步调整的测试

- `same_lane_horizontal_drag_never_inserts`（仍成立，且守卫条件可以简化）
- `occupied_lane_offers_an_insertion_instead_of_a_conflict` → 语义反转，改为
  `occupied_lane_reports_a_conflict_and_never_inserts`
- `incompatible_lane_offers_an_insertion_not_a_refusal` → 改为 `incompatible_lane_refuses`
- `near_boundary_pointer_still_finds_an_insertion` → 改为"边界外 2 pt 归属 Outside，边界内归最近轨道"
- `dropping_between_lanes_creates_a_track_and_moves_the_clip` 等 4 个缝隙插入测试 →
  改为"缝隙归最近轨道、不建轨"
- **新增**：`dropping_above_the_stack_creates_one_track_above_main`、
  `dropping_below_the_stack_also_creates_the_track_above_main`（对应剪映实测）、
  `dragging_far_outside_the_stack_still_creates_only_one_track`
- `insertion_line_is_neutral_and_stays_out_of_the_control_column` → 删除（不再有横向插入线）
- `lane_backgrounds_lift_during_a_move_and_revert`（保留，与剪映一致）
- `drag_preview_is_drawn_full_size_on_the_target_lane` → 需按 pointer-anchored 重写

### 风险

- "缝隙归最近轨道"后，原先靠"拖到缝隙建轨"的用户手势会失效；改为"拖出轨道栈"建轨。这更接近剪映，
  但需要确认是否接受。
- ghost 改为 pointer-anchored 后，靠近轨道上下边缘时 ghost 会压到相邻轨道上；建议做 ±8 pt 软钳制。
- 冲突仍只提示，不推挤/换轨（Engine 无 ripple/swap）。与剪映相比少一个动作，但至少不会"变成建轨"。

---

## 9. 待人工确认的问题

1. **是否接受"新建轨道只在指针离开轨道栈时发生（无论上/下，都只建 1 条、插在主轨之上）"**？
   ——这是与剪映实测一致的规则，但会改变 Phase 4F 验收里"拖到缝隙自动找位置"的行为。
2. **"目标位置被占用"时的期望**：
   - A. 保持冲突提示、不建轨（本轮最小改动，与剪映的"不建轨"一致，但比剪映少了 push/swap）；
   - B. 后续单独做一个推挤/换轨（ripple/push/swap）阶段，需要 Engine 新命令。
3. **类型不兼容的轨道**：直接拒绝（禁止光标），还是保留某种"拖出轨道栈可建轨"的出口？
4. ghost 的垂直跟随：完全跟手（剪映），还是跟手 + ±8 pt 软钳制（推荐）？
