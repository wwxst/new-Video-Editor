# Phase 4E acceptance fixes — 2026-12-02

**Branch:** `feat/timeline-zoom-phase2b`
**Base:** `43b6716` (Phase 4E snap architecture review)
**Scope:** only the problems found in manual acceptance. No new features, no visual or Engine
architecture changes.

## 1. Outward trim stops at the legal boundary

`Timeline::clamp_trim_delta` clamps the pointer offset to the largest legal edge *before* the
preview and the Engine dry run, so the edge stops instead of being rejected and jumping back.

Bounds folded in, for both edges:

- **Source duration** — from the clip's asset probe: `source_in + duration × speed ≤ media`.
- **Unknown media duration** — no extension is provable, so the out edge stops at its current end
  (previously this surfaced as a raw `SourceRangeExceeded` refusal).
- **Neighbouring clips** — the out edge stops at the next clip's start; the in edge stops at the
  previous clip's end (order-independent scan, the clip vector is not assumed sorted).
- **Timeline zero** — the in edge cannot go below frame 0.
- **One-frame minimum** — enforced as before.

The Engine `dry_run` and `TrimClip` remain the final authority; this only keeps the preview inside
the range the Engine already accepts, so no English error text reaches the user and the committed
position is still the exact project-frame time.

## 2. Standalone audio clips move again

`audio::hit_test` used a ±4 pt band around the volume line, so a drag just below the line near the
centre was silently a volume gesture and the clip never slid. The band is now ±2 pt; the fade
diamonds (node ±2 pt) and the 18 pt volume grip still take the pointer. Everything else in the
audio region falls through to a normal clip move. The design doc is updated to match.

## 3. Black thumbnail tiles at trim edges

Two causes, both addressed without faking frames:

- A frame-quantised clip can be one frame longer than its container. The final tile then samples
  past the media end; the decoder returns end-of-stream and the tile stayed black. Thumbnail
  sample times are now clamped to the real media duration (`media_duration` +
  `clamp_sample_to_media`), so the tile shows the real last frame.
- End-of-stream was treated as a *terminal* path failure, which marked the whole file "media
  unavailable". It is now per-time (`FrameError::EndOfStream` → non-terminal `Event::Failed`):
  only that sample is skipped, the rest of the clip keeps decoding. Genuine decode errors stay
  terminal.

## 4. Scroll bounds match the painted viewport

`max_scroll` was measured against `canvas` (the full canvas) while the canvas paints into
`body_rect` = canvas − 9 pt scrollbar strips. That 9 pt mismatch hid the bottom of the last lane
and clipped the final clip under the vertical bar.

- One viewport is used everywhere: `content_viewport` = body right of the fixed control column,
  inside the scrollbar strips.
- Scroll clamping (`ui`), wheel clamping, scrollbar thumb geometry, scrollbar drag mapping and the
  show/hide test all use `max_scroll(viewport)`.
- The horizontal bar now spans only the scrolling content, not the fixed column, so its hit area
  cannot steal clicks from the track controls above it.
- The left control column still scrolls in lockstep because `lane_rows` already shares one list.

No hard-coded offsets and no lane-height changes.

## 5. Tests

```text
cargo test -p arc-app                              145 passed; 0 failed; 14 ignored
cargo test -p arc-app -- --ignored                  14 passed; 0 failed
cargo test -p arc-core                              59 passed; 0 failed
cargo clippy -p arc-core -p arc-app --all-targets   exit 0 (pre-existing warnings only)
```

New coverage:

- outward trim clamps to the real media duration (`source_out == media`);
- outward trim clamps to the next clip; left trim clamps to the previous clip;
- unprobed media outward trim holds at the edge with no raw error and still trims inward;
- waveform-body drag moves the clip and does not change gain (real hit test + press dispatch);
- final thumbnail tile of every demo video decodes (real media, `--ignored`);
- thumbnail sample clamp unit test;
- scroll to bottom (scrollbar drag and wheel) shows the last lane fully; scroll to right shows the
  final clip clear of the vertical bar.

## 6. Boundaries

- Snapping, undo/redo, saving and the visual design are unchanged.
- The Engine command set and validation are unchanged; the clamp only narrows what the UI previews.
- No window automation or screenshots were used.
