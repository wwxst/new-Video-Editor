# 剪映音频交互参考（2026-11-28）

**用途：** Phase 3B 音频视觉/交互设计参考，不是 Arcline 产品实现。
**软件：** 剪映专业版 11.8.0.14778（Windows）。
**测试项目：** 30 fps；`city_street.mp4`（5 s，带音频）+ `piano_theme.wav`（20 s）。
**素材：** 仓库自带 demo 媒体，仅用于观察剪映原生控件。

> 截图是实际运行剪映截取；未使用网络图片。右栏数值与时间线控件是同一状态的直接证据。

---

## 1. 未选中：默认不显示音量线 / 小球

![audio normal](reference/capcut-audio/01-normal-detail.png)

完整窗口：

![audio normal full](reference/capcut-audio/01-normal.png)

观察：

- 音频素材只显示文件名、波形和普通 clip 外观；
- **没有**水平音量线；
- **没有**左右小球；
- 没有选中边框。

---

## 2. 选中：只有白色选中边框

![audio selected](reference/capcut-audio/03-selected-detail.png)

观察：

- 选中后 clip 四周出现浅白色边框；
- 右栏显示 `音量 0.0dB`、`淡入时长 0.0s`、`淡出时长 0.0s`；
- 仅选中、鼠标不在音频上时，**音量线和小球仍不显示**；
- 这点与“选中即常显控件”的直觉不同，Phase 3B 应明确是否照搬。

完整窗口：

![audio selected full](reference/capcut-audio/03-selected.png)

---

## 3. 悬停：水平音量线 + 两个小球

未选中、仅悬停：

![audio hover unselected](reference/capcut-audio/02-hover-unselected-detail.png)

选中 + 悬停：

![audio hover selected](reference/capcut-audio/04-selected-hover-detail.png)

观察：

- 鼠标进入音频素材后出现一条 **水平白色音量线**，横跨波形；
- 线两端各有一个 **白色空心小圆**；
- 小球在波形顶部附近、距 clip 左右边缘有内缩，不在最外角；
- 未选中悬停：只有线和球，没有边框；
- 选中 + 悬停：白色边框 + 线 + 球同时存在（状态叠加，不是互斥）；
- 线条始终在波形上方，不能误认为是 clip 顶边。

---

## 4. 左侧小球：淡入

拖动左侧小球向右后：

![fade in](reference/capcut-audio/05-fade-in-detail.png)

完整窗口（右栏 `淡入时长 0.9s`）：

![fade in full](reference/capcut-audio/05-fade-in.png)

观察：

- 左侧小球是 **淡入（Fade In）** 手柄；
- 向右拖，`淡入时长` 从 0.0s 增到 0.9s；
- 音量线从 clip 左端低处斜升到小球位置；
- 小球随拖动向右移动；
- 波形本身不被裁剪，淡入由音量包络线表达。

右侧小球对应 `淡出时长`，UI 与左侧对称；本次右球动态拖动没有稳定截到，右栏 `淡出时长` 字段可确认同一套语义。

---

## 5. 拖动音量线：dB 数值与波形变化

把音量线向上拖后：

![volume 20db](reference/capcut-audio/06-volume-20db-detail.png)

完整窗口（右栏 `音量 20.0dB`）：

![volume 20db full](reference/capcut-audio/06-volume-20db.png)

观察：

- 音量线是**整条可拖动的水平线**，不只是手柄；
- 向上拖提高音量，右栏从 `0.0dB` 变为 `20.0dB`；
- 波形显示随增益变化：高于音量线的部分呈现橙色/削顶视觉，线下仍为蓝色；
- 音量线随拖动上下移动，左右小球跟随线端；
- 画布上没有常驻 dB 文本，数值只在右栏显示。

---

## 6. 带音频的视频素材

![video audio](reference/capcut-audio/07-video-detail.png)

完整窗口：

![video audio full](reference/capcut-audio/07-video-embedded-audio.png)

观察：

- 视频 clip 内部有独立的底部音频条；
- 选中视频后，音量线 + 左右小球出现在这个底部音频条内，而不是单独一条音频轨道；
- 选中边框包围整个视频 clip（缩略图 + 音频条），不是只包围音频条；
- 右栏出现 `音频` 页签，`音量 / 淡入时长 / 淡出时长` 与独立音频一致；
- 与独立音频的差异：
  - 独立音频：控件位于音频 clip 自己的波形区，clip 高度更大；
  - 视频内嵌音频：控件压缩在视频底部约 16–20 pt 的音频条内，视频画面和缩略图不被遮挡；
  - 视频无音频时没有这套 line/小球；
  - 视频的音频条仍属于视频 clip，拖动音量线不会拆出独立音频 clip。

---

## 7. 对 Arcline Phase 3B 的直接含义

1. **默认隐藏控件**：未选中、未悬停时不画音量线/小球，避免普通态视觉变化。
2. **hover 才显示线 + 两个小球**：选中只负责白色边框；选中 + hover 时叠加。
3. **左球 = fade-in，右球 = fade-out**：小球在波形顶部、距真实 clip 边缘内缩；与 trim 手柄在最外侧不同。
4. **音量线是整条水平线可拖动**：不是只有两端手柄；数值在 inspector 显示，不在画布常驻。
5. **视频内嵌音频复用同一套控件**：只是放在视频底部音频条内，选中边框仍包整个视频。
6. **优先级**：最外侧真实边缘是 trim（水平调整光标）；往里是 fade 小球；再往里/中间是音量线；三者不能共用同一命中区。
7. **状态组合**：选中 + hover + 静音可以叠加；静音时应保留边框/选择，但隐藏线/球或压暗音频区。
8. **部分超出视口**：真实边缘不在视口时不画 trim；fade 小球属于音频包络，若 clip 边缘超出视口，对应小球也不应画在视口边缘。

---

## 8. 尚未确认

- 右侧 fade 小球的动态拖动截图未稳定捕获；目前只确认右栏 `淡出时长` 与左侧对称。
- 静音状态未单独截到；需要再补 `track mute` / `clip mute` 的视觉。
- 录屏尚未提供；本轮 7 张静态截图已能确定控件位置和状态规则。
