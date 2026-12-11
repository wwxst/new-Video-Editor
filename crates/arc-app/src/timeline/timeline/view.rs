//! Layout maths, scrolling, ruler, zoom and toolbar of `Timeline`.

use super::*;

impl super::Timeline {
    /// Highest horizontal zoom: 200 px per project frame, so it scales with the real rate
    /// (24 fps → 4800 px/s, 30 fps → 6000 px/s, 59.94 fps → 11988 px/s).
    pub fn max_zoom(&self) -> f32 {
        self.frame_rate().rate().to_f64_lossy() as f32 * model::MAX_FRAME_PX
    }

    /// First visible timeline position, in seconds.
    pub fn view_start(&self) -> f64 {
        (self.scroll.x / self.zoom) as f64
    }

    /// Blank operation band above and below the lane stack (see [`model::STACK_PAD_Y`]). It is not
    /// a track: no background row, no controls and no clips, but a drag can still cross the region
    /// boundary from here and create one lane.
    pub(super) const STACK_PAD_Y: f32 = model::STACK_PAD_Y;

    /// Extra scrollable room to the right of the last material, in logical points. It lets any
    /// material be dragged past the current end and placed there; it never changes the project
    /// duration.
    pub(super) const CANVAS_TAIL_W: f32 = 180.0;

    /// The cover scrolls before time zero, so its width counts just like the tail after the
    /// material. Empty timelines keep a zero canvas so they show no scrollbars.
    pub(super) fn canvas_content_width(&self, l: &Layout) -> f32 {
        if self.model.tracks.is_empty() {
            return 0.0;
        }
        l.cover.width()
            + self.model.content_width(self.zoom)
            + Self::CANVAS_TAIL_W
            + self.drag_extra_width
    }

    /// Scrollable canvas height: the lane stack plus the blank operation band at both ends.
    pub(super) fn canvas_content_height(&self) -> f32 {
        if self.model.tracks.is_empty() {
            return 0.0;
        }
        self.model.content_height() + Self::STACK_PAD_Y * 2.0
    }

    /// Largest scroll offset for a viewport of `viewport` size. The viewport is the painted body
    /// rect, i.e. the canvas *minus* the scrollbar strips, so the content's last pixel can reach
    /// the last painted pixel. Using the full canvas here would hide the last lane behind the
    /// horizontal bar and clip the final clip at the vertical bar.
    pub(super) fn max_scroll(&self, l: &Layout, viewport: Rect) -> Vec2 {
        let content_w = self.canvas_content_width(l);
        let content_h = self.canvas_content_height();
        Vec2::new(
            (content_w - viewport.width()).max(0.0),
            (content_h - viewport.height()).max(0.0),
        )
    }

    /// Drop the temporary auto-scroll canvas and its timing state when the gesture ends.
    pub(super) fn end_drag_scroll_state(&mut self) {
        self.drag_extra_width = 0.0;
        self.last_scroll_tick = None;
    }

    /// Edge auto-scroll while a move or a trim is in flight. Runs before the frame's time mapping,
    /// so the material, ruler, playhead and snap guide all read the advanced view in one frame.
    /// Speed is points per second times elapsed time, ramping quadratically near either edge.
    fn auto_scroll_during_drag(&mut self, ui: &Ui, l: &Layout, viewport: Rect) {
        let moving = self.move_drag.is_some();
        let trimming = self.trim_drag.is_some();
        if !moving && !trimming {
            return;
        }
        let Some(pointer) = ui.ctx().pointer_hover_pos() else {
            return;
        };
        if !ui.input(|i| i.pointer.primary_down()) {
            return;
        }
        const EDGE_BAND: f32 = 48.0;
        let left_distance = pointer.x - viewport.left();
        let right_distance = pointer.x - viewport.right();
        let direction = if left_distance < EDGE_BAND {
            -1.0
        } else if right_distance > -EDGE_BAND {
            1.0
        } else {
            self.last_scroll_tick = None;
            return;
        };
        let over = if direction < 0.0 {
            ((EDGE_BAND - left_distance) / EDGE_BAND).clamp(0.0, 3.0)
        } else {
            ((right_distance + EDGE_BAND) / EDGE_BAND).clamp(0.0, 3.0)
        };
        let speed_pt_per_s = over.powi(2) * 840.0;
        if speed_pt_per_s <= 0.0 {
            return;
        }
        let now = Instant::now();
        let frame_dt = ui.input(|i| i.stable_dt).clamp(1.0 / 240.0, 0.1);
        let dt = self
            .last_scroll_tick
            .map(|last| now.duration_since(last).as_secs_f32().min(0.1))
            .unwrap_or(frame_dt);
        self.last_scroll_tick = Some(now);
        let advance = speed_pt_per_s * dt.max(1.0 / 240.0);

        let (mut lo, mut hi) = (0.0_f32, self.max_scroll(l, viewport).x);
        if direction > 0.0 {
            // Grant at most one viewport of temporary room beyond the ordinary canvas. Holding
            // the pointer at the right edge never grants more on subsequent frames.
            self.drag_extra_width = viewport.width();
            hi = self.max_scroll(l, viewport).x;
        }
        let rate = self.model.frame_rate;
        let seconds_per_frame = 1.0 / rate.rate().to_f64_lossy();
        let effective_x = pointer.x.clamp(viewport.left(), viewport.right());
        let scroll_for_delta = |start_x, start_scroll, frames| {
            start_scroll + (frames as f64 * seconds_per_frame * f64::from(self.zoom)) as f32
                - (effective_x - start_x)
        };
        if let Some(drag) = &self.trim_drag {
            // Invert the preview's pointer-to-frame offset: once the trim hits a track/source
            // bound, scrolling must not continue to leave the handle behind.
            let furthest = if direction < 0.0 {
                -rate.max_frames()
            } else {
                rate.max_frames()
            };
            let bound = self.clamp_trim_delta(drag, furthest);
            let stop = scroll_for_delta(drag.start_pointer_x, drag.start_scroll_x, bound);
            if direction < 0.0 {
                lo = lo.max(stop.min(self.scroll.x));
            } else {
                hi = hi.min(stop.max(self.scroll.x));
            }
        } else if direction > 0.0
            && let Some(drag) = &self.move_drag
        {
            let stop = scroll_for_delta(
                drag.start_pointer.x,
                drag.start_scroll_x,
                self.max_move_delta(drag),
            );
            hi = hi.min(stop.max(self.scroll.x));
        }
        let next = (self.scroll.x + direction * advance).clamp(lo, hi.max(lo));
        if next != self.scroll.x {
            self.scroll.x = next;
            ui.ctx().request_repaint();
        }
    }

    /// Draw and drive the timeline. `rect` is the timeline card's content area.
    ///
    /// The timeline is two layers: the canvas (lane backgrounds, clips, playhead) is painted first
    /// across the full body width, then the fixed left column is painted opaquely on top. A
    /// horizontal scroll therefore slides the canvas beneath the column instead of meeting it at a
    /// shared edge.
    pub fn ui(&mut self, ui: &mut Ui, rect: Rect) {
        let l = layout(rect);
        if l.toolbar.width() < 40.0 || l.canvas.height() < 20.0 {
            return;
        }
        // Demo media headers are read on a worker thread; install any finished result before input
        // so a trim candidate in this frame sees the real source duration.
        let probes = self.poll_asset_probes();
        Timeline::request_probe_repaints(ui.ctx(), probes);
        // Media workers are created on the first painted frame, so a timeline that is never drawn
        // (tests, headless tools) does not start decode threads.
        if self.media.is_none() {
            self.media = Some(MediaHub::new());
        }
        if let Some(media) = self.media.as_mut() {
            media.poll(ui.ctx());
        }
        ui.painter()
            .rect_filled(l.toolbar, CornerRadius::ZERO, TOOLBAR_BG);
        ui.painter()
            .rect_filled(l.underlay, CornerRadius::ZERO, CANVAS_BG);

        let body = self.body_rect(l.underlay);
        let viewport = Self::content_viewport(&l, body);
        if viewport.width() <= 0.0 {
            return;
        }
        let origin = l.canvas.left();
        self.toolbar(ui, l.toolbar, viewport, origin);
        self.wheel(ui, &l);

        // Auto-scroll before resolving the view, so the ruler, playhead, clips, snap guide and hit
        // tests all use the same scroll offset in this frame.
        self.auto_scroll_during_drag(ui, &l, viewport);
        let max = self.max_scroll(&l, viewport);
        self.scroll = Vec2::new(
            self.scroll.x.clamp(0.0, max.x),
            self.scroll.y.clamp(0.0, max.y),
        );
        let view_start = self.view_start();
        let ruler = self.ruler_rect(&l, viewport);

        // Resolve the playhead before painting: the handle and line share the same time mapping.
        self.drag_playhead(ui, ruler, view_start, origin);
        let playhead_x = self.playhead_x(origin, view_start);

        self.prune_selection();
        self.clip_input(ui, &l, body, origin, view_start);
        self.ruler(
            ui,
            ruler,
            x_to_time(origin, view_start, self.zoom, ruler.left()),
            playhead_x,
        );
        let rows = self.lanes(ui, &l, body, origin, view_start, playhead_x);
        if let Some(m) = &self.marquee {
            let content = Rect::from_min_max(egui::pos2(l.controls.right(), body.top()), body.max);
            draw::draw_marquee(&ui.painter().with_clip_rect(content), m.rect(content));
        }
        // The floating drag preview sits above every lane, so it is never clipped to one lane.
        self.draw_drag_overlay(ui, &l, body);
        self.move_conflict_hint(ui, &l, body);
        // The cover paints its own plain surface first; the control panel then lays its existing
        // low-contrast right-hand edge over it, and the cover draws no right-hand edge at all.
        self.cover_panel(ui, &l, &rows);
        self.control_panel(ui, &l, body, &rows);
        // A lock/visibility toggle happens in the foreground layer. Drop any newly invalid
        // selection immediately; the canvas redraws the white border next frame.
        self.prune_selection();
        self.scrollbars(ui, &l, body);
    }

    /// Top-level floating preview of the clips being dragged. Drawn after every lane (in `ui`, just
    /// before the fixed column) so no lane background can paint over it and it is never clipped to
    /// one lane. It is confined to the scrolling content area (never the control column). A legal
    /// target shows the real material with a white border; a conflict shows a red outline only.
    fn draw_drag_overlay(&mut self, ui: &mut Ui, l: &Layout, body: Rect) {
        let Some(drag) = self.move_drag.clone() else {
            return;
        };
        let content = Rect::from_min_max(egui::pos2(l.controls.right(), body.top()), body.max);
        // Clip to the content area: the preview must never spill into the fixed control column.
        let painter = ui.painter().with_clip_rect(content);
        let rows = self.lane_rows(body);
        let origin = l.canvas.left();
        let view_start = self.view_start();
        let zoom = self.zoom;
        let rate = self.model.frame_rate;
        let muted = |track: usize| {
            self.model
                .tracks
                .get(track)
                .is_some_and(|track| track.muted)
        };
        let anchor = drag.pointer - drag.grab_offset + egui::vec2(drag.ghost_clamp_x, 0.0);
        let delta = rate.time_of_frame(drag.delta_frames);
        for (item, offset) in drag.items.iter().zip(&drag.item_offsets) {
            let Some(clip) = self
                .model
                .tracks
                .get(item.r.track)
                .and_then(|track| track.clips.get(item.r.clip))
            else {
                continue;
            };
            let clip_h = clip.kind.clip_height();
            let w = (clip.duration as f32 * zoom).max(3.0);
            // Y floats under the pointer. X comes from this clip's own landing, using the same
            // time mapping as the timeline. Selection order and the grabbed clip do not matter.
            let mut min = anchor + *offset;
            if drag.valid {
                let start = if drag.new_track.is_some() {
                    item.start.checked_add(delta).ok()
                } else {
                    drag.plan
                        .iter()
                        .find(|(id, _, _)| id == &item.id)
                        .map(|(_, _, start)| *start)
                };
                if let Some(start) = start {
                    min.x = time_to_x(origin, view_start, zoom, start.to_f64_lossy());
                }
            }
            let target = Rect::from_min_size(min, Vec2::new(w, clip_h));
            if drag.valid {
                draw::draw_clip_body(&painter, target, clip.kind);
                crate::timeline::clip_paint::paint_clip_content(
                    self.media.as_mut(),
                    &painter,
                    content,
                    target,
                    clip,
                    zoom,
                    rate,
                    muted(item.r.track),
                );
                let label = clip_label_rect(clip.kind, target, content);
                draw::draw_clip_label(&painter, label, &clip_label(clip, rate));
                draw::draw_clip_outline(&painter, target, Color32::WHITE, 1.5);
            } else {
                painter.rect_filled(
                    target,
                    CornerRadius::same(4),
                    Color32::from_rgba_unmultiplied(0xe0, 0x82, 0x72, 18),
                );
                draw::draw_clip_outline(&painter, target, Color32::from_rgb(0xe0, 0x82, 0x72), 1.5);
            }
        }
        // Clips that will be pushed: show them at their new start so the result is predictable.
        for (track_index, clip_index, start) in &drag.push {
            let Some(clip) = self
                .model
                .tracks
                .get(*track_index)
                .and_then(|track| track.clips.get(*clip_index))
            else {
                continue;
            };
            let Some(lane) = rows.get(*track_index) else {
                continue;
            };
            let clip_h = clip.kind.clip_height();
            let y = lane.top() + (lane.height() - clip_h) * 0.5;
            let x = origin + ((start.to_f64_lossy() - view_start) as f32 * zoom);
            let target = Rect::from_min_size(
                egui::pos2(x, y),
                Vec2::new((clip.duration as f32 * zoom).max(3.0), clip_h),
            );
            painter.rect_filled(
                target,
                CornerRadius::same(4),
                Color32::from_rgba_unmultiplied(0xff, 0xff, 0xff, 12),
            );
            draw::draw_clip_outline(&painter, target, Color32::from_rgb(0x9a, 0xa4, 0xb2), 1.0);
        }
    }

    /// A short floating hint while a move is over an illegal target, plus the forbidden cursor.
    /// Drawn once per frame near the pointer, never on the clip itself, and never the raw Engine
    /// text. The preview itself stays at the pointer's rounded frame, so releasing here commits
    /// nothing and the original clip is untouched.
    fn move_conflict_hint(&self, ui: &Ui, l: &Layout, body: Rect) {
        let Some(drag) = self.move_drag.as_ref().filter(|drag| !drag.valid) else {
            return;
        };
        let Some(message) = drag.validation_error.as_deref() else {
            return;
        };
        ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
        let Some(pointer) = ui.ctx().pointer_hover_pos() else {
            return;
        };
        let content = Rect::from_min_max(egui::pos2(l.controls.right(), body.top()), body.max);
        if !content.contains(pointer) {
            return;
        }
        let painter = ui.painter().with_clip_rect(content);
        let font = FontId::proportional(11.0);
        let galley = painter.layout_no_wrap(message.to_owned(), font, Color32::WHITE);
        let pad = egui::vec2(7.0, 4.0);
        let size = galley.size() + pad * 2.0;
        let mut min = pointer + egui::vec2(14.0, 14.0);
        if min.x + size.x > content.right() {
            min.x = content.right() - size.x;
        }
        if min.y + size.y > content.bottom() {
            min.y = pointer.y - size.y - 10.0;
        }
        let rect = Rect::from_min_size(min, size);
        painter.rect_filled(
            rect,
            CornerRadius::same(4),
            Color32::from_rgba_unmultiplied(0x3a, 0x1c, 0x1c, 235),
        );
        painter.rect_stroke(
            rect,
            CornerRadius::same(4),
            Stroke::new(1.0, Color32::from_rgb(0xe0, 0x82, 0x72)),
            egui::StrokeKind::Inside,
        );
        painter.galley(rect.min + pad, galley, Color32::WHITE);
    }

    /// Screen x of the playhead. The ruler handle, the vertical line and the drag hit test all use
    /// this one time-to-pixel mapping, so they cannot drift apart.
    fn playhead_x(&self, origin: f32, view_start: f64) -> f32 {
        time_to_x(origin, view_start, self.zoom, self.model.playhead)
    }

    /// Update the playhead from a click or drag on the ruler. Runs before painting so the handle and
    /// the line move in the same frame as the pointer. The time snaps to the nearest project frame.
    fn drag_playhead(&mut self, ui: &mut Ui, ruler: Rect, view_start: f64, origin: f32) {
        let id = ui.make_persistent_id("tl-playhead");
        let response = ui.interact(ruler, id, Sense::click_and_drag());
        // A scrub is a user seek: it pauses any playback so the player clock does not fight it.
        self.seeking = response.clicked() || response.dragged();
        if self.seeking
            && let Some(pos) = response.interact_pointer_pos()
        {
            let t = x_to_time(origin, view_start, self.zoom, pos.x);
            self.set_playhead_seconds(t);
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
    }

    /// Full body minus the scrollbar strips: the canvas paints here, under the fixed column too.
    pub(super) fn body_rect(&self, underlay: Rect) -> Rect {
        Rect::from_min_max(
            underlay.min,
            egui::pos2(
                underlay.right() - SCROLLBAR_W,
                underlay.bottom() - SCROLLBAR_W,
            ),
        )
    }

    /// The scrolling viewport starts at the fixed control column and includes the cover while
    /// it is visible. Use it for hit testing, scroll limits and scrollbar geometry.
    pub(super) fn content_viewport(l: &Layout, body: Rect) -> Rect {
        Rect::from_min_max(egui::pos2(l.controls.right(), body.top()), body.max)
    }

    /// The ruler starts at the visible part of the time axis: no ticks or seek targets over the
    /// cover, but no reserved gap after it leaves. Its left edge is not the time origin.
    fn ruler_rect(&self, l: &Layout, viewport: Rect) -> Rect {
        let left = self.cover_rect(l).right().max(viewport.left());
        Rect::from_min_max(
            egui::pos2(left.min(viewport.right()), l.ruler.top()),
            egui::pos2(viewport.right(), l.ruler.bottom()),
        )
    }

    /// The cover as timeline content: it sits just before time zero and scrolls with the view.
    pub(super) fn cover_rect(&self, l: &Layout) -> Rect {
        Rect::from_min_size(
            egui::pos2(l.cover.left() - self.scroll.x, l.cover.top()),
            l.cover.size(),
        )
    }

    fn toolbar(&mut self, ui: &mut Ui, rect: Rect, viewport: Rect, origin: f32) {
        let y = rect.center().y;
        let mut x = rect.left() + 8.0;
        if tb(ui, &mut x, y, ToolbarIcon::Select, self.select_mode)
            .on_hover_text("Selection tool")
            .clicked()
        {
            self.select_mode = !self.select_mode;
        }
        let can_undo = self
            .session
            .as_ref()
            .is_some_and(|session| session.borrow().can_undo());
        let undo_response = ui
            .add_enabled_ui(can_undo, |ui| tb(ui, &mut x, y, ToolbarIcon::Undo, false))
            .inner;
        if undo_response
            .on_hover_text(if can_undo {
                "Undo (Ctrl/Cmd+Z)"
            } else {
                "Nothing to undo"
            })
            .clicked()
        {
            self.undo_history();
            ui.ctx().request_repaint();
        }

        let can_redo = self
            .session
            .as_ref()
            .is_some_and(|session| session.borrow().can_redo());
        let redo_response = ui
            .add_enabled_ui(can_redo, |ui| tb(ui, &mut x, y, ToolbarIcon::Redo, false))
            .inner;
        if redo_response
            .on_hover_text(if can_redo {
                "Redo (Ctrl/Cmd+Shift+Z)"
            } else {
                "Nothing to redo"
            })
            .clicked()
        {
            self.redo_history();
            ui.ctx().request_repaint();
        }
        x += 6.0;
        if tb(ui, &mut x, y, ToolbarIcon::Split, false)
            .on_hover_text("Split selected clips at the playhead")
            .clicked()
        {
            self.split_selection();
            ui.ctx().request_repaint();
        }
        if tb(ui, &mut x, y, ToolbarIcon::Delete, false)
            .on_hover_text("Delete selected clips")
            .clicked()
        {
            self.delete_selection();
            ui.ctx().request_repaint();
        }
        x += 6.0;
        if tb(ui, &mut x, y, ToolbarIcon::Link, self.link)
            .on_hover_text("Link clips (mock)")
            .clicked()
        {
            self.link = !self.link;
        }
        if tb(ui, &mut x, y, ToolbarIcon::Snap, self.snap)
            .on_hover_text("Snapping")
            .clicked()
        {
            self.snap = !self.snap;
            // The toggle is reachable mid-drag. Drop the guide now; the next pointer update also
            // re-resolves the preview because the snap flag is part of the cache key.
            self.snap_guide = None;
        }

        // Zoom cluster, right-aligned: [-] [horizontal slider] [+]. The technical px/s readout is
        // gone; the slider is the one continuous zoom control.
        let mut requested = self.zoom;
        if let Some(z) = zoom_controls(rect) {
            let max_zoom = self.max_zoom();
            if tb_at(ui, z.out, ToolbarIcon::ZoomOut, false)
                .on_hover_text("Zoom out")
                .clicked()
            {
                requested *= 0.8;
            }
            if tb_at(ui, z.input, ToolbarIcon::ZoomIn, false)
                .on_hover_text("Zoom in")
                .clicked()
            {
                requested *= 1.25;
            }
            let id = ui.make_persistent_id("tl-zoom-slider");
            let response = ui.interact(z.slider, id, Sense::click_and_drag());
            let track = Rect::from_center_size(
                z.slider.center(),
                Vec2::new((z.slider.width() - 10.0).max(1.0), 3.0),
            );
            let mut fraction = zoom_slider_fraction(requested, max_zoom);
            if (response.clicked() || response.dragged())
                && let Some(pos) = response.interact_pointer_pos()
            {
                fraction = ((pos.x - track.left()) / track.width()).clamp(0.0, 1.0);
                requested = zoom_from_fraction(fraction, max_zoom);
            }
            if response.hovered() || response.dragged() {
                ui.ctx().set_cursor_icon(if response.dragged() {
                    egui::CursorIcon::Grabbing
                } else {
                    egui::CursorIcon::Grab
                });
            }
            self.paint_zoom_slider(
                ui,
                track,
                fraction,
                response.dragged() || response.hovered(),
            );
            response.on_hover_text("Timeline zoom");
        }
        if (requested - self.zoom).abs() > 0.001 {
            self.set_zoom(requested, viewport, origin);
        }

        ui.painter().line_segment(
            [
                egui::pos2(rect.left(), rect.bottom() - 0.5),
                egui::pos2(rect.right(), rect.bottom() - 0.5),
            ],
            Stroke::new(1.0, Color32::from_rgb(0x23, 0x26, 0x2c)),
        );
    }

    /// Paint the slider track, the filled part and the knob. `fraction` is already the value the
    /// frame should show, so a click moves the knob in the same frame that the zoom changes.
    fn paint_zoom_slider(&self, ui: &Ui, track: Rect, fraction: f32, active: bool) {
        let painter = ui.painter();
        painter.rect_filled(
            track,
            CornerRadius::same(2),
            Color32::from_rgb(0x33, 0x37, 0x3f),
        );
        let knob_x = track.left() + fraction.clamp(0.0, 1.0) * track.width();
        if knob_x > track.left() + 0.5 {
            painter.rect_filled(
                Rect::from_min_max(track.min, egui::pos2(knob_x, track.max.y)),
                CornerRadius::same(2),
                draw::ACCENT,
            );
        }
        let knob = egui::pos2(knob_x, track.center().y);
        let radius = if active { 5.5 } else { 4.5 };
        painter.circle_filled(knob, radius, Color32::from_rgb(0xe6, 0xe8, 0xec));
        painter.circle_stroke(
            knob,
            radius,
            Stroke::new(1.0, Color32::from_rgb(0x12, 0x13, 0x16)),
        );
    }

    /// Change the horizontal scale. The playhead stays under its current pixel when it is visible;
    /// otherwise the canvas centre is the anchor, so a toolbar zoom never jumps.
    fn set_zoom(&mut self, zoom: f32, viewport: Rect, origin: f32) {
        let zoom = zoom.clamp(MIN_ZOOM, self.max_zoom());
        if (zoom - self.zoom).abs() < 0.001 {
            return;
        }
        let playhead_x = time_to_x(origin, self.view_start(), self.zoom, self.model.playhead);
        let anchor = if playhead_x >= viewport.left() && playhead_x <= viewport.right() {
            playhead_x
        } else {
            viewport.center().x
        };
        let time = x_to_time(origin, self.view_start(), self.zoom, anchor);
        self.zoom = zoom;
        self.scroll.x = (time as f32 * self.zoom - (anchor - origin)).max(0.0);
    }

    /// Zoom around a canvas pixel: the time under `pointer_x` stays fixed.
    pub(super) fn zoom_at_pointer(&mut self, pointer_x: f32, origin: f32, factor: f32) {
        let time = x_to_time(origin, self.view_start(), self.zoom, pointer_x);
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, self.max_zoom());
        self.scroll.x = (time as f32 * self.zoom - (pointer_x - origin)).max(0.0);
    }

    fn wheel(&mut self, ui: &Ui, l: &Layout) {
        let Some(pos) = ui.ctx().pointer_hover_pos() else {
            return;
        };
        if !(l.canvas.contains(pos)
            || l.cover.contains(pos)
            || l.controls.contains(pos)
            || l.header.contains(pos)
            || l.ruler.contains(pos))
        {
            return;
        }
        let (delta, ctrl, shift) =
            ui.input(|i| (i.smooth_scroll_delta, i.modifiers.ctrl, i.modifiers.shift));
        if delta == Vec2::ZERO {
            return;
        }
        if ctrl {
            let factor: f32 = (1.0 + delta.y * 0.004).clamp(0.8, 1.25);
            self.zoom_at_pointer(pos.x, l.canvas.left(), factor);
        } else if shift {
            self.scroll.x -= delta.y;
        } else {
            self.scroll.y -= delta.y;
            self.scroll.x -= delta.x;
        }
    }

    fn ruler(&self, ui: &mut Ui, rect: Rect, view_start: f64, playhead_x: f32) {
        let visible = playhead_x >= rect.left() - 2.0 && playhead_x <= rect.right() + 2.0;
        draw::draw_ruler(
            &ui.painter().with_clip_rect(rect),
            rect,
            view_start,
            self.zoom,
            self.model.frame_rate,
            visible.then_some(playhead_x),
        );
    }
}
