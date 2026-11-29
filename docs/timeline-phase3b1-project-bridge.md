# Timeline Phase 3B.1 — Live Project Bridge

**Status:** implementation record, 2026-11-29
**Branch:** `feat/timeline-zoom-phase2b`

## Data chain

```
--project FILE
  → store::load_container
  → ProjectSession { Project, Engine, path, revision }
  → TimelineModel::from_project + clip_ids
  → Timeline ClipRef
  → ProjectSession::apply_audio (one ApplyRequest)
  → Engine snapshot
  → save_container
  → arc_audio::Mixer / arc_cli export
```

## Mapping

`TimelineModel::from_project` maps every core track/clip to a presentation lane/clip:

- `clip_ids[track][clip] = Some(ClipId)`; the mock has `None`.
- Audio/video/subtitle track kinds map to Audio/Video/Text; an all-image video track maps to Image.
- `clip.audio` is copied from `ClipAudio` for display only; after every engine edit/undo/redo the
  timeline calls `sync_audio_from_project`.
- Source paths are resolved against the project container directory.

## Gesture lifecycle

1. Begin: capture the pre-drag `ClipAudio` in the presentation model.
2. Move: update only the presentation preview; no Engine command.
3. Release: one `ApplyRequest` containing both `audio.set_gain` and `audio.set_fades` (when present)
   is applied. This is exactly one Engine history entry and one atomic save.
4. Escape: restore the pre-drag presentation value; no command is sent.
5. Undo/redo: `Engine::undo` / `Engine::redo`; then sync the model from the new snapshot.

## Save/reopen

The session calls `save_container` after an accepted batch, undo and redo, and the app calls
`Shell::save()` on close. A reopen loads the same `Project` and maps the same `ClipId`s back to the
timeline.

## AI Agent interface

Audio editing is already exposed by the existing public `Command` variants:

- `audio.set_gain`
- `audio.set_fades`

No second command or data model was introduced. A future agent submits the same `ApplyRequest` as
the UI.

## Known boundary

The app has no real-time audio output subsystem; the C4 preview remains visual. Actual mixed samples
are covered by `arc-audio` and the export path; speaker playback is not claimed by this change.
The no-project demo is converted to an in-memory `Project` and uses the same Engine; the local
gesture history was removed in Phase 3B.2.
