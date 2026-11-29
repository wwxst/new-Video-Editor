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

## 3. 边界修复

- 拖动预览复用 `Engine::apply` 的 `dry_run`（`ApplyRequest.dry_run`），按“目标轨道 + 帧偏移”缓存结果，候选不变时不重复校验。
- 校验覆盖重叠、负时间/零点、轨道类型、锁定、源范围等 Engine 约束。
- 指针移出时间线 `body`/`content`、固定控制列或轨道行时直接判非法，不提交。
- 拖动期间按撤销/重做先安全取消拖动，不在预览下变更工程。
- 目标轨道与帧偏移均未变化时不发命令，不产生空撤销记录。
- 多选 batch 的 `MoveClip` 按方向排序（右移从最右开始、左移从最左开始），允许“中间重叠、最终合法”的移动；任一命令失败时 Engine batch 整体失败。
- 保存错误和 `Retry save` 移到 inspector 顶部，不再依赖是否有 primary 选择。
- 空轨道与 `core_kind` 冲突的正式规则：空轨道视觉上无类型，但持久化 `core_kind` 决定首个可接受内容；不通过 UI 静默改类型。详见 [4A 设计](docs/timeline-phase4a-data-foundation.md)。

## 4. 测试

```text
cargo test -p arc-app       94 passed; 0 failed; 9 ignored
cargo check -p arc-app      pass, no warnings
```

新增覆盖：

- 视频/图片/文字/音频四类素材移动；
- 单素材同轨、跨兼容空轨、多选整体移动；
- 多选中途重叠但最终合法；
- 最终位置重叠被整体拒绝；
- 时间线零点外、固定控制列/轨道外拖动；
- Esc 取消、零位移不提交；
- 移动后保存、重开、撤销、重做；
- 保存失败 dirty 保留与重试；无选中素材时错误/重试入口仍在；
- 既有 Phase 3A/3B 选择、音频、缩放、视觉回归。

## 5. 实际界面截图

- [同轨拖动预览](reports/screenshots/p4b-same-track-drag.png)：原位置变暗、目标蓝色轮廓/占位。
- [非法目标](reports/screenshots/p4b-invalid-drag.png)：拖入固定控制列时红色轮廓和 `Invalid target`。
- [应用界面](reports/screenshots/p4b-app.png)。

跨轨/多选移动的自动鼠标截图未能稳定捕获（窗口输入自动化限制），对应行为由上面的跨轨/多选/中途重叠测试覆盖；未用合成图冒充实际操作。

## 4. 当前边界

- 本阶段不做吸附/主轨辅助（Phase 4E）。
- 不做裁剪、分割、删除（4C/4D）。
- Effect/Sticker 仍只读，不参与移动命令。
- 拖动预览是即时位置，不含磁吸和精确帧标尺提示；帧对齐在提交时用 `FrameRate::time_of_frame` 完成。
- 没有新增 UI 框架、crate 或预览面板。
