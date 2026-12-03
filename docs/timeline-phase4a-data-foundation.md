# Timeline Phase 4A — Data Foundation

**Status:** implementation record, 2026-11-29
**Branch:** `feat/timeline-zoom-phase2b`

## View structures

`TimelineModel`/`Track`/`Clip` now expose stable view aliases `TimelineView`/`TrackView`/`ClipView`.

- `TrackView.id: Option<TrackId>`, `core_kind`, `main`, `locked`, `visible`, `muted`.
- `ClipView.id: Option<ClipId>`, `start_time: Time`, `duration_time: Time`, `source_in: Time`,
  `speed: Ratio`, plus the existing f64 `start`/`duration` used only for painting.
- Selection is rebuilt by `ClipId`; a `ClipRef` is a transient drawing index, not persistent
  identity.

## Time

The demo conversion no longer uses `fps.round()`. `to_project` writes the exact `start_time`/
`duration_time`/`source_in`/`speed` fields. `from_project` loads exact core `Time` values. A test
covers 24/25/30/29.97/59.94 fps.

## Track rules

- Empty core tracks are retained in the view; an empty UI track has no content kind until a clip
  arrives, matching the existing lane rule.
- Video and image assets stay on core Video tracks. Since Phase 4F they are one visual-media lane
  type: video and image clips may mix on one lane (including the main track), the lane reports
  `Video`, and each clip keeps its own kind/`AssetKind` for decoding, thumbnails, audio and trim.
  (Older projects with separate all-image and video lanes still load unchanged.)
- Effect/Sticker remain presentation-only and are **not** converted to Subtitle titles. They are
  carried across snapshot refreshes as read-only lanes.
### Empty-lane rule and core kind

An empty UI lane has no presentation type and keeps the 24 pt untyped height. The core
`TrackKind` is still persisted on the track and is the authoritative first-content constraint:
an empty Audio lane cannot accept a Video clip merely because it has no visible clips. New lanes
get their core kind when created, and moving into an existing empty lane requires a matching
`core_kind`. Changing an empty lane's persisted kind is not done by silent UI mutation; it needs an
explicit track operation in a later phase. This is the formal resolution of the "empty lane is
untyped" versus persisted `TrackKind` conflict.

- `Track.main` is persisted in core with `#[serde(default)]`, so old projects without the field
  load as non-main. `track.set_properties { main }` can set exactly one main video track; validation
  rejects a non-video or a second main track.

## Refresh

`Timeline::refresh_from_project` rebuilds the full view from the Engine snapshot after audio edits,
undo and redo. It preserves zoom/scroll (Timeline fields), playhead, and surviving selection/
primary by `ClipId`; removed clips simply fall out of the selection. Effect/Sticker lanes are
reinserted at their previous positions.

## Media sampling

Thumbnail sampling and waveform envelope reads now apply `source_in + local_time * speed`;
`draw_waveform_bars` takes separate source and timeline positions so fades still use timeline time.

## Save state

`ProjectSession` carries a dirty flag. A successful save clears it; a save failure leaves it set,
and the error is retained for the Inspector. `ProjectSession::apply`/undo/redo return the save error
separately from Engine command failure. The container writes remain atomic via `write_atomic`.

## Current boundary

Phase 4A does not implement move/trim/split/delete UI. The refresh path is ready for those commands,
but the command-to-view rebuild is exercised through the audio edit/undo tests; the structural
commands will call the same refresh in 4B–4D.
