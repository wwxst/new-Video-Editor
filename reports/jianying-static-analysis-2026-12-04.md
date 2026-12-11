# 剪映专业版静态文件分析 + Arcline 时间线修复建议

日期：2026-12-04
范围：只读本机安装文件与工程数据；未运行剪映、未模拟鼠标、未修改剪映文件/工程、未修改 Arcline 产品代码、未提交 Git。
方法：二进制字符串/符号表检索、资源路径表、明文 QML 语料抽取、工程 JSON 解析。**未反编译受保护代码，未绕过程序保护。**

---

## 0. 结论摘要

1. **版本不符（事实）**：本机没有 11.8.0.14778。实际安装的是 **11.9.3.14945**（`Configure.ini` 的 `current_version`，当前生效）与 **11.4.1.14443**（旧版本目录）。下文结论只对这两个版本负责；对 11.8.0.14778 无法发言。
2. **机制一（插入线）**：剪映确实有一套独立的「拖拽高亮提示」子系统，含 canvas 层的线、track 层的轨道高亮、segment 层的片段高亮，入口函数 `MainTimeLineHighlightTips::highlightAllAvailableTrack`。但**其 QML 主体是编译后的字节码，源码不可得**，因此位置计算与消失条件只能给到「存在哪些控制量」，给不到公式。
3. **机制二（新建轨道）**：有明确证据表明剪映把「新建轨道」拆成两段——UI 侧 `doTrackModePlacement`（含 `mouse in hot area uppper/lower`、`cannot place on upper track, create new track`）与引擎侧 `add_empty_track_if_needed(..., vector<LVVETrackType>)` / `[patch] insert to new track {}`。轨道类型的合法集合由 `LVVETrackTypesAboveMain` / `UnderMain` / `AboveMainVideo` 三个全局表约束。**阈值与精确判定顺序不可得**。
4. **工程数据不可读（事实）**：`draft_content.json` 是 base64 包裹的高熵密文（13,291 字节，熵 7.983 bit/byte，无任何 JSON 片段）。轨道结构、轨道 ID、排序、素材归属**无法从磁盘取得**。明文的 `Timelines/project.json` 只有时间线元信息，没有轨道。
5. **Arcline 两个问题的直接原因（事实，均可指到行）**：
   - 插入线消失 = 本轮按「优先级 6」**主动删除**（`draw.rs` 删 6 行常量，`mod.rs` 删绘制块），不是回归。但**删除后没有任何替代反馈**：`drag.new_track` 在整条绘制路径上从未被读取。
   - 新轨道「建不出来」= 建轨手势被收窄为**只有 `HoverLane::Outside`**，而 `Outside` 的判定绑定在「整个轨道栈的上下边界」上；默认演示工程的轨道栈比视口高（428 pt 内容 > 约 345 pt 视口），于是「下方离开栈」在滚动为 0 时位于视口之外，「上方离开栈」在滚动后位于视口之外。手势实际只剩两条极窄的命中带。

---

## 1. 检查范围与版本事实

### 1.1 安装位置（事实）

| 项 | 值 | 证据 |
|---|---|---|
| 安装根目录 | `D:\Program Files\JianyingPro` | 目录存在 |
| 启动器 | `JianyingPro.exe` 1,604,632 B | 文件 |
| 当前版本 | **11.9.3.14945** | `Configure.ini` → `current_version=11.9.3.14945` |
| 版本清单 | `JianyingProPacket.xml` → `full_appver=11.9.3.14945` | 文件 |
| 旧版本 | `11.4.1.14443`（独立目录，完整一套 DLL） | 目录 |
| **11.8.0.14778** | **不存在** | 目录遍历 + 卸载注册表均无 |
| PDB | **0 个** | `find -iname "*.pdb"` 计数 0 |

> 版本资源 `FileVersion=11.9.3.14945`，`ProductVersion=11.9.3.13e1cd52`。

### 1.2 主要二进制（事实）

| 文件 | 大小 | 与本题相关的角色 |
|---|---|---|
| `VECreator.dll` | 301,360,408 B | 时间线 UI 与交互（Qt/QML 宿主） |
| `videoeditor.dll` | 76,225,816 B | 引擎/草稿层（`lvve` 命名空间、`DraftUpdate`、`DraftQuery`） |
| `cccreator.dll` | 159,375,640 B | `ccmodel` 层（`insertTrackClip`） |
| `FusionUI.dll` | 2,407,448 B | 主题色（`LVColor::Track_*`） |

两版本交叉验证（11.4.1.14443 / 11.9.3.14945）——以下符号**两版都存在**，说明这两套机制不是 11.9 新增：

```
MainTimeLineHighlightTipsLine            1 / 1
highlightAllAvailableTrack               1 / 1
doTrackModePlacement                     1 / 2
cannot place on upper track, create new track   1 / 1
createFakeTrackOnEmptyTimeline           1 / 1
kUpperReservedArea                       2 / 2
kLowerReservedArea                       2 / 2
kTrackMouseCheckRatio                    2 / 2
```

---

## 2. 机制一：轨道插入线（拖拽时的位置提示）

### 2.1 文件证据（事实）

**A. 专属子系统，含三个层级组件**

`VECreator.dll` 0x0C0762 段内连续出现：

```
qrc:/TimeLine/canvas/MainTimeLineHighlightTipsLine.qml
qrc:/TimeLine/track/MainTimeLineHighlightTipsTrack.qml
qrc:/TimeLine/segment/MainTimeLineHighlightTipsSegment.qml
qrc:/TimeLine/segment/MainTimeLineHighlightTipsReplaceSegment.qml
qrc:/TimeLine/segment/MainTimeLineHighlightTipsMatchBeats.qml
MainTimeLineHighlightTips::highlightAllAvailableTrack
C:\85860\VideoFusion-win\BizScene\EditorScene\TimeLine\utils\main_timeline_highlight_tips.cpp
```

可确认：
- 「线」是 canvas 层的独立 QML 组件（`MainTimeLineHighlightTipsLine.qml`），与 track 高亮、segment 高亮分离；
- 统一入口是 `highlightAllAvailableTrack`，源码文件为 `main_timeline_highlight_tips.cpp`；
- 通过 boost.DI 以单例注入（`runtime::scope<class MainTimeLineHighlightTips,...>::create`）。

**B. 控制「线」的几何常量（事实）**

`VECConstKeys` 的 QML 属性表（0x0ADA09 段，按注册顺序连续排列）：

```
kTextXOffset
kTrackGap                 ← 轨道间距
kSegmentVerticalGap       ← 片段垂直间距
kUpperReservedArea        ← 上方保留区
kLowerReservedArea        ← 下方保留区
kAdsorbLineHeight         ← 吸附线高度
kWaveHeight
kTrackHeight
kTrackHeightColor
kMainTrackHeight
kMainFrameWidth / kMainFrameHeight
kSecondaryTrackHeight
kSubFrameWidth / kSubFrameHeight
kAudioTrackHeight
kTrackMouseCheckRatio     ← 鼠标命中比例
kEmptyTrackCount
kSegmentAdsorbedDistance  ← 吸附距离
```

每个常量都有对应的 `...Changed` 通知信号，说明它们是运行时可调的属性，不是硬编码魔数。

**C. 音频吸附轨是另一种「线」**

```
qrc:/TimeLine/track/MainTimeLineTrackAudioAdsorb.qml
MainTimeLineCanvasModelImpl::updateAdsorbBottom
(%s:%d,%s) create adsorb track failed
temp_adsorb_track
```

音频吸附用的是**临时轨道 + 专门 QML**，不是同一条插入线。

### 2.2 能确定的事实

1. 拖拽时的位置提示由 `MainTimeLineHighlightTips` 统一驱动，分为「线 / 轨道 / 片段」三种视觉，分别由独立 QML 组件承载。
2. 位置与尺寸不是写死在 QML 里的常量，而是读 `VECConstKeys` 的一组运行时属性（`kTrackGap`、`kSegmentVerticalGap`、`kUpperReservedArea`、`kLowerReservedArea`、`kAdsorbLineHeight`、`kTrackMouseCheckRatio`、`kTrackHeight` 系列）。
3. 命中判定使用比例而非固定像素（`kTrackMouseCheckRatio`）。
4. 音频吸附轨走另一条路径（`MainTimeLineTrackAudioAdsorb.qml` + `temp_adsorb_track`），与素材插入线不共用实现。

### 2.3 不能确定的（明确说明）

**QML 主体源码不可得。** 实际情况：

- 从 `VECreator.dll` 中抽取出 **3,126 段明文 QML**（共 207,269 行），覆盖 133 个 `qrc:/TimeLine/...` 资源路径；
- 但 `MainTimeLineTrackBase.qml`、`MainTimeLineHighlightTipsLine.qml`、`MainTimeLineHighlightTipsTrack.qml` 这些**关键单元只以「名字」存在**：
  - 资源表里（0x0963DAD0、0x097E3843 的 UTF-16 单元表）；
  - 元对象里（0x0BFFB824 等处的 `MainTimeLineTrackBase` + `viewModel` 属性表）；
  - **没有对应的明文 QML 正文**。
- 二进制中有 **2,183 个 `qv4cdata` 块**（Qt QML 编译字节码）。关键组件的正文就在这些块里。
- 无 PDB，无调试符号表。

因此：**「线在什么条件下出现、坐标如何计算、什么时候消失」的精确规则，无法从静态文件得出。** 只有符号名、日志文案、常量名与调用关系可证。要拿到精确规则，只能反编译字节码——超出本次约束。

### 2.4 已排除的假线索（重要）

工程目录下的 `common_attachment/attachment_pc_timeline.json` 内容为：

```json
{"reference_lines_config":{"horizontal_lines":[],"is_lock":false,"is_visible":false,"vertical_lines":[]},
 "safe_area_type":0}
```

这是**用户手动添加的画布/标尺参考线**（配合「添加水平参考线 / 添加垂直参考线 / 锁定参考线」菜单，见 `zh-Hans.po`），**不是拖拽时的轨道插入线**。两个草稿里它都是空的，与本问题无关。

同理，`zh-Hans.po` 中「插入时间线」「插入中」「向右插入一列」等词条属于文本剪辑/图表功能，也不是插入线。

---

## 3. 机制二：新建轨道的触发与位置

### 3.1 文件证据（事实）

**A. UI 侧：轨道模式放置（`VECreator.dll` 0x0C067 段）**

```
MainTimeLineCanvasUtilsModelImpl::doTrackModePlacement
(%s:%d,%s) track mode placement above main: %s, place track index: %d
(%s:%d,%s) ref target track is null
(%s:%d,%s) mouse in hot area uppper          ← 原文如此（uppper）
(%s:%d,%s) mouse in hot area lower
(%s:%d,%s) check can place on main track: %s.
(%s:%d,%s) can place on ref track
(%s:%d,%s) cannot place on ref track, try upper track
(%s:%d,%s) place on upper/lower track
(%s:%d,%s) cannot place on upper track, create new track
(%s:%d,%s) find ref track finished, create new track to place: %s
(%s:%d,%s) handle drag on reference track
(%s:%d,%s) handle drag on main track
(%s:%d,%s) do drag above dragging segment
(%s:%d,%s) do drag under dragging segment
```

**B. UI 侧：普通模式放置（同段）**

```
MainTimeLineCanvasUtilsModelImpl::dragSegmentDropOnNormal
(%s:%d,%s) drag segment on normal
(%s:%d,%s) handle above drag track
(%s:%d,%s) handle below drag track
(%s:%d,%s) Tracks Type Order Chaos
(%s:%d,%s) handle above non type track
(%s:%d,%s) handle below non type track
(%s:%d,%s) cannot new video track, new video track count: %d
MainTimeLineCanvasUtilsModelImpl::addSegments
(%s:%d,%s) add segment, start time: %ld, track index: %d, new track: %s, track type: %d
```

**C. UI 侧：空时间线的假轨道**

```
MainTimeLineCanvasModelImpl::createFakeTrackOnEmptyTimeline
(%s:%d,%s) load main track view failed
(%s:%d,%s) main track view model invalid
temp_main_track
```

**D. 引擎侧（`videoeditor.dll`）**

```
?add_empty_track_if_needed@DraftUpdate@lvve@@SA...
    (shared_ptr<VDraft>, SegTrackInfo const&, vector<LVVETrackType> const&)
?find_target_track_index@DraftQuery@lvve@@SA...
?FindTargetTrackIndexWithNewTimeRange@DraftQuery@lvve@@SA...
?find_target_index_to_insert@DraftQuery@lvve@@SA...
LVVETrackTypesAboveMain
LVVETrackTypesAboveMainVideo
LVVETrackTypesAboveMainEffect
LVVETrackTypesUnderMain
LVVETrackTypesAll
?convert_metatype_to_tracktype@DraftQuery@lvve@@SA...
```

补丁处理器日志（`videoeditor.dll` 0x035B6 段）：

```
[patch] insert to main track
[patch] insert to new track {} for new segment
[patch] move target track unavailable, insert target track at global index: {}, conflict: {}
[patch] move segment via multiTrackModeMoveSegments, segment_id: {}, src_idx: {}, dst_idx: {},
        need_insert: {}, main_target_idx: {}
target track is not the main track
explicit track type or time conflict
missing explicit track cannot be created with the requested type
```

**E. 轨道类型的枚举（`videoeditor.dll` 0x033EB7 段）**

```
Meta_video / Meta_photo / Meta_textnormal / Meta_subtitle / Meta_lyrics / Meta_sticker / Meta_texttemplate
can't find track_type = {} to cstring
can't find type_cstr = {} to tracktype
```

轨道类型的字符串转换与素材元类型分离：`convert_metatype_to_tracktype` 把素材类型映射到轨道类型，再由 `LVVETrackTypes*` 三个集合决定「主轨之上 / 之下 / 视频之上」哪些轨道类型合法。

### 3.2 能确定的事实

1. **「是否新建轨道」由 UI 侧显式判定**，不是引擎隐式兜底：`doTrackModePlacement` 与 `dragSegmentDropOnNormal` 里有成对的分支——`can place on ref track` → `cannot place on ref track, try upper track` → `cannot place on upper track, create new track`。即判定顺序是：参考轨 → 上方轨 → 新建轨。
2. **存在「上方/下方热区」**：`mouse in hot area uppper` / `mouse in hot area lower`，并有 `kUpperReservedArea` / `kLowerReservedArea` 两个保留区常量。这是「鼠标进入画布上下预留区 → 视为离开轨道栈」的直接证据。
3. **新建轨道是受数量上限约束的**：`cannot new video track, new video track count: %d`。
4. **插入位置是显式索引**：`add segment, start time: %ld, track index: %d, new track: %s, track type: %d`；引擎侧 `insert target track at global index: {}`。
5. **轨道类型由合法集合约束**：`LVVETrackTypesAboveMain` / `AboveMainVideo` / `UnderMain`；主轨之上放什么、之下放什么，是表驱动而非 if-else 写死。
6. **空时间线有「假主轨」**：`createFakeTrackOnEmptyTimeline` + `temp_main_track`，说明「新建轨道」必须挂在一个主轨上下文里。
7. **删除/移动后轨道可被回收**：`track empty`、`[patch] insert to new track` 与 `multiMoveCloseGapSegments` 并存，说明「空轨回收」与「新建轨」是两套独立逻辑。

### 3.3 推测（明确标注为推测）

- 热区高度很可能等于 `kUpperReservedArea` / `kLowerReservedArea` 的值；`kTrackMouseCheckRatio` 可能用于「指针落在轨道上下边缘多少比例内算该轨」。**数值无法取得**（在 `VECConstKeys` 的运行时属性里，默认值编译进字节码）。
- 「只在主轨之上新建一条」很可能由 `LVVETrackTypesAboveMain` 的顺序决定插入点；`AboveMainVideo` 是其中的视频子集。
- `doTrackModePlacement` 与 `dragSegmentDropOnNormal` 是两条并行路径（轨道模式 vs 普通模式），普通模式用「上/下轨」而非「热区」。

---

## 4. 工程数据（轨道结构 / ID / 排序 / 归属）

### 4.1 事实：草稿内容是密文

`D:\Program Files\JianyingPro Drafts\11月28日\draft_content.json`：

- 文件 17,724 字节，字符集仅 `A–Z a–z 0–9 + / =` → base64；
- 解码后 **13,291 字节**，熵 **7.983 bit/byte**，256 种字节值全部出现；
- 无 `{`、`"`、`:` 等 JSON 特征，非 gzip、非 zlib；
- 同目录 `.backup/*.save.bak` / `*.load.bak` / `*.close.bak` 同为同构密文。

结论：**轨道数组、轨道 ID、track_index、素材归属全部不可读。** 这是产品设计（草稿加密），不是本次分析遗漏。

### 4.2 事实：可读的明文里没有轨道

| 文件 | 内容 | 是否有轨道 |
|---|---|---|
| `Timelines/project.json` | 479 B：`main_timeline_id`、`timelines[].id/name`、`config` | **否**，只有时间线级元信息 |
| `timeline_layout.json` | 206 B：`activeTimeline`、`dockItems` | 否 |
| `draft_virtual_store.json` | 489 B：素材桶 | 否 |
| `common_attachment/attachment_pc_timeline.json` | 参考线配置 | 否（且是画布参考线） |
| `12月3日/key_value.json` | 4 个 segment 的素材元数据（`materialId/materialName/segmentId/...`） | **否**，30 个字段里没有 track/lane/index/order |
| `agent_adoption_ledger.db` | SQLite，8 张表（`tool_call_results`、`adoption_records` 等） | 否，是 Agent 采纳账本 |
| `draft_settings` / `draft.extra` | 编辑时长、开关 | 否 |

`Timelines/project.json`（11月28日）全文：

```json
{"config":{"color_space":-1,"hdr_vivid":false,"mixed_track_mode_on":false,
 "render_index_track_mode_on":false,"use_float_render":false},
 "create_time":1795798839455571,
 "id":"E9948493-8ABC-4dd5-9B44-24BC15567BB3",
 "main_timeline_id":"92C7BD96-DAF8-4dd2-945F-1E4B9EAD94B3",
 "timelines":[{"create_time":1795798839455571,"id":"92C7BD96-DAF8-4dd2-945F-1E4B9EAD94B3",
   "is_marked_delete":false,"name":"时间线01","update_time":1795798839455571}],
 "update_time":1795798839455571,"version":0}
```

### 4.3 结论

**「工程中的轨道结构、轨道 ID、排序和素材归属」无法从本地文件取得。** 唯一可读的是时间线 ID 与素材元数据，两者之间没有可解析的关联。本报告不对剪映的工程内轨道模型做任何断言。

---

## 5. Arcline 现状对照：两个问题为什么发生

### 5.1 插入线为什么消失（事实）

本轮改动（工作区，未提交）直接删除：

`crates/arc-app/src/timeline/draw.rs`（diff，-6 行）：

```diff
-/// Neutral white-grey horizontal line marking a proposed new lane between two lanes.
-pub const INSERTION_LINE: Color32 = Color32::from_rgb(0xc8, 0xcc, 0xd2);
-/// Insertion line thickness in points (the spec asks for about 2 px).
-pub const INSERTION_LINE_W: f32 = 2.0;
```

`crates/arc-app/src/timeline/mod.rs` 中 `lanes()` 里的绘制块被删（旧版 458aed5 第 2944–2956 行，条件为 `self.move_drag.as_ref().and_then(|drag| drag.insertion)`）。

这是**按「优先级 6：去掉横向插入线」主动删除**，不是回归。

但删除留下了一个缺口：

```
$ grep -n "new_track" crates/arc-app/src/timeline/mod.rs
```

命中的全部是**状态写入与提交**（2407 / 2428 / 2452 / 2454 / 2457 / 2460 / 2471 / 2491 / 2516 / 2526 / 2758 / 2770 / 2773）与测试。`draw_drag_overlay`（954 行起）与 `lanes`（3013 行起）**从不读取 `drag.new_track`**。

也就是说：旧版那条线是「将要新建轨道」的唯一视觉信号；删掉之后没有等价替代（没有占位轨、没有轨道边界高亮、`target_positions` 甚至从未被读取）。

另外，`MoveDrag::target_positions` 是**只写字段**（全工作区无读取点），进一步说明「目标轨/新轨」的视觉反馈层是缺失的。

### 5.2 新轨道为什么「建不出来」（事实 + 三个具体原因）

先看现在的判定链：

```rust
// mod.rs:326
fn lane_band_at_y(rows: &[Rect], y: f32) -> HoverLane {
    let Some(first) = rows.first() else { return HoverLane::Outside; };
    let last = rows.last().unwrap_or(first);
    let edge = model::LANE_GAP * 0.5;                       // 4.0 * 0.5 = 2.0
    if y < first.top() - edge || y >= last.bottom() + edge {
        return HoverLane::Outside;
    }
    ...
}
```

```rust
// mod.rs:2418 update_move_drag
let hover = lane_band_at_y(&rows, pointer.y);
match hover {
    HoverLane::Outside => {
        drag.new_track = self.new_track_for(...);            // 唯一建轨入口
        ...
    }
    HoverLane::Inside(lane) => {
        drag.new_track = None;                               // 永不建轨
        ...
    }
}
```

**原因 1：`Outside` 绑定在「整条轨道栈」上，而栈比视口高。**

`lane_rows`（2995 行）从 `body.top() - scroll.y` 开始按 `track.height() + LANE_GAP` 累加。默认演示工程 `TimelineModel::mock()` 是 8 条轨：

| 轨 | 类型 | 高 |
|---|---|---|
| 0 Text | 文本 | 24 |
| 1 Effects | 效果 | 24 |
| 2 Stickers | 贴纸 | 24 |
| 3 Images | 图片 | 76 |
| 4 B-roll | 视频 | 76 |
| 5 Main video | 视频（main） | 76 |
| 6 Music | 音频 | 50 |
| 7 Narration | 音频 | 50 |

合计 `400 + 7×4 = 428 pt`。截图中的时间线卡片正文约 345 pt，`max_scroll().y > 0`。

于是：
- `scroll.y == 0` 时，`last`（Narration）的底边在视口**下方**，`y >= last.bottom() + 2` 在窗口内**不可达**；
- `scroll.y > 0` 时，`first`（Text）的顶边在视口**上方**，`y < first.top() - 2` 同样不可达；
- 视口内所有 y 都落在 `[first.top()-2, last.bottom()+2)` 内 → 全部 `Inside`。

**结果：滚动到底部后，唯一可用的「下方建轨」只剩水平滚动条那条 9 pt 窄带（`SCROLLBAR_W = 9.0`）再减 2 pt ≈ 7 pt；「上方建轨」必须把指针拖进标尺区。**

**原因 2：即使命中 `Outside`，新轨也不在指针处。**

```rust
// mod.rs:2471
fn new_track_for(&self, kind) -> Option<NewTrack> {
    let main_index = self.model.tracks.iter().position(|t| t.main);
    let gap = match (kind, main_index) {
        (Audio, Some(main)) => main + 1,      // 主轨之下
        (_, Some(main)) => main,              // 主轨之上
        ...
    };
    legal_insertion(&self.model.tracks, kind, gap)
}
```

视觉素材恒定落在 `main_index`（示例中为 5，即 B-roll 与 Main 之间），音频恒定落在 `main + 1`（Main 与 Music 之间）。指针在栈顶上方 200 pt 也好、在栈底下方也好，新轨都出现在同一处。

叠加上「无视觉反馈」，用户看到的是：素材消失、轨道数 +1 但位置不在预期、且没有任何过程提示 → 判定为「没建出来」。

**原因 3：`legal_insertion` 的类型约束会把部分拖拽直接判非法。**

```rust
// mod.rs:272
fn legal_insertion(tracks, kind, gap) -> Option<NewTrack> {
    if !matches!(kind, Video | Image | Audio) { return None; }   // 文本/效果/贴纸永不建轨
    ...
    if kind.is_visual() && gap > main_index { return None; }
    if !kind.is_visual() && gap <= main_index { return None; }
}
```

`new_track_for` 只对 Video / Image / Audio 返回 `Some`。文本、效果、贴纸拖出栈外时 `new_track = None` → `resolve_new_track_preview` 直接置 `valid = false` 并报「无法在此处新建轨道」。这与旧版一致（旧版 `legal_insertion` 同样拒绝），不是本轮新增，但它让「建不出轨」的观感覆盖面更大。

### 5.3 其他发现（不在本次修复范围，供确认）

1. **视图顺序与合成顺序相反**。`TimelineModel::from_project`（`model.rs:407`）按 `sequence.tracks` 原序填充视图；`lane_rows` 把 `tracks[0]` 放在最上方；而 `arc_render::plan::plan_at`（`plan.rs:130/134`）按 `seq.tracks` 原序逐层合成，注释写明「bottom to top」（`model.rs:99`：higher index composites on top）。即：**界面最上方的轨，在合成时是最底层。** 这与 `mock()` 的排布（文本在顶、主轨在中下、音频在底）放在一起时，主轨会压住文本轨。
   这是既有实现，不是本轮引入；但它会影响「新建轨到底插在主轨之上还是之下」的语义，建议单独确认。

2. **`Command::TrackAdd.index` 的语义是「0 = 底部」**（`command.rs:92`），而视图 gap 是「0 = 顶部」。`legal_insertion` 用「gap 之上的核心轨数量」换算 `core_index`，在视图与核心同序时成立；一旦将来引入视图倒序，这个换算会静默错位。

3. **`target_positions` 只写不读**（全工作区无读取点）。

---

## 6. 最小修复方案（只给方案，未改代码）

目标：恢复「可见、可达、可预期」的建轨体验，同时保留已确认的行为（间隙归最近轨、Push 不覆盖、一次只建一条）。

### 6.1 给「将要新建的轨」一个可见占位（替代被删的横线）

在 `lanes()` 末尾、`snap_guide` 之前，按 `drag.new_track` 画一条**占位轨**：

- 位置：`new_track.view_slot` 对应的插缝（`view_slot == rows.len()` 时取最后一条轨的底边）；
- 尺寸：整宽 × 目标类型的高度（`TrackKind::lane_height()`，视频 76 / 音频 50）；
- 画法：`lane_bg_lifted` 底色 + 1 pt 虚线描边 + 极淡填充（沿用 Arcline 现有配色，不引入蓝色强调色）；
- 只在 `drag.new_track.is_some() && drag.valid` 时出现。

这样既满足「不要横向插入线」，又恢复了「线」原本承担的信息（落点在哪、是什么类型）。改动量：`lanes()` 内约 20 行，`draw.rs` 加一个虚线框辅助函数。

### 6.2 让「离开轨道栈」的命中带与视口对齐（关键）

把 `lane_band_at_y` 的边界从「整条轨道栈」改为「**可见范围内的轨道栈 + 上下保留热区**」：

```text
Outside(Above) 当  y <  body.top() + UPPER_HOT_AREA  且 y >= body.top()
Outside(Below) 当  y >= body.bottom() - LOWER_HOT_AREA
否则按现有中线分带判定 Inside
```

- `UPPER_HOT_AREA` / `LOWER_HOT_AREA` 取 12–16 pt（`RULER_H` 为 22，`LANE_GAP` 为 4，取 12 不会误伤首末轨的可点击区域）；
- 语义与剪映的 `kUpperReservedArea` / `kLowerReservedArea` 与 `mouse in hot area uppper/lower` 一致，是**证据支持的做法**；
- 这样无论轨道栈是否溢出、是否滚动，上下各留一条固定命中带，建轨手势恒定可达。

实现上只需给 `lane_band_at_y` 多传一个 `body: Rect`（或先判热区再调用），其余规则不动。

### 6.3 建轨位置保持「主轨之上 / 主轨之下」，但由占位轨表达

不改 `new_track_for` 的规则（与实测「始终紧贴主轨」一致），只靠 6.1 的占位轨让位置可读。**不要**改成「在指针处插轨」——那会与已确认的实测行为冲突。

### 6.4 收尾

- 删除只写不读的 `MoveDrag::target_positions`（或让占位轨用它）；
- 新增 3 个回归测试：
  1. 内容溢出时，指针在 `body.bottom() - 8` 处 → `Outside`，释放后轨道数 +1；
  2. 指针在 `body.top() + 8` 处（首轨之上）→ `Outside`；
  3. `drag.new_track.is_some()` 时，`lanes()` 的绘制指令里出现占位轨矩形（可用现有 `shape` 捕获方式断言）。

### 6.5 不在本次范围

- 视图/核心顺序不一致（5.3-1）：需要单独确认「主轨是否应该在最底层合成」，改动会波及渲染、导出与既有测试，不宜混入本次。
- 文本/效果/贴纸的建轨：需要先定义这三类在核心模型里的轨道表示（目前 `to_project` 直接跳过），不是最小改动。

---

## 7. 验证方式（建议，未执行）

1. `cargo test -p arc-app` 全绿，重点看 `leaving_the_stack_above_creates_one_visual_lane_above_main`、`dragging_far_outside_the_stack_creates_only_one_lane`。
2. Release 启动后手工验证三种手势：栈顶上方 8 pt、栈底下方 8 pt、滚动到底部后的栈底下方 8 pt —— 都应出现占位轨并只建一条。
3. 同轨/跨轨冲突仍为 Push，撤销一次即整体回退（现有测试 `final_overlap_is_resolved_by_push_atomically` 覆盖）。

---

## 8. 证据清单（可复核）

| 结论 | 文件 | 位置 |
|---|---|---|
| 当前版本 11.9.3.14945 | `D:\Program Files\JianyingPro\Configure.ini` | `current_version=` |
| 无 11.8.0.14778 | 目录 + 卸载注册表 | — |
| 无 PDB | 安装目录 | `find -iname *.pdb` = 0 |
| 高亮提示子系统 | `VECreator.dll` | 0x0C07625D–0x0C076388 |
| 几何常量表 | `VECreator.dll` | 0x0ADA098D（`VECConstKeys`） |
| 热区放置逻辑 | `VECreator.dll` | 0x0C066F72 / 0x0C067042（`doTrackModePlacement`） |
| 普通模式上/下轨 | `VECreator.dll` | 0x0C067692（`dragSegmentDropOnNormal`） |
| 空时间线假主轨 | `VECreator.dll` | 0x0C02F675（`createFakeTrackOnEmptyTimeline`） |
| 音频吸附轨 | `VECreator.dll` | 0x0C031100 |
| 轨道类型集合 | `videoeditor.dll` | 0x03F43E04–0x03F43FA5 |
| 引擎建轨接口 | `videoeditor.dll` | 0x03F7C9FE（`add_empty_track_if_needed`） |
| 补丁建轨日志 | `videoeditor.dll` | 0x035B63F8–0x035B6E10 |
| 草稿密文 | `Drafts\11月28日\draft_content.json` | 13,291 B / 7.983 bit·B⁻¹ |
| 明文无轨道 | `Drafts\11月28日\Timelines\project.json` | 全文见 §4.2 |
| 插入线删除 | `crates/arc-app/src/timeline/draw.rs` | diff -6 行 |
| `new_track` 无绘制 | `crates/arc-app/src/timeline/mod.rs` | 954 / 3013 起无读取 |
| `Outside` 判定 | `crates/arc-app/src/timeline/mod.rs` | 326–350 |
| 建轨入口 | `crates/arc-app/src/timeline/mod.rs` | 2418 / 2471 |
| 轨高与间距 | `crates/arc-app/src/timeline/model.rs` | 49–55 / 641 |
| 视图顺序 | `crates/arc-app/src/timeline/model.rs` | 407 |
| 合成顺序 | `crates/arc-render/src/plan.rs` | 120 / 130–134 |
