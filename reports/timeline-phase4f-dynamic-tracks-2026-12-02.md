# Phase 4F — Dynamic track insertion and drag/drop

**Branch:** `feat/timeline-zoom-phase2b`
**Base:** `47761c2` (Phase 4E acceptance fixes 2)

## 1. Behaviour

- **Drop onto an existing compatible lane**: ordinary cross-track move (unchanged).
- **Drop into the gap between two lanes** (or above the first / below the last): a 1 pt neutral
  insertion line appears; releasing creates a new lane and moves the selection into it.
- New lanes take their type from the clip: video/image → a video track, audio → an audio track.
  Visual lanes stay above the main video, audio lanes below it; the main video stays unique.
- Effect/Sticker lanes are read-only and never host an insertion.
- Multi-selection keeps the existing single-delta move; an insertion is offered only when every
  selected clip shares the kind (otherwise the preview is invalid).
- No overlap is allowed; the Engine still validates and can reject.

## 2. Visual spec

- Normal state: unchanged lane background, spacing, heights and clip styling.
- During a move: the right-side lane backgrounds lift by a small uniform amount
  (`lane_bg_lifted`, +10 per channel); the fixed control column is painted separately and never
  lifts.
- Insertion line: 2 pt `INSERTION_LINE` (`#c8ccd2`, neutral white-grey) at the **geometric centre
  of the gap** between the two lanes (`gap_centre_y`), drawn only over the scrolling content (never
  the control column). It is deliberately distinct from the blue vertical `SNAP_GUIDE`.
- The dragged material is drawn in a **top-level overlay** (`draw_drag_overlay`, painted after every
  lane) with its real body, thumbnails/waveform, label and a white border at the target's full clip
  size. It is never drawn inside the source lane's clip rect, so a later lane's background cannot
  paint over it and clip it to one lane. For an insertion it is centred on the virtual new lane's
  gap centre. The original in place is faded toward the lane background (lower opacity).
- No volume line, fade diamonds or trim handles are drawn during a move.
- Everything reverts immediately when the drag ends or is cancelled.

## 2b. Empty-track lifecycle

Moving or deleting the last clip of an ordinary track reclaims that track in the **same atomic
Engine batch** (`with_reclaims` appends a `TrackRemove`). Kept tracks: the main video track,
user-created tracks (`Track.user_created`, set only by an explicit `TrackAdd`), locked tracks, and
Effect/Sticker presentation lanes (which are not core tracks). Tracks receiving a clip are never
reclaimed. Because it is a normal command in the batch, undo restores the lane and redo removes it
again, IDs are preserved, and the order is unchanged. This is not a UI-level hide.

## 3. Engineering

- The gesture only previews: `MoveDrag` carries `insertion`, `target_positions` and the resolved
  frame delta; nothing is created until release.
- Release commits one atomic Engine batch via `ProjectSession::insert_track_and_move`: a
  `TrackAdd` (generated `TrackId`, given index) followed by the `MoveClip`s into that id. One
  revision, one undo entry, one save. The Engine validates the whole batch.
- Esc cancels the gesture (`cancel_active_gestures`) and produces no project change.
- Track order is stable: `from_project` copies the core order unchanged; the insertion's core index
  is the number of core lanes above the gap. The Phase 4E refresh anchoring keeps presentation
  lanes in place, so stickers cannot drift below the audio lanes.
- Empty ordinary tracks are reclaimed through the Engine (see §2b), not hidden in the UI.
- Time snapping still applies on a lane drop; a new-lane drop uses the pointer's own frame (no
  snap), and the vertical insertion line is visually distinct from the horizontal-time snap guide.
- T4 (partial last thumbnail tile) is fixed: `thumbnail_sample_time_within` bounds the final tile's
  sample to the clip's effective interval.

## 4. Tests

```text
cargo test -p arc-app                              159 passed; 0 failed; 14 ignored
cargo test -p arc-app -- --ignored                  14 passed; 0 failed
cargo test -p arc-core                              59 passed; 0 failed
cargo clippy -p arc-core -p arc-app --all-targets   exit 0 (pre-existing warnings only)
```

New coverage:

- drop between lanes creates a lane, moves the clip, keeps audio below main, one undo entry;
- drop above the top lane creates a visual lane above main; main stays unique;
- an audio clip can never end up above main (illegal gap refused);
- Esc cancels an insertion with no lane and no history;
- insertion is one undo entry (undo removes lane + move, redo restores) and survives reopen;
- the insertion line is 2 pt, neutral white-grey (not the snap-guide blue), centred in the gap, and
  stays out of the control column;
- lane backgrounds lift only during a move and revert on release;
- `insert_track_and_move` is one revision/undo entry at the session level and survives reopen;
- the drag preview is drawn full clip height in the overlay (not clipped to the source lane);
- a user-created track survives becoming empty; the main track survives; a reclaim is one undo;
- partial last tile samples inside the clip (`partial_last_tile_samples_within_the_clip`);
- Phase 4E regressions (snap, audio move, trim clamping, scroll, conflict feedback) still pass.

## 5. Boundaries

- egui and the Engine architecture are unchanged; no new crates, no Ripple/auto-overwrite.
- No window automation or screenshots were used.
