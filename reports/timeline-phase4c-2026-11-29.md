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

## 5. 最终针对性修复（`14f88e9` 之后）

### 5.1 逐帧裁剪不再跳过两帧

`update_trim_drag` 删除了额外的 `end - 2` / `start + 2` 边界判断，只保留一帧最小值：

- 右裁剪剩余帧数：`3 → 2 → 1`，不再从 3 直接跳到 1；
- 左裁剪同样逐帧缩短；
- 时间来源仍是精确 `FrameRate::time_of_frame`，未改任何视觉或交互设计。

### 5.2 `Asset.probe` 缺失时的源边界

- Engine 的 `TrimClip` 增加规则：**没有 probe 的视频/音频素材不允许向外延长**（`SourceRangeExceeded`，`reason: unknown_media_duration`）；向内裁剪、左裁剪（受 `source_in >= 0` 约束）不受影响。
- 静态图片与文字没有源时长，明确豁免。
- 校验顺序保留原语义：先检查轨道锁定，再判断源边界。
- 演示工程不再使用 `probe: None` 的模拟素材：`ProjectSession::demo` 在**工作线程**读取真实媒体文件头（5 个视频 + 2 个录音），主线程只创建不含 probe 的 Engine；探针结果由 `poll_asset_probes` 在每帧输入前非阻塞安装，不产生 revision、撤销记录或 dirty。演示片段因此拥有真实可延长范围，图片保持无 probe。打开工程仍只读容器中缓存的 probe，不重新探测。
- 新增 `Engine::install_asset_probes`：只安装缓存元数据并先做完整工程校验；若 probe 会让已有片段越界则拒绝并保持原状态；过期的重复结果不覆盖已有 probe。

### 5.3 状态恢复

- 指针离开时间线（画布或固定控制列）时恢复预览但保留拖动手势；重新进入后从同一起点继续，非法位置释放不提交，也不产生撤销记录。
- 非法向外裁剪（缺 probe、源范围超限、fades 不合法）恢复原预览，指针回到合法区后可继续并提交。
- `Esc` 与拖动期间 `Ctrl+Z`/`Ctrl+Y` 均取消预览，工程与历史不变。

### 5.4 测试

```text
cargo test -p arc-core                                      57 passed; 0 failed
cargo test -p arc-app                                       114 passed; 0 failed; 12 ignored
cargo clippy -p arc-core -p arc-app --all-targets           exit 0（既有 warning 策略）
cargo test -p arc-app -- --ignored                          12 passed; 0 failed
```

新增覆盖：

- 24 / 25 / 30 / 29.97 / 59.94 fps 下的两帧和一帧左右裁剪（含 `source_in` 同步）；
- 无 probe 时向外裁剪被拒、向内恢复，图片/文字仍可延长；
- 指针离开/重新进入、外部释放、`Esc`、`Ctrl+Z` 取消；
- 演示 probe 由工作线程返回（构造返回时仍 pending），安装后 revision/撤销/dirty 不变；Engine 元数据刷新的越界拒绝与重复结果保护；
- 实际绘制时间线时由 `ui` 每帧安装工作线程结果，演示工程 5 个视频 + 2 个录音的 probe 全部就位；
- 工作线程 pending 时 UI 自行安排下一次轮询、收到结果立即刷新、完成后停止轮询；无任务、Channel 提前断开、安装失败时均不会永久 pending；
- demo 工程校验失败时不会启动 Probe worker（`demo_rejects_an_invalid_project_before_probing_media`）；
- 真实 CFR 素材（五种帧率）与真实 VFR 素材：左裁剪后逐帧断言缩略图采样时间、`source_in`、`viewer/export plan`（`plan_frame`）一致，并将计划帧实际编码为 FFV1 后再解码，确认导出帧与裁剪后的源帧一致。

### 5.5 异步 Probe 的 UI 自动唤醒

- `ProjectSession::poll_asset_probes` 返回 `ProbePoll { applied, pending }`：
  - 本帧安装了 probe → `request_repaint()` 立即刷新；
  - worker 尚未结束 → `request_repaint_after(33 ms)`，下一帧继续 poll，不依赖鼠标/键盘事件；
  - `Channel` 断开 → `pending = false`，不再安排任何轮询，恢复按需重绘。
- 两个请求相互独立：同一帧既安装结果又仍有后续结果时，会同时立即刷新并保留定时轮询。
- 异常路径均以“无结果 + Channel 断开”收尾：无待探测素材（不建线程）、线程创建失败、文件不存在、解码器打开失败、probe 安装被 Engine 拒绝、worker 提前退出。
- UI 关闭时 `ProjectSession::drop` 置位取消标记，worker 在下一个媒体头之前退出；`send` 失败也会立即结束 worker。
- `ProjectSession::demo` 先创建并校验 Engine，成功后才启动 Probe worker：校验失败时不会留下没有会话可取消的媒体读取。
- 本次未改动 `MediaHub::video_meta`（T3 仍为独立任务），也未改时间线布局、缩略图、波形、播放头、裁剪/音频交互、Engine 命令或解码架构。
