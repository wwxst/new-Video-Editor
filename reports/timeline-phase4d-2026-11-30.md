# Phase 4D — 素材分割与删除

**Branch:** `feat/timeline-zoom-phase2b`
**Base:** `0ee81a3`

## 1. 分割

- 工具栏 Split 按钮在播放头所在的项目帧分割所有可编辑的选中素材；支持单选和多选。
- 播放头先吸附到最近项目帧，再转换成精确 `Time`；分割点必须严格位于素材内部，首尾不会产生零时长片段。
- 一次分割是一个 `SplitClip` 命令 batch：Engine 校验通过后一次 `confirm`、一次保存，只有一条撤销记录。
- 不在播放头内部的选中素材会被跳过，不会生成零时长片段；若没有任何合法候选则不提交、不产生历史。
- 左右片段继承 asset、标题、transform、enabled、label、音量/声像、speed 等参数；右片段 `source_in = 原 source_in + 左片段时长 × speed`。
- 淡入留在左片段，淡出留在右片段，另一侧置零。分割点落在淡入/淡出区间内时，线性 per-clip fade 无法表达跨切点的同一包络，Engine 校验拒绝该 batch，而不是写出跳变的声音。
- 转场：离开原素材的出转场改挂到右片段（原素材尾部），进入原素材的入转场保留在左片段；相邻性与句柄由 Engine 重新校验，跨转场内部的切分会被拒绝。
- 新 `ClipId` 与右片段每个 `EffectId` 由 Engine 生成；左片段保留原 ID。
- 关键帧：右片段的效果曲线整体平移到新的剪辑局部时间轴（允许负时间作为 pre-roll），左片段保持原曲线；切点两侧 `Param::eval` 值连续。

## 2. 删除

- Delete 键和工具栏 Delete 按钮均可用；支持单选、多选。
- 一个 batch 提交多个 `RemoveClip { ripple: Ripple::None }`：不移动后续素材，保留空轨道，多选删除要么全部成功要么全部回滚。
- 不删除 Asset 或原始媒体文件。
- 成功后从 Engine snapshot 重建视图并按 `ClipId` 修剪选择；被删 ID 自动离开选择。
- 锁定轨道、隐藏轨道、禁用片段和 Effect/Sticker 只读轨道会被 UI 编辑资格检查跳过；若没有可删除对象则不提交。

## 3. Engine 语义修复

`Command::SplitClip` 原先只复制右片段的效果参数，没有重定位 clip-local 关键帧。现在右片段的所有 `Param::Curve` 关键帧时间减去 `left_dur`，保留值、插值方式与 ease；负时间正是文档允许的 keyframe pre-roll。其余行为（source_in/speed、fade 归属、出转场重挂、新 EffectId）保持并补充测试。

## 4. 测试

```text
cargo test -p arc-core                                      59 passed; 0 failed
cargo test -p arc-app                                       120 passed; 0 failed; 13 ignored
cargo test -p arc-app -- --ignored                          13 passed; 0 failed
cargo clippy -p arc-core -p arc-app --all-targets           exit 0
```

覆盖：

- 五档项目帧率（24 / 25 / 30 / 29.97 / 59.94）下的逐帧分割、删除和撤销/重做；
- 单选、多选分割；多选中不在播放头内的素材跳过；删除保留空隙、空轨道与 Asset；
- 非零 `source_in`、speed=2、淡入淡出归属、转场重挂、EffectId 更新、关键帧平移与切点数值连续；
- 首尾切分、淡入内部切分、锁定轨道、隐藏/禁用片段、只读轨道均不产生历史；
- batch 内一个非法 split/delete 使整批回滚；
- 保存、重开、撤销、重做；
- 真实 CFR 29.97 与 VFR 30 fps 素材：分割前后每个项目帧的 viewer/export plan source time 完全一致，缩略图 PTS 与解码源帧一致；
- Phase 3 / 4B / 4C 回归。

## 5. 边界

- 不实现磁吸、主轨辅助、Ripple 编辑、A/V 联动或其他面板。
- 不提供分割快捷键，使用现有工具栏 Split 按钮。
- 分割跨淡入/淡出或转场内部时由 Engine 拒绝；后续若要支持，需要扩展 fade 包络或转场切分语义，不能在 UI 层近似。
- 关键帧编辑 UI 仍不在本阶段范围；本次只修复命令层语义。
