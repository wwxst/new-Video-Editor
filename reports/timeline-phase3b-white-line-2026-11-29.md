# Timeline Phase 3B — Volume Grip White Line

**Date:** 2026-11-29
**Scope:** visual-only change to the volume control node.
**Branch:** `feat/timeline-zoom-phase2b`

## 1. Change

The directional chevron is removed. The volume control is now a pure-white horizontal grip line:

- 16 pt wide, 2.2 pt thick at rest, 2.6 pt while hovered/dragged;
- rounded ends; 18 × 18 pt hit box;
- no arrow, base, fill, shadow or glow;
- floats directly on the white volume envelope.

The fade diamonds are also white now: 10 × 10 outlines with a transparent centre, 1.2 pt at rest
and 1.7 pt while active. The envelope stroke is split 6 pt either side of each diamond so the line
does not cross the transparent centre. The Inspector, dB range, model, undo/redo, mixer and export
are unchanged.

## 2. Actual running screenshot

Hovering the audio clip; the grip, envelope and fade diamonds are all white, and the envelope
stops at the diamond edges:

![white line](screenshots/p3b-diamond-gap.png)

The screenshot was taken from the real app with a temporary capture-state pose to set the timeline
scroll. That hook has been removed.

## 3. Tests

| Command | Result |
|---|---|
| `cargo test -p arc-app` | **82 passed**, 0 failed, 9 ignored |

The existing volume drag, hit priority, fade drag, undo/redo, mute/lock/disable and zoom tests all
pass. The removed direction test was specific to the discarded chevron.

## 4. Files

- `crates/arc-app/src/timeline/audio.rs` — white grip drawing, 18 pt hit node
- `crates/arc-app/src/timeline/mod.rs` — draw call passes drag activity
- `docs/timeline-phase3b-audio-design.md`
- `reports/screenshots/p3b-white-line-hover.png`

No Engine, Mixer, Export, Phase 3A, fade-node, Inspector, data-model or undo/redo changes.
