//! Canvas painting of `Timeline`: lane rows, clip content, the fixed control column and scrollbars.

use super::*;

impl super::Timeline {
    pub(super) fn clip_input(
        &mut self,
        ui: &mut Ui,
        l: &Layout,
        body: Rect,
        origin: f32,
        view_start: f64,
    ) {
        let content = Rect::from_min_max(egui::pos2(l.controls.right(), body.top()), body.max);
        let response = ui.interact(
            content,
            ui.make_persistent_id("tl-clip-canvas"),
            Sense::click_and_drag(),
        );
        let pointer = ui.ctx().pointer_hover_pos();
        let modifiers = ui.input(|i| i.modifiers);
        let additive = modifiers.shift || modifiers.ctrl || modifiers.command;

        // Escape cancels any in-progress preview; with no gesture it clears the selection.
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            if !self.cancel_active_gestures() {
                self.selection.clear();
            }
            ui.ctx().request_repaint();
        }

        // Keyboard shortcuts and toolbar buttons share the same project-wide Engine history.
        if modifiers.command || modifiers.ctrl {
            let undo_key = ui.input(|i| i.key_pressed(Key::Z)) && !modifiers.shift;
            let redo_key = (ui.input(|i| i.key_pressed(Key::Z)) && modifiers.shift)
                || ui.input(|i| i.key_pressed(Key::Y));
            if undo_key {
                self.undo_history();
                ui.ctx().request_repaint();
            } else if redo_key {
                self.redo_history();
                ui.ctx().request_repaint();
            }
        }

        // Delete removes the selected editable clips without moving later clips. It is ignored
        // while a drag/marquee owns the gesture so a key cannot land mid-edit.
        let gesture_active = self.move_drag.is_some()
            || self.trim_drag.is_some()
            || self.audio_drag.is_some()
            || self.marquee.is_some();
        if !gesture_active && ui.input(|i| i.key_pressed(Key::Delete)) {
            self.delete_selection();
            ui.ctx().request_repaint();
        }

        let hit = pointer
            .filter(|p| content.contains(*p))
            .and_then(|p| self.clip_hit_at(body, content, origin, view_start, p));
        self.hover = if self.marquee.is_some() { None } else { hit };

        if response.drag_started() {
            let start = ui
                .input(|i| i.pointer.press_origin())
                .or_else(|| response.interact_pointer_pos());
            if let Some(start) = start
                && content.contains(start)
            {
                let start_hit = self.clip_hit_at(body, content, origin, view_start, start);
                match start_hit {
                    Some(h)
                        if !h.locked
                            && matches!(
                                h.zone,
                                HitZone::Volume | HitZone::FadeIn | HitZone::FadeOut
                            ) =>
                    {
                        self.begin_audio_drag(h, start);
                        ui.ctx().request_repaint();
                    }
                    Some(h)
                        if !h.locked
                            && matches!(h.zone, HitZone::TrimLeft | HitZone::TrimRight)
                            && self
                                .clip_id(h.r)
                                .is_some_and(|id| self.selection.is_primary(&id)) =>
                    {
                        self.begin_trim_drag(h, start);
                        ui.ctx().request_repaint();
                    }
                    Some(h) if !h.locked && matches!(h.zone, HitZone::Body | HitZone::Audio) => {
                        self.begin_move_drag(h, start, body, origin, view_start);
                        ui.ctx().request_repaint();
                    }
                    Some(_) => {}
                    None => {
                        self.marquee = Some(Marquee::new(start, additive, self.selection.clone()));
                        ui.ctx().request_repaint();
                    }
                }
            }
        }

        if let Some(mut m) = self.marquee.take() {
            if let Some(pos) = response.interact_pointer_pos() {
                m.current = pos;
            }
            let rect = m.rect(content);
            let before = m.before.clone();
            let marquee_additive = m.additive;
            let hits = self.marquee_hits(body, content, origin, view_start, rect);
            let mut next = before;
            if !marquee_additive {
                next.clear();
            }
            for hit in hits {
                next.add(hit);
            }
            self.selection = next;
            self.marquee = Some(m);
        }

        if self.audio_drag.is_some()
            && let Some(pos) = response.interact_pointer_pos()
        {
            self.update_audio_drag(pos);
        }
        if self.move_drag.is_some() {
            if let Some(pos) = response.interact_pointer_pos() {
                self.update_move_drag(pos, body, content);
            }
        }
        if self.trim_drag.is_some()
            && let Some(pos) = response.interact_pointer_pos()
        {
            self.update_trim_drag(pos, body, content);
        }

        if response.drag_stopped() {
            if self.move_drag.is_some() {
                self.finish_move_drag();
            }
            if self.trim_drag.is_some() {
                self.finish_trim_drag();
            }
            if self.audio_drag.is_some() {
                self.finish_audio_drag();
            }
            if self.marquee.is_some() {
                self.marquee = None;
            }
            self.hover = pointer
                .filter(|p| content.contains(*p))
                .and_then(|p| self.clip_hit_at(body, content, origin, view_start, p));
            ui.ctx().request_repaint();
        }

        if self.marquee.is_none()
            && response.clicked()
            && let Some(pos) = response.interact_pointer_pos()
        {
            match self.clip_hit_at(body, content, origin, view_start, pos) {
                Some(hit) if !hit.locked => {
                    if let Some(id) = self.clip_id(hit.r) {
                        if modifiers.ctrl || modifiers.command {
                            self.selection.toggle(id);
                        } else if self.selection.contains(&id) && self.selection.len() > 1 {
                            self.selection.select_only(id);
                        } else {
                            self.selection.select_only(id);
                        }
                    }
                }
                Some(_) => {}
                None => self.selection.clear(),
            }
            ui.ctx().request_repaint();
        }

        if let Some(hit) = self.hover {
            if hit.locked {
                ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
            } else if matches!(
                hit.zone,
                HitZone::TrimLeft | HitZone::TrimRight | HitZone::FadeIn | HitZone::FadeOut
            ) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            } else if hit.zone == HitZone::Volume {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            } else {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Default);
            }
        } else if pointer.is_some_and(|p| content.contains(p)) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Default);
        }
    }

    /// Lane rows in screen space for the current vertical scroll. The canvas and the fixed column
    /// share this one list, so the rows on both sides cannot drift apart. The whole stack starts
    /// after [`Self::STACK_PAD_Y`] of blank canvas, which scrolls exactly like the lanes.
    pub(super) fn lane_rows(&self, body: Rect) -> Vec<Rect> {
        let mut y = body.top() + Self::STACK_PAD_Y - self.scroll.y;
        self.model
            .tracks
            .iter()
            .map(|track| {
                let row = Rect::from_min_size(
                    egui::pos2(body.left(), y),
                    Vec2::new(body.width(), track.height()),
                );
                y += track.height() + model::LANE_GAP;
                row
            })
            .collect()
    }

    /// Which feedback the **track** layer should show for the current drag. Derived from the drag
    /// state only: `new_track` means the drop opens one lane, otherwise the target lane is used.
    fn track_feedback(&self) -> TrackFeedback {
        let Some(drag) = self.move_drag.as_ref() else {
            return TrackFeedback::None;
        };
        if let Some(new_track) = drag.new_track {
            return TrackFeedback::Placeholder {
                slot: new_track.view_slot,
                kind: new_track.kind,
                valid: drag.valid,
            };
        }
        TrackFeedback::Target {
            lane: drag.target_track,
            valid: drag.valid,
        }
    }

    /// Track layer: the lane a drop will land on.
    ///
    /// Painted after every lane background and before the clips, so it tints the lane without
    /// covering the material. It never draws the insertion seam (that is the line layer) and never
    /// draws the dragged clip (that is the segment layer). A new-lane drop draws no placeholder of
    /// its own: the region is shown by the line layer alone, over the normal lane backgrounds.
    fn draw_track_feedback(&self, painter: &Painter, rows: &[Rect], body: Rect) {
        match self.track_feedback() {
            TrackFeedback::None => {}
            TrackFeedback::Target { lane, valid } => {
                let Some(row) = rows.get(lane) else {
                    return;
                };
                let tint = if valid {
                    draw::TARGET_LANE_WASH
                } else {
                    Color32::from_rgba_unmultiplied(0xe0, 0x82, 0x72, 18)
                };
                let clipped = Rect::from_min_max(
                    egui::pos2(body.left(), row.top().max(body.top())),
                    egui::pos2(body.right(), row.bottom().min(body.bottom())),
                );
                if clipped.height() >= 1.0 {
                    painter.rect_filled(clipped, CornerRadius::ZERO, tint);
                }
            }
            // The new track's position is already marked by the line layer; no placeholder lane
            // fill or outline is drawn.
            TrackFeedback::Placeholder { .. } => {}
        }
    }

    /// Line layer: up to two neutral seams, one per crossed region boundary.
    ///
    /// The two directions activate independently and stay active for the rest of the gesture, so
    /// the user can cross up, then down, and see both legal boundaries at once. They are bound to
    /// the region's actual gaps (they move with scroll and lane layout), never to the pointer or a
    /// second threshold, and a plain move between tracks of one region draws no seam at all.
    fn draw_insertion_lines(&self, painter: &Painter, rows: &[Rect], body: Rect, content: Rect) {
        let Some(drag) = self.move_drag.as_ref() else {
            return;
        };
        // Activation is independent of the current drop's legality: a line that opened during the
        // gesture stays visible even if the material is currently over an illegal target. Only
        // release or Esc ends the gesture and with it the lines. Validity controls the drop, not
        // the line layer.
        let bounds = zone_bounds(&self.model.tracks, drag.zone);
        let mut gaps = Vec::with_capacity(2);
        if drag.line_up {
            gaps.push(bounds.top_gap);
        }
        if drag.line_down && !gaps.contains(&bounds.bottom_gap) {
            // The two boundaries coincide when a region has a single lane (an auxiliary visual
            // block with no lane above main, for example): one seam marks both.
            gaps.push(bounds.bottom_gap);
        }
        for gap in gaps {
            let y = gap_centre_y(rows, gap.min(rows.len()));
            if y < body.top() || y > body.bottom() {
                continue;
            }
            painter.line_segment(
                [
                    egui::pos2(content.left(), y),
                    egui::pos2(content.right(), y),
                ],
                Stroke::new(draw::INSERTION_LINE_W, draw::INSERTION_LINE),
            );
        }
    }

    /// Canvas layer: lane backgrounds, clips and playhead, clipped to `body`, which runs under the
    /// fixed column. Returns the lane rows so the foreground column can align with them.
    pub(super) fn lanes(
        &mut self,
        ui: &mut Ui,
        l: &Layout,
        body: Rect,
        origin: f32,
        view_start: f64,
        playhead_x: f32,
    ) -> Vec<Rect> {
        let painter = ui.painter().with_clip_rect(body);
        painter.rect_filled(body, CornerRadius::ZERO, CANVAS_BG);

        // The fixed columns' own area never receives canvas-content interactions.
        let content = Rect::from_min_max(egui::pos2(l.controls.right(), body.top()), body.max);
        if self.model.is_empty() {
            painter.text(
                content.center(),
                Align2::CENTER_CENTER,
                "Drag media here to start a timeline",
                FontId::proportional(13.0),
                DIM,
            );
            return Vec::new();
        }

        let rows = self.lane_rows(body);
        // Selection is the single source of truth: a track block is highlighted only when it owns
        // at least one selected clip, once for any number of selected clips on that track.
        let selected_tracks: std::collections::HashSet<usize> = self
            .selection
            .items()
            .iter()
            .filter_map(|id| self.clip_ref(id))
            .map(|r| r.track)
            .collect();
        for (index, lane) in rows.iter().enumerate() {
            if lane.bottom() < body.top() || lane.top() > body.bottom() {
                continue;
            }
            // Every track gets its own rounded block across the whole visible timeline area.
            // It follows lane height and vertical scroll, never horizontal scroll or zoom, and
            // gaps keep the canvas colour. The main track is highlighted even when empty.
            let clipped = Rect::from_min_max(
                egui::pos2(content.left(), lane.top().max(body.top())),
                egui::pos2(body.right(), lane.bottom().min(body.bottom())),
            );
            let is_main = self.model.tracks.get(index).is_some_and(|track| track.main);
            let bg = match (is_main, selected_tracks.contains(&index)) {
                (true, true) => draw::MAIN_LANE_BG_SELECTED,
                (true, false) => draw::MAIN_LANE_BG,
                (false, true) => draw::LANE_BG_SELECTED,
                (false, false) => draw::lane_bg(index),
            };
            painter.rect_filled(clipped, CornerRadius::same(draw::LANE_BG_RADIUS), bg);
            self.lane_content(ui, body, content, *lane, index, origin, view_start);
        }

        // Track feedback sits above the lane backgrounds: a tinted target lane. It is its own
        // layer, so the line and segment layers below/above it stay independent.
        self.draw_track_feedback(&painter, &rows, body);

        // Line feedback: the neutral seam of the gap the drop will use.
        self.draw_insertion_lines(&painter, &rows, body, content);

        // Snap guide: a light accent line shown only while a move/trim drag is snapped.
        if let Some(guide) = self.snap_guide {
            let x = origin + ((guide.to_f64_lossy() - view_start) as f32 * self.zoom);
            if x >= body.left() && x <= body.right() {
                painter.line_segment(
                    [egui::pos2(x, body.top()), egui::pos2(x, body.bottom())],
                    Stroke::new(1.0, draw::SNAP_GUIDE),
                );
            }
        }

        // Playhead across every lane; the foreground column covers the part scrolled beneath it.
        if playhead_x >= body.left() && playhead_x <= body.right() {
            painter.line_segment(
                [
                    egui::pos2(playhead_x, body.top()),
                    egui::pos2(playhead_x, body.bottom()),
                ],
                Stroke::new(1.5, draw::PLAYHEAD),
            );
        }
        rows
    }

    /// Clips of one lane. They are painted clipped to the full `body` (so a horizontal scroll slides
    /// them beneath the fixed column) but hit-tested only inside `content`, right of the column.
    #[allow(clippy::too_many_arguments)]
    fn lane_content(
        &mut self,
        ui: &mut Ui,
        body: Rect,
        content: Rect,
        lane: Rect,
        index: usize,
        origin: f32,
        view_start: f64,
    ) {
        let painter = ui.painter().with_clip_rect(body);
        let Timeline {
            model,
            media,
            selection,
            hover,
            audio_drag,
            move_drag,
            trim_drag,
            zoom,
            ..
        } = self;
        let track = &model.tracks[index];
        if !track.visible {
            return;
        }
        // Visual-media lanes share one height; each clip paints its own internal regions.
        let lane_clip_h = track.kind().map(|k| k.clip_height());
        let clip_y_of = |clip_h: f32| lane.top() + (lane.height() - clip_h) * 0.5;
        for (clip_index, clip) in track.clips.iter().enumerate() {
            let clip_h = clip.kind.clip_height();
            let _ = lane_clip_h;
            let clip_y = clip_y_of(clip_h);
            let x = origin + ((clip.start - view_start) as f32 * *zoom);
            let w = (clip.duration as f32 * *zoom).max(3.0);
            let rect = Rect::from_min_size(egui::pos2(x, clip_y), Vec2::new(w, clip_h));
            let visible = rect.intersect(body);
            if visible.width() < 2.0 || visible.height() < 2.0 {
                continue;
            }
            let r = ClipRef {
                track: index,
                clip: clip_index,
            };
            let has_audio = if clip.kind == model::TrackKind::Video {
                clip.source
                    .as_deref()
                    .is_some_and(|source| media.as_mut().is_some_and(|m| m.has_audio(source)))
            } else {
                clip.kind == model::TrackKind::Audio
            };
            let g = interaction::clip_geometry(clip.kind, rect, has_audio);
            let is_selected = clip.id.as_ref().is_some_and(|id| selection.contains(id));
            let is_primary = clip.id.as_ref().is_some_and(|id| selection.is_primary(id));
            let moving = clip.id.as_ref().is_some_and(|id| {
                move_drag
                    .as_ref()
                    .is_some_and(|drag| drag.items.iter().any(|item| &item.id == id))
            });
            let hovered = hover.filter(|h| h.r == r);

            draw::draw_clip_body(&painter, visible, clip.kind);
            crate::timeline::clip_paint::paint_clip_content(
                media.as_mut(),
                &painter,
                body,
                rect,
                clip,
                *zoom,
                model.frame_rate,
                track.muted,
            );
            if let Some(h) = hovered
                && !h.locked
                && clip.enabled
            {
                painter.rect_filled(visible, CornerRadius::same(4), Color32::from_white_alpha(4));
            }
            // The clip left behind by a move is faded toward the lane background (lower opacity),
            // so the real content stays recognisable but clearly secondary to the dragged copy.
            if moving {
                painter.rect_filled(visible, CornerRadius::same(4), fade_over_lane(index));
            }
            // The dragged preview is drawn in a top-level overlay after every lane, not here: a
            // later lane's background would otherwise paint over it and clip it to one lane.

            if let Some(trim) = trim_drag.as_ref()
                && trim.r == r
                && !trim.valid
            {
                let color = Color32::from_rgb(0xe0, 0x82, 0x72);
                draw::draw_clip_outline(&painter, rect, color, 2.0);
                painter.text(
                    egui::pos2(rect.center().x, rect.top() - 3.0),
                    Align2::CENTER_BOTTOM,
                    trim.error.as_deref().unwrap_or("Invalid trim"),
                    FontId::proportional(9.0),
                    color,
                );
            }

            // Selection is white for every selected clip. Only the primary gets trim handles.
            // During a move the white border belongs to the dragged preview, not the faded
            // original left in place.
            if is_selected && !moving {
                draw::draw_clip_outline(&painter, rect, Color32::WHITE, 1.5);
            } else if let Some(h) = hovered
                && !h.locked
                && clip.enabled
            {
                draw::draw_clip_outline(
                    &painter,
                    rect,
                    Color32::from_rgba_unmultiplied(76, 141, 255, 210),
                    1.5,
                );
            }

            let label_rect = clip_label_rect(clip.kind, rect, content);
            draw::draw_clip_label(&painter, label_rect, &clip_label(clip, model.frame_rate));

            if clip.enabled {
                // Trim handles never appear while a move gesture is active: the clip is being
                // moved, not trimmed, and the spec requires no handles on the dragged material.
                if let Some(h) = hovered
                    && move_drag.is_none()
                    && matches!(h.zone, HitZone::TrimLeft | HitZone::TrimRight)
                    && !h.locked
                    && !is_primary
                {
                    let edge = if h.zone == HitZone::TrimLeft {
                        Rect::from_min_max(
                            egui::pos2(rect.left(), rect.top() + 4.0),
                            egui::pos2(rect.left() + 2.0, rect.bottom() - 4.0),
                        )
                    } else {
                        Rect::from_min_max(
                            egui::pos2(rect.right() - 2.0, rect.top() + 4.0),
                            egui::pos2(rect.right(), rect.bottom() - 4.0),
                        )
                    };
                    draw::draw_trim_handle(&painter, edge.intersect(content));
                }
                if is_primary && move_drag.is_none() {
                    if let Some(left) = interaction::primary_handle_rect(&g, content, true) {
                        draw::draw_trim_handle(&painter, left);
                    }
                    if let Some(right) = interaction::primary_handle_rect(&g, content, false) {
                        draw::draw_trim_handle(&painter, right);
                    }
                }
                if let Some(h) = hovered
                    && h.zone == HitZone::Audio
                    && let Some(audio) = g.audio
                {
                    let audio = audio.intersect(content);
                    if audio.width() > 1.0 && audio.height() > 1.0 {
                        painter.rect_filled(
                            audio,
                            CornerRadius::ZERO,
                            Color32::from_white_alpha(9),
                        );
                    }
                }

                // Audio controls are hover-only, and never appear on locked/muted/disabled clips.
                // The envelope and nodes are Arcline-owned shapes; the waveform itself is only
                // scaled by the same gain/fade parameters, never clipped away.
                //
                // While a move is in flight, suppress them on the gesture's source and target
                // lanes: the hover point follows the pointer onto the target track, and its volume
                // line / fade diamonds would otherwise be drawn over the move preview and compete
                // with it for attention.
                let dragging = audio_drag.as_ref().is_some_and(|d| d.r == r);
                if has_audio
                    && !track.locked
                    && !track.muted
                    && !move_covers_track(move_drag.as_ref(), index)
                    && (hovered.is_some() || dragging)
                {
                    if let Some(c) = audio::controls(&g, &clip.audio, clip.duration) {
                        audio::draw(
                            &painter.with_clip_rect(content),
                            &c,
                            &clip.audio,
                            hovered.map(|h| h.zone),
                            dragging,
                        );
                    }
                }
            }

            if !clip.enabled {
                painter.rect_filled(
                    visible,
                    CornerRadius::same(4),
                    Color32::from_black_alpha(150),
                );
            } else if track.locked {
                painter.rect_filled(
                    visible,
                    CornerRadius::same(4),
                    Color32::from_black_alpha(30),
                );
                draw::draw_lock_badge(
                    &painter,
                    egui::pos2(g.header.right() - 9.0, g.header.center().y),
                    Color32::from_rgb(0xc9, 0xcd, 0xd3),
                );
            } else if track.muted
                && let Some(audio) = g.audio.or(g.wave)
            {
                let audio = audio.intersect(content);
                if audio.width() > 1.0 && audio.height() > 1.0 {
                    painter.rect_filled(audio, CornerRadius::ZERO, Color32::from_black_alpha(115));
                    draw::draw_mute_badge(
                        &painter,
                        egui::pos2(audio.right() - 9.0, audio.center().y),
                        Color32::from_rgb(0xb8, 0xbe, 0xc6),
                    );
                }
            }
        }
    }

    /// Foreground layer: the fixed control column, painted opaquely over the canvas so clips and the
    /// playhead always disappear beneath it, plus the boundary that separates the two layers.
    pub(super) fn control_panel(&mut self, ui: &mut Ui, l: &Layout, body: Rect, rows: &[Rect]) {
        let painter = ui.painter();
        painter.rect_filled(l.header, CornerRadius::ZERO, CONTROLS_BG);
        painter.rect_filled(l.controls, CornerRadius::ZERO, CONTROLS_BG);
        // Continue the ruler baseline under the header cell, so the column reads as one piece.
        painter.line_segment(
            [
                egui::pos2(l.header.left(), l.header.bottom() - 0.5),
                egui::pos2(l.header.right(), l.header.bottom() - 0.5),
            ],
            Stroke::new(1.0, draw::FAINT),
        );
        draw::draw_panel_edge(painter, l.header.union(l.controls), body);

        let column = ui.painter().with_clip_rect(l.controls);
        for (index, row) in rows.iter().enumerate() {
            if row.bottom() < l.controls.top() || row.top() > l.controls.bottom() {
                continue;
            }
            let clipped = Rect::from_min_max(
                egui::pos2(l.controls.left(), row.top().max(l.controls.top())),
                egui::pos2(l.controls.right(), row.bottom().min(l.controls.bottom())),
            );
            let hovered = ui
                .ctx()
                .pointer_hover_pos()
                .is_some_and(|p| clipped.contains(p));
            if hovered {
                column.rect_filled(
                    clipped,
                    CornerRadius::ZERO,
                    Color32::from_rgb(0x2a, 0x2a, 0x2a),
                );
            }
            draw::draw_track_controls(
                ui,
                &column,
                l.controls,
                clipped,
                &mut self.model.tracks[index],
                index,
            );
        }
    }

    /// Cover column: a fixed strip between the track controls and the time canvas with one small
    /// "封面" entry in front of the main track. It scrolls vertically with the lanes through the
    /// same `rows` list, never horizontally, and never participates in time maths. It paints its
    /// own background flush with the canvas and draws no right-hand divider, so it reads as part
    /// of the timeline surface rather than another panel.
    pub(super) fn cover_panel(&mut self, ui: &mut Ui, l: &Layout, rows: &[Rect]) {
        if l.cover.width() < 2.0 {
            return;
        }
        // The cover is timeline content at the very front: it scrolls left with the view and
        // leaves the fixed control column without a reserved blank gap behind it.
        let visible = Rect::from_min_max(
            egui::pos2(l.controls.right(), l.cover.top()),
            egui::pos2(l.cover.right(), l.cover.bottom()),
        );
        let cover = self.cover_rect(l);
        let cover = Rect::from_min_max(
            egui::pos2(cover.left().max(visible.left()), cover.top()),
            egui::pos2(cover.right().min(visible.right()), cover.bottom()),
        );
        if cover.width() < 1.0 {
            return;
        }
        let painter = ui.painter().with_clip_rect(cover);
        // The cover is plain timeline surface: the ruler strip above the body and the canvas
        // background below it, with no lane bands, tint, border or shadow of its own.
        let cover_ruler = Rect::from_min_max(cover.min, egui::pos2(cover.right(), l.canvas.top()));
        let cover_body = Rect::from_min_max(egui::pos2(cover.left(), l.canvas.top()), cover.max);
        painter.rect_filled(cover_ruler, CornerRadius::ZERO, draw::RULER_BG);
        painter.rect_filled(cover_body, CornerRadius::ZERO, CANVAS_BG);
        // Only the main track's row carries the entry; every other row stays empty.
        let Some(main_index) = self.model.tracks.iter().position(|track| track.main) else {
            return;
        };
        let Some(rect) = cover_button_rect(&self.model.tracks, l, rows, main_index)
            .map(|rect| rect.translate(egui::vec2(-self.scroll.x, 0.0)))
            .filter(|rect| rect.right() > visible.left() && rect.left() < visible.right())
        else {
            return;
        };
        let id = ui.make_persistent_id("tl-cover-main");
        let response = ui.interact(rect, id, Sense::click());
        let hovered = response.hovered();
        let fill = if response.is_pointer_button_down_on() {
            Color32::from_rgb(0x4a, 0x4a, 0x4a)
        } else if hovered {
            Color32::from_rgb(0x42, 0x42, 0x42)
        } else {
            Color32::from_rgb(0x36, 0x36, 0x36)
        };
        let ink = if hovered { draw::TEXT } else { DIM };
        painter.rect_filled(rect, CornerRadius::same(5), fill);
        // Icon on top, label below, 4 pt gap: the pair is centred as one block in the button.
        let label_h = COVER_LABEL_PT + 4.0;
        let block_h = COVER_ICON + COVER_ICON_GAP + label_h;
        let block_top = rect.center().y - block_h * 0.5;
        draw_cover_icon(&painter, rect.center().x - COVER_ICON * 0.5, block_top, ink);
        painter.text(
            egui::pos2(
                rect.center().x,
                block_top + COVER_ICON + COVER_ICON_GAP + label_h * 0.5,
            ),
            Align2::CENTER_CENTER,
            "封面",
            FontId::proportional(COVER_LABEL_PT),
            ink,
        );
        if response.clicked() {
            // Placeholder entry: the cover editing flow is not built yet, so the click only
            // records that the entry is reachable.
            eprintln!("arcline: cover entry clicked (main track)");
        }
    }

    pub(super) fn scrollbars(&mut self, ui: &mut Ui, l: &Layout, body: Rect) {
        let canvas = l.canvas;
        let viewport = Self::content_viewport(l, body);
        let content_h = self.canvas_content_height();
        let content_w = self.canvas_content_width(l);
        if content_h > viewport.height() {
            let bar = Rect::from_min_max(
                egui::pos2(canvas.right() - SCROLLBAR_W, canvas.top()),
                egui::pos2(canvas.right(), body.bottom()),
            );
            let thumb = draw::draw_scrollbar(ui.painter(), bar, content_h, self.scroll.y, true);
            // A 9 pt bar is hard to grab; the hit area extends 6 pt into the canvas.
            let hit = Rect::from_min_max(bar.min - Vec2::new(6.0, 0.0), bar.max);
            let id = ui.make_persistent_id("tl-scroll-v");
            let response = ui.interact(hit, id, Sense::drag());
            if response.dragged() {
                let max = self.max_scroll(l, viewport).y.max(1.0);
                let travel = (bar.height() - thumb.height()).max(1.0);
                self.scroll.y += response.drag_delta().y / travel * max;
            }
        }
        if content_w > viewport.width() {
            // Spans only the scrolling content, not the fixed column, so the bar's hit area cannot
            // steal clicks from the track controls above it.
            let bar = Rect::from_min_max(
                egui::pos2(viewport.left(), canvas.bottom() - SCROLLBAR_W),
                egui::pos2(body.right(), canvas.bottom()),
            );
            let thumb = draw::draw_scrollbar(ui.painter(), bar, content_w, self.scroll.x, false);
            let hit = Rect::from_min_max(bar.min - Vec2::new(0.0, 6.0), bar.max);
            let id = ui.make_persistent_id("tl-scroll-h");
            let response = ui.interact(hit, id, Sense::drag());
            if response.dragged() {
                let max = self.max_scroll(l, viewport).x.max(1.0);
                let travel = (bar.width() - thumb.width()).max(1.0);
                self.scroll.x += response.drag_delta().x / travel * max;
            }
        }
        let max = self.max_scroll(l, viewport);
        self.scroll = Vec2::new(
            self.scroll.x.clamp(0.0, max.x),
            self.scroll.y.clamp(0.0, max.y),
        );
    }
}
