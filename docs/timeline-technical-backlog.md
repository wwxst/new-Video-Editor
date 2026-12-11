# Timeline technical backlog

Living list for work that is intentionally outside the visual acceptance slices. Updated
2026-12-12 after the engineering-quality pass (T3 closed; T5 fixed; module split done).

## T1 — VFR end-to-end verification (must do)

**Status:** **closed 2026-11-27**. **Priority:** high.
**Report:** [timeline T1 VFR acceptance](../reports/timeline-t1-vfr-2026-11-27.md).

The thumbnail path asks `VideoDecoder` for the frame displayed at the project time and records the
returned PTS. T1 added a generated VFR fixture and proved the whole path, including cache sharing
for repeated project frames.

**Acceptance — all met**

1. **Generated VFR fixture.** `arc_media::fixtures::write_vfr_counter_video` builds a 30-frame,
   320×180 MP4/FFV1 counter with unique frame numbers and 0.2 s gaps at frames 10 and 20. It is
   generated from the existing counter writer, not third-party footage. MP4 is required: the MKV
   muxer hides the VFR flag by writing the nominal default duration.
2. **PTS mapping.** `vfr_counter_maps_every_project_frame_to_expected_pts` decodes project frames
   at 24, 25, 30, 29.97 and 59.94 fps and asserts both the actual PTS and the embedded counter equal the
   fixture's expected source frame. The 0.233 s gap spans seven 30 fps project frames; the same
   source PTS is observed for those repeated project frames.
3. **Cache sharing.** `vfr_thumbnail_cache_shares_one_texture_per_source_pts` requests 30 project
   frames at 30 fps. They resolve to 20 distinct source frames, so the hub reports 20 requests and
   20 textures (10 repeated tiles are cache hits). VFR intervals are learned from the decoder's
   look-ahead PTS; `FrameKey::Pts` is the cache key.
4. **UI-thread/bounded guards.** `MediaHub::video_frame` only enqueues work; the test asserts
   `decoded == 0` before the UI poll and `pending <= MAX_PENDING` (24). A per-path `vfr_probe`
   guard allows one probe decode per unknown interval, so a long gap cannot flood the worker.
5. **1f thumbnail sample time.** `paint_video` now samples the **start** of the project-frame span
   via `thumbnail_sample_time`/`FrameRate::time_of_frame`, matching `plan_frame` in preview/export.
   The old midpoint sampled 50 ms for project frame 1 at 30 fps and disagreed with a 24 fps source.
   `thumbnail_sample_time_is_the_exact_project_frame_start` covers 24/25/30/29.97/59.94.
6. **Real-fixture three-way checks.** `thumbnail_source_frame_matches_displayed_at_cfr_rates_and_reverse`
   drives the real thumbnail worker/cache for 24/25/30/29.97/59.94 and 24-in-30, forward and
   reverse, and compares actual thumbnail PTS + counter with `frame_displayed_at`.
   `thumbnail_source_frame_matches_displayed_at_vfr_boundaries_and_reverse` covers the VFR gap,
   exact tick-shifted boundary, last frame and reverse access.
7. **Exact interval metadata.** VFR intervals use rational `Time`, shifted by the decoder's tick so
   `[pts - tick, next - tick)` selects the same frame as `frame_displayed_at`; the last interval is
   open-ended. Metadata is capped at 4096 spans per path and the bound is tested.

**Timeline/preview consistency:** `VideoDecoder::frame_at` intentionally applies a half-frame seek
bias; `frame_displayed_at` returns the frame whose presentation interval contains the time. Preview,
export and the timeline now all use `frame_displayed_at` at exact project-frame starts. The regression
`preview_uses_the_displayed_source_frame_at_project_rate_mismatch` loops 24/25/30/29.97/59.94 and
checks a 24 fps source: project frame 1 shows source frame 0, not frame 1. The export regression
decodes project frame 1 and confirms counter 0.

**Remaining limitation:** tile spacing still uses the stream's reported average rate, not a full
VFR index. The cache is correct once an interval is decoded; the first tile in an unknown interval
costs one probe decode. This is acceptable for the current thumbnail path and is recorded in the
T1 report.

## T4 — Partial last thumbnail tile samples past the clip's valid range — FIXED

**Status:** fixed in Phase 4F (2026-12-02). **Priority:** low/medium.

`paint_video` builds each tile as a fixed-width rectangle, so the final tile of a clip can be
narrower than the tile step (the clip ends part-way through it). `thumbnail_sample_time` sampled the
**midpoint of the full tile span**, which for that partial tile could fall beyond the clip's real
duration (into the part of the tile the clip does not cover).

**Fix:** `thumbnail_sample_time_within(rate, tile, step, clip_frames)` samples the midpoint of the
clip's *effective* interval `[tile_start, min(tile_start + step, clip_end))`; `paint_video` passes
the clip's length in project frames. Full tiles and 1-frame tiles keep their verified sampling.
Covered by `partial_last_tile_samples_within_the_clip`.

## T2 — Idle continuous repaint / CPU (optimize later)

**Status:** **closed 2026-12-08**. **Priority:** medium.
**Report:** [player acceptance](reports/player-acceptance-2026-12-08.md) §1.

`App::render` used to call `window.request_redraw()` after every frame. It now honours egui's
`repaint_delay` (zero → redraw now, bounded delay → `WaitUntil`, no request → `Wait`), and the
player only schedules a timer while playing or while a composed frame is in flight. Measured idle
CPU at a 1296×759 window: **+0.06 s CPU in 30 s wall time (~0.2 % of one core)**, down from a
continuously busy loop.

**Acceptance — all met**

1. Redraw only for input, active animations, pending media poll/repaint requests, window resize or
   playback.
2. Idle CPU measured after the change; zoom/scroll/playhead/thumbnail updates still work.
3. Thumbnail/waveform caches still fill under the on-demand loop (timeline tests stay green).

## T5 — Track z-order is inverted between the timeline UI and the compositor

**Status:** fixed 2026-12-11 (commit `a3bee30`). **Priority:** medium/high (affects the preview
picture). Found 2026-12-08.

`docs/02 §1/§3.2` defines `sequence.tracks` as ordered **bottom→top**, with z-order by index
(higher composites on top). `TimelineModel::mock()`/`to_project` push lanes in the visual
top→bottom order (`Text, Effect, Sticker, Images, B-roll, Main video, Music, Narration`), so the
compositor draws the **main video above the image and B-roll lanes**. At 8.5 s of the demo the
still `mountain_lake` never appears: the plan has the correct three layers
(`plan_frame(&project, 204)`), but the main video's layer is drawn last and covers them.

This predates the player work (identical at `HEAD`) and is not caused by the uncommitted branch.

**Resolution (2026-12-11):** `to_project` now pushes core tracks bottom→top (reverse of the view),
`from_project`/`from_project_parts` mirror that reverse, and `NewTrack::core_index` counts the core
lanes *below* the visual gap (0 = bottom, per `TrackAdd.index`). Regression test
`mock_converts_to_bottom_to_top_core_order_so_upper_lanes_composite_on_top` asserts main < B-roll <
Images in core order and that the planned image layer draws after the main video. Confirmed in the
Release build: at 8.1 s the `mountain_lake` still now composites above the city-street main video.

## T3 — Move decoder header probing off the UI thread

**Status:** **closed 2026-12-12** (commit `82c3c5d`). **Priority:** medium/low.

`MediaHub::video_meta` opened a `VideoDecoder` once per source path to read width, height, duration,
nominal rate and the VFR flag; `has_audio` opened an `AudioDecoder`. No frame was decoded, but the
first open happened inside the paint that first asked for the source, so a slow or network volume
stalled the UI frame.

**Resolution.** The question is now a `Request::Probe` on the existing picture worker. The first
paint reports "unknown" metadata (and keeps a video's audio strip reserved), the worker reads the
header once, and the answer is cached for every later paint; a cached "unreadable" is never re-read.
No file I/O happens on the UI thread. `MediaStats::probes` counts the requests.
`source_headers_are_read_on_the_worker_not_the_ui_thread` drives the real worker with a counter MKV
(rate, duration, audio presence) and asserts one probe for the path and none for cached answers.

**Acceptance — all met**

1. Header read on the picture worker, cached per path.
2. The painter asks the cache/queue only; a first paint has no metadata rather than a blocking open.
3. One open per path; the failure cache (`MAX_FAILURES`) is unchanged.

## Closed in the Phase 2 supplement

- **Project rate ≠ source rate.** Thumbnail tiles now step by project frames. CFR cache keys use the
  source frame index, so a 24 fps source in a 30 fps project repeats the previous source frame on
  the six project frames per second that have no new source frame. The decoder maps those times with
  `frame_displayed_at` (actual PTS, no fabricated frames). Verified with generated 24 fps and 30 fps
  counter videos.
- **30 fps motion PTS check.** A generated 30 fps counter fixture decodes each project frame and
  asserts both the embedded frame index and the decoded PTS; a 24 fps fixture in a 30 fps project
  asserts 24 distinct source frames with repeated project-frame hits and 24 cached textures for 30
  tiles.
