# Phase 4C — 真实素材左右裁剪验收报告

**Branch:** `feat/timeline-zoom-phase2b`
**Base:** `722ae58`

## 1. 实现

- 主选中素材的左/右白色手柄进入 `TrimDrag`；特效、贴纸保持只读。
- 拖动期间只修改 view 的 `start_time` / `duration_time` / `source_in`，不写 Project。
- 左裁剪：
  - 新 `start` 来自项目帧；
  - `duration = old_end - new_start`；
  - `source_in += (new_start - old_start) * speed`；
  - 结束位置不变。
- 右裁剪：
  - `duration = new_end - start`；
  - `start` 和 `source_in` 不变。
- 最小一帧；静态图片/文字不套用视频源时长限制；视频/音频源范围由 Engine 校验。
- 每次候选帧变化时调用 `ProjectSession::check_trim`，内部使用 Engine `dry_run`；不每帧重复。
- 松开后调用 `trim_clip`，单个 `TrimClip` 命令、单条历史记录；Ripple 固定关闭。
- Esc 恢复原 clip；无实际变化不提交。
- 裁剪预览使用真实 `source_in`、`duration`、`speed` 绘制缩略图和波形，不是拉伸旧画面。
- 已有 fades 或转场导致裁剪后非法时，dry-run 拒绝裁剪并恢复原 view，不写非法工程。
- 锁定、隐藏、禁用素材不能进入裁剪。

## 2. 测试

```text
cargo test -p arc-app       102 passed; 0 failed; 9 ignored
cargo check -p arc-app      pass, no warnings
```

覆盖：

- 左右裁剪、向外延长、右裁剪最小一帧、零位移；
- 左裁剪同时更新 start/source_in，含 speed=2；
- 视频、图片、文字、独立音频裁剪；
- 源范围超限、fades 超限由 dry-run 拒绝；
- Esc 恢复；
- 裁剪后保存、重开、撤销、重做；
- 已有 Phase 4B 移动与 Phase 3A/3B 选择/音频/视觉回归。

## 3. 已知边界

- 不实现多素材同步裁剪。
- 不实现分割、删除、磁吸、联动。
- 已有转场/淡入淡出若无法容纳，选择拒绝裁剪而不是静默改参数；后续可增加显式策略。
- 未新增 UI 框架、crate 或预览/导出面板。

## 4. 截图

本轮自动窗口输入在裁剪拖动阶段不稳定，未得到可信的裁剪过程截图；以实际运行的 app 截图和测试结果为准，未用合成图冒充操作截图。
