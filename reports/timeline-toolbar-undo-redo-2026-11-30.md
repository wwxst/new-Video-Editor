# Timeline toolbar Undo / Redo repair

**Branch:** `fix/timeline-toolbar-undo-redo`
**Base:** `6b589e4` (Phase 4D)

## Changes

- Connected toolbar Undo and Redo to the same `ProjectSession` / Engine history used by keyboard shortcuts.
- Added `ProjectSession::can_redo`; toolbar controls are disabled when their corresponding history stack is empty.
- Replaced the audio-only-named handlers with project-wide undo/redo handlers. Both operations refresh the complete timeline snapshot, preserving playhead and still-valid selection IDs.
- Keyboard shortcuts (`Ctrl/Cmd+Z`, `Ctrl/Cmd+Shift+Z`, `Ctrl/Cmd+Y`) now share the same handlers as the toolbar.
- Undo/redo first cancel transient move, trim, audio, or marquee previews so history cannot change underneath an active gesture.
- Added regression tests for toolbar enabled/disabled behavior, split undo/redo through the toolbar, and keyboard undo/redo of clip edits.

## Scope

This is a focused follow-up to Phase 4D. It does not change split/fade/transition semantics and does not start Phase 4E.

## Verification

- Regression tests were added, but the Rust test suite was not executed in this environment.
- The branch currently has no reported GitHub status checks or workflow runs.
- Before merge, run `cargo test -p arc-app` and `cargo clippy -p arc-core -p arc-app --all-targets`.
