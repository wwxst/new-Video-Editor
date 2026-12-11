//! Input gestures of `Timeline`: hit testing, selection, audio/trim/move drag planning and commits.

use super::*;

impl super::Timeline {
    /// Remove locked, hidden or disabled clips from the current selection. Runs before painting so
    /// a track state toggle cannot leave a stale white border.
    pub fn prune_selection(&mut self) {
        let model = &self.model;
        self.selection.retain(|id| {
            model.tracks.iter().any(|track| {
                track.clips.iter().any(|clip| {
                    clip.id.as_ref() == Some(id) && clip.enabled && track.visible && !track.locked
                })
            })
        });
    }

    /// One clip geometry at its current screen position. `has_audio` is precomputed for video.
    fn geometry_at(
        &self,
        lane: Rect,
        track_index: usize,
        clip_index: usize,
        origin: f32,
        view_start: f64,
        has_audio: bool,
    ) -> Option<ClipGeometry> {
        let track = self.model.tracks.get(track_index)?;
        let clip = track.clips.get(clip_index)?;
        // The clip's own kind gives its internal regions (video vs image), while the height is the
        // shared visual-media lane height.
        let kind = clip.kind;
        let clip_h = kind.clip_height();
        let clip_y = lane.top() + (lane.height() - clip_h) * 0.5;
        let x = origin + ((clip.start - view_start) as f32 * self.zoom);
        let w = (clip.duration as f32 * self.zoom).max(3.0);
        Some(interaction::clip_geometry(
            kind,
            Rect::from_min_size(egui::pos2(x, clip_y), Vec2::new(w, clip_h)),
            has_audio,
        ))
    }

    pub(super) fn clip_has_audio(&mut self, track_index: usize, clip_index: usize) -> bool {
        let Some(track) = self.model.tracks.get(track_index) else {
            return false;
        };
        let Some(clip) = track.clips.get(clip_index) else {
            return false;
        };
        if clip.kind == model::TrackKind::Audio {
            return true;
        }
        if clip.kind != model::TrackKind::Video {
            return false;
        }
        let Some(source) = clip.source.as_deref() else {
            return false;
        };
        self.media
            .as_mut()
            .is_some_and(|media| media.has_audio(source))
    }

    pub(super) fn clip_hit_at(
        &mut self,
        body: Rect,
        content: Rect,
        origin: f32,
        view_start: f64,
        pointer: egui::Pos2,
    ) -> Option<ClipHit> {
        let rows = self.lane_rows(body);
        for (track_index, lane) in rows.iter().enumerate() {
            let Some(track) = self.model.tracks.get(track_index) else {
                continue;
            };
            let (visible, locked, muted, clip_count) =
                (track.visible, track.locked, track.muted, track.clips.len());
            if !visible {
                continue;
            }
            for clip_index in 0..clip_count {
                if !self.model.tracks[track_index].clips[clip_index].enabled {
                    continue;
                }
                let has_audio = self.clip_has_audio(track_index, clip_index);
                let Some(g) = self.geometry_at(
                    *lane,
                    track_index,
                    clip_index,
                    origin,
                    view_start,
                    has_audio,
                ) else {
                    continue;
                };
                let r = ClipRef {
                    track: track_index,
                    clip: clip_index,
                };
                if let Some(mut hit) = interaction::hit_test_clip(r, &g, content, pointer, locked) {
                    // Audio controls live inside the audio region and upgrade the base Audio hit.
                    // They are inert for locked/muted clips and never overlap trim handles.
                    if !locked && !muted && has_audio && hit.zone == HitZone::Audio {
                        let clip = &self.model.tracks[track_index].clips[clip_index];
                        if let Some(c) = audio::controls(&g, &clip.audio, clip.duration) {
                            if let Some(zone) = audio::hit_test(&c, pointer) {
                                hit.zone = zone;
                            }
                        }
                    }
                    return Some(hit);
                }
            }
        }
        None
    }

    pub(super) fn marquee_hits(
        &mut self,
        body: Rect,
        content: Rect,
        origin: f32,
        view_start: f64,
        rect: Rect,
    ) -> Vec<ClipId> {
        let rows = self.lane_rows(body);
        let mut hits = Vec::new();
        for (track_index, lane) in rows.iter().enumerate() {
            let Some(track) = self.model.tracks.get(track_index) else {
                continue;
            };
            let (visible, locked, clip_count) = (track.visible, track.locked, track.clips.len());
            if !visible || locked {
                continue;
            }
            for clip_index in 0..clip_count {
                if !self.model.tracks[track_index].clips[clip_index].enabled {
                    continue;
                }
                let has_audio = self.clip_has_audio(track_index, clip_index);
                let Some(g) = self.geometry_at(
                    *lane,
                    track_index,
                    clip_index,
                    origin,
                    view_start,
                    has_audio,
                ) else {
                    continue;
                };
                if g.rect.intersect(content).intersects(rect)
                    && let Some(id) = self.model.tracks[track_index].clips[clip_index].id.clone()
                {
                    hits.push(id);
                }
            }
        }
        hits
    }

    /// Phase 3A pointer state: hover, click selection, Ctrl/Cmd multi-select and marquee. No drag,
    /// trim, split, snap or project mutation is performed here.
    pub(super) fn begin_audio_drag(&mut self, hit: ClipHit, start: egui::Pos2) {
        let Some(clip) = self
            .model
            .tracks
            .get(hit.r.track)
            .and_then(|t| t.clips.get(hit.r.clip))
        else {
            return;
        };
        if let Some(id) = self.clip_id(hit.r) {
            self.selection.select_only(id);
        }
        self.audio_drag = Some(AudioDrag {
            r: hit.r,
            zone: hit.zone,
            before: clip.audio,
            start,
        });
    }

    pub(super) fn update_audio_drag(&mut self, pointer: egui::Pos2) {
        let Some(drag) = self.audio_drag else {
            return;
        };
        let Some(clip) = self
            .model
            .tracks
            .get(drag.r.track)
            .and_then(|t| t.clips.get(drag.r.clip))
        else {
            return;
        };
        let delta = pointer - drag.start;
        let duration = clip.duration.max(0.0);
        let mut next = drag.before;
        match drag.zone {
            HitZone::Volume => {
                next.gain_db = (drag.before.gain_db - delta.y as f64 * 0.8)
                    .clamp(audio::DB_MIN, audio::DB_MAX);
            }
            HitZone::FadeIn => {
                let secs = (audio::time_secs(drag.before.fade_in)
                    + delta.x as f64 / self.zoom as f64)
                    .clamp(0.0, duration);
                next.fade_in = audio::secs_to_time(secs);
            }
            HitZone::FadeOut => {
                let secs = (audio::time_secs(drag.before.fade_out)
                    - delta.x as f64 / self.zoom as f64)
                    .clamp(0.0, duration);
                next.fade_out = audio::secs_to_time(secs);
            }
            _ => return,
        }
        if let Some(clip) = self
            .model
            .tracks
            .get_mut(drag.r.track)
            .and_then(|t| t.clips.get_mut(drag.r.clip))
        {
            clip.audio = next;
        }
    }

    pub(super) fn finish_audio_drag(&mut self) {
        let Some(drag) = self.audio_drag.take() else {
            return;
        };
        let Some(after) = self
            .model
            .tracks
            .get(drag.r.track)
            .and_then(|t| t.clips.get(drag.r.clip))
            .map(|c| c.audio)
        else {
            return;
        };
        if let Some(session) = self.session.clone()
            && let Some(id) = self.clip_id(drag.r)
        {
            let result = session.borrow_mut().apply_audio(id, after);
            if let Err(error) = result {
                self.project_error = Some(error.to_string());
            } else {
                self.project_error = None;
            }
            self.refresh_from_project();
            return;
        }
        self.restore_audio(drag);
    }

    fn restore_audio(&mut self, drag: AudioDrag) {
        if let Some(clip) = self
            .model
            .tracks
            .get_mut(drag.r.track)
            .and_then(|t| t.clips.get_mut(drag.r.clip))
        {
            clip.audio = drag.before;
        }
    }

    /// Cancel transient previews before changing the project history. A preview must never be
    /// committed against a snapshot that has just been undone or redone.
    pub(super) fn cancel_active_gestures(&mut self) -> bool {
        let mut cancelled = false;
        self.snap_guide = None;
        self.end_drag_scroll_state();
        if self.move_drag.take().is_some() {
            cancelled = true;
        }
        if let Some(drag) = self.trim_drag.take() {
            self.restore_trim(&drag);
            cancelled = true;
        }
        if let Some(drag) = self.audio_drag.take() {
            self.restore_audio(drag);
            cancelled = true;
        }
        if let Some(marquee) = self.marquee.take() {
            self.selection = marquee.before;
            cancelled = true;
        }
        cancelled
    }

    pub(super) fn undo_history(&mut self) {
        if self.cancel_active_gestures() {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        if !session.borrow().can_undo() {
            return;
        }
        if let Err(error) = session.borrow_mut().undo() {
            self.project_error = Some(error.to_string());
        } else {
            self.project_error = None;
        }
        self.refresh_from_project();
    }

    pub(super) fn redo_history(&mut self) {
        if self.cancel_active_gestures() {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        if !session.borrow().can_redo() {
            return;
        }
        if let Err(error) = session.borrow_mut().redo() {
            self.project_error = Some(error.to_string());
        } else {
            self.project_error = None;
        }
        self.refresh_from_project();
    }

    pub(super) fn begin_trim_drag(&mut self, hit: ClipHit, start: egui::Pos2) {
        let Some(id) = self.clip_id(hit.r) else {
            return;
        };
        if !self.selection.is_primary(&id) {
            return;
        }
        let Some(clip) = self
            .model
            .tracks
            .get(hit.r.track)
            .and_then(|t| t.clips.get(hit.r.clip))
        else {
            return;
        };
        let edge = if hit.zone == HitZone::TrimLeft {
            arc_core::Edge::In
        } else {
            arc_core::Edge::Out
        };
        self.snap_guide = None;
        self.trim_drag = Some(TrimDrag {
            r: hit.r,
            edge,
            original: clip.clone(),
            start_pointer_x: start.x,
            start_scroll_x: self.scroll.x,
            delta_frames: 0,
            valid: true,
            validated: None,
            validated_deltas: std::collections::HashMap::new(),
            error: None,
        });
    }

    fn restore_trim(&mut self, drag: &TrimDrag) {
        if let Some(clip) = self
            .model
            .tracks
            .get_mut(drag.r.track)
            .and_then(|t| t.clips.get_mut(drag.r.clip))
        {
            *clip = drag.original.clone();
        }
    }

    pub(super) fn update_trim_drag(&mut self, pointer: egui::Pos2, body: Rect, content: Rect) {
        let Some(mut drag) = self.trim_drag.take() else {
            return;
        };
        // Only leaving vertically ends the gesture. Horizontally the pointer may sit over the
        // cover or control column; the edge auto-scroll keeps the edge under it and the delta is
        // clamped by the legal boundary, so a normal boundary drag never fails.
        if pointer.y < body.top() || pointer.y > body.bottom() {
            drag.valid = false;
            drag.error = Some("Pointer outside the timeline".into());
            drag.validated = None;
            self.snap_guide = None;
            self.restore_trim(&drag);
            self.trim_drag = Some(drag);
            return;
        }
        let rate = self.model.frame_rate;
        let fps = rate.rate().to_f64_lossy();
        // The view may have auto-scrolled under the pointer, so include the scroll delta: the
        // trimmed edge tracks the pointer instead of lagging behind the moving view.
        let effective_x = pointer.x.clamp(content.left(), content.right());
        let pointer_dx =
            (effective_x - drag.start_pointer_x + (self.scroll.x - drag.start_scroll_x)) as f64;
        let raw_delta = ((pointer_dx / self.zoom as f64) * fps).round() as i64;
        // Clamp the pointer offset to the largest legal edge before validating. The Engine keeps
        // its own final check; this only makes the preview stop at the boundary instead of
        // rejecting it, so a clip cannot jump back and no raw `SourceRangeExceeded` reaches the
        // user. Snap candidates are already validated, so they stay inside these bounds too.
        let raw_delta = self.clamp_trim_delta(&drag, raw_delta);
        let snap_key = (pointer_dx, self.snap, self.zoom.to_bits());
        if drag.validated == Some(snap_key) {
            self.trim_drag = Some(drag);
            return;
        }

        let orig_start_frame = self.frame_of(drag.original.start_time).unwrap_or(0);
        let orig_end_frame = drag
            .original
            .start_time
            .checked_add(drag.original.duration_time)
            .ok()
            .and_then(|end| self.frame_of(end))
            .unwrap_or(orig_start_frame + 1);
        let candidates =
            self.trim_snap_candidates(&drag, pointer_dx, orig_start_frame, orig_end_frame);
        // Only validate the offsets whose screen distance is within the radius. The fallback to
        // the rounded pointer position is validated once, separately, below.
        let mut chosen = None;
        for (delta, guide) in candidates {
            match self.trim_preview_cached(&mut drag, delta) {
                Ok(preview) => {
                    chosen = Some((delta, Some(guide), preview));
                    break;
                }
                Err(_) => continue,
            }
        }
        let (final_delta, guide, preview) = match chosen {
            Some(chosen) => chosen,
            None => match self.trim_preview_cached(&mut drag, raw_delta) {
                Ok(preview) => (raw_delta, None, preview),
                Err(error) => {
                    drag.valid = false;
                    drag.error = Some(error);
                    drag.validated = Some(snap_key);
                    drag.delta_frames = raw_delta;
                    self.snap_guide = None;
                    self.restore_trim(&drag);
                    self.trim_drag = Some(drag);
                    return;
                }
            },
        };
        drag.delta_frames = final_delta;
        drag.valid = true;
        drag.error = None;
        drag.validated = Some(snap_key);
        self.snap_guide = guide;
        if let Some(clip) = self
            .model
            .tracks
            .get_mut(drag.r.track)
            .and_then(|t| t.clips.get_mut(drag.r.clip))
        {
            clip.start = preview.start.to_f64_lossy();
            clip.start_time = preview.start;
            clip.duration = preview.duration.to_f64_lossy();
            clip.duration_time = preview.duration;
            clip.source_in = preview.source_in;
        }
        self.trim_drag = Some(drag);
    }

    pub(super) fn finish_trim_drag(&mut self) {
        self.snap_guide = None;
        self.end_drag_scroll_state();
        let Some(drag) = self.trim_drag.take() else {
            return;
        };
        let changed = drag.original.start_time
            != self.model.tracks[drag.r.track].clips[drag.r.clip].start_time
            || drag.original.duration_time
                != self.model.tracks[drag.r.track].clips[drag.r.clip].duration_time
            || drag.original.source_in
                != self.model.tracks[drag.r.track].clips[drag.r.clip].source_in;
        if !drag.valid || !changed {
            self.restore_trim(&drag);
            return;
        }
        let Some(session) = self.session.clone() else {
            self.restore_trim(&drag);
            return;
        };
        let Some(id) = self.clip_id(drag.r) else {
            self.restore_trim(&drag);
            return;
        };
        let clip = &self.model.tracks[drag.r.track].clips[drag.r.clip];
        let to = if drag.edge == arc_core::Edge::In {
            clip.start_time
        } else {
            clip.start_time
                .checked_add(clip.duration_time)
                .unwrap_or(clip.start_time)
        };
        if let Err(error) = session.borrow_mut().trim_clip(id, drag.edge, to) {
            self.project_error = Some(error.to_string());
        } else {
            self.project_error = None;
        }
        self.refresh_from_project();
    }

    /// Playhead snapped to the nearest project frame, as the exact time the Engine needs.
    fn playhead_frame_time(&self) -> Option<Time> {
        let micros = (self.model.playhead.max(0.0) * 1_000_000.0).round() as i64;
        let at = Time::new(micros, 1_000_000).ok()?;
        let frame = self
            .model
            .frame_rate
            .frame_at(at, arc_core::Round::Nearest)
            .ok()?;
        Some(self.model.frame_rate.time_of_frame(frame))
    }

    /// Rebuild the timeline after an edit made outside it (the player's transform gestures go
    /// through the same session). Keeps selection, view and playhead.
    pub fn reload_from_session(&mut self) {
        self.refresh_from_project();
    }

    fn frame_of(&self, time: Time) -> Option<i64> {
        self.model
            .frame_rate
            .frame_at(time, arc_core::Round::Nearest)
            .ok()
    }

    /// Times a drag may snap to: the playhead plus the edges of real clips that are not part of
    /// the current gesture. Main-track edges are included like every other visible track.
    fn snap_targets(&self, exclude: &[ClipId]) -> Vec<Time> {
        let mut targets = Vec::new();
        if let Some(playhead) = self.playhead_frame_time() {
            targets.push(playhead);
        }
        for track in &self.model.tracks {
            if track.id.is_none() || !track.visible {
                continue;
            }
            if matches!(
                track.kind(),
                Some(model::TrackKind::Effect | model::TrackKind::Sticker)
            ) {
                continue;
            }
            for clip in &track.clips {
                let Some(id) = &clip.id else {
                    continue;
                };
                if exclude.iter().any(|excluded| excluded == id) {
                    continue;
                }
                targets.push(clip.start_time);
                if let Ok(end) = clip.start_time.checked_add(clip.duration_time) {
                    targets.push(end);
                }
            }
        }
        targets
    }

    /// Snap candidates for the given moving edges, sorted by screen distance. The threshold is a
    /// constant number of logical pixels, so zoom changes how many frames are reachable, not how
    /// close the pointer must be in screen space.
    ///
    /// `pointer_dx` is the *unrounded* horizontal pointer displacement from the gesture origin, in
    /// points. Measuring against it keeps the radius honest: rounding to a frame first can move
    /// the measured position by up to half a frame, which at high zoom is far wider than 8 pt.
    ///
    /// Targets are collected once per call and duplicate frame offsets are dropped before the
    /// caller validates them, so a multi-selection never rescans every track per selected edge and
    /// never runs the same Engine dry run twice for one offset.
    fn snap_candidates(
        &self,
        edges: &[i64],
        pointer_dx: f64,
        exclude: &[ClipId],
    ) -> Vec<(i64, Time)> {
        if !self.snap || edges.is_empty() {
            return Vec::new();
        }
        let pixels_per_frame = self.zoom as f64 / self.model.frame_rate.rate().to_f64_lossy();
        if !pixels_per_frame.is_finite() || pixels_per_frame <= 0.0 {
            return Vec::new();
        }
        // Collect and convert the targets once per candidate pass, not once per moving edge.
        let targets: Vec<(i64, Time)> = self
            .snap_targets(exclude)
            .into_iter()
            .filter_map(|target| self.frame_of(target).map(|frame| (frame, target)))
            .collect();
        let mut candidates: Vec<(i64, Time, f64)> = Vec::new();
        for &edge in edges {
            for &(target_frame, target) in &targets {
                let delta = target_frame - edge;
                let distance_px = (pointer_dx - delta as f64 * pixels_per_frame).abs();
                if distance_px <= SNAP_DISTANCE_PX as f64 + SNAP_EPSILON_PX {
                    candidates.push((delta, target, distance_px));
                }
            }
        }
        candidates.sort_by(|a, b| {
            a.2.total_cmp(&b.2)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.0.cmp(&b.0))
        });
        // Keep only the nearest target for each frame offset. A plain `dedup_by_key` only sees
        // adjacent entries, and two edges can produce the same offset with a nearer third one
        // between them, so dedup against a set while preserving the nearest-first order.
        let mut seen_delta = std::collections::HashSet::new();
        candidates.retain(|(delta, _, _)| seen_delta.insert(*delta));
        candidates
            .into_iter()
            .map(|(delta, target, _)| (delta, target))
            .collect()
    }

    fn move_snap_candidates(&self, drag: &MoveDrag, pointer_dx: f64) -> Vec<(i64, Time)> {
        let exclude: Vec<ClipId> = drag.items.iter().map(|item| item.id.clone()).collect();
        let mut edges = Vec::with_capacity(drag.items.len() * 2);
        for item in &drag.items {
            if let Some(frame) = self.frame_of(item.start) {
                edges.push(frame);
            }
            if let Some(frame) = self.frame_of(item.end) {
                edges.push(frame);
            }
        }
        let limit = self.max_move_delta(drag);
        self.snap_candidates(&edges, pointer_dx, &exclude)
            .into_iter()
            .filter(|(delta, _)| *delta <= limit)
            .collect()
    }

    pub(super) fn max_move_delta(&self, drag: &MoveDrag) -> i64 {
        let last = drag
            .items
            .iter()
            .filter_map(|item| self.frame_of(item.end))
            .max()
            .unwrap_or(0);
        self.model.frame_rate.max_frames() - last
    }

    fn trim_snap_candidates(
        &self,
        drag: &TrimDrag,
        pointer_dx: f64,
        orig_start: i64,
        orig_end: i64,
    ) -> Vec<(i64, Time)> {
        let edge = match drag.edge {
            arc_core::Edge::In => orig_start,
            arc_core::Edge::Out => orig_end,
        };
        let exclude: Vec<ClipId> = drag.original.id.clone().into_iter().collect();
        self.snap_candidates(&[edge], pointer_dx, &exclude)
            .into_iter()
            .filter(|(delta, _)| match drag.edge {
                arc_core::Edge::In => {
                    let start = orig_start + delta;
                    start >= 0 && start <= orig_end - 1
                }
                arc_core::Edge::Out => orig_end + delta >= orig_start + 1,
            })
            .collect()
    }

    /// Largest legal trim offset for the dragged edge, in project frames.
    ///
    /// All the hard limits are folded in here: the source's real media duration (via its probe and
    /// its `speed`), the neighbouring clips on the same track, timeline zero and the one-frame
    /// minimum. The Engine still performs the final validation; this keeps the *preview* inside
    /// the legal range so the edge stops at the boundary instead of jumping back with an error.
    pub(super) fn clamp_trim_delta(&self, drag: &TrimDrag, delta: i64) -> i64 {
        let rate = self.model.frame_rate;
        let Some(orig_start) = self.frame_of(drag.original.start_time) else {
            return delta;
        };
        let Some(orig_end) = drag
            .original
            .start_time
            .checked_add(drag.original.duration_time)
            .ok()
            .and_then(|end| self.frame_of(end))
        else {
            return delta;
        };
        match drag.edge {
            arc_core::Edge::Out => {
                let mut max_end = rate.max_frames();
                // Neighbouring clip on the same track bounds the out edge.
                if let Some(next_start) = self.next_clip_start_frame(drag.r) {
                    max_end = max_end.min(next_start);
                }
                // Real media duration bounds the source range: source_out <= duration, where
                // source_out = source_in + duration * speed. Solve for the timeline end frame.
                // Unprobed media cannot prove any extension, so its bound is the current end:
                // the edge stops instead of the Engine rejecting and the clip jumping back.
                match self.source_limit(drag.r) {
                    SourceLimit::Unbounded => {}
                    SourceLimit::Unknown => max_end = max_end.min(orig_end),
                    SourceLimit::Duration(media) => {
                        let fps = rate.rate().to_f64_lossy();
                        let remaining_source = media
                            .checked_sub(drag.original.source_in)
                            .unwrap_or(Time::ZERO)
                            .to_f64_lossy();
                        let max_timeline =
                            remaining_source / drag.original.speed.to_f64_lossy().max(1e-9);
                        let source_frames = (max_timeline * fps).floor().max(1.0) as i64;
                        max_end = max_end.min(orig_start + source_frames);
                    }
                }
                let min_end = orig_start + 1;
                let target_end = orig_end + delta;
                (target_end.clamp(min_end, max_end.max(min_end))) - orig_end
            }
            arc_core::Edge::In => {
                let mut min_start = 0i64;
                // Previous clip's end bounds the in edge.
                if let Some(prev_end) = self.prev_clip_end_frame(drag.r) {
                    min_start = min_start.max(prev_end);
                }
                // The source handle bounds how far left the in edge can go: source_in >= 0 after a
                // shift of `delta * speed`. Stills and generated text have no finite source, so
                // they can extend left through any blank space instead.
                if matches!(
                    self.source_limit(drag.r),
                    SourceLimit::Duration(_) | SourceLimit::Unknown
                ) {
                    let source_frames = (drag.original.source_in.to_f64_lossy()
                        * rate.rate().to_f64_lossy())
                        / drag.original.speed.to_f64_lossy().max(f64::MIN_POSITIVE);
                    let by_handle = orig_start - source_frames.floor() as i64;
                    min_start = min_start.max(by_handle);
                }
                let max_start = orig_end - 1;
                let target_start = orig_start + delta;
                (target_start.clamp(min_start.min(max_start), max_start)) - orig_start
            }
        }
    }

    /// Earliest start frame of any other clip on `r`'s track that begins at or after this clip's
    /// start. Order-independent: the track's clip vector is not guaranteed to be sorted.
    fn next_clip_start_frame(&self, r: ClipRef) -> Option<i64> {
        let track = self.model.tracks.get(r.track)?;
        let this_start = self.frame_of(track.clips.get(r.clip)?.start_time)?;
        track
            .clips
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != r.clip)
            .filter_map(|(_, clip)| self.frame_of(clip.start_time))
            .filter(|&frame| frame >= this_start)
            .min()
    }

    /// Latest end frame of any other clip on `r`'s track that ends at or before this clip's
    /// start. Only those clips can block the in edge; a neighbour that starts later is irrelevant.
    fn prev_clip_end_frame(&self, r: ClipRef) -> Option<i64> {
        let track = self.model.tracks.get(r.track)?;
        let this_start = self.frame_of(track.clips.get(r.clip)?.start_time)?;
        track
            .clips
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != r.clip)
            .filter_map(|(_, clip)| {
                clip.start_time
                    .checked_add(clip.duration_time)
                    .ok()
                    .and_then(|end| self.frame_of(end))
            })
            .filter(|&end| end <= this_start)
            .max()
    }

    /// How the clip's source duration bounds an outward trim.
    fn source_limit(&self, r: ClipRef) -> SourceLimit {
        let Some(clip) = self
            .model
            .tracks
            .get(r.track)
            .and_then(|t| t.clips.get(r.clip))
        else {
            return SourceLimit::Unbounded;
        };
        // Text/effect/sticker clips and stills have no finite source.
        if !matches!(
            clip.kind,
            model::TrackKind::Video | model::TrackKind::Image | model::TrackKind::Audio
        ) {
            return SourceLimit::Unbounded;
        }
        let (Some(id), Some(session)) = (clip.id.as_ref(), self.session.as_ref()) else {
            return SourceLimit::Unbounded;
        };
        let project = session.borrow().project();
        let Some(sequence) = project.sequence() else {
            return SourceLimit::Unbounded;
        };
        for track in &sequence.tracks {
            for core in &track.clips {
                if &core.id != id {
                    continue;
                }
                let Some(asset) = core.asset.as_ref().and_then(|a| project.assets.get(a)) else {
                    return SourceLimit::Unbounded;
                };
                if asset.kind == arc_core::model::AssetKind::Image {
                    return SourceLimit::Unbounded;
                }
                return match &asset.probe {
                    Some(probe) => SourceLimit::Duration(probe.duration),
                    None => SourceLimit::Unknown,
                };
            }
        }
        SourceLimit::Unbounded
    }

    /// Preview plus Engine dry run for one trim offset, memoized per gesture. Candidates are tried
    /// nearest first, so without the cache a pointer jitter inside the same frame would re-run the
    /// same dry runs on every repaint.
    fn trim_preview_cached(
        &self,
        drag: &mut TrimDrag,
        delta_frames: i64,
    ) -> Result<TrimPreview, String> {
        if let Some(result) = drag.validated_deltas.get(&delta_frames) {
            return result.clone();
        }
        let result = self
            .trim_preview(drag, delta_frames)
            .and_then(|preview| self.check_trim_preview(drag, &preview).map(|_| preview));
        drag.validated_deltas.insert(delta_frames, result.clone());
        result
    }

    fn trim_preview(&self, drag: &TrimDrag, delta_frames: i64) -> Result<TrimPreview, String> {
        let rate = self.model.frame_rate;
        let orig_start_frame = self
            .frame_of(drag.original.start_time)
            .ok_or_else(|| "Source range is invalid".to_string())?;
        let origin_end = drag
            .original
            .start_time
            .checked_add(drag.original.duration_time)
            .map_err(|_| "Source range is invalid".to_string())?;
        let orig_end_frame = self
            .frame_of(origin_end)
            .ok_or_else(|| "Source range is invalid".to_string())?;
        let (start_frame, end_frame) = match drag.edge {
            arc_core::Edge::In => (
                (orig_start_frame + delta_frames).min(orig_end_frame - 1),
                orig_end_frame,
            ),
            arc_core::Edge::Out => (
                orig_start_frame,
                (orig_end_frame + delta_frames).max(orig_start_frame + 1),
            ),
        };
        let new_start = rate.time_of_frame(start_frame);
        let new_end = rate.time_of_frame(end_frame);
        let new_duration = new_end
            .checked_sub(new_start)
            .map_err(|_| "Duration must be positive".to_string())?;
        let new_source_in = if drag.edge == arc_core::Edge::In {
            // Generated text and still images have no finite source. Their `source_in` is zero and
            // must stay zero when the in edge extends left; deriving it from the timeline shift
            // creates a negative source position and makes the Engine reject a legal trim.
            if matches!(self.source_limit(drag.r), SourceLimit::Unbounded) {
                drag.original.source_in
            } else {
                let shift = new_start
                    .checked_sub(drag.original.start_time)
                    .map_err(|_| "Source range is invalid".to_string())?;
                shift
                    .checked_mul(drag.original.speed)
                    .ok()
                    .and_then(|delta| drag.original.source_in.checked_add(delta).ok())
                    .ok_or_else(|| "Source range is invalid".to_string())?
            }
        } else {
            drag.original.source_in
        };
        let to = if drag.edge == arc_core::Edge::In {
            new_start
        } else {
            new_end
        };
        Ok(TrimPreview {
            start: new_start,
            duration: new_duration,
            source_in: new_source_in,
            to,
        })
    }

    fn check_trim_preview(&self, drag: &TrimDrag, preview: &TrimPreview) -> Result<(), String> {
        let Some(session) = &self.session else {
            return Err("No live project session".into());
        };
        let Some(id) = self.clip_id(drag.r) else {
            return Err("Source range is invalid".into());
        };
        session.borrow_mut().check_trim(id, drag.edge, preview.to)
    }

    /// True when the clip may be edited from the timeline: its track is a live, unlocked, visible
    /// core track and the clip itself is enabled. Effect/Sticker lanes stay read-only.
    fn clip_editable(&self, r: ClipRef) -> bool {
        let Some(track) = self.model.tracks.get(r.track) else {
            return false;
        };
        if track.locked || !track.visible || track.id.is_none() {
            return false;
        }
        if matches!(
            track.kind(),
            Some(model::TrackKind::Effect | model::TrackKind::Sticker)
        ) {
            return false;
        }
        let Some(clip) = track.clips.get(r.clip) else {
            return false;
        };
        clip.enabled && clip.id.is_some()
    }

    /// Split every editable selected clip whose interior contains the playhead. Clips not under
    /// the playhead are skipped, so a multi-selection never produces zero-length parts.
    pub(super) fn split_selection(&mut self) {
        let Some(at) = self.playhead_frame_time() else {
            return;
        };
        let mut clips = Vec::new();
        for id in self.selection.items().iter() {
            let Some(r) = self.clip_ref(id) else {
                continue;
            };
            if !self.clip_editable(r) {
                continue;
            }
            let Some(clip) = self
                .model
                .tracks
                .get(r.track)
                .and_then(|track| track.clips.get(r.clip))
            else {
                continue;
            };
            let Some(end) = clip.start_time.checked_add(clip.duration_time).ok() else {
                continue;
            };
            if at > clip.start_time && at < end {
                clips.push(id.clone());
            }
        }
        if clips.is_empty() {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        if let Err(error) = session.borrow_mut().split_clips(clips, at) {
            self.project_error = Some(error.to_string());
        } else {
            self.project_error = None;
        }
        self.refresh_from_project();
    }

    /// Delete every editable selected clip in one batch. `Ripple::None` keeps later clips and the
    /// empty track in place; the refresh drops deleted IDs from the selection.
    pub(super) fn delete_selection(&mut self) {
        let clips: Vec<ClipId> = self
            .selection
            .items()
            .iter()
            .filter(|id| self.clip_ref(id).is_some_and(|r| self.clip_editable(r)))
            .cloned()
            .collect();
        if clips.is_empty() {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        if let Err(error) = session.borrow_mut().remove_clips(clips) {
            self.project_error = Some(error.to_string());
        } else {
            self.project_error = None;
        }
        self.refresh_from_project();
    }

    pub(super) fn begin_move_drag(
        &mut self,
        hit: ClipHit,
        start: egui::Pos2,
        body: Rect,
        origin: f32,
        view_start: f64,
    ) {
        let Some(id) = self.clip_id(hit.r) else {
            return;
        };
        if !self.selection.contains(&id) {
            self.selection.select_only(id.clone());
        }
        let rows = self.lane_rows(body);
        // Screen rect of every clip, captured once: the previews keep their offsets from the
        // grabbed clip for the whole gesture.
        let track_count = self.model.tracks.len();
        let mut rects: Vec<Vec<Option<Rect>>> = Vec::with_capacity(track_count);
        for track_index in 0..track_count {
            let clip_count = self.model.tracks[track_index].clips.len();
            let mut track_rects = Vec::with_capacity(clip_count);
            for clip_index in 0..clip_count {
                let has_audio = self.clip_has_audio(track_index, clip_index);
                let lane = rows.get(track_index).copied().unwrap_or(Rect::NOTHING);
                track_rects.push(
                    self.geometry_at(lane, track_index, clip_index, origin, view_start, has_audio)
                        .map(|g| g.rect),
                );
            }
            rects.push(track_rects);
        }
        let clip_rect = |r: ClipRef| {
            rects
                .get(r.track)
                .and_then(|track| track.get(r.clip))
                .copied()
                .flatten()
        };
        let Some(grabbed_rect) = clip_rect(hit.r) else {
            return;
        };
        let mut items = Vec::new();
        let mut item_offsets = Vec::new();
        for selected in self.selection.items().iter() {
            let Some(r) = self.clip_ref(selected) else {
                continue;
            };
            let Some(track) = self.model.tracks.get(r.track) else {
                continue;
            };
            let Some(clip) = track.clips.get(r.clip) else {
                continue;
            };
            let Some(clip_id) = clip.id.clone() else {
                continue;
            };
            if track.id.is_none() {
                continue;
            }
            let Some(end) = clip.start_time.checked_add(clip.duration_time).ok() else {
                continue;
            };
            // Keep the selection's internal layout: every preview keeps its offset from the
            // grabbed clip and then follows the pointer with the same grab offset.
            let offset = clip_rect(r)
                .map(|rect| rect.min - grabbed_rect.min)
                .unwrap_or(Vec2::ZERO);
            items.push(MoveItem {
                r,
                id: clip_id,
                kind: clip.kind,
                start: clip.start_time,
                end,
            });
            item_offsets.push(offset);
        }
        if items.is_empty() {
            return;
        }
        self.snap_guide = None;
        let grabbed_kind = self
            .model
            .tracks
            .get(hit.r.track)
            .and_then(|track| track.clips.get(hit.r.clip))
            .map(|clip| clip.kind)
            .unwrap_or(model::TrackKind::Video);
        let positions = items.iter().map(|item| Some(item.r.track)).collect();
        self.move_drag = Some(MoveDrag {
            items,
            base_track: hit.r.track,
            start_pointer: start,
            pointer: start,
            ghost_clamp_x: 0.0,
            start_scroll_x: self.scroll.x,
            grab_offset: egui::vec2(start.x - grabbed_rect.min.x, start.y - grabbed_rect.min.y),
            item_offsets,
            grab_height: grabbed_rect.height(),
            zone: Zone::of_kind(grabbed_kind),
            last_centre_y: grabbed_rect.center().y,
            line_up: false,
            line_down: false,
            delta_frames: 0,
            target_track: hit.r.track,
            new_track: None,
            target_positions: positions,
            push: Vec::new(),
            plan: Vec::new(),
            valid: true,
            validated: None,
            validated_deltas: std::collections::HashMap::new(),
            validation_error: None,
        });
    }

    pub(super) fn update_move_drag(&mut self, pointer: egui::Pos2, body: Rect, content: Rect) {
        // Auto-scroll already ran for this frame before the view was resolved in `ui()`. The
        // pointer-to-time mapping below uses that same scroll offset, so preview and commit agree.
        let Some(mut drag) = self.move_drag.take() else {
            return;
        };
        drag.pointer = pointer;
        // The vertical axis may leave the body: crossing a region boundary is exactly the gesture
        // that opens a new lane. Horizontally the pointer may also leave the content area; the
        // gesture stays valid and the time is clamped/advanced by the scroll instead of failing.
        let rows = self.lane_rows(body);
        // Time offset from the gesture start. The view may have auto-scrolled under the pointer,
        // so the scroll delta is added: a still pointer over a scrolling view moves the material
        // forward by exactly the scrolled distance.
        // Once the pointer passes either content edge, auto-scroll carries the movement. Clamp the
        // coordinate used for time so the drag stops exactly when scrolling reaches its limit.
        let effective_x = pointer.x.clamp(content.left(), content.right());
        let pointer_dx =
            (effective_x - drag.start_pointer.x + (self.scroll.x - drag.start_scroll_x)) as f64;
        // Target start = original start + time offset, never below zero. With several selected
        // clips the earliest one limits the whole group, preserving their relative spacing.
        let rate = self.model.frame_rate.rate().to_f64_lossy();
        let raw_delta = ((pointer_dx / self.zoom as f64) * rate).round() as i64;
        let earliest = drag
            .items
            .iter()
            .filter_map(|item| self.frame_of(item.start))
            .min()
            .unwrap_or(0);
        let raw_delta = raw_delta.clamp(-earliest, self.max_move_delta(&drag));
        // When the pointer travels further left than the clamped time allows, keep the ghost on
        // the legal boundary by shifting it right by the leftover screen distance.
        let clamped_pointer_dx = raw_delta as f64 * self.zoom as f64 / rate;
        drag.ghost_clamp_x = ((pointer_dx - clamped_pointer_dx) as f32).min(0.0);
        // The material's own vertical centre is the single trigger basis. The ghost keeps the grab
        // offset, so this is the centre of what the user sees under the cursor, not the pointer.
        let centre_y = drag.pointer.y - drag.grab_offset.y + drag.grab_height * 0.5;
        let bounds = zone_bounds(&self.model.tracks, drag.zone);
        let top_y = gap_centre_y(&rows, bounds.top_gap);
        let bottom_y = gap_centre_y(&rows, bounds.bottom_gap);
        // A line only opens on a *crossing* of its boundary, so the initial drag shows none. The
        // main track's visual material is special: it starts below the middle region's lower
        // boundary (the gap above main), so the downward trigger is the main lane's own bottom
        // edge. The line itself still sits at the region boundary above main, never in the audio
        // region or below main. Once opened a line stays until release, whichever side the
        // material returns to.
        let down_trigger_y = if drag.zone == Zone::Middle
            && self
                .model
                .tracks
                .get(drag.base_track)
                .is_some_and(|track| track.main)
        {
            rows.get(drag.base_track)
                .map_or(bottom_y, |row| row.bottom())
        } else {
            bottom_y
        };
        if drag.last_centre_y > top_y && centre_y <= top_y {
            drag.line_up = true;
        }
        if drag.last_centre_y < down_trigger_y && centre_y >= down_trigger_y {
            drag.line_down = true;
        }
        drag.last_centre_y = centre_y;
        let lane = lane_at_y(&rows, centre_y);
        let key = (
            lane,
            drag.line_up,
            drag.line_down,
            pointer_dx,
            self.snap,
            self.zoom.to_bits(),
        );
        if drag.validated == Some(key) {
            self.move_drag = Some(drag);
            return;
        }
        self.resolve_drag_drop(&mut drag, &rows, centre_y, bounds, pointer_dx, raw_delta);
        drag.validated = Some(key);
        self.move_drag = Some(drag);
    }

    /// Resolve the current material position into exactly one drop: an ordinary move onto a
    /// compatible lane of the same region, or one new lane at the crossed region boundary.
    ///
    /// A boundary that the material currently sits on or beyond only creates when its line was
    /// opened by a crossing. Otherwise the drop is an ordinary move if the centre is over a lane
    /// of the region (this is what keeps a horizontal main-track drag a move), and invalid when it
    /// is not: a clip that starts below the lower boundary (on main) cannot create a lane by
    /// dragging further down.
    fn resolve_drag_drop(
        &mut self,
        drag: &mut MoveDrag,
        rows: &[Rect],
        centre_y: f32,
        bounds: ZoneBounds,
        pointer_dx: f64,
        raw_delta: i64,
    ) {
        drag.new_track = None;
        // The main track's visual material is special: its downward trigger is the main lane's own
        // bottom edge, and the same edge decides the drop. `lane_at_y` extends half a gap past the
        // lane bottom, so without this check a centre exactly on that edge would still resolve to
        // main and silently become an ordinary move. The drop uses the trigger itself, never the
        // lane tolerance: at or past the bottom edge it creates one lane above main.
        let main_row = self
            .model
            .tracks
            .get(drag.base_track)
            .is_some_and(|track| track.main)
            .then(|| rows.get(drag.base_track))
            .flatten();
        if drag.zone == Zone::Middle
            && drag.line_down
            && main_row.is_some_and(|row| centre_y >= row.bottom())
            && let Some(new_track) = insertion_at(&self.model.tracks, drag.zone, bounds.bottom_gap)
        {
            drag.target_track = new_track.view_slot.min(rows.len().saturating_sub(1));
            drag.new_track = Some(new_track);
            self.resolve_new_track_preview(drag, raw_delta);
            return;
        }
        // Otherwise a compatible lane of the material's own region always wins: even after the
        // centre has passed a boundary (an auxiliary clip over the main track), releasing on that
        // lane is an ordinary move. Presentation lanes are not targets.
        let lane = lane_at_y(rows, centre_y);
        let same_zone = lane.filter(|index| {
            self.model
                .tracks
                .get(*index)
                .is_some_and(|track| is_core_lane(track) && Zone::of_track(track) == drag.zone)
        });
        if let Some(lane) = same_zone {
            drag.target_track = lane;
            self.resolve_lane_preview(drag, lane, pointer_dx, raw_delta);
            return;
        }
        let top_y = gap_centre_y(rows, bounds.top_gap);
        let bottom_y = gap_centre_y(rows, bounds.bottom_gap);
        let side = DropSide::of(centre_y, top_y, bottom_y);
        let create = match side {
            DropSide::Above if drag.line_up => Some(bounds.top_gap),
            DropSide::Below if drag.line_down => Some(bounds.bottom_gap),
            _ => None,
        };
        if let Some(gap) = create
            && let Some(new_track) = insertion_at(&self.model.tracks, drag.zone, gap)
        {
            drag.target_track = new_track.view_slot.min(rows.len().saturating_sub(1));
            drag.new_track = Some(new_track);
            self.resolve_new_track_preview(drag, raw_delta);
            return;
        }
        drag.valid = false;
        drag.validation_error = Some("无法在此处放置素材".into());
        drag.target_positions = drag.items.iter().map(|_| None).collect();
        drag.push.clear();
        drag.plan.clear();
        self.snap_guide = None;
    }

    /// Preview creating the single new lane under an `Outside` pointer.
    fn resolve_new_track_preview(&mut self, drag: &mut MoveDrag, raw_delta: i64) {
        let Some(new_track) = drag.new_track else {
            drag.valid = false;
            drag.validation_error = Some("无法在此处新建轨道".into());
            drag.target_positions = drag.items.iter().map(|_| None).collect();
            drag.push.clear();
            drag.plan.clear();
            self.snap_guide = None;
            return;
        };
        // Time snapping still applies so the committed start matches the snap guide.
        let (delta, guide) = self.snapped_delta(drag, raw_delta);
        drag.delta_frames = delta;
        self.snap_guide = guide;
        // Every selected clip must fit the new lane's single type.
        let lane_kind = |kind: model::TrackKind| {
            if kind == model::TrackKind::Image {
                model::TrackKind::Video
            } else {
                kind
            }
        };
        let same_kind = drag
            .items
            .iter()
            .all(|item| lane_kind(item.kind) == lane_kind(new_track.kind));
        drag.valid = same_kind;
        drag.validation_error = if same_kind {
            None
        } else {
            Some("多选素材类型不一致".into())
        };
        drag.target_positions = if same_kind {
            drag.items
                .iter()
                .map(|_| Some(new_track.view_slot))
                .collect()
        } else {
            drag.items.iter().map(|_| None).collect()
        };
        drag.push.clear();
        drag.plan.clear();
    }

    /// Snap a frame offset with the same 8 pt screen radius as an ordinary move.
    fn snapped_delta(&self, drag: &MoveDrag, raw_delta: i64) -> (i64, Option<Time>) {
        if !self.snap {
            return (raw_delta, None);
        }
        let pointer_dx =
            raw_delta as f64 * self.zoom as f64 / self.model.frame_rate.rate().to_f64_lossy();
        self.move_snap_candidates(drag, pointer_dx)
            .first()
            .map(|(delta, guide)| (*delta, Some(*guide)))
            .unwrap_or((raw_delta, None))
    }

    /// Preview a move onto an existing lane: snap, compute the push, and validate the whole batch
    /// (dragged clips plus every displaced clip) with an Engine dry run.
    fn resolve_lane_preview(
        &mut self,
        drag: &mut MoveDrag,
        target: usize,
        pointer_dx: f64,
        raw_delta: i64,
    ) {
        let mut chosen: Option<(i64, Option<Time>, MovePlan)> = None;
        for (delta, guide) in self.move_snap_candidates(drag, pointer_dx) {
            if self.validate_move_cached(drag, delta, target).is_ok()
                && let Ok(plan) = self.plan_move(drag, delta, target)
            {
                chosen = Some((delta, Some(guide), plan));
                break;
            }
        }
        if chosen.is_none() {
            match (
                self.plan_move(drag, raw_delta, target),
                self.validate_move_cached(drag, raw_delta, target),
            ) {
                (Ok(plan), Ok(())) => chosen = Some((raw_delta, None, plan)),
                (Err(error), _) | (_, Err(error)) => {
                    drag.valid = false;
                    drag.validation_error = Some(user_facing_move_error(&error));
                    drag.delta_frames = raw_delta;
                    drag.target_positions = drag.items.iter().map(|_| None).collect();
                    drag.push.clear();
                    drag.plan.clear();
                    self.snap_guide = None;
                    return;
                }
            }
        }
        let Some((delta, guide, plan)) = chosen else {
            return;
        };
        drag.delta_frames = plan.delta_frames;
        drag.valid = true;
        drag.validation_error = None;
        drag.target_positions = plan.positions;
        drag.push = plan.push;
        // When tail snapping changes the effective offset, the guide marks the absolute landing
        // time of the single moved clip, not its displacement from the grab.
        self.snap_guide = if plan.delta_frames == delta {
            guide
        } else {
            plan.moves.first().map(|(_, _, start)| *start)
        };
        drag.plan = plan.moves;
    }

    /// Build the exact Engine batch for a move: the dragged clips plus every clip they displace.
    ///
    /// Push is applied per destination track. A displaced clip starts at the end of the interval
    /// that covers it, and clips after it cascade right — never overwritten, deleted, or moved to
    /// another track. Only geometry is computed here; the Engine dry run validates the batch.
    fn plan_move(
        &self,
        drag: &MoveDrag,
        delta_frames: i64,
        target_track: usize,
    ) -> Result<MovePlan, String> {
        let shift = target_track as isize - drag.base_track as isize;
        // Single-clip, same-track overlap uses tail snapping: the clip snaps just after the
        // overlapped neighbour instead of swapping or pushing it. Multi-selection and cross-track
        // moves keep the existing plan.
        // The tail helper works in absolute timeline time; the rest of this function works with
        // a relative frame offset from each clip's original start. Convert to absolute, snap, then
        // convert back, so the two units never mix.
        let (delta_frames, delta) = if drag.items.len() == 1 && shift == 0 {
            let item = &drag.items[0];
            let requested_start = item
                .start
                .checked_add(self.model.frame_rate.time_of_frame(delta_frames))
                .map_err(|_| "Target time is invalid".to_string())?;
            let tail = self.same_track_tail_time(drag, requested_start)?;
            let tail_frames = self
                .frame_of(tail)
                .ok_or_else(|| "Target time is invalid".to_string())?;
            let origin_frames = self
                .frame_of(item.start)
                .ok_or_else(|| "Target time is invalid".to_string())?;
            let relative = tail_frames - origin_frames;
            (relative, self.model.frame_rate.time_of_frame(relative))
        } else {
            (
                delta_frames,
                self.model.frame_rate.time_of_frame(delta_frames),
            )
        };
        let moving: std::collections::HashSet<ClipId> =
            drag.items.iter().map(|item| item.id.clone()).collect();
        // Destination track and destination interval of every dragged item.
        let mut destinations: Vec<(usize, Time, Time)> = Vec::with_capacity(drag.items.len());
        let mut positions = Vec::with_capacity(drag.items.len());
        let mut moves = Vec::with_capacity(drag.items.len());
        for item in &drag.items {
            let index = item.r.track as isize + shift;
            if index < 0 || index as usize >= self.model.tracks.len() {
                return Err("Target track is outside the timeline".into());
            }
            let index = index as usize;
            let track = &self.model.tracks[index];
            if !track.visible || track.locked || !track.can_accept_persisted(item.kind) {
                return Err("Target track is not compatible".into());
            }
            let start = item
                .start
                .checked_add(delta)
                .map_err(|_| "Target time is invalid".to_string())?;
            if start.is_negative() {
                return Err("Target time is invalid".into());
            }
            let duration = item
                .end
                .checked_sub(item.start)
                .map_err(|_| "Target time is invalid".to_string())?;
            let end = start
                .checked_add(duration)
                .map_err(|_| "Target time is invalid".to_string())?;
            let Some(track_id) = track.id.clone() else {
                return Err("Target track is not persisted".into());
            };
            destinations.push((index, start, end));
            positions.push(Some(index));
            moves.push((item.id.clone(), track_id, start));
        }
        // A multi-selection may not land on itself.
        for a in 0..destinations.len() {
            for b in (a + 1)..destinations.len() {
                let (ta, sa, ea) = destinations[a];
                let (tb, sb, eb) = destinations[b];
                if ta == tb && sa < eb && sb < ea {
                    return Err("Target position is already occupied".into());
                }
            }
        }
        // Push the clips already on each destination track.
        let mut push = Vec::new();
        let mut pushed_tracks: Vec<usize> =
            destinations.iter().map(|(track, _, _)| *track).collect();
        pushed_tracks.sort_unstable();
        pushed_tracks.dedup();
        for track_index in pushed_tracks {
            let track = &self.model.tracks[track_index];
            let Some(track_id) = track.id.clone() else {
                return Err("Target track is not persisted".into());
            };
            let landings: Vec<(Time, Time)> = destinations
                .iter()
                .filter(|(index, _, _)| *index == track_index)
                .map(|(_, start, end)| (*start, *end))
                .collect();
            let mut cursor: Option<Time> = None;
            for (clip_index, clip) in track.clips.iter().enumerate() {
                let Some(clip_id) = clip.id.clone() else {
                    continue;
                };
                if moving.contains(&clip_id) {
                    continue;
                }
                let duration = clip.duration_time;
                let mut start = clip.start_time;
                // Resolve every overlap with a landing interval and with the previous clip,
                // repeating until stable: a push can expose the clip to the next obstacle.
                loop {
                    let mut shifted = false;
                    for (landing_start, landing_end) in &landings {
                        let end = start
                            .checked_add(duration)
                            .map_err(|_| "Target time is invalid".to_string())?;
                        if start < *landing_end && end > *landing_start {
                            start = *landing_end;
                            shifted = true;
                        }
                    }
                    if let Some(previous_end) = cursor
                        && start < previous_end
                    {
                        start = previous_end;
                        shifted = true;
                    }
                    if !shifted {
                        break;
                    }
                }
                let end = start
                    .checked_add(duration)
                    .map_err(|_| "Target time is invalid".to_string())?;
                if start != clip.start_time {
                    push.push((track_index, clip_index, start));
                    moves.push((clip_id, track_id.clone(), start));
                }
                cursor = Some(end);
            }
        }
        Ok(MovePlan {
            moves,
            positions,
            push,
            delta_frames,
        })
    }

    /// Tail-snap offset for a single clip dragged on its own track.
    ///
    /// If the requested start overlaps an existing clip B, C's start becomes B's end (snapped
    /// back to a project frame). Later clips are never moved. If the snapped C would overlap
    /// another clip, the drop is invalid and the caller restores the original position.
    fn same_track_tail_time(&self, drag: &MoveDrag, requested: Time) -> Result<Time, String> {
        let Some(item) = drag.items.first() else {
            return Ok(requested);
        };
        let duration = item
            .end
            .checked_sub(item.start)
            .map_err(|_| "Target time is invalid".to_string())?;
        let requested_end = requested
            .checked_add(duration)
            .map_err(|_| "Target time is invalid".to_string())?;
        let Some(track) = self.model.tracks.get(item.r.track) else {
            return Ok(requested);
        };
        // Pick the first clip whose interval overlaps the requested one. There is no directional
        // preference and no search for another gap: one collision decides one tail snap.
        let obstacle = track.clips.iter().find(|clip| {
            if clip.id.as_ref() == Some(&item.id) {
                return false;
            }
            let Ok(end) = clip.start_time.checked_add(clip.duration_time) else {
                return false;
            };
            requested < end && requested_end > clip.start_time
        });
        let Some(obstacle) = obstacle else {
            return Ok(requested);
        };
        let tail = obstacle
            .start_time
            .checked_add(obstacle.duration_time)
            .map_err(|_| "Target time is invalid".to_string())?;
        // Frame alignment: the Engine works in project frames, so the tail is rounded to the
        // nearest frame before building the command.
        let tail_frames = self
            .frame_of(tail)
            .ok_or_else(|| "Target time is invalid".to_string())?;
        let tail_time = self.model.frame_rate.time_of_frame(tail_frames);
        // If the tail-snapped C collides with any other clip, the drop stays invalid.
        let tail_end = tail_time
            .checked_add(duration)
            .map_err(|_| "Target time is invalid".to_string())?;
        let conflicts = track.clips.iter().any(|clip| {
            if clip.id.as_ref() == Some(&item.id) {
                return false;
            }
            let Ok(end) = clip.start_time.checked_add(clip.duration_time) else {
                return false;
            };
            tail_time < end && tail_end > clip.start_time
        });
        if conflicts {
            return Err("目标位置已有素材".into());
        }
        Ok(tail_time)
    }

    /// Engine dry run for one move offset on one target track, memoized per gesture.
    fn validate_move_cached(
        &self,
        drag: &mut MoveDrag,
        delta_frames: i64,
        target_track: usize,
    ) -> Result<(), String> {
        if let Some(result) = drag.validated_deltas.get(&(target_track, delta_frames)) {
            return result.clone();
        }
        let result = match self.plan_move(drag, delta_frames, target_track) {
            Ok(plan) => self.check_plan(&plan),
            Err(error) => Err(error),
        };
        drag.validated_deltas
            .insert((target_track, delta_frames), result.clone());
        result
    }

    fn check_plan(&self, plan: &MovePlan) -> Result<(), String> {
        let Some(session) = &self.session else {
            return Err("No live project session".into());
        };
        session.borrow_mut().check_moves(plan.moves.clone())
    }

    pub(super) fn finish_move_drag(&mut self) {
        self.snap_guide = None;
        self.end_drag_scroll_state();
        let Some(drag) = self.move_drag.take() else {
            return;
        };
        let Some(session) = self.session.clone() else {
            return;
        };
        let delta = self.model.frame_rate.time_of_frame(drag.delta_frames);

        if let Some(new_track) = drag.new_track {
            // Creating a lane is always a real change, even at the original frame offset.
            if !drag.valid {
                return;
            }
            let mut starts = Vec::with_capacity(drag.items.len());
            for item in &drag.items {
                let Ok(start) = item.start.checked_add(delta) else {
                    return;
                };
                starts.push((item.id.clone(), start));
            }
            let core_kind = core_kind_for(new_track.kind);
            let result = session.borrow_mut().insert_track_and_move(
                core_kind,
                new_track.core_index,
                starts,
                drag.delta_frames >= 0,
            );
            if let Err(error) = result {
                self.project_error = Some(error.to_string());
            } else {
                self.project_error = None;
            }
            self.refresh_from_project();
            return;
        }

        if !drag.valid {
            return;
        }
        // A click without motion (or a drag that ends where it started) commits nothing.
        if drag.delta_frames == 0 && drag.push.is_empty() && drag.target_track == drag.base_track {
            return;
        }
        let mut moves = drag.plan.clone();
        if moves.is_empty() {
            // Nothing resolved (for example a zero-distance click): nothing to commit.
            return;
        }
        order_moves(&mut moves, drag.delta_frames >= 0);
        let result = session.borrow_mut().apply_moves(moves);
        if let Err(error) = result {
            self.project_error = Some(error.to_string());
        } else {
            self.project_error = None;
        }
        self.refresh_from_project();
    }
}
