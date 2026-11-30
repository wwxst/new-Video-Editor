# Phase 4E — Snapping and assisted editing

**Branch:** `feat/timeline-zoom-phase2b`
**Base:** `f4e6332` (Phase 4D + toolbar Undo/Redo)

## 1. Snapping

- The existing toolbar Snap toggle now drives move and trim snapping; turning it off restores the
  previous free drag behaviour exactly.
- Targets: the playhead, and both edges of every visible, real (non Effect/Sticker) clip on every
  track, including the main track. The clips being edited are excluded.
- Radius is `SNAP_DISTANCE_PX = 8.0` logical points in one place. Distance is measured in screen
  space (`frames × zoom / fps`), so the gesture tolerance does not change with zoom.
- Candidates are sorted by screen distance (time and delta break ties); each candidate is validated
  with the Engine `dry_run`. The nearest **legal** target wins; if none is legal the raw pointer
  position is used, which may still be an invalid preview.
- Multi-selection move: one frame delta is chosen from any selected clip's edges and applied to all
  items, so their relative offsets are preserved.
- Trim snapping applies to the dragged edge only: the in-edge snaps its start, the out-edge snaps
  its end. Snap candidates that would be clamped to the one-frame minimum are discarded.
- Snapping only changes the candidate position; commit still happens on release through the
  existing `MoveClip` / `TrimClip` batch, one undo entry and existing save path.

## 2. Visual feedback

- `snap_guide` holds the matched target time while the preview is snapped and is cleared on release,
  cancel, pointer leave, invalid preview or snap-toggle change.
- The lane painter draws a 1 pt `SNAP_GUIDE` (`#6AA0FF`) line across the timeline body, under the
  playhead and under the fixed control column. It is shown only while a move/trim drag is snapped.

## 3. Tests

```text
cargo test -p arc-app                              132 passed; 0 failed; 13 ignored
cargo test -p arc-app -- --ignored                  13 passed; 0 failed
cargo test -p arc-core                              59 passed; 0 failed
cargo clippy -p arc-core -p arc-app --all-targets   exit 0
```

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
