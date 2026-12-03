# Phase 4F — Dynamic track insertion and drag/drop

**Branch:** `feat/timeline-zoom-phase2b`
**Base:** `47761c2` (Phase 4E acceptance fixes 2)

## 1. Behaviour

- **Drop onto an existing compatible, conflict-free lane**: ordinary cross-track move.
- **Drop onto an incompatible lane or an occupied time position** (or near/inside the gap between
  lanes): a new-lane insertion is offered from the nearest legal gap to the pointer, biased by the
  drag direction and bounded to at most one lane height away. No "not compatible" text is shown and
  the floating preview stays valid. Releasing creates the lane and moves the selection into it.
- **Horizontal drag that stays on the source lane** never creates a new lane (even when the time
  position is occupied); it stays an ordinary move.
- **Video and Image are one visual-media lane type**: they mix on one lane (including the main
  track) and move between each other's lanes without a type rejection. Each clip keeps its own
  `AssetKind`/`TrackKind` for decoding, thumbnails, audio and trim rules. The shared
  `CoreTrackKind::Video` is reused; no new core type is added.
- Visual lanes stay above the main video, audio lanes below it; the main video stays unique;
  Effect/Sticker lanes stay read-only; emptied ordinary lanes are reclaimed (§2b).
- No overlap is ever auto-overwritten, and an insertion never jumps to a lane far from the pointer.
- The Engine still validates the whole batch; the preview uses the same dry run and time snapping.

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
- Time snapping applies on both a lane drop and a new-lane drop (`snap_insertion_delta` reuses the
  same 8 pt screen radius and nearest target), so the floating preview matches the committed start.
  The horizontal insertion line is visually distinct from the vertical time-snap guide.
- The placement resolver (`resolve_insertion_for`) prefers an ordinary move when the lane under the
  pointer is compatible and its time position is conflict-free (memoized Engine dry run); only
  otherwise does it choose the nearest legal insertion gap.
- T4 (partial last thumbnail tile) is fixed: `thumbnail_sample_time_within` bounds the final tile's
  sample to the clip's effective interval.

## 4. Tests

```text
cargo test -p arc-app                              168 passed; 0 failed; 14 ignored
cargo test -p arc-app -- --ignored                  14 passed; 0 failed
cargo test -p arc-core                              59 passed; 0 failed
cargo clippy -p arc-core -p arc-app --all-targets   exit 0 (pre-existing warnings only)
```

New coverage:

- drop between lanes creates a lane, moves the clip, keeps audio below main, one undo entry;
- drop above the top lane creates a visual lane above main; main stays unique;
- an audio clip can never end up above main (illegal gap refused);
- an occupied compatible lane offers an insertion instead of a conflict (no error text, blocker
  untouched);
- an incompatible lane (audio onto the main video lane) offers an insertion, preview stays valid;
- a pointer near the boundary (inside an incompatible lane, not the exact gap) still finds one;
- a same-lane horizontal drag never inserts a lane;
- video and image share a visual lane and move between lanes without a type rejection;
- a mixed video+image lane round-trips asset kinds through `to_project`/`from_project`;
- Esc cancels an insertion with no lane and no history;
- insertion is one undo entry (undo removes lane + move, redo restores) and survives reopen;
- the insertion line is 2 pt, neutral white-grey (not the snap-guide blue), centred in the gap, and
  stays out of the control column;
- lane backgrounds lift only during a move and revert on release;
- `insert_track_and_move` is one revision/undo entry at the session level and survives reopen;
- the drag preview is drawn full clip height in the overlay (not clipped to the source lane);
- a user-created track survives becoming empty; the main track survives; a reclaim is one undo;
- partial last tile samples inside the clip (`partial_last_tile_samples_within_the_clip`);
- Phase 4E regressions (snap, audio move, trim clamping, scroll) still pass.

## 5. Boundaries

- egui and the Engine architecture are unchanged; no new crates, no Ripple/auto-overwrite.
- No window automation or screenshots were used.
