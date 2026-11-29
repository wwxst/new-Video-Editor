# Phase 4B — 真实素材移动验收报告

**Branch:** `feat/timeline-zoom-phase2b`
**Base:** `0fec272` (Phase 4A)

## 1. 前置修复

- `Selection`/primary 改为 `BTreeSet<ClipId>`/`Option<ClipId>`；`ClipRef` 仅用于绘制和命中测试。
- 删除 `TimelineModel::clip_ids` 的下标映射及 `clip_id` 的下标回退；命令只按 `ClipId` 解析。
- 精确 `Time`/`Ratio` 仍是移动命令的唯一时间来源；f64 只用于绘制偏移。
- `ProjectSession` 区分：
  - `SessionError::Command`：Engine 拒绝，工程未变；
  - `SessionError::Save`：Engine 已接受，但磁盘保存失败，dirty 保留。
- 保存失败后 Inspector 显示错误和 `Retry save`；关闭窗口时保存失败会取消关闭。
- 空轨道按 `core_kind` 校验移动目标；视频/图片仍按 UI 类型分轨。

## 2. 移动行为

- 单个素材同轨道水平拖动。
- 单个素材跨兼容轨道移动；空轨道按其持久化 core kind 判断兼容性。
- 多选整体移动：保持相对时间与轨道偏移；一次 `Engine::apply` batch。
- 拖动已选素材不会折叠多选；拖动未选素材会先选中它。
- 拖动预览：目标位置绘制蓝色轮廓和半透明占位；原位置变暗。
- 非法目标：红色轮廓并显示 `Invalid target`；释放不提交。
- Esc：取消预览，工程和 view 不发生变化。
- 鼠标释放才提交；一次完整移动只生成一条撤销记录。

## 3. 测试

```text
cargo test -p arc-app       88 passed; 0 failed; 9 ignored
cargo check -p arc-app      pass, no warnings
```

新增覆盖：

- 单素材同轨移动，验证一秒位移和 Engine undo 可用；
- 跨兼容空轨道移动；
- 多选整体移动并保留选择；
- 保存失败保留 dirty，修复路径后重试成功；
- 既有 Phase 3A/3B 选择、音频、缩放、视觉回归。

## 4. 当前边界

- 本阶段不做吸附/主轨辅助（Phase 4E）。
- 不做裁剪、分割、删除（4C/4D）。
- Effect/Sticker 仍只读，不参与移动命令。
- 拖动预览是即时位置，不含磁吸和精确帧标尺提示；帧对齐在提交时用 `FrameRate::time_of_frame` 完成。
- 没有新增 UI 框架、crate 或预览面板。
