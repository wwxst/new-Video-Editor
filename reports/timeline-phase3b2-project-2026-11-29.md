# Phase 3B.2 — Project Integration Cleanup

**Commit:** branch head at the time of this report
**Branch:** `feat/timeline-zoom-phase2b`

## 1. Completed

- Removed the local `AudioHistory` and its edit type. Audio undo/redo is Engine-only.
- The no-file demo is converted to a real in-memory `Project` and opened through
  `ProjectSession { Project + Engine }`; the app no longer has a second editing mechanism.
- `ProjectSession` now uses `arc_render::builtin::catalog()` instead of an empty
  `StaticCatalog`, preserving project validation against the formal effect registry.
- `TimelineModel::to_project` converts the demo lanes to real track/clip IDs; `from_project` maps
  real Core `ClipId`s back. `clip_ids` is the only lookup used for commands.
- `ProjectSession::save` uses the existing atomic `write_atomic` container path. Save failures are
  surfaced in the Inspector (`project_error`), not silently ignored.
- Undo/redo and accepted edits save the container. App close also calls `Shell::save`.

## 2. Actual CLI export verification

Added `arc-cli/tests/render_e2e.rs::audio_edits_change_exported_audio`:

1. Builds a real `.arcline` with a video clip and an audio clip.
2. Applies `audio.set_gain -60 dB` to both embedded-video audio and the standalone audio.
3. Runs the actual `arcline-cli render` process.
4. Decodes the exported audio and asserts RMS drops below `0.01`.
5. Reopens the same project, applies gain `0 dB` + `fade_in`/`fade_out` `1/4 s`.
6. Renders again, decodes the output and asserts the first sample is silent while later audio is
   present.

This is an end-to-end CLI export test of a modified, saved project, not a field-only check.

## 3. Tests

| Command | Result |
|---|---|
| `cargo test -p arc-app` | **82 passed**, 0 failed, 9 ignored |
| `cargo test -p arc-audio` | **5 passed** |
| `cargo test -p arc-cli --test render_e2e` | **7 passed** |
| `cargo test -p arc-cli --test preview` | **17 passed** |
| `cargo check -p arc-app` | pass, no warnings |

Existing `arc-app` visual/interaction tests remain green; the removed local-history test is replaced
by the project-session Engine test.

## 4. Clip identity

`TimelineModel` carries `clip_ids[track][clip]`; a gesture resolves the corresponding `ClipId` and
sends that to the Engine. The demo conversion assigns fresh stable IDs at creation; a file-backed
project uses the IDs loaded from its Project. There is no lookup by asset name or list position in
the command path. Existing move/trim/split features do not exist yet, so no position mutation can
silently reorder the mapping in this phase.

## 5. Explicitly deferred

- Real-time speaker output is not implemented.
- The preview panel is not wired to the existing `Editor`.
- Export UI is not added; export is verified through the CLI.
- These are recorded as later tasks; this report does not claim them.

## 6. Files

- `crates/arc-app/src/project_session.rs`
- `crates/arc-app/src/timeline/model.rs`
- `crates/arc-app/src/timeline/mod.rs`
- `crates/arc-app/src/timeline/audio.rs`
- `crates/arc-app/src/shell.rs`
- `crates/arc-app/src/app.rs`
- `crates/arc-audio/src/lib.rs`
- `crates/arc-cli/tests/render_e2e.rs`
- `docs/timeline-phase3b-audio-design.md`
- `docs/timeline-phase3b1-project-bridge.md`
- `reports/timeline-phase3b1-project-2026-11-29.md`
- `HANDOVER.md`
