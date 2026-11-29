# Phase 3B.1 — Audio Project Data Bridge

**Commit:** branch head at the time of this report
**Branch:** `feat/timeline-zoom-phase2b`
**Status:** project bridge implemented; live speaker playback remains unresolved.

## 1. Implemented

- `ProjectSession` opens a `.arcline` container, creates the existing `Engine`, and owns the live
  `Project`.
- `TimelineModel::from_project` builds the lanes from the real sequence and records
  `clip_ids[track][clip] -> ClipId`.
- Audio gestures on a `--project` timeline send one `Engine::apply` batch on release:
  `audio.set_gain` + `audio.set_fades`.
- Undo/redo use `Engine::undo` / `Engine::redo` for both the file-backed project and the in-memory
  demo. The local `AudioHistory` has been removed.
- The session saves the container after an accepted batch, undo, redo, and app close.
- `Timeline` syncs its presentation `ClipAudio` back from the engine snapshot after every change.
- The existing `Command` API remains the AI-agent interface; no duplicate audio model was added.

## 2. Data path

```
ProjectSession::open
  load_container -> Project + revision
  Engine::new(project, revision, StaticCatalog::default())
Timeline::from_project
  TimelineModel::from_project(project, media_root)
  clip_ids populated from core ClipId
audio drag release
  ApplyRequest[
    AudioSetGain{clip, gain_db},
    AudioSetFades{clip, fade_in, fade_out}
  ]
  Engine::apply + confirm
  sync_audio_from_project
  save_container
undo/redo
  Engine::undo/redo -> sync_audio_from_project
```

## 3. Tests and actual audio verification

| Command | Result |
|---|---|
| `cargo test -p arc-app` | **83 passed**, 0 failed, 9 ignored |
| `cargo test -p arc-audio` | **5 passed** |
| `cargo test -p arc-cli --test render_e2e` | **6 passed** |

New project-session test:

- creates a real `.arcline` with an audio track/clip;
- applies gain `-6.0 dB`, fade-in `0.5 s`, fade-out `0.75 s` through `ProjectSession`;
- asserts the project snapshot and reopened file carry those exact `ClipAudio` values;
- asserts one undo entry, then undo/redo;
- reloads the container and checks `TimelineModel::from_project` maps the same `ClipId` and audio;
- removes the temporary container.

Actual sample-level audio verification now includes:

- `positions_gain_pan_fades_speed` — gain/pan and the command path to mixed samples;
- `fade_out_reaches_silence_at_the_clip_end` — the last mixed sample is silent;
- `video_track_embedded_audio_is_mixed` — a clip on a video track contributes samples.

These build a real `Project` with the same `audio.set_gain` / `audio.set_fades` commands and assert
samples, not fields. `arc-cli` export uses the same `Mixer` in one pass before muxing.

## 4. Unresolved

- **No real-time speaker playback:** the app has never had a cpal/audio-device output path. The C4
  preview is visual. The shared `Mixer` and export path are real and sample-verified, but “playing
  the timeline through speakers” is not implemented by this change. No UI screenshot is offered as
  proof of audio.
- **Demo project:** a timeline opened without `--project` is converted to an in-memory real
  `Project` and uses the same Engine; the local `AudioHistory` is gone.
- **App-side preview frame:** the shell currently does not render the existing `Editor` preview
  panel; this bridge changes the data/audio path, not the visual preview composition.
- Effects catalog: `ProjectSession` starts with the empty `StaticCatalog`; projects with effect
  instances may fail validation until the app installs the real catalog.
- Export is exercised through `arc-cli` and the shared `Mixer`; the app does not yet expose an export
  button.

## 5. Files

- `crates/arc-app/src/project_session.rs` (new)
- `crates/arc-audio/src/lib.rs` (include video-track embedded audio, fade/video sample tests)
- `crates/arc-app/src/timeline/model.rs`
- `crates/arc-app/src/timeline/mod.rs`
- `crates/arc-app/src/shell.rs`
- `crates/arc-app/src/app.rs`
- `crates/arc-app/src/main.rs`
- `docs/timeline-phase3b1-project-bridge.md`
- `docs/timeline-phase3b-audio-design.md`

Visual files (white envelope, grip, diamonds, gap) are unchanged.
