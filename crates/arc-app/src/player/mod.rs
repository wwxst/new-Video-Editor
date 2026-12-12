//! The preview player: title bar, canvas editing area and transport bar.
//!
//! Structure follows the Arcline design system, not a reference app's skin:
//!
//! * **Title bar** — the sequence name and a preview-settings menu (quality, safe areas, ratio).
//! * **Canvas** — the composed frame, pannable and zoomable, with a selection box and handles
//!   drawn above it. No coordinate rulers anywhere.
//! * **Transport bar** — timecode / duration on the left, fixed centred transport controls, and
//!   preview quality, zoom, project ratio and fullscreen on the right.
//!
//! Responsibilities are split so no layer does two jobs: [`viewport`] owns the project↔screen
//! mapping, [`edit`] owns gestures, [`overlay`] paints editing feedback, [`transport`] owns the
//! clock and the preview pipeline. The player never decodes, composes or stores the document; it
//! reads the timeline's session and commits transform edits back through it.

pub mod edit;
pub mod overlay;
pub mod transport;
pub mod viewport;

use crate::project_session::ProjectSession;
use crate::timeline::Timeline;
use arc_core::ids::ClipId;
use arc_core::model::{AssetKind, Project, Resolution, Transform};
use arc_render::geometry;
use edit::{CanvasEdit, SnapTargets};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, Ui, Vec2,
};
use overlay::{Guide, SelectionGeometry};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use transport::{Playback, QualityPreference};
use viewport::Viewport;

// ---------------------------------------------------------------------------------------------
// Tokens (from the design system; the player adds no colours of its own beyond these roles).
// ---------------------------------------------------------------------------------------------

const SURFACE: Color32 = Color32::from_rgb(0x1d, 0x1f, 0x25);
const SUNKEN: Color32 = Color32::from_rgb(0x0e, 0x0f, 0x12);
const BORDER: Color32 = Color32::from_rgb(0x2f, 0x33, 0x3b);
const TEXT: Color32 = Color32::from_rgb(0xe6, 0xe8, 0xec);
const DIM: Color32 = Color32::from_rgb(0x8a, 0x90, 0x99);
const ACCENT: Color32 = Color32::from_rgb(0x4c, 0x8d, 0xff);

/// Height of the title bar and the transport bar, in points.
const TITLE_H: f32 = 36.0;
const BAR_H: f32 = 44.0;
/// Padding inside the player card.
const PAD: f32 = 8.0;

/// Preview settings that live in the player (not in the document, except the ratio).
#[derive(Debug, Clone, Copy, PartialEq)]
struct PreviewSettings {
    safe_areas: bool,
    quality: QualityPreference,
}

impl Default for PreviewSettings {
    fn default() -> Self {
        PreviewSettings {
            safe_areas: false,
            quality: QualityPreference::Auto,
        }
    }
}

/// Cache of rasterised title dimensions.
type TitleSizes = RefCell<std::collections::HashMap<(String, u32), Option<(u32, u32)>>>;

/// The player panel. One instance per shell; it borrows the timeline's session, never owns one.
pub struct Player {
    playback: Playback,
    viewport: Viewport,
    edit: CanvasEdit,
    settings: PreviewSettings,
    texture: Option<egui::TextureHandle>,
    texture_serial: u64,
    /// Last project snapshot seen, to detect edits that must re-compose the preview.
    synced: Option<Arc<Project>>,
    /// Scratch canvas for the "project ratio" menu.
    menu_open: bool,
    /// A gesture finished this frame and awaits the session commit.
    pending_commit: Option<(ClipId, Transform)>,
    /// A ratio choice awaits the session commit (a document change, one undo entry).
    pending_resolution: Option<Resolution>,
    /// The ratio menu is open.
    ratio_menu: bool,
    /// The user clicked empty canvas: the shell clears the timeline selection next frame.
    clear_selection: bool,
    /// Rasterised title sizes, keyed by `(text, canvas height)`. A title's glyph box depends only
    /// on these, so the editor never re-rasterises a title per frame.
    title_sizes: TitleSizes,
    /// The transform last pushed to the preview as a live gesture override. Pushing only on a
    /// real change avoids re-composing the same frame for a stationary pointer.
    pushed_override: Option<Transform>,
}

impl std::fmt::Debug for Player {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Player")
            .field("playback", &self.playback)
            .field("settings", &self.settings)
            .finish()
    }
}

impl Default for Player {
    fn default() -> Self {
        Player {
            playback: Playback::default(),
            viewport: Viewport::new(Rect::ZERO, Vec2::new(1920.0, 1080.0)),
            edit: CanvasEdit::default(),
            settings: PreviewSettings::default(),
            texture: None,
            texture_serial: 0,
            synced: None,
            menu_open: false,
            pending_commit: None,
            pending_resolution: None,
            ratio_menu: false,
            clear_selection: false,
            title_sizes: RefCell::new(std::collections::HashMap::new()),
            pushed_override: None,
        }
    }
}

impl Player {
    /// Attach to the timeline's live document: one project snapshot, one clock, one session.
    fn sync(&mut self, timeline: &Timeline) {
        let Some(project) = timeline.project_snapshot() else {
            return;
        };
        let media_root = timeline.media_root().unwrap_or_default();
        let unchanged = self
            .synced
            .as_ref()
            .is_some_and(|p| Arc::ptr_eq(p, &project));
        self.playback.sync(project.clone(), media_root);
        if !unchanged {
            self.synced = Some(project);
        }
        // While playing, the player's clock is authoritative and writes the playhead into the
        // timeline (see `ui`). Otherwise a mismatch can only come from the timeline (a ruler drag
        // or a keyboard step), so adopt it. Never adopt while the ruler is being scrubbed mid-drag
        // and never while playing, or the two clocks would fight every frame.
        let timeline_time = timeline.playhead_seconds();
        if !timeline.is_scrubbing_playhead()
            && !self.playback.is_playing()
            && (timeline_time - self.playback.position()).abs() > 1e-6
        {
            self.playback.seek_seconds(timeline_time);
        }
        self.sync_selection(timeline);
    }

    /// Mirror the timeline's primary selection into the canvas editing state.
    fn sync_selection(&mut self, timeline: &Timeline) {
        let Some(project) = &self.synced else {
            self.edit.clear();
            return;
        };
        let primary = timeline.primary_selection();
        let Some(id) = primary else {
            if self.edit.clip.is_some() {
                self.edit.clear();
            }
            return;
        };
        let Some(clip) = find_clip(project, &id) else {
            self.edit.clear();
            return;
        };
        let canvas = self
            .playback
            .info()
            .map(|i| (i.canvas.0, i.canvas.1))
            .unwrap_or((1920, 1080));
        if self.edit.clip.as_ref() == Some(&id) {
            // Keep a live gesture; otherwise follow an edit that changed the transform.
            if !self.edit.is_editing() && self.edit.base != clip.transform {
                self.edit.base = clip.transform;
                self.edit.working = clip.transform;
            }
            // The clip's source size becomes known only when a composed frame has decoded it. Fill
            // it in when it arrives so the selection box can be drawn (and the clip edited) even
            // though the frame landed after the selection was made.
            if !self.edit.is_title && self.edit.source.is_none() {
                if let Some(size) = clip.asset.as_ref().and_then(|a| {
                    self.playback.source_size(a).or_else(|| {
                        project
                            .assets
                            .get(a)
                            .and_then(|asset| asset.probe.as_ref())
                            .and_then(|p| p.video.as_ref())
                            .map(|v| (v.width, v.height))
                    })
                }) {
                    self.edit.source = Some(size);
                }
            }
            return;
        }
        let is_title = clip.title.is_some();
        let (source, placement) = if is_title {
            let image = self.title_size(
                clip.title.as_ref().map(|t| t.text.as_str()).unwrap_or(""),
                canvas,
            );
            let style = clip
                .title
                .as_ref()
                .map(|t| t.style.as_str())
                .unwrap_or("lower_third");
            let placement = match image {
                Some((w, h)) => {
                    geometry::title_transform(style, (w, h), canvas.0 as f64, canvas.1 as f64)
                }
                None => Transform::default(),
            };
            (image, placement)
        } else {
            // The decoded frame's size is authoritative (it exists for stills, whose document
            // probe is empty); fall back to the probe only while no frame has arrived yet.
            let source = clip.asset.as_ref().and_then(|a| {
                self.playback.source_size(a).or_else(|| {
                    project
                        .assets
                        .get(a)
                        .and_then(|asset| asset.probe.as_ref())
                        .and_then(|p| p.video.as_ref())
                        .map(|v| (v.width, v.height))
                })
            });
            (source, Transform::default())
        };
        self.edit = CanvasEdit {
            clip: Some(id),
            base: clip.transform,
            working: clip.transform,
            source,
            placement,
            is_title,
            gesture: None,
            guides: Vec::new(),
        };
    }

    /// Draw the whole player into `rect`. Called once per frame from the shell.
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        timeline: &mut Timeline,
        session: Option<&Rc<RefCell<ProjectSession>>>,
    ) {
        self.sync(timeline);
        // Commit finished edits first: a commit pushes the new snapshot and re-requests a frame.
        self.commit_pending(session, timeline);
        // `tick` polls the worker; after a commit it sees the fresh request and keeps the repaint
        // timer alive until the re-composed frame lands.
        let repaint = self.playback.tick();
        self.upload_texture(ui.ctx());

        let title = Rect::from_min_size(rect.min, Vec2::new(rect.width(), TITLE_H));
        let bar = Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - BAR_H), rect.max);
        let canvas = Rect::from_min_max(
            Pos2::new(rect.left(), title.bottom()),
            Pos2::new(rect.right(), bar.top()),
        );
        let scrubbing = timeline.is_scrubbing_playhead();
        self.title_bar(ui, title, timeline);
        self.canvas(ui, canvas, timeline);
        self.control_bar(ui, bar, timeline);

        // The player writes the clock back to the timeline so the ruler follows playback, but
        // never over a user's ruler drag: that seek is the authority for this frame.
        if !scrubbing {
            timeline.set_playhead_seconds(self.playback.position());
        }

        if repaint && let Some(after) = self.playback.repaint_after() {
            ui.ctx().request_repaint_after(after);
        }
    }

    /// Upload the newest composed frame when its serial moved.
    fn upload_texture(&mut self, ctx: &egui::Context) {
        let serial = self.playback.serial();
        if serial == self.texture_serial {
            return;
        }
        let Some(frame) = self.playback.frame() else {
            return;
        };
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [frame.width as usize, frame.height as usize],
            &frame.rgba,
        );
        self.texture = Some(ctx.load_texture("player-frame", image, egui::TextureOptions::LINEAR));
        self.texture_serial = serial;
    }

    /// Apply finished edits (a transform gesture, a ratio choice) through the session, then let
    /// the timeline refresh from the same document.
    fn commit_pending(
        &mut self,
        session: Option<&Rc<RefCell<ProjectSession>>>,
        timeline: &mut Timeline,
    ) {
        let Some(session) = session else {
            self.pending_commit = None;
            self.pending_resolution = None;
            return;
        };
        // Nothing to commit: leave the title-size cache alone so an idle frame is free. The cache
        // is dropped only on an editor change, where a title's text or the canvas actually moved.
        if self.pending_commit.is_none() && self.pending_resolution.is_none() {
            return;
        }
        self.drop_title_cache();
        if let Some((clip, transform)) = self.pending_commit.take() {
            match session.borrow_mut().apply_transform(clip, transform) {
                Ok(_) => {
                    self.edit.base = transform;
                    self.edit.working = transform;
                }
                Err(error) => {
                    self.edit.cancel();
                    eprintln!("arcline: transform commit failed: {error}");
                }
            }
            self.reload_after_edit(session, timeline);
        }
        if let Some(resolution) = self.pending_resolution.take() {
            match session.borrow_mut().set_resolution(resolution) {
                Ok(_) => {
                    // Rebuild the viewport for the new canvas; the fit mode re-fits on the next
                    // frame from the new canvas size.
                    self.viewport.fit();
                    self.texture = None;
                    self.texture_serial = 0;
                    // Title placement and source boxes depend on the canvas size; rebuild them.
                    self.edit.clear();
                }
                Err(error) => eprintln!("arcline: ratio change failed: {error}"),
            }
            self.reload_after_edit(session, timeline);
        }
    }

    fn reload_after_edit(
        &mut self,
        session: &Rc<RefCell<ProjectSession>>,
        timeline: &mut Timeline,
    ) {
        // Rebuild the timeline from the session so the inspector and selection agree.
        timeline.reload_from_session();
        // Push the new snapshot into the preview pipeline. `sync` detects the changed snapshot
        // and invalidates the composited-frame cache, so the next frame shows the edit. Merely
        // invalidating the transport would re-compose the *old* snapshot.
        let project = session.borrow().project();
        let media_root = session.borrow().media_root().to_path_buf();
        self.synced = Some(project.clone());
        self.playback.sync(project, media_root);
    }

    /// True once when the user clicked empty canvas; the shell then clears the selection.
    pub fn take_clear_selection(&mut self) -> bool {
        std::mem::take(&mut self.clear_selection)
    }

    // -----------------------------------------------------------------------------------------
    // Title bar
    // -----------------------------------------------------------------------------------------

    fn title_bar(&mut self, ui: &mut Ui, rect: Rect, timeline: &Timeline) {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, SURFACE);
        ui.painter().line_segment(
            [rect.left_bottom(), rect.right_bottom()],
            Stroke::new(1.0, BORDER),
        );
        let name = {
            let n = timeline.project_name();
            if n.is_empty() {
                "未命名项目".to_string()
            } else {
                n
            }
        };
        ui.painter().text(
            Pos2::new(rect.left() + 14.0, rect.center().y),
            Align2::LEFT_CENTER,
            name,
            FontId::proportional(13.0),
            TEXT,
        );
        // Preview settings menu on the right.
        let button = Rect::from_min_size(
            Pos2::new(rect.right() - 110.0, rect.center().y - 11.0),
            Vec2::new(96.0, 22.0),
        );
        let response = ui.interact(
            button,
            ui.make_persistent_id("player-settings"),
            Sense::click(),
        );
        let hover = response.hovered();
        ui.painter().rect(
            button,
            CornerRadius::same(4),
            if hover {
                Color32::from_rgb(0x24, 0x27, 0x2e)
            } else {
                SURFACE
            },
            Stroke::new(1.0, BORDER),
            egui::StrokeKind::Inside,
        );
        ui.painter().text(
            button.center(),
            Align2::CENTER_CENTER,
            "预览设置",
            FontId::proportional(11.0),
            if hover { TEXT } else { DIM },
        );
        if response.clicked() {
            self.menu_open = !self.menu_open;
        }
        if self.menu_open {
            self.settings_menu(ui, button);
        }
    }

    fn settings_menu(&mut self, ui: &mut Ui, anchor: Rect) {
        let width = 230.0;
        let height = 176.0;
        let mut min = Pos2::new(anchor.right() - width, anchor.bottom() + 6.0);
        if min.y + height > ui.max_rect().bottom() {
            min.y = anchor.top() - height - 6.0;
        }
        let rect = Rect::from_min_size(min, Vec2::new(width, height));
        ui.painter().rect(
            rect,
            CornerRadius::same(8),
            Color32::from_rgb(0x24, 0x27, 0x2e),
            Stroke::new(1.0, BORDER),
            egui::StrokeKind::Inside,
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(Vec2::new(12.0, 10.0)))
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        child.label(egui::RichText::new("预览设置").size(11.0).color(DIM));
        child.add_space(4.0);
        let mut quality = self.settings.quality;
        for value in [QualityPreference::Auto, QualityPreference::Full] {
            if child
                .selectable_label(
                    quality == value,
                    egui::RichText::new(value.label()).size(12.0),
                )
                .clicked()
            {
                quality = value;
            }
        }
        self.settings.quality = quality;
        self.playback.set_quality(quality);
        child.add_space(4.0);
        child.checkbox(
            &mut self.settings.safe_areas,
            egui::RichText::new("安全区域").size(12.0),
        );
        child.add_space(2.0);
        child.label(
            egui::RichText::new("音频输出将在音频引擎接入后启用")
                .size(10.0)
                .color(DIM),
        );
        // Clicking anywhere else closes the menu.
        let elsewhere = ui
            .ctx()
            .input(|i| i.pointer.any_click())
            .then(|| ui.ctx().pointer_interact_pos())
            .flatten();
        if let Some(pos) = elsewhere
            && !rect.contains(pos)
            && !anchor.contains(pos)
        {
            self.menu_open = false;
        }
    }

    // -----------------------------------------------------------------------------------------
    // Canvas
    // -----------------------------------------------------------------------------------------

    fn canvas(&mut self, ui: &mut Ui, rect: Rect, timeline: &mut Timeline) {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, SUNKEN);
        if rect.width() < 40.0 || rect.height() < 40.0 {
            return;
        }
        let canvas_size = self
            .playback
            .info()
            .map(|i| Vec2::new(i.canvas.0 as f32, i.canvas.1 as f32))
            .unwrap_or(Vec2::new(1920.0, 1080.0));
        self.viewport.rect = rect.shrink(PAD);
        if self.viewport.canvas != canvas_size {
            self.viewport.canvas = canvas_size;
            self.viewport.clamp_pan();
        }
        self.viewport.clamp_pan();
        let canvas_rect = self.viewport.canvas_rect();
        // Black letterbox behind the frame, a hairline around the canvas.
        ui.painter().rect_filled(
            Rect::from_center_size(canvas_rect.center(), canvas_rect.size()),
            CornerRadius::ZERO,
            Color32::BLACK,
        );
        if let Some(texture) = &self.texture {
            ui.painter().image(
                texture.id(),
                canvas_rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        } else if let Some(error) = self.playback.error() {
            ui.painter().text(
                canvas_rect.center(),
                Align2::CENTER_CENTER,
                error,
                FontId::proportional(12.0),
                Color32::from_rgb(0xff, 0x8a, 0x8a),
            );
        } else {
            ui.painter().text(
                canvas_rect.center(),
                Align2::CENTER_CENTER,
                "正在合成首帧…",
                FontId::proportional(12.0),
                DIM,
            );
        }
        ui.painter().rect_stroke(
            canvas_rect,
            CornerRadius::ZERO,
            Stroke::new(1.0, Color32::from_rgb(0x28, 0x2c, 0x33)),
            egui::StrokeKind::Outside,
        );

        self.canvas_input(ui, rect, canvas_rect, timeline.is_scrubbing_playhead());

        // Overlay: selection box, handles, guides, safe areas.
        let geometry = self.selection_geometry(canvas_size);
        let guides: &[Guide] = &self.edit.guides;
        let overlay = overlay::Overlay {
            geometry: geometry.as_ref(),
            active: self.edit.is_editing(),
            guides,
            show_centre: self.edit.is_editing(),
            safe_areas: self.settings.safe_areas,
        };
        overlay::paint(ui.painter(), canvas_rect, &self.viewport, &overlay);
    }

    /// Screen geometry of the selected clip's quad.
    fn selection_geometry(&self, canvas_size: Vec2) -> Option<SelectionGeometry> {
        let canvas = (canvas_size.x as u32, canvas_size.y as u32);
        let quad = self.edit.active_quad(canvas)?;
        // The pivot is the on-screen centre of the effective transform (a title composes its
        // style placement with the clip offset; media clips use the offset directly).
        let position = if self.edit.is_title {
            self.edit.placement.position
        } else {
            arc_core::model::Vec2 { x: 0.0, y: 0.0 }
        };
        let anchor = geometry::Point {
            x: canvas.0 as f64 / 2.0
                + (position.x + self.edit.working.position.x) * canvas.0 as f64,
            y: canvas.1 as f64 / 2.0
                + (position.y + self.edit.working.position.y) * canvas.1 as f64,
        };
        Some(SelectionGeometry::new(&quad, anchor, &self.viewport))
    }

    /// Pointer input on the canvas: gestures, wheel zoom, middle-drag pan, double-click fit.
    ///
    /// `timeline_dragging` is true while the user scrubs the timeline: a ruler drag then pauses
    /// playback, and the player does not write its clock back, so the two cannot fight.
    fn canvas_input(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        canvas_rect: Rect,
        timeline_dragging: bool,
    ) {
        if timeline_dragging && self.playback.is_playing() {
            self.playback.pause();
        }
        let response = ui.interact(
            rect,
            ui.make_persistent_id("player-canvas"),
            Sense::click_and_drag(),
        );
        // Wheel: zooms around the pointer; Shift pans along the scroll direction.
        if response.hovered() {
            let (scroll, shift) = ui.input(|i| (i.smooth_scroll_delta, i.modifiers.shift));
            if let Some(pos) = ui.ctx().pointer_hover_pos()
                && scroll != Vec2::ZERO
            {
                if shift {
                    self.viewport.pan_by(scroll);
                } else {
                    // The wheel zooms around the pointer, the canvas convention in NLEs.
                    let factor = (1.0 + scroll.y * 0.003).clamp(0.8, 1.25);
                    self.viewport.zoom_at(pos, factor);
                }
            }
        }
        // Middle button or space-drag pans, like every NLE.
        let middle_drag = ui.input(|i| i.pointer.button_down(egui::PointerButton::Middle));
        if middle_drag && response.dragged() {
            self.viewport.pan_by(response.drag_delta());
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            return;
        }
        if response.double_clicked() {
            self.viewport.fit();
        }

        let Some(pointer) = ui.ctx().pointer_hover_pos() else {
            return;
        };
        let canvas = self.viewport.canvas;
        let canvas_size = (canvas.x as u32, canvas.y as u32);

        if response.drag_started()
            && let Some(start) = ui
                .input(|i| i.pointer.press_origin())
                .or(response.interact_pointer_pos())
            && let Some(geometry) = self.selection_geometry(canvas)
            && let Some(handle) = geometry.hit(start)
        {
            let quad = self.edit.active_quad(canvas_size).unwrap_or_else(|| {
                arc_render::geometry::quad_corners(
                    &Transform::default(),
                    1.0,
                    1.0,
                    canvas.x as f64,
                    canvas.y as f64,
                )
            });
            self.edit
                .begin(handle, start, &self.viewport, canvas_size, &quad);
        }
        if self.edit.is_editing() {
            if response.dragged() {
                // Snap targets are only needed while a gesture is live; computing them on every
                // idle frame would walk the whole document for nothing.
                let snap_targets = self.snap_targets(canvas_size);
                self.edit
                    .update(pointer, &self.viewport, canvas_size, true, &snap_targets);
                // The actual content follows the pointer, composed with the temporary transform.
                self.push_gesture_override();
            }
            // Escape cancels the gesture before any release is handled: a cancel must never
            // commit, even if the pointer is released in the same frame.
            let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
            if cancelled {
                self.edit.cancel();
                self.clear_gesture_override();
            } else if response.drag_stopped()
                && let Some(transform) = self.edit.finish()
                && let Some(clip) = self.edit.clip.clone()
            {
                // Only this canvas's own drag may end the gesture. A global `any_released` would
                // let a click on the timeline finish a canvas drag that never started.
                self.pending_commit = Some((clip, transform));
                // The document now holds this transform; the override is redundant. Clearing it
                // re-composes once from the committed snapshot.
                self.clear_gesture_override();
            }
            ui.ctx().set_cursor_icon(match self.edit.gesture {
                Some(edit::Gesture::Move { .. }) => CursorIcon::Move,
                Some(edit::Gesture::Scale { handle, .. }) => edit::cursor_for(handle),
                Some(edit::Gesture::Rotate { .. }) => CursorIcon::Grab,
                None => CursorIcon::Default,
            });
        } else if let Some(handle) = self
            .selection_geometry(canvas)
            .and_then(|geometry| geometry.hit(pointer))
        {
            ui.ctx().set_cursor_icon(edit::cursor_for(handle));
        }
        // Clicking empty canvas (outside the selection) clears the timeline selection next frame.
        // Only a finished click (not the start of a drag) counts, so grabbing a clip never
        // deselects it.
        if response.clicked()
            && let Some(pos) = response.interact_pointer_pos()
            && canvas_rect.contains(pos)
        {
            let inside = self
                .selection_geometry(canvas)
                .is_some_and(|g| g.contains(pos));
            if !inside {
                self.clear_gesture_override();
                self.edit.clear();
                self.pending_commit = None;
                self.clear_selection = true;
            }
        }
    }

    /// Snap targets: the canvas centre/edges plus every other visible clip's quad centre/edges.
    fn snap_targets(&self, canvas: (u32, u32)) -> SnapTargets {
        let mut targets = SnapTargets::for_canvas(canvas);
        let Some(project) = &self.synced else {
            return targets;
        };
        let Some(seq) = project.sequence() else {
            return targets;
        };
        for track in seq.tracks.iter() {
            if track.kind != arc_core::model::TrackKind::Video {
                continue;
            }
            for clip in track.clips.iter() {
                if Some(&clip.id) == self.edit.clip.as_ref() {
                    continue;
                }
                let (w, h) = (canvas.0 as f64, canvas.1 as f64);
                let box_size = if clip.title.is_some() {
                    // A title's box is its placed glyph image, the same geometry the overlay uses.
                    let image = self.title_size(
                        clip.title.as_ref().map(|t| t.text.as_str()).unwrap_or(""),
                        canvas,
                    );
                    let style = clip.title.as_ref().map(|t| t.style.as_str()).unwrap_or("");
                    if let Some(size) = image {
                        let base = geometry::title_transform(style, size, w, h);
                        let quad = geometry::clip_quad(
                            &geometry::compose_title(&base, &clip.transform),
                            (size.0 as f64, size.1 as f64),
                            w,
                            h,
                        );
                        let (min, max) = quad.bounds();
                        let c = quad.center();
                        targets.others_x.extend([min.x, c.x, max.x]);
                        targets.others_y.extend([min.y, c.y, max.y]);
                    }
                    continue;
                } else {
                    let source = clip
                        .asset
                        .as_ref()
                        .and_then(|a| self.playback.source_size(a))
                        .or_else(|| {
                            clip.asset
                                .as_ref()
                                .and_then(|a| project.assets.get(a))
                                .and_then(|asset| asset.probe.as_ref())
                                .and_then(|p| p.video.as_ref())
                                .map(|v| (v.width, v.height))
                        });
                    geometry::source_box(
                        clip.asset
                            .as_ref()
                            .and_then(|a| project.assets.get(a))
                            .map(|a| a.kind),
                        source,
                        w,
                        h,
                    )
                };
                let Some(box_size) = box_size else { continue };
                let quad = geometry::clip_quad(&clip.transform, box_size, w, h);
                let (min, max) = quad.bounds();
                let c = quad.center();
                targets.others_x.extend([min.x, c.x, max.x]);
                targets.others_y.extend([min.y, c.y, max.y]);
            }
        }
        targets
    }

    // -----------------------------------------------------------------------------------------
    // Transport bar
    // -----------------------------------------------------------------------------------------

    fn control_bar(&mut self, ui: &mut Ui, rect: Rect, timeline: &Timeline) {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, SURFACE);
        ui.painter().line_segment(
            [rect.left_top(), rect.right_top()],
            Stroke::new(1.0, BORDER),
        );
        let cy = rect.center().y;
        // What fits decides which clusters are drawn. The three clusters used to be placed at
        // fixed left/centre/right anchors, so in a narrow card the timecode, the transport buttons
        // and the right-hand controls overprinted each other. The measured widths below let the
        // bar drop, in order, the right cluster and then the timecode.
        let button_span = 64.0 + 15.0 + 12.0; // half of the button row plus its edge
        let transport_w = 2.0 * button_span;
        let time_w = 130.0;
        let right_w = 28.0 + 64.0 + 60.0 + 54.0 + 12.0;
        let width = rect.width();
        let show_right = width >= time_w + transport_w + right_w + 24.0;
        let show_time = width >= time_w + transport_w + 24.0;

        // Left: current timecode / total duration.
        let frame = self.playback.current_frame();
        let total = self.playback.total_frames();
        let rate = self
            .playback
            .project_frame_rate()
            .map(|r| r.format_ndf(frame))
            .unwrap_or_else(|| "--:--:--:--".into());
        let total_tc = self
            .playback
            .project_frame_rate()
            .map(|r| r.format_ndf(total.saturating_sub(1)))
            .unwrap_or_else(|| "--:--:--:--".into());
        let time_x = rect.left() + 16.0;
        if show_time {
            ui.painter().text(
                Pos2::new(time_x, cy - 7.0),
                Align2::LEFT_CENTER,
                &rate,
                FontId::monospace(14.0),
                TEXT,
            );
        }
        // While scrubbing the scheduler composes at half resolution; say so instead of letting a
        // softer frame look like a bug.
        let scrub =
            self.playback.displayed_quality() == Some(arc_cli::preview::PreviewQuality::Half);
        let sub = if scrub {
            format!("共 {total_tc} · 半分辨率")
        } else {
            format!("共 {total_tc}")
        };
        if show_time {
            ui.painter().text(
                Pos2::new(time_x, cy + 8.0),
                Align2::LEFT_CENTER,
                sub,
                FontId::monospace(10.0),
                DIM,
            );
        }

        // Centre: transport controls. Fixed positions regardless of the side content's width.
        let centre = Pos2::new(rect.center().x, cy);
        let playing = self.playback.is_playing();
        let buttons = [
            (TransportButton::Start, -64.0),
            (TransportButton::PrevFrame, -32.0),
            (
                if playing {
                    TransportButton::Pause
                } else {
                    TransportButton::Play
                },
                0.0,
            ),
            (TransportButton::NextFrame, 32.0),
            (TransportButton::End, 64.0),
        ];
        let mut action = None;
        for (button, dx) in buttons {
            let r = Rect::from_center_size(
                centre + Vec2::new(dx, 0.0),
                Vec2::splat(
                    if matches!(button, TransportButton::Play | TransportButton::Pause) {
                        30.0
                    } else {
                        24.0
                    },
                ),
            );
            let id = ui.make_persistent_id(("player-transport", button));
            let response = ui.interact(r, id, Sense::click());
            let hover = response.hovered();
            if hover {
                ui.painter().rect_filled(
                    r,
                    CornerRadius::same(6),
                    Color32::from_rgb(0x28, 0x2c, 0x33),
                );
            }
            paint_transport_icon(
                ui.painter(),
                r,
                button,
                if hover {
                    TEXT
                } else {
                    Color32::from_rgb(0xc8, 0xcd, 0xd4)
                },
            );
            if response.clicked() {
                action = Some(button);
            }
        }
        match action {
            Some(TransportButton::Start) => {
                self.playback.seek_exact_frame(0);
            }
            Some(TransportButton::PrevFrame) => {
                self.playback.step(-1);
            }
            Some(TransportButton::Play | TransportButton::Pause) => {
                self.playback.toggle();
            }
            Some(TransportButton::NextFrame) => {
                self.playback.step(1);
            }
            Some(TransportButton::End) => {
                self.playback
                    .seek_exact_frame(self.playback.total_frames() - 1);
            }
            None => {}
        }
        // Keyboard: space toggles, arrows step. Ignored while a text field has focus.
        if !ui.ctx().egui_wants_keyboard_input() {
            if ui.input(|i| i.key_pressed(egui::Key::Space)) {
                self.playback.toggle();
            }
            if ui.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
                self.playback.step(-1);
            }
            if ui.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
                self.playback.step(1);
            }
        }

        // Right cluster anchor, kept in scope so the ratio menu can open from the button even
        // when the cluster is hidden by a narrow bar.
        let mut ratio = Rect::NOTHING;
        if show_right {
            // Right: quality, zoom, ratio, fullscreen. Right-aligned as one cluster, drawn only when
            // it does not run into the transport buttons.
            let mut x = rect.right() - 12.0;
            let fullscreen =
                Rect::from_min_size(Pos2::new(x - 22.0, cy - 11.0), Vec2::new(22.0, 22.0));
            let fs = ui.interact(
                fullscreen,
                ui.make_persistent_id("player-fullscreen"),
                Sense::click(),
            );
            paint_text_button(ui, fullscreen, "全屏", fs.hovered());
            if fs.clicked() {
                let ctx = ui.ctx().clone();
                let is_full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!is_full));
            }
            x -= 28.0;

            let ratio_text = ratio_label(
                self.playback
                    .info()
                    .map(|i| i.canvas)
                    .unwrap_or((1920, 1080)),
            );
            ratio = Rect::from_min_size(Pos2::new(x - 58.0, cy - 11.0), Vec2::new(58.0, 22.0));
            let ratio_resp =
                ui.interact(ratio, ui.make_persistent_id("player-ratio"), Sense::click());
            paint_text_button(ui, ratio, &ratio_text, ratio_resp.hovered());
            if ratio_resp.clicked() {
                self.ratio_menu = !self.ratio_menu;
            }
            x -= 64.0;

            let zoom_text = format!("{:.0}%", self.viewport.zoom_for_display() * 100.0);
            let zoom = Rect::from_min_size(Pos2::new(x - 54.0, cy - 11.0), Vec2::new(54.0, 22.0));
            let zoom_resp = ui.interact(zoom, ui.make_persistent_id("player-zoom"), Sense::click());
            paint_text_button(ui, zoom, &zoom_text, zoom_resp.hovered());
            if zoom_resp.clicked() {
                // Cycle the common presets, then back to fit. The label always shows the true scale.
                let current = self.viewport.zoom_for_display();
                let next = if current < 0.5 {
                    0.5 / self.viewport.fit_scale()
                } else if current < 1.0 {
                    1.0 / self.viewport.fit_scale()
                } else if current < 2.0 {
                    2.0 / self.viewport.fit_scale()
                } else {
                    1.0
                };
                self.viewport.set_zoom(next);
            }
            x -= 60.0;

            let quality_text = match self.settings.quality {
                QualityPreference::Auto => "自动",
                QualityPreference::Full => "完整",
            };
            let quality =
                Rect::from_min_size(Pos2::new(x - 48.0, cy - 11.0), Vec2::new(48.0, 22.0));
            let q_resp = ui.interact(
                quality,
                ui.make_persistent_id("player-quality"),
                Sense::click(),
            );
            paint_text_button(ui, quality, quality_text, q_resp.hovered());
            if q_resp.clicked() {
                self.settings.quality = match self.settings.quality {
                    QualityPreference::Auto => QualityPreference::Full,
                    QualityPreference::Full => QualityPreference::Auto,
                };
                self.playback.set_quality(self.settings.quality);
            }
        }

        if self.ratio_menu {
            self.paint_ratio_menu(ui, ratio);
        }
        let _ = timeline;
    }

    fn paint_ratio_menu(&mut self, ui: &mut Ui, anchor: Rect) {
        const CHOICES: [(&str, u32, u32); 5] = [
            ("16:9 · 1920×1080", 1920, 1080),
            ("9:16 · 1080×1920", 1080, 1920),
            ("1:1 · 1080×1080", 1080, 1080),
            ("4:3 · 1440×1080", 1440, 1080),
            ("2.39:1 · 2560×1072", 2560, 1072),
        ];
        let width = 200.0;
        let height = 12.0 + CHOICES.len() as f32 * 26.0;
        let rect = Rect::from_min_size(
            Pos2::new(anchor.right() - width, anchor.top() - height - 6.0),
            Vec2::new(width, height),
        );
        ui.painter().rect(
            rect,
            CornerRadius::same(8),
            Color32::from_rgb(0x24, 0x27, 0x2e),
            Stroke::new(1.0, BORDER),
            egui::StrokeKind::Inside,
        );
        let current = self.playback.info().map(|i| i.canvas);
        for (i, (label, w, h)) in CHOICES.iter().enumerate() {
            let row = Rect::from_min_size(
                Pos2::new(rect.left() + 6.0, rect.top() + 6.0 + i as f32 * 26.0),
                Vec2::new(width - 12.0, 24.0),
            );
            let response = ui.interact(
                row,
                ui.make_persistent_id(("player-ratio-choice", i)),
                Sense::click(),
            );
            if response.hovered() {
                ui.painter().rect_filled(
                    row,
                    CornerRadius::same(4),
                    Color32::from_rgb(0x2d, 0x31, 0x39),
                );
            }
            let selected = current == Some((*w, *h));
            ui.painter().text(
                Pos2::new(row.left() + 8.0, row.center().y),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(11.0),
                if selected { ACCENT } else { TEXT },
            );
            if response.clicked() {
                self.pending_resolution = Some(Resolution { w: *w, h: *h });
                self.ratio_menu = false;
            }
        }
        let clicked_outside = ui
            .ctx()
            .input(|i| i.pointer.any_click())
            .then(|| ui.ctx().pointer_interact_pos())
            .flatten()
            .is_some_and(|p| !rect.contains(p) && !anchor.contains(p));
        if clicked_outside {
            self.ratio_menu = false;
        }
    }
}

/// Transport icon buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum TransportButton {
    Start,
    PrevFrame,
    Play,
    Pause,
    NextFrame,
    End,
}

fn paint_transport_icon(
    painter: &egui::Painter,
    rect: Rect,
    button: TransportButton,
    color: Color32,
) {
    let c = rect.center();
    let s = 5.5;
    match button {
        TransportButton::Start => {
            painter.rect_filled(
                Rect::from_center_size(c - Vec2::new(s * 0.8, 0.0), Vec2::new(1.6, s * 1.7)),
                CornerRadius::ZERO,
                color,
            );
            painter.add(egui::Shape::convex_polygon(
                vec![
                    c + Vec2::new(s * 0.9, -s),
                    c + Vec2::new(s * 0.9, s),
                    c - Vec2::new(s * 0.6, 0.0),
                ],
                color,
                Stroke::NONE,
            ));
        }
        TransportButton::End => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    c + Vec2::new(-s * 0.9, -s),
                    c + Vec2::new(-s * 0.9, s),
                    c + Vec2::new(s * 0.6, 0.0),
                ],
                color,
                Stroke::NONE,
            ));
            painter.rect_filled(
                Rect::from_center_size(c + Vec2::new(s * 0.8, 0.0), Vec2::new(1.6, s * 1.7)),
                CornerRadius::ZERO,
                color,
            );
        }
        TransportButton::PrevFrame => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    c + Vec2::new(s * 0.8, -s),
                    c + Vec2::new(s * 0.8, s),
                    c - Vec2::new(s * 0.4, 0.0),
                ],
                color,
                Stroke::NONE,
            ));
        }
        TransportButton::NextFrame => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    c + Vec2::new(-s * 0.8, -s),
                    c + Vec2::new(-s * 0.8, s),
                    c + Vec2::new(s * 0.4, 0.0),
                ],
                color,
                Stroke::NONE,
            ));
        }
        TransportButton::Play => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    c + Vec2::new(-s * 0.6, -s),
                    c + Vec2::new(-s * 0.6, s),
                    c + Vec2::new(s * 0.9, 0.0),
                ],
                color,
                Stroke::NONE,
            ));
        }
        TransportButton::Pause => {
            for dx in [-s * 0.45, s * 0.45] {
                painter.rect_filled(
                    Rect::from_center_size(c + Vec2::new(dx, 0.0), Vec2::new(3.0, s * 2.0)),
                    CornerRadius::same(1),
                    color,
                );
            }
        }
    }
}

fn paint_text_button(ui: &Ui, rect: Rect, label: &str, hover: bool) {
    ui.painter().rect(
        rect,
        CornerRadius::same(4),
        if hover {
            Color32::from_rgb(0x24, 0x27, 0x2e)
        } else {
            SURFACE
        },
        Stroke::new(
            1.0,
            if hover {
                Color32::from_rgb(0x3a, 0x3f, 0x49)
            } else {
                BORDER
            },
        ),
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(11.0),
        if hover { TEXT } else { DIM },
    );
}

/// Aspect label for a canvas size (reduced by the common divisor).
fn ratio_label(canvas: (u32, u32)) -> String {
    fn gcd(a: u32, b: u32) -> u32 {
        if b == 0 { a.max(1) } else { gcd(b, a % b) }
    }
    let g = gcd(canvas.0, canvas.1);
    format!("{}:{}", canvas.0 / g, canvas.1 / g)
}

impl Player {
    /// Rasterised size of a title's glyph image at a canvas size, matching the preview exactly.
    /// Cached: a selection change or a snap target lookup must not re-rasterise the same text.
    fn title_size(&self, text: &str, canvas: (u32, u32)) -> Option<(u32, u32)> {
        let key = (text.to_owned(), canvas.1);
        if let Some(cached) = self.title_sizes.borrow().get(&key) {
            return *cached;
        }
        let px = geometry::title_px(canvas.1 as f64);
        let size = arc_render::text::rasterize(text, px).map(|image| (image.width, image.height));
        self.title_sizes.borrow_mut().insert(key, size);
        size
    }

    /// Clear the title-size cache. Called on a commit or a canvas change, never on an idle frame.
    fn drop_title_cache(&self) {
        self.title_sizes.borrow_mut().clear();
    }

    /// Push the gesture's working transform to the preview engine so the *content* follows the
    /// pointer, not just the selection box. Only a real change re-composes.
    fn push_gesture_override(&mut self) {
        let Some(clip) = self.edit.clip.clone() else {
            return;
        };
        let transform = self.edit.working;
        if self.pushed_override == Some(transform) {
            return;
        }
        self.pushed_override = Some(transform);
        self.playback
            .set_transform_override(Some((clip, transform)));
    }

    /// Drop the live gesture override: on release (the document then holds it) or on cancel.
    fn clear_gesture_override(&mut self) {
        if self.pushed_override.take().is_some() {
            self.playback.set_transform_override(None);
        }
    }
}

/// Find a clip by id in the live project.
fn find_clip<'a>(project: &'a Project, id: &ClipId) -> Option<&'a arc_core::model::Clip> {
    project
        .sequence()?
        .tracks
        .iter()
        .find_map(|t| t.clips.iter().find(|c| &c.id == id))
}

/// The source kind of an asset, for the geometry helper.
#[allow(dead_code)]
fn asset_kind(project: &Project, asset: &arc_core::ids::AssetId) -> Option<AssetKind> {
    project.assets.get(asset).map(|a| a.kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ratio_labels_reduce_the_canvas() {
        assert_eq!(ratio_label((1920, 1080)), "16:9");
        assert_eq!(ratio_label((1080, 1920)), "9:16");
        assert_eq!(ratio_label((1080, 1080)), "1:1");
        assert_eq!(ratio_label((1440, 1080)), "4:3");
    }

    /// The transport bar's three clusters must never overlap. In a narrow card the fixed anchors
    /// used to print the timecode, the buttons and the right-hand controls on top of each other.
    #[test]
    fn a_narrow_transport_bar_drops_clusters_instead_of_overlapping() {
        let show = |width: f32| {
            let button_span = 64.0 + 15.0 + 12.0;
            let transport_w = 2.0 * button_span;
            let time_w = 130.0;
            let right_w = 28.0 + 64.0 + 60.0 + 54.0 + 12.0;
            (
                width >= time_w + transport_w + 24.0,
                width >= time_w + transport_w + right_w + 24.0,
            )
        };
        let (time, right) = show(640.0);
        assert!(time && right, "a wide bar keeps every cluster");
        let (time, right) = show(380.0);
        assert!(time && !right, "the right cluster goes first");
        let (time, right) = show(300.0);
        assert!(!time && !right, "only the transport buttons remain");
    }

    #[test]
    fn the_player_starts_fitted_and_idle() {
        let p = Player::default();
        assert!(!p.playback.is_playing());
        assert_eq!(p.viewport.mode, viewport::ZoomMode::Fit);
        assert!(p.edit.clip.is_none());
    }

    /// Selecting a clip on the timeline gives the player a canvas selection with a drawable box.
    /// This is the wiring the overlay depends on: one selection, mirrored from the timeline.
    #[test]
    fn selecting_a_timeline_clip_creates_a_canvas_selection() {
        use crate::timeline::model::TimelineModel;
        let mut timeline = Timeline::from_model(TimelineModel::mock());
        // Pick a text clip so the canvas geometry is the full-frame title canvas.
        let id = timeline
            .model
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .find_map(|c| c.id.clone())
            .expect("a clip");
        let mut selection = crate::timeline::interaction::Selection::default();
        selection.select_only(id.clone());
        timeline.selection = selection;

        let mut player = Player::default();
        player.sync(&timeline);
        assert_eq!(player.edit.clip.as_ref(), Some(&id));
        let canvas = player.viewport.canvas;
        let quad = player
            .edit
            .active_quad((canvas.x as u32, canvas.y as u32))
            .expect("a drawable quad");
        assert!(
            quad.corners
                .iter()
                .all(|p| p.x.is_finite() && p.y.is_finite())
        );
    }

    /// The overlay geometry is produced for the selected clip and its handles are hit-testable.
    #[test]
    fn the_selection_geometry_has_hit_testable_handles() {
        use crate::timeline::model::TimelineModel;
        let mut timeline = Timeline::from_model(TimelineModel::mock());
        let id = timeline
            .model
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .find_map(|c| c.id.clone())
            .expect("a clip");
        let mut selection = crate::timeline::interaction::Selection::default();
        selection.select_only(id);
        timeline.selection = selection;

        let mut player = Player::default();
        player.viewport.rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 450.0));
        player.sync(&timeline);
        let geometry = player
            .selection_geometry(Vec2::new(1920.0, 1080.0))
            .expect("geometry");
        assert_eq!(
            geometry.hit(geometry.corners[0]),
            Some(overlay::Handle::TopLeft)
        );
        assert_eq!(geometry.hit(geometry.centre), Some(overlay::Handle::Body));
    }

    /// Pointer input routes a canvas drag to a transform gesture, previews through the live
    /// override, and commits exactly once on release. This exercises the real egui event path
    /// (`drag_started`/`dragged`/`drag_stopped`), which the earlier mouse automation could not.
    #[test]
    fn a_canvas_drag_previews_and_commits_one_transform() {
        use crate::timeline::model::TimelineModel;
        let mut timeline = Timeline::from_model(TimelineModel::mock());
        let id = timeline
            .model
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .find_map(|c| c.id.clone())
            .expect("a clip");
        let mut selection = crate::timeline::interaction::Selection::default();
        selection.select_only(id.clone());
        timeline.selection = selection;

        let session = timeline.session_handle().expect("the demo has a session");
        let revision = session.borrow().revision();
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 620.0));
        let mut player = Player::default();
        let project = timeline.project_snapshot();
        // The player needs a snapshot to know the selection; sync builds the edit state without a
        // GPU pipeline (the gesture logic does not need composed frames).
        player.synced = project;
        player.sync_selection(&timeline);

        // Draw one frame to learn the canvas rect, then compute the title's centre.
        run_session(
            &ctx,
            &mut player,
            &mut timeline,
            &session,
            screen,
            Vec::new(),
        );
        let canvas_size = Vec2::new(player.viewport.canvas.x, player.viewport.canvas.y);
        let geometry = player
            .selection_geometry(canvas_size)
            .expect("selection geometry");
        let centre = geometry.centre;
        assert!(
            geometry.contains(centre),
            "the drag must start inside the selection"
        );

        // Pointer down, then motion: egui reports `drag_started` on the first moved frame.
        run_session(
            &ctx,
            &mut player,
            &mut timeline,
            &session,
            screen,
            vec![pointer(centre, true)],
        );
        for dx in [10.0f32, 25.0, 40.0] {
            run_session(
                &ctx,
                &mut player,
                &mut timeline,
                &session,
                screen,
                vec![egui::Event::PointerMoved(centre + Vec2::new(dx, -dx * 1.5))],
            );
        }
        assert!(
            player.edit.is_editing(),
            "dragging inside the selection starts a gesture"
        );
        assert_ne!(
            player.edit.working, player.edit.base,
            "the working transform follows the pointer"
        );
        assert!(
            player.pushed_override.is_some(),
            "the preview receives the live transform during the drag"
        );
        // No document commit happened while the pointer moved.
        assert_eq!(
            session.borrow().revision(),
            revision,
            "motion frames must not commit the document"
        );
        // The demo session starts with no history; the drag will create the first entry.
        assert!(!session.borrow().can_undo(), "no history before the drag");
        let before_drag_undo = session.borrow().revision();

        let released = centre + Vec2::new(40.0, -60.0);
        run_session(
            &ctx,
            &mut player,
            &mut timeline,
            &session,
            screen,
            vec![pointer(released, false)],
        );
        // The release frame queues the commit; the next frame drains it through the session.
        run_session(
            &ctx,
            &mut player,
            &mut timeline,
            &session,
            screen,
            Vec::new(),
        );
        // One release produces exactly one revision and one undo entry.
        assert_eq!(
            session.borrow().revision(),
            before_drag_undo + 1,
            "release commits exactly one transform revision"
        );
        assert!(
            player.pushed_override.is_none(),
            "the live override is cleared when the gesture ends"
        );
        let saved = session
            .borrow()
            .project()
            .sequence()
            .and_then(|seq| {
                seq.tracks
                    .iter()
                    .flat_map(|t| t.clips.iter())
                    .find(|c| c.id == id)
            })
            .map(|c| c.transform)
            .expect("clip");
        assert_ne!(
            saved,
            arc_core::model::Transform::default(),
            "the drag moved the clip"
        );
        session.borrow_mut().undo().expect("one undo");
        let undone = session
            .borrow()
            .project()
            .sequence()
            .and_then(|seq| {
                seq.tracks
                    .iter()
                    .flat_map(|t| t.clips.iter())
                    .find(|c| c.id == id)
            })
            .map(|c| c.transform)
            .expect("clip");
        assert_eq!(
            undone,
            arc_core::model::Transform::default(),
            "a single undo restores the pre-drag transform"
        );
    }

    /// Escape cancels a gesture: the document is untouched and the live override is dropped.
    #[test]
    fn escape_cancels_a_canvas_drag_without_committing() {
        use crate::timeline::model::TimelineModel;
        let mut timeline = Timeline::from_model(TimelineModel::mock());
        let id = timeline
            .model
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .find_map(|c| c.id.clone())
            .expect("a clip");
        let mut selection = crate::timeline::interaction::Selection::default();
        selection.select_only(id.clone());
        timeline.selection = selection;
        let session = timeline.session_handle().expect("session");
        let revision = session.borrow().revision();
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 620.0));
        let mut player = Player::default();
        player.synced = timeline.project_snapshot();
        player.sync_selection(&timeline);
        run_session(
            &ctx,
            &mut player,
            &mut timeline,
            &session,
            screen,
            Vec::new(),
        );
        let canvas_size = Vec2::new(player.viewport.canvas.x, player.viewport.canvas.y);
        let centre = player
            .selection_geometry(canvas_size)
            .expect("geometry")
            .centre;
        run_session(
            &ctx,
            &mut player,
            &mut timeline,
            &session,
            screen,
            vec![pointer(centre, true)],
        );
        run_session(
            &ctx,
            &mut player,
            &mut timeline,
            &session,
            screen,
            vec![egui::Event::PointerMoved(centre + Vec2::new(50.0, 0.0))],
        );
        assert!(player.edit.is_editing());
        // Escape in the same frame as the motion: the gesture is abandoned.
        run_session(
            &ctx,
            &mut player,
            &mut timeline,
            &session,
            screen,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        run_session(
            &ctx,
            &mut player,
            &mut timeline,
            &session,
            screen,
            vec![pointer(centre + Vec2::new(50.0, 0.0), false)],
        );
        assert!(!player.edit.is_editing(), "Escape ended the gesture");
        assert!(
            player.pushed_override.is_none(),
            "the live override is dropped"
        );
        assert_eq!(
            session.borrow().revision(),
            revision,
            "a cancelled gesture commits nothing"
        );
        let stored = session
            .borrow()
            .project()
            .sequence()
            .and_then(|seq| {
                seq.tracks
                    .iter()
                    .flat_map(|t| t.clips.iter())
                    .find(|c| c.id == id)
            })
            .map(|c| c.transform)
            .expect("clip");
        assert_eq!(stored, arc_core::model::Transform::default());
    }

    fn run_session(
        ctx: &egui::Context,
        player: &mut Player,
        timeline: &mut Timeline,
        session: &Rc<RefCell<ProjectSession>>,
        screen: Rect,
        events: Vec<egui::Event>,
    ) {
        let mut input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        if let Some(egui::Event::PointerButton { pos, .. }) = input.events.last() {
            input.events.insert(0, egui::Event::PointerMoved(*pos));
        }
        let mut out = ctx.run_ui(input, |ui| {
            player.ui(ui, screen, timeline, Some(session));
        });
        out.textures_delta.clear();
    }

    fn pointer(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }
}
