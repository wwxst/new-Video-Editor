# Phase 4E acceptance fixes 2 — 2026-12-02

**Branch:** `feat/timeline-zoom-phase2b`
**Base:** `939815f` (Phase 4E acceptance fixes 1)
**Scope:** only the four problems found in the second manual acceptance pass. No new features, no
Ripple/auto-overwrite, no track-design changes.

## 1. Track order no longer drifts across refreshes

`refresh_from_project` rebuilt the core lanes from the project, then re-inserted the read-only
Effect/Sticker lanes at their **old array index**. That index is not stable: the core track list
length changes between refreshes (moves, deletes, undo/redo), so every later index shifted and the
presentation lanes swapped position (`Stickers` jumped above `Images` after one refresh).

The lanes are now anchored to the `TrackId` of the nearest preceding core track and inserted right
after it (reverse order so several lanes sharing an anchor keep their sequence). Repeated refreshes
therefore keep the exact order; presentation lanes stay above the main video, audio lanes below.

`repeated_refreshes_preserve_track_order` runs eight refreshes on a session-backed mock project and
checks the full name order plus the above/below-main invariant. It was verified to fail against the
old index logic (`Stickers`/`Images` swap) and pass with the fix.

## 2. Cross-track conflict feedback

- A rejected move still shows a **lightweight red outline** (1.5 pt) with a faint tint on the
  target, plus the `NotAllowed` cursor.
- The Engine's raw error (ClipId, TrackId, `timeline.move_clip`, overlap internals) is no longer
  drawn on the clip. It is mapped by `user_facing_move_error` to a short message
  ("目标位置已有素材" etc.) shown once as a small floating hint near the pointer, clamped to the
  content area.
- Releasing over the conflict commits nothing: the preview is invalid, `finish_move_drag` returns
  early, the clip stays where it was, and no other clip is overwritten, deleted or moved.

`legal_cross_track_move_commits_on_release` and
`illegal_cross_track_move_keeps_the_clip_and_shows_a_short_hint` cover both paths, including the
"no raw Engine text / no history entry" assertions.

## 3. Audio controls stay out of the move preview

While a move is in flight, the volume line and fade diamonds are suppressed on the gesture's source
and target lanes (`move_covers_track`). The hover point follows the pointer onto the target track, so
without this the target clip's envelope was drawn over the move preview. Unrelated lanes keep their
controls. `move_hides_audio_controls_on_source_and_target_lanes` covers it.

## 4. market_crowd.mp4 black thumbnails

Investigated end to end with the real decoder, not the previous assumption:

- **Decode/PTS**: `VideoDecoder::frame_displayed_at` returns exact frames; the stream is CFR 24 fps,
  `start_pts = 0`, `duration = 4.5 s`. No error, no PTS drift.
- **The actual cause**: `market_crowd.mp4` opens on a genuine single black frame (a fade-in). Frame
  0 mean RGB = 0; frame 1 = 13; frame 12 = 124. The painter sampled the **start** of each tile's
  span, so a 40-frame tile (the default-zoom ~1.7 s tile) displayed that one black frame across its
  entire width — a large black patch, not a decode failure.
- **Fix**: `thumbnail_sample_time` samples the **midpoint** of a multi-frame tile; a 1-frame tile
  still samples the exact project-frame start (the preview/export contract, and the 1f alignment
  tests, are unchanged). Sampling the midpoint of the first 40-frame tile yields frame 20
  (mean 123) instead of the black frame 0. No frame is invented and clip timing is untouched.
- The prior `clamp_sample_to_media` end-of-stream handling stays; this is a separate cause.

## 5. Tests

```text
cargo test -p arc-app                              150 passed; 0 failed; 14 ignored
cargo test -p arc-app -- --ignored                  14 passed; 0 failed
cargo test -p arc-core                              59 passed; 0 failed
cargo clippy -p arc-app --all-targets               exit 0 (pre-existing warnings only)
```

## 6. Boundaries

- Snapping, undo/redo, saving and the visual design are unchanged.
- No Engine command/validation changes; the conflict hint only changes what the UI displays.
- No window automation or screenshots were used.
