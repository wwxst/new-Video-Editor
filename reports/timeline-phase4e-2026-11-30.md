# Phase 4E — Snapping and assisted editing

**Branch:** `feat/timeline-zoom-phase2b`
**Base:** `f4e6332` (Phase 4D + toolbar Undo/Redo)
**Follow-up:** architecture-review fixes after `65e8cbd` (2026-12-02)

## 1. Snapping

- The existing toolbar Snap toggle now drives move and trim snapping; turning it off restores the
  previous free drag behaviour exactly.
- Targets: the playhead, and both edges of every visible, real (non Effect/Sticker) clip on every
  track, including the main track. The clips being edited are excluded.
- Radius is `SNAP_DISTANCE_PX = 8.0` logical points in one place. Distance is measured in screen
  space from the **unrounded** pointer displacement (`pointer_dx` against `frames × zoom / fps`),
  so the gesture tolerance does not change with zoom and frame rounding can never widen the
  radius. A 1e-3 pt guard only absorbs `f32` representation noise at the exact boundary.
  Final move/trim positions still use exact project-frame times.
- Candidates are sorted by screen distance (time and delta break ties); each candidate is validated
  with the Engine `dry_run`. The nearest **legal** target wins; if none is legal the raw pointer
  position is used, which may still be an invalid preview.
- Multi-selection move: one frame delta is chosen from any selected clip's edges and applied to all
  items, so their relative offsets are preserved. Snap targets are collected once per candidate
  pass, duplicate frame offsets are removed before validation, and Engine dry runs are memoized per
  gesture/offset. The preview cache key is the raw pointer displacement (plus track, snap toggle
  and zoom), so pointer motion inside one frame still enters/leaves the snapped state correctly.
- Trim snapping applies to the dragged edge only: the in-edge snaps its start, the out-edge snaps
  its end. Snap candidates that would be clamped to the one-frame minimum are discarded.
- Snapping only changes the candidate position; commit still happens on release through the
  existing `MoveClip` / `TrimClip` batch, one undo entry and existing save path.

## 2. Visual feedback

- `snap_guide` holds the matched target time while the preview is snapped and is cleared on release,
  cancel, pointer leave, invalid preview or snap-toggle change. The toolbar toggle clears it
  immediately, even mid-drag.
- The lane painter draws a 1 pt `SNAP_GUIDE` (`#6AA0FF`) line across the timeline body, under the
  playhead and under the fixed control column. It is shown only while a move/trim drag is snapped.

## 3. Tests

```text
cargo test -p arc-app                              136 passed; 0 failed; 13 ignored
cargo test -p arc-app -- --ignored                  13 passed; 0 failed
cargo test -p arc-core                              59 passed; 0 failed
cargo clippy -p arc-core -p arc-app --all-targets   exit 0 (pre-existing warnings only)
```

Follow-up coverage added after the architecture review:

- exact 7.9 / 8.0 / 8.1 pt radius boundaries, including the 8.0 pt inclusive edge;
- snap enter/leave/re-enter with sub-frame pointer motion, asserting repeated offsets are not
  dry-run twice;
- 200 pt/frame maximum zoom still uses the 8 pt screen-space radius;
- guide cleanup when snapping is toggled off mid-drag, on pointer leave, on release and on cancel.

Coverage added:

- move snap to playhead, commit, one undo entry, undo/redo;
- move snap to another clip's edge;
- multi-select snap keeps the three-second relative spacing;
- right trim snap to playhead, left trim snap to another clip's end, including `source_in`;
- toolbar Snap toggle off → free move, and Escape clears the preview and guide;
- snap radius at 12 px/s and 240 px/s zoom (1 frame is inside/outside 8 px respectively);
- 24 / 25 / 30 / 29.97 / 59.94 fps;
- nearest target rejected by fade validation → next legal target is used;
- illegal snapped position does not commit and creates no history;
- Phase 3 / 4B / 4C / 4D regressions.

## 4. Boundaries

- No ripple, magnetic main-track auto-placement, A/V linking or macro snapping.
- Main-track edges are snap targets but the main track imposes no extra placement rule.
- Snapping does not alter trim/fade/transition/split semantics or the Engine command set.
- No window automation or screenshots were used for acceptance.
