# Player acceptance — 2026-12-07…08

Branch `feat/timeline-zoom-phase2b`, working tree (uncommitted player work). Verification on
Windows 11, Intel integrated GPU, Rust 1.100.0 `x86_64-pc-windows-gnu`, FFmpeg 9.1 LGPL.

## Verdict

**Accepted for the automatic criteria; two real defects found and fixed; one pre-existing
z-order defect documented and left open.** The full suite is 413 passed / 0 failed / 15 ignored,
`clippy --workspace --all-targets` exits 0, and the workspace builds with no warnings from the
files this run touched.

## 1. Paused CPU and redraw (T2)

Measured on the running release-like `dev` build (1296×759 window, demo project):

| State | Wall time | CPU time | Busy share of one core |
|---|---|---|---|
| Paused, idle | 30 s | +0.06 s | ~0.2 % |
| Paused, idle (second run) | 20 s | +0.016 s | ~0.08 % |

`App::render` previously requested a redraw unconditionally. It now honours egui's
`repaint_delay`: zero → redraw now, a bounded delay → `ControlFlow::WaitUntil`, no request →
`ControlFlow::Wait`. The frame log confirms the transition (`playing=false repaint=false
after=None` stays flat). **Pass.**

The player itself requests no timer when paused with nothing in flight
(`an_idle_paused_player_requests_no_repaint`), and the scheduler's `is_busy` retires superseded
generations so a latest-wins coalesce cannot leave a poll timer stuck on.

## 2. Playback picture defects

### 2.1 Title glyphs rendered as translucent grey — REAL, FIXED

`crates/arc-render/src/text.rs::fill_contour` accumulated coverage as `1/(SS*SS)` per sub-row
although the horizontal axis is a whole-pixel column histogram, not supersampled. A solid glyph
interior could therefore reach at most `SS/(SS*SS) = 1/4` (`alpha ≈ 64`), and overlapping contours
added uneven multiples (`128`, `191`). Every title and subtitle rendered as uneven grey, in the
**export as well as the preview** (the same rasteriser feeds both).

Evidence: the generated 1080p title export measured `max_alpha=191` before the fix; after
changing the accumulation to `1/SS`, `max_alpha=255` with 9,196 near-solid pixels and the export
shows clean white glyphs. Regression test `glyph_interiors_reach_full_alpha` covers Latin and CJK
at two sizes; `title-export-before.png` / `title-export-fixed.png` record the difference.

### 2.2 Whole playback composed at half resolution — REAL, FIXED

`PreviewTransport::advance` (the playback clock) called the adaptive `request()`. Playback asks
for one frame every ~42 ms, inside the scheduler's 250 ms scrub window, so **every** playback
request was classified as scrubbing and composed at half resolution. The transport bar said
"半分辨率" continuously while playing, and the settings menu's "auto (half while dragging)" was
wrong for playback.

Playback now posts `request_full`; seeks, steps and playhead drags keep the half-quality scrub
policy. Regression test `playback_composes_full_quality_but_scrubbing_stays_half` asserts both
halves. The transport bar shows no "半分辨率" during or after playback in the captures.

### 2.3 Still-image and B-roll layers hidden under the main video — REAL, PRE-EXISTING, OPEN

At 8.5 s the demo plan contains Images (`mountain_lake`) → B-roll → Main video → subtitle, in that
order. `plan_at` keeps the document's stored order, and the compositor draws later layers on top,
so the **main video covers the image and B-roll tracks**. On screen the still never appears even
though the timeline shows its lane and selecting it draws its correct 84 %-width box; the probe
`plan_frame(&project, 204)` confirms three video/subtitle layers where the image is present.

Root cause: `TimelineModel::mock()` builds lanes top→bottom (`Text, Effect, Sticker, Images,
B-roll, Main video, …`) and `to_project` pushes them in that order, while
`docs/02 §1/§3.2` defines `tracks` as **bottom→top** and z-order by index (higher composites on
top). The timeline UI and the document therefore disagree about stack order. Not introduced by
this branch (the push order is identical at `HEAD`), and fixing it changes dynamic-track insertion
and many ordering tests, so it is recorded here rather than changed in this run. Recommended next
step: push video tracks in reverse document order in `to_project` (or reverse the model when
building it) and add a plan test asserting Images/B-roll composite **above** Main video.

### 2.4 Screenshot capture artifacts, not defects

* The right-edge black strip and clipped text in `final-paused.png` are the desktop behind the
  window: `CopyFromScreen` captured after the window was moved, so stale desktop pixels remain.
  The same window re-captured at rest is clean.
* The grey-looking subtitles in the earlier Dec-6 captures were the real 2.1 defect, not capture
  compression; the fixed build shows white glyphs in 8-bit captures.

## 3. Transform, selection, undo/redo and caches

Manual verification on the demo project (real mouse/keyboard via Win32 `SendInput`-class events):

1. **Media bin → timeline selection**: clicking `mountain_lake.png` in the media card selects the
   clip; the canvas draws its selection box (84 % of the canvas width for a 1280×854 still).
2. **Canvas drag**: dragging the selected clip moves the box and commits one transform on release.
   The drag preview follows the pointer; `p1-drag.png` shows the offset frame.
3. **Undo**: `Ctrl+Z` restores the pre-drag box exactly (`p2-undo.png`); one undo is one history
   entry, matching `a_canvas_drag_previews_and_commits_one_transform` and
   `a_transform_commit_is_one_undo_entry_and_persists`.
4. **Redo**: `Ctrl+Y` re-applies the drag (`p3-redo.png`).
5. **Preview cache invalidation**: the commit path calls `PreviewTransport::set_project`, which
   clears the composited-frame cache, pushes the new snapshot into the worker and re-composes; the
   undo/redo frames repaint without a stale image.

Automatic coverage (all green): canvas drag preview/commit/escape, transform persistence across
reopen, undo/redo persistence, cache invalidation, live override reaches the compositor without
touching the document, and the title-size cache is dropped only on an editor change.

## 4. Build and regression

| Check | Result |
|---|---|
| `cargo build --workspace --all-targets` | success, no warnings in touched files |
| `cargo test --workspace` | **413 passed, 0 failed, 15 ignored** (36 suites) |
| `cargo clippy --workspace --all-targets` | exit 0; remaining lints are pre-existing style warnings |

Logs: `reports/player-acceptance-2026-12-08-tests.log`,
`reports/player-acceptance-2026-12-08-clippy.log`.

New tests added by this run:

* `arc-render` `glyph_interiors_reach_full_alpha` — solid glyph coverage reaches alpha 255.
* `arc-cli` `half_quality_titles_keep_the_same_frame_fraction` — a title keeps its frame fraction
  at half quality (rasterised at sequence height, then fitted into the output frame).
* `arc-cli` `playback_composes_full_quality_but_scrubbing_stays_half` — playback is full quality;
  a seek inside the window is still half.

## 5. Cleanup

Removed from the working tree: the temporary `ARCLINE_PLAYER_TRACE` dump in `shell.rs`, the
`ARCLINE_PLAYER_DEBUG` per-frame print in `player/mod.rs`, the dead `run` test helper, the
temporary raster/plan probe tests, and `target/acceptance` (screenshots, scripts, render fixtures).
`scripts/check-player.sh` stays as the documented local build wrapper. `scroll_track_into_view`
is now wired to the media-bin row click instead of being dead code.

## 6. Manual checks still recommended

These need a human at the machine; the automatic tests cannot judge them:

1. Drag a clip's corner/rotate handle and confirm the content follows the pointer smoothly at both
   "自动" and "完整" quality.
2. Play with the pointer over the timeline and scrub the ruler mid-playback: playback must pause
   and the frame must settle at the scrubbed position.
3. Open a project via `arcline --project <file>` (not the demo) and confirm the media bin, canvas
   selection box and undo/redo behave the same.
4. After the z-order fix is applied, confirm `mountain_lake` and `ocean_cliffs` are visible at
   8.5 s.