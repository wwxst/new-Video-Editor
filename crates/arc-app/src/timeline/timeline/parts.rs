//! Construction, the session bridge, selection and the Inspector of `Timeline`.
//!
//! Moved verbatim out of `mod.rs`; a child module can see the private fields declared there.

use super::*;

impl super::Timeline {
    /// Build the demo timeline as a real Project + Engine session.
    pub fn from_model(model: TimelineModel) -> Timeline {
        let (project, ids) = model.to_project();
        Timeline::from_project_parts(model, project, ids)
    }

    /// Attach a live demo session to an already-converted project and its view IDs.
    ///
    /// `to_project` returns IDs parallel to the view tracks/clips; the caller may have added real
    /// probe metadata to the project before the session is created (the demo reads the real media
    /// headers in `ProjectSession::demo`).
    pub(super) fn from_project_parts(
        model: TimelineModel,
        project: arc_core::model::Project,
        ids: Vec<Vec<Option<ClipId>>>,
    ) -> Timeline {
        // `to_project` pushes core tracks bottom→top while the view lists lanes top→bottom, so the
        // core ids/kinds must be matched to view lanes in reverse.
        let track_ids: Vec<_> = project
            .sequence()
            .map(|seq| seq.tracks.iter().rev().map(|t| t.id.clone()).collect())
            .unwrap_or_default();
        let core_kinds: Vec<_> = project
            .sequence()
            .map(|seq| seq.tracks.iter().rev().map(|t| t.kind).collect())
            .unwrap_or_default();
        let session =
            Some(ProjectSession::demo(project, std::path::Path::new(".")).expect("demo session"));
        let mut timeline = Timeline::default();
        timeline.model = model;
        let mut track_ids = track_ids.into_iter();
        let mut core_kinds = core_kinds.into_iter();
        for (index, track) in timeline.model.tracks.iter_mut().enumerate() {
            if matches!(
                track.kind(),
                Some(model::TrackKind::Effect | model::TrackKind::Sticker)
            ) {
                continue;
            }
            if let Some(track_id) = track_ids.next() {
                track.id = Some(track_id);
            }
            if let Some(kind) = core_kinds.next() {
                track.core_kind = kind;
            }
            for (clip, clip_id) in track.clips.iter_mut().zip(ids[index].iter().cloned()) {
                clip.id = clip_id;
            }
        }
        timeline.session = session.map(|s| Rc::new(RefCell::new(s)));
        timeline
    }

    /// Timeline at the project's exact sequence rate (mock presentation).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(frame_rate: FrameRate) -> Timeline {
        let mut model = TimelineModel::mock();
        model.ensure_ids();
        model.frame_rate = frame_rate;
        model.playhead = model::snap_to_frame(model.playhead, frame_rate);
        Timeline {
            model,
            ..Timeline::default()
        }
    }

    /// Empty timeline (used by the empty-state rendering and tests).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn empty() -> Timeline {
        Timeline {
            model: TimelineModel::empty(),
            ..Timeline::default()
        }
    }

    /// Open a real container and build the timeline from its Project. Audio edits in this timeline
    /// are applied through the session's Engine and saved atomically by the session.
    pub fn from_project(path: &std::path::Path) -> Result<Timeline, String> {
        let session = ProjectSession::open(path)?;
        let model = TimelineModel::from_project(&session.project(), session.media_root());
        Ok(Timeline {
            model,
            session: Some(Rc::new(RefCell::new(session))),
            ..Timeline::default()
        })
    }

    pub fn save(&mut self) -> Result<(), String> {
        let result = self
            .session
            .as_ref()
            .map_or(Ok(()), |s| s.borrow_mut().save());
        self.project_error = result.clone().err();
        result
    }

    /// Repaired path from the last recovery copy, shown once in the Inspector.
    pub fn recovery_copy(&self) -> Option<String> {
        self.recovery_copy.clone()
    }

    /// Rebuild the sidecar by writing the current document to a fresh `.recovered.arcline` file.
    /// This is the real recovery action after a failed journal: the old container is untouched and
    /// the session becomes editable again on the new file.
    pub fn recover_copy(&mut self) -> Result<(), String> {
        let result = self.session.as_ref().map_or_else(
            || Err("a demo session has no journal to recover".to_string()),
            |s| s.borrow_mut().recover_copy(),
        );
        match &result {
            Ok(path) => {
                self.recovery_copy = Some(path.display().to_string());
                self.project_error = None;
            }
            Err(error) => self.project_error = Some(error.clone()),
        }
        result.map(|_| ())
    }

    pub fn retry_save(&mut self) -> Result<(), String> {
        self.save()
    }

    /// Release the project session lock on shutdown (docs/08 §4.5 clean close).
    pub fn close(&mut self) {
        if let Some(session) = self.session.as_ref() {
            session.borrow_mut().close();
        }
    }

    /// What recovery did when this project opened, if anything (docs/08 §4.6). Shown once in the
    /// inspector so a user knows their crashed edits were restored (or that bytes were set aside).
    pub fn recovery_notice(&self) -> Option<String> {
        let session = self.session.as_ref()?;
        let session = session.borrow();
        let report = session.recovery();
        if !report.recovered && report.replayed == 0 && !report.discarded_records {
            return None;
        }
        let mut note = if report.recovered {
            format!(
                "Recovered unsaved edits ({} replayed) from the autosave",
                report.replayed
            )
        } else {
            format!("Replayed {} journal edit(s)", report.replayed)
        };
        if report.discarded_records {
            note.push_str("; the unreplayed tail was kept beside the project");
        }
        Some(note)
    }

    /// Drain media-header probes from the demo worker. Probe refresh is cached metadata, so the
    /// view does not need rebuilding; the next validation simply sees the real source duration.
    pub(super) fn poll_asset_probes(&mut self) -> ProbePoll {
        self.session
            .as_ref()
            .map_or(ProbePoll::default(), |session| {
                session.borrow_mut().poll_asset_probes()
            })
    }

    /// Repaint request after one probe poll: freshly installed metadata repaints immediately, a
    /// live worker keeps a bounded poll, and a finished worker schedules nothing. The two requests
    /// are independent: a frame can install a probe *and* still have more results to poll.
    pub(super) fn request_probe_repaints(ctx: &egui::Context, probes: ProbePoll) {
        if probes.applied > 0 {
            // New metadata must take effect without waiting for the next input event.
            ctx.request_repaint();
        }
        if probes.pending {
            // The worker cannot wake egui itself. Poll at ~30 Hz until the channel disconnects;
            // once `pending` is false this stops and the timeline returns to on-demand repaint.
            ctx.request_repaint_after(PROBE_POLL_INTERVAL);
        }
    }

    pub(super) fn clip_ref(&self, id: &ClipId) -> Option<ClipRef> {
        self.model.tracks.iter().enumerate().find_map(|(track, t)| {
            t.clips
                .iter()
                .position(|c| c.id.as_ref() == Some(id))
                .map(|clip| ClipRef { track, clip })
        })
    }

    pub(super) fn clip_id(&self, r: ClipRef) -> Option<ClipId> {
        self.model
            .tracks
            .get(r.track)
            .and_then(|track| track.clips.get(r.clip))
            .and_then(|clip| clip.id.clone())
    }

    /// Rebuild the complete view from the current Engine snapshot, preserving view state and
    /// selection by stable `ClipId` rather than by array position.
    pub(super) fn refresh_from_project(&mut self) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let project = session.borrow().project();
        let Some(sequence) = project.sequence() else {
            return;
        };
        // Presentation-only lanes (Effect/Sticker) are not persisted in the project, so a refresh
        // must put them back. Their old *index* is not a stable anchor: the core track list can
        // change length between refreshes (moves, deletes, undo), which shifts every later index.
        // Anchor each one to the `TrackId` of the nearest preceding core track instead, so its
        // position relative to real tracks never drifts across repeated refreshes.
        let presentation_only: Vec<(Option<arc_core::ids::TrackId>, model::Track)> = {
            let mut anchor: Option<arc_core::ids::TrackId> = None;
            let mut kept = Vec::new();
            for track in &self.model.tracks {
                if matches!(
                    track.kind(),
                    Some(model::TrackKind::Effect | model::TrackKind::Sticker)
                ) {
                    kept.push((anchor.clone(), track.clone()));
                } else {
                    anchor = track.id.clone();
                }
            }
            kept
        };
        let selected_ids: Vec<ClipId> = self.selection.items().iter().cloned().collect();
        let primary_id = self.selection.primary().cloned();
        let playhead = self.model.playhead;
        let media_root = session.borrow().media_root().to_path_buf();
        self.model = TimelineModel::from_project(&project, &media_root);
        // Reverse order so several lanes sharing one anchor land in their original sequence: each
        // insert goes to `anchor + 1`, pushing the previously inserted lane to the right.
        for (anchor, track) in presentation_only.into_iter().rev() {
            let index = match anchor {
                Some(anchor) => self
                    .model
                    .tracks
                    .iter()
                    .position(|t| t.id.as_ref() == Some(&anchor))
                    .map(|i| i + 1)
                    .unwrap_or(self.model.tracks.len()),
                None => 0,
            };
            self.model.tracks.insert(index, track);
        }
        self.model.playhead = playhead.clamp(0.0, self.model.duration);
        let lookup: std::collections::HashMap<ClipId, ClipRef> = self
            .model
            .tracks
            .iter()
            .enumerate()
            .flat_map(|(track, t)| {
                t.clips.iter().enumerate().filter_map(move |(clip, c)| {
                    c.id.clone().map(|id| (id, ClipRef { track, clip }))
                })
            })
            .collect();
        let ids: Vec<ClipId> = selected_ids
            .into_iter()
            .filter(|id| lookup.contains_key(id))
            .collect();
        let primary = primary_id.filter(|id| lookup.contains_key(id));
        self.selection.replace(ids, primary);
        let _ = sequence;
    }

    pub fn frame_rate(&self) -> FrameRate {
        self.model.frame_rate
    }

    /// The one timeline position, in seconds. The player and the timeline both read and write it
    /// through here, so the canvas, the ruler and the viewer can never show different times.
    pub fn playhead_seconds(&self) -> f64 {
        self.model.playhead
    }

    /// Move the playhead (clamped to the content) and return the snapped time. A player seek and
    /// a ruler drag both land here.
    pub fn set_playhead_seconds(&mut self, seconds: f64) -> f64 {
        let snapped = model::snap_to_frame(seconds, self.model.frame_rate);
        self.model.playhead = snapped.clamp(0.0, self.model.duration.max(0.0));
        self.model.playhead
    }

    /// True while the user is scrubbing the ruler this frame. The player pauses playback and does
    /// not write its clock back over the user's seek.
    pub fn is_scrubbing_playhead(&self) -> bool {
        self.seeking
    }

    /// Source clips as media-bin rows: `(track, clip, display name, kind label)`.
    pub fn media_rows(&self) -> Vec<(usize, usize, String, String)> {
        let mut rows = Vec::new();
        for (t, track) in self.model.tracks.iter().enumerate() {
            // Presentation-only lanes (Effect/Sticker) are not source media.
            if matches!(
                track.kind(),
                Some(model::TrackKind::Effect | model::TrackKind::Sticker)
            ) {
                continue;
            }
            for (c, clip) in track.clips.iter().enumerate() {
                if clip.id.is_none() {
                    continue;
                }
                rows.push((
                    t,
                    c,
                    clip.name.clone(),
                    track
                        .kind()
                        .map(|k| k.label().to_string())
                        .unwrap_or_default(),
                ));
            }
        }
        rows
    }

    /// Select one clip by view position (the media-bin row click).
    pub fn select_at(&mut self, track: usize, clip: usize) {
        if let Some(id) = self
            .model
            .tracks
            .get(track)
            .and_then(|t| t.clips.get(clip))
            .and_then(|c| c.id.clone())
        {
            self.selection.select_only(id);
        }
    }

    /// Whether the clip at this view position is the primary selection (media-bin highlight).
    pub fn is_selected_at(&self, track: usize, clip: usize) -> bool {
        self.model
            .tracks
            .get(track)
            .and_then(|t| t.clips.get(clip))
            .and_then(|c| c.id.as_ref())
            .is_some_and(|id| self.selection.is_primary(id))
    }

    /// Scroll the lanes vertically so `track` is fully visible, keeping the current zoom.
    pub fn scroll_track_into_view(&mut self, track: usize, viewport: Rect) {
        let mut y = 0.0f32;
        for (i, t) in self.model.tracks.iter().enumerate() {
            if i > 0 {
                y += model::LANE_GAP;
            }
            let h = t.height();
            if i == track {
                let top = y;
                let bottom = y + h;
                if top < self.scroll.y {
                    self.scroll.y = top;
                } else if bottom > self.scroll.y + viewport.height() {
                    self.scroll.y = (bottom - viewport.height()).max(0.0);
                }
                return;
            }
            y += h;
        }
    }

    /// The primary selected clip, if any. The player's canvas mirrors this selection.
    pub fn primary_selection(&self) -> Option<ClipId> {
        self.selection.primary().cloned()
    }

    /// Clear the selection (the player calls this when empty canvas is clicked).
    pub fn clear_selection(&mut self) {
        self.selection.clear();
    }

    /// The live project snapshot, for the viewer to compose the same document the timeline edits.
    pub fn project_snapshot(&self) -> Option<std::sync::Arc<arc_core::model::Project>> {
        self.session.as_ref().map(|s| s.borrow().project())
    }

    /// The live session handle, shared with the player. `None` for a timeline without a document.
    pub fn session_handle(&self) -> Option<Rc<RefCell<ProjectSession>>> {
        self.session.clone()
    }

    /// Media root of the open project (asset paths are relative to it).
    pub fn media_root(&self) -> Option<std::path::PathBuf> {
        self.session
            .as_ref()
            .map(|s| s.borrow().media_root().to_path_buf())
    }

    /// Name of the open project, for the player title bar.
    pub fn project_name(&self) -> String {
        self.session
            .as_ref()
            .map(|s| s.borrow().project().meta.name.clone())
            .unwrap_or_default()
    }

    /// Right-panel readout for the primary audio-capable clip. Values come from the same
    /// `ClipAudio` the waveform and mixer use, so they update during a drag without a second model.
    pub fn audio_inspector(&mut self, ui: &mut Ui) {
        self.project_status(ui);
        let Some(r) = self.selection.primary().and_then(|id| self.clip_ref(id)) else {
            ui.label(
                egui::RichText::new("No clip selected")
                    .size(11.0)
                    .color(DIM),
            );
            return;
        };
        let Some(track) = self.model.tracks.get(r.track) else {
            return;
        };
        let Some(clip) = track.clips.get(r.clip) else {
            return;
        };
        let (kind, name, audio, enabled, muted, locked) = (
            clip.kind,
            clip.name.clone(),
            clip.audio,
            clip.enabled,
            track.muted,
            track.locked,
        );
        let has_audio = kind == model::TrackKind::Audio
            || (kind == model::TrackKind::Video && self.clip_has_audio(r.track, r.clip));
        ui.label(
            egui::RichText::new(name)
                .size(12.0)
                .strong()
                .color(draw::TEXT),
        );
        if !has_audio {
            ui.add_space(2.0);
            ui.label(
                egui::RichText::new("No embedded audio")
                    .size(11.0)
                    .color(DIM),
            );
            return;
        }
        ui.add_space(6.0);
        let row = |ui: &mut Ui, label: &str, value: String| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(label).size(10.5).color(DIM));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(value)
                            .size(11.0)
                            .monospace()
                            .color(draw::TEXT),
                    );
                });
            });
        };
        row(ui, "VOLUME", format!("{:+.1} dB", audio.gain_db));
        row(
            ui,
            "FADE IN",
            format!("{:.1} s", audio::time_secs(audio.fade_in)),
        );
        row(
            ui,
            "FADE OUT",
            format!("{:.1} s", audio::time_secs(audio.fade_out)),
        );
        ui.add_space(6.0);
        let status = if !enabled {
            "DISABLED"
        } else if muted {
            "MUTED · AUDIO CONTROLS HIDDEN"
        } else if locked {
            "LOCKED"
        } else {
            "Hover the clip to edit its envelope"
        };
        let color = if enabled && !muted && !locked {
            DIM
        } else {
            Color32::from_rgb(0xc9, 0xa0, 0x60)
        };
        ui.label(egui::RichText::new(status).size(9.5).color(color));
    }

    /// Save status is independent of selection; it remains reachable with no clip selected.
    fn project_status(&mut self, ui: &mut Ui) {
        if let Some(note) = self.recovery_notice() {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(note)
                    .size(9.0)
                    .color(Color32::from_rgb(0x8a, 0xc8, 0x8a)),
            );
        }
        // After a successful recovery the session is editable again, so the notice must not live
        // only inside the sealed branch: the user needs the new path after the warning disappears.
        if let Some(path) = self.recovery_copy() {
            ui.add_space(2.0);
            ui.label(
                egui::RichText::new(format!("Recovered to {path}"))
                    .size(9.0)
                    .color(Color32::from_rgb(0x8a, 0xc8, 0x8a)),
            );
        }
        // A journal failure is a different condition from a checkpoint failure: the session is
        // read-only, so the warning must not be hidden behind a retry that cannot succeed.
        let sealed = self
            .session
            .as_ref()
            .and_then(|s| s.borrow().sealed().map(str::to_string));
        if let Some(message) = sealed {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(message)
                    .size(9.0)
                    .color(Color32::from_rgb(0xe0, 0x82, 0x72)),
            );
            // A read-only warning without a way out is not recovery. Write the current document to
            // a fresh container, leaving the damaged journal intact for support, then continue
            // editing on the new path.
            if ui.button("Recover to a new copy").clicked() {
                let _ = self.recover_copy();
            }
            return;
        }
        // The edit is journaled even when the checkpoint failed; say so, and offer the retry.
        let checkpoint = self
            .session
            .as_ref()
            .and_then(|s| s.borrow().checkpoint_error().map(str::to_string));
        if let Some(message) = checkpoint {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(format!(
                    "Saved to the journal; checkpoint failed: {message}"
                ))
                .size(9.0)
                .color(Color32::from_rgb(0xd8, 0xb0, 0x62)),
            );
            if ui.button("Retry save").clicked() {
                let _ = self.retry_save();
            }
            return;
        }
        let Some(error) = self.project_error.clone() else {
            return;
        };
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(error)
                .size(9.0)
                .color(Color32::from_rgb(0xe0, 0x82, 0x72)),
        );
        if self.session.as_ref().is_some_and(|s| s.borrow().dirty())
            && ui.button("Retry save").clicked()
        {
            let _ = self.retry_save();
        }
    }
}
