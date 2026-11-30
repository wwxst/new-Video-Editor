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

Executed 2026-11-30 on Windows, GNU Rust 1.100, pinned FFmpeg 9.1:

```text
cargo test -p arc-app                              123 passed; 0 failed; 13 ignored
cargo clippy -p arc-core -p arc-app --all-targets  exit 0
```

- Toolbar test covers disabled Undo/Redo clicks, split → toolbar Undo → toolbar Redo, and playhead preservation.
- Keyboard test covers Ctrl/Cmd+Z and Ctrl/Cmd+Shift+Z on a clip edit.
- `undo_and_redo_are_persisted_to_the_container` reopens the container after an undo and after a redo to prove both are saved.
- No GitHub status checks were queried in this environment.
