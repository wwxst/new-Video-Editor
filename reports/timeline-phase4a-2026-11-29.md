# Phase 4A — 剪辑数据基础验收报告

**Commit:** branch head at the time of this report
**Branch:** `feat/timeline-zoom-phase2b`
**Scope:** data foundation only; no move/trim/split/delete UI.

## 1. 变更摘要

- 增加 `TimelineView`/`TrackView`/`ClipView` 视图命名，`Track.id`、`Clip.id` 接入真实
  `TrackId`/`ClipId`。
- `Clip` 新增精确 `start_time`、`duration_time`、`source_in`、`speed`；f64 字段保留为屏幕坐标缓存。
- `Track` 新增 `core_kind`（保留空轨道的真实类型）和 `main`。
- 移除 demo 转换中的 `fps.round()`；`to_project` 使用精确 `Time`。
- 修正缩略图和波形：`source_in + local_time * speed`。
- `refresh_from_project` 从 Engine snapshot 重建全部轨道/素材，并按 `ClipId` 恢复选择、主选中和
  播放头；缩放/滚动不变。
- 空轨道保留；Effect/Sticker 只读保留，不再转换为 Subtitle。
- Core `Track` 新增 `#[serde(default)] main: bool`；`track.set_properties` 支持 `main`，验证唯一
  主视频轨道。旧工程缺少该字段时默认为 false。
- `ProjectSession` 增加 dirty 状态：保存失败保留 dirty 并在 Inspector 显示错误；命令成功但保存
  失败与 Engine 命令失败分开处理。

## 2. 测试结果

| 命令 | 结果 |
|---|---|
| `cargo test -p arc-app` | **84 passed**, 0 failed, 9 ignored |
| `cargo test -p arc-core --test engine` | **14 passed** |
| `cargo test -p arc-audio` | 5 passed |
| `cargo test -p arc-cli --test render_e2e` | 7 passed |
| `cargo test -p arc-cli --test preview` | 17 passed（上次基线，未重复执行） |

新增/更新测试覆盖：

- 24/25/30/29.97/59.94 fps 的精确时间往返；
- 非零 `source_in`、非 1.0 `speed` 的 view 往返；
- 空轨道保留；
- 主轨道在 Project/View 中的保存与重新加载；
- ClipId/TrackId 映射；
- 保存重开后的 Project 参数；
- 既有 Phase 3A/3B 交互与视觉测试。

## 3. 架构变更

```text
Engine snapshot
  → TimelineModel::from_project
  → TrackView { id, core_kind, main, ... }
  → ClipView { id, start_time, duration_time, source_in, speed, ... }
  → Timeline::refresh_from_project
       preserve zoom/scroll/playhead
       preserve selection by ClipId
```

Core schema compatibility:

- `schema_version` 不变。
- 新增 `Track.main` 使用 serde default，旧 JSON 兼容读取为 false。
- 新建/显式设置的工程可持久化唯一主轨道。

## 4. 遗留问题

1. 选择集当前仍以 `ClipRef` 存储（用于绘制/命中），刷新时先转换到 `ClipId` 再恢复；没有把
   `Selection` 的公开存储完全改成 `BTreeSet<ClipId>`。4B 开始前应决定是否完成这一层替换。
2. Effect/Sticker 仍是只读展示，不进入 Project；这是本阶段约定，不是完整特效模型。
3. `TrackSetProperties.main` 已有命令和验证，但本阶段没有新增 UI 主轨道切换按钮。
4. 4A 未实现移动、裁剪、分割、删除；`refresh_from_project` 的结构命令调用只通过音频
   apply/undo 路径实际覆盖。
5. 实时音频、预览面板、导出面板仍按约定留给后续任务。

## 5. 修改文件

- `crates/arc-core/src/model.rs`
- `crates/arc-core/src/command.rs`
- `crates/arc-app/src/project_session.rs`
- `crates/arc-app/src/timeline/model.rs`
- `crates/arc-app/src/timeline/mod.rs`
- `crates/arc-app/src/timeline/audio.rs`
- `crates/arc-app/src/timeline/interaction.rs`
- `crates/arc-app/src/timeline/draw.rs`
- `docs/timeline-phase4a-data-foundation.md`
- `HANDOVER.md`
