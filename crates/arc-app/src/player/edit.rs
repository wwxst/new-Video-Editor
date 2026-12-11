//! Canvas editing gestures: select, move, scale, rotate — previewed in the overlay and committed
//! to the document as one `SetTransform` on release.
//!
//! The gesture never mutates the project while the pointer moves. It keeps a working `Transform`,
//! draws it, and on release hands the final value to the session. That keeps a drag as one undo
//! entry and one save, and it means a cancelled gesture (Escape) leaves the document untouched.
//!
//! Snapping is screen-space: guides appear when an edge or the centre of the moving quad comes
//! within [`SNAP_PX`] of the canvas centre, a canvas edge, or another visible clip's edge/centre.
//! Guides are only produced while a gesture is active and are dropped the moment it ends.

use super::overlay::{Guide, Handle};
use super::viewport::Viewport;
use arc_core::model::Transform;
use arc_render::geometry::{self, Point, Quad};
use egui::Pos2;

/// Snap radius in screen points.
pub const SNAP_PX: f32 = 6.0;

/// A transform gesture in flight.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Gesture {
    Move {
        start: Pos2,
        base: Transform,
    },
    Scale {
        handle: Handle,
        base: Transform,
        /// The opposite corner/edge, in project pixels, held fixed.
        pivot: Point,
        /// Project size of the source box.
        source: (f64, f64),
    },
    Rotate {
        /// Angle from the quad centre to the pointer at press time.
        start_angle: f64,
        base: Transform,
        centre: Point,
    },
}

/// The editing state of one canvas selection.
#[derive(Debug, Clone, Default)]
pub struct CanvasEdit {
    /// The clip being edited (the timeline's primary selection).
    pub clip: Option<arc_core::ids::ClipId>,
    /// The document's transform of that clip.
    pub base: Transform,
    /// The live preview during a gesture (equals `base` when idle).
    pub working: Transform,
    /// Native source size of the clip, when known. For a title this is the rasterised glyph image.
    pub source: Option<(u32, u32)>,
    /// A title's style placement, composed with `working` for the on-screen quad. The identity for
    /// media clips, which have no derived placement.
    pub placement: Transform,
    /// Whether the clip is a title.
    pub is_title: bool,
    /// The active gesture, if any.
    pub gesture: Option<Gesture>,
    /// Alignment guides for the current preview.
    pub guides: Vec<Guide>,
}

impl CanvasEdit {
    pub fn clear(&mut self) {
        *self = CanvasEdit::default();
    }

    /// True while the pointer is dragging a handle or the body.
    pub fn is_editing(&self) -> bool {
        self.gesture.is_some()
    }

    /// Begin a gesture from a hit test. Returns false when the clip has no known geometry yet.
    pub fn begin(
        &mut self,
        handle: Handle,
        pointer: Pos2,
        viewport: &Viewport,
        canvas: (u32, u32),
        quad: &Quad,
    ) -> bool {
        let Some(source) = self.source_box(canvas) else {
            return false;
        };
        self.guides.clear();
        let centre = quad.center();
        self.gesture = Some(match handle {
            Handle::Body => Gesture::Move {
                start: pointer,
                base: self.working,
            },
            Handle::Rotate => {
                let p = viewport.screen_to_project(pointer);
                Gesture::Rotate {
                    start_angle: (p.y as f64 - centre.y).atan2(p.x as f64 - centre.x),
                    base: self.working,
                    centre,
                }
            }
            _ => {
                let pivot = opposite_corner(handle, quad);
                Gesture::Scale {
                    handle,
                    base: self.working,
                    pivot,
                    source,
                }
            }
        });
        true
    }

    /// Update the preview from the current pointer position.
    pub fn update(
        &mut self,
        pointer: Pos2,
        viewport: &Viewport,
        canvas: (u32, u32),
        snap: bool,
        snap_targets: &SnapTargets,
    ) {
        let Some(gesture) = self.gesture else {
            return;
        };
        self.guides.clear();
        match gesture {
            Gesture::Move { start, base } => {
                let delta = pointer - start;
                let (w, h) = (canvas.0 as f64, canvas.1 as f64);
                let scale = viewport.scale() as f64;
                let (mut dx, mut dy) =
                    geometry::position_delta((delta.x as f64, delta.y as f64), scale, w, h);
                let mut next = base;
                next.position.x = (base.position.x + dx).clamp(-2.0, 2.0);
                next.position.y = (base.position.y + dy).clamp(-2.0, 2.0);
                if snap {
                    let quad = self.preview_quad(&next, canvas);
                    let (sx, sy) = snap_move(&quad, viewport, snap_targets);
                    if let Some(adj) = sx {
                        dx = adj;
                        next.position.x = (base.position.x + dx).clamp(-2.0, 2.0);
                        self.guides.push(Guide::Vertical(
                            viewport
                                .project_to_screen(Pos2::new(snap_targets.x as f32, 0.0))
                                .x,
                        ));
                    }
                    if let Some(adj) = sy {
                        dy = adj;
                        next.position.y = (base.position.y + dy).clamp(-2.0, 2.0);
                        self.guides.push(Guide::Horizontal(
                            viewport
                                .project_to_screen(Pos2::new(0.0, snap_targets.y as f32))
                                .y,
                        ));
                    }
                }
                self.working = next;
            }
            Gesture::Scale {
                handle,
                base,
                pivot,
                source,
            } => {
                let p = viewport.screen_to_project(pointer);
                let base_quad = self.quad_for(&base, canvas, source);
                let dragged = dragged_corner(handle, &base_quad);
                let (dx, dy) = ((p.x as f64 - pivot.x), (p.y as f64 - pivot.y));
                let (sx, sy) = (
                    (dragged.x - pivot.x).abs().max(1.0),
                    (dragged.y - pivot.y).abs().max(1.0),
                );
                // Ratio of the pointer's distance from the pivot to the handle's own distance.
                let fx = (dx.abs() / sx).max(0.01);
                let fy = (dy.abs() / sy).max(0.01);
                let is_corner = matches!(
                    handle,
                    Handle::TopLeft | Handle::TopRight | Handle::BottomLeft | Handle::BottomRight
                );
                let factor = if is_corner {
                    // Uniform corner scaling keeps the clip's aspect ratio.
                    let f = (fx + fy) * 0.5;
                    (f, f)
                } else if matches!(handle, Handle::Left | Handle::Right) {
                    (fx, 1.0)
                } else {
                    (1.0, fy)
                };
                // Scale about the anchor, then translate so the opposite corner stays fixed.
                //
                // The quad is built in three steps (fit → scale → rotate around the anchor); the
                // fixed point is the pivot, so the translation is the pivot's drift expressed in
                // the clip's own frame. With rotation R and scales `q`, the corner offset from
                // the anchor is `R·(q·d)` where `d` is the corner's source-space offset; keeping
                // `pivot` fixed therefore needs `Δposition = (pivot − new_pivot) / canvas`.
                let next = super::overlay::scale_transform(&base, factor);
                let new_quad = self.quad_for(&next, canvas, source);
                let new_pivot = opposite_corner(handle, &new_quad);
                let mut next = next;
                next.position.x =
                    (next.position.x + (pivot.x - new_pivot.x) / canvas.0 as f64).clamp(-2.0, 2.0);
                next.position.y =
                    (next.position.y + (pivot.y - new_pivot.y) / canvas.1 as f64).clamp(-2.0, 2.0);
                self.working = next;
            }
            Gesture::Rotate {
                start_angle,
                base,
                centre,
            } => {
                let p = viewport.screen_to_project(pointer);
                let angle = (p.y as f64 - centre.y).atan2(p.x as f64 - centre.x);
                let degrees = (angle - start_angle).to_degrees();
                let mut next = base;
                next.rotation_deg = (base.rotation_deg + degrees).rem_euclid(360.0);
                self.working = next;
            }
        }
    }

    /// Finish the gesture: returns the final transform to commit (or `None` when nothing moved).
    pub fn finish(&mut self) -> Option<Transform> {
        let gesture = self.gesture.take()?;
        self.guides.clear();
        let changed = match gesture {
            Gesture::Move { base, .. }
            | Gesture::Scale { base, .. }
            | Gesture::Rotate { base, .. } => self.working != base,
        };
        changed.then_some(self.working)
    }

    /// Abandon the gesture; the document was never touched.
    pub fn cancel(&mut self) {
        self.gesture = None;
        self.guides.clear();
        self.working = self.base;
    }

    /// The source box used by the shared quad function.
    pub fn source_box(&self, canvas: (u32, u32)) -> Option<(f64, f64)> {
        if self.is_title {
            // A title's box is its rasterised glyph image; without a size there is nothing to
            // draw a box around yet.
            return self.source.map(|(w, h)| (w as f64, h as f64));
        }
        geometry::source_box(
            Some(arc_core::model::AssetKind::Video),
            self.source,
            canvas.0 as f64,
            canvas.1 as f64,
        )
    }

    /// The transform actually drawn on screen: a title composes its style placement with the
    /// clip's offset transform; media clips use the clip transform directly.
    fn effective(&self, transform: &Transform) -> Transform {
        if self.is_title {
            geometry::compose_title(&self.placement, transform)
        } else {
            *transform
        }
    }

    fn quad_for(&self, transform: &Transform, canvas: (u32, u32), source: (f64, f64)) -> Quad {
        geometry::quad_corners(
            &self.effective(transform),
            source.0,
            source.1,
            canvas.0 as f64,
            canvas.1 as f64,
        )
    }

    fn preview_quad(&self, transform: &Transform, canvas: (u32, u32)) -> Quad {
        let source = self
            .source_box(canvas)
            .unwrap_or((canvas.0 as f64, canvas.1 as f64));
        self.quad_for(transform, canvas, source)
    }

    /// The quad the overlay should draw for the current state.
    pub fn active_quad(&self, canvas: (u32, u32)) -> Option<Quad> {
        self.source_box(canvas)
            .map(|source| self.quad_for(&self.working, canvas, source))
    }
}

/// Snap targets in project pixels: the canvas centre and edges, plus other clips' centres/edges.
#[derive(Debug, Clone, Default)]
pub struct SnapTargets {
    /// Canvas centre.
    pub x: f64,
    pub y: f64,
    /// Canvas width/height, for edge snapping.
    pub w: f64,
    pub h: f64,
    /// Other clips' centre x/y and left/right/top/bottom edges, in project pixels.
    pub others_x: Vec<f64>,
    pub others_y: Vec<f64>,
}

impl SnapTargets {
    pub fn for_canvas(canvas: (u32, u32)) -> SnapTargets {
        SnapTargets {
            x: canvas.0 as f64 / 2.0,
            y: canvas.1 as f64 / 2.0,
            w: canvas.0 as f64,
            h: canvas.1 as f64,
            ..Default::default()
        }
    }
}

/// Find a horizontal and a vertical snap adjustment (in normalized frame units) for a moving quad.
/// Returns `(dx, dy)` adjustments where `Some` means the quad is now aligned.
fn snap_move(
    quad: &Quad,
    viewport: &Viewport,
    targets: &SnapTargets,
) -> (Option<f64>, Option<f64>) {
    let (min, max) = quad.bounds();
    let centre = quad.center();
    let scale = viewport.scale() as f64;
    // Candidate quad x positions and the target they would align to.
    let xs = [min.x, centre.x, max.x];
    let ys = [min.y, centre.y, max.y];
    let x_candidates: Vec<f64> = std::iter::once(targets.x)
        .chain([0.0, targets.w])
        .chain(targets.others_x.iter().copied())
        .collect();
    let y_candidates: Vec<f64> = std::iter::once(targets.y)
        .chain([0.0, targets.h])
        .chain(targets.others_y.iter().copied())
        .collect();
    let threshold = (SNAP_PX as f64) / scale.max(f64::MIN_POSITIVE);
    let mut best_x: Option<(f64, f64)> = None;
    for target in x_candidates {
        for edge in xs {
            let d = (target - edge).abs();
            if d <= threshold && best_x.is_none_or(|(bd, _)| d < bd) {
                best_x = Some((d, target - edge));
            }
        }
    }
    let mut best_y: Option<(f64, f64)> = None;
    for target in y_candidates {
        for edge in ys {
            let d = (target - edge).abs();
            if d <= threshold && best_y.is_none_or(|(bd, _)| d < bd) {
                best_y = Some((d, target - edge));
            }
        }
    }
    // Normalize by the canvas size: the caller adds it to `position`, which is a fraction.
    (
        best_x.map(|(_, d)| d / targets.w.max(1.0)),
        best_y.map(|(_, d)| d / targets.h.max(1.0)),
    )
}

/// The quad corner opposite `handle` (the fixed point of a scale drag).
fn opposite_corner(handle: Handle, quad: &Quad) -> Point {
    let c = &quad.corners;
    match handle {
        Handle::TopLeft => c[2],
        Handle::TopRight => c[3],
        Handle::BottomRight => c[0],
        Handle::BottomLeft => c[1],
        Handle::Top => Point {
            x: (c[3].x + c[2].x) / 2.0,
            y: (c[3].y + c[2].y) / 2.0,
        },
        Handle::Bottom => Point {
            x: (c[0].x + c[1].x) / 2.0,
            y: (c[0].y + c[1].y) / 2.0,
        },
        Handle::Left => Point {
            x: (c[1].x + c[2].x) / 2.0,
            y: (c[1].y + c[2].y) / 2.0,
        },
        Handle::Right => Point {
            x: (c[0].x + c[3].x) / 2.0,
            y: (c[0].y + c[3].y) / 2.0,
        },
        Handle::Body | Handle::Rotate => quad.center(),
    }
}

/// The quad corner the handle drags.
fn dragged_corner(handle: Handle, quad: &Quad) -> Point {
    let c = &quad.corners;
    match handle {
        Handle::TopLeft => c[0],
        Handle::TopRight => c[1],
        Handle::BottomRight => c[2],
        Handle::BottomLeft => c[3],
        Handle::Top => Point {
            x: (c[0].x + c[1].x) / 2.0,
            y: (c[0].y + c[1].y) / 2.0,
        },
        Handle::Bottom => Point {
            x: (c[3].x + c[2].x) / 2.0,
            y: (c[3].y + c[2].y) / 2.0,
        },
        Handle::Left => Point {
            x: (c[0].x + c[3].x) / 2.0,
            y: (c[0].y + c[3].y) / 2.0,
        },
        Handle::Right => Point {
            x: (c[1].x + c[2].x) / 2.0,
            y: (c[1].y + c[2].y) / 2.0,
        },
        Handle::Body | Handle::Rotate => quad.center(),
    }
}

/// Cursor icon for a handle.
pub fn cursor_for(handle: Handle) -> egui::CursorIcon {
    match handle {
        Handle::TopLeft | Handle::BottomRight => egui::CursorIcon::ResizeNwSe,
        Handle::TopRight | Handle::BottomLeft => egui::CursorIcon::ResizeNeSw,
        Handle::Top | Handle::Bottom => egui::CursorIcon::ResizeVertical,
        Handle::Left | Handle::Right => egui::CursorIcon::ResizeHorizontal,
        Handle::Body => egui::CursorIcon::Move,
        Handle::Rotate => egui::CursorIcon::Grab,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Rect, Vec2};

    fn viewport() -> Viewport {
        Viewport::new(
            Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 450.0)),
            Vec2::new(1600.0, 900.0),
        )
    }

    fn edit() -> CanvasEdit {
        CanvasEdit {
            clip: Some(arc_core::ids::ClipId::generate()),
            base: Transform::default(),
            working: Transform::default(),
            source: Some((1600, 900)),
            placement: Transform::default(),
            is_title: false,
            gesture: None,
            guides: Vec::new(),
        }
    }

    fn quad(edit: &CanvasEdit, canvas: (u32, u32)) -> Quad {
        edit.active_quad(canvas).expect("quad")
    }

    #[test]
    fn a_move_drag_maps_screen_points_to_a_normalized_position() {
        let v = viewport();
        let canvas = (1600, 900);
        let mut e = edit();
        let q = quad(&e, canvas);
        assert!(e.begin(Handle::Body, v.rect.center(), &v, canvas, &q));
        // 80 screen points at 0.5 pt/px is 160 project px: 0.1 of the canvas width.
        e.update(
            v.rect.center() + Vec2::new(80.0, 45.0),
            &v,
            canvas,
            false,
            &SnapTargets::for_canvas(canvas),
        );
        let t = e.finish().expect("changed");
        assert!((t.position.x - 0.1).abs() < 1e-6, "{:?}", t.position);
        assert!((t.position.y - 0.1).abs() < 1e-6, "{:?}", t.position);
    }

    #[test]
    fn a_move_without_motion_commits_nothing() {
        let v = viewport();
        let canvas = (1600, 900);
        let mut e = edit();
        let q = quad(&e, canvas);
        assert!(e.begin(Handle::Body, v.rect.center(), &v, canvas, &q));
        assert!(e.finish().is_none());
        assert_eq!(e.working, Transform::default());
    }

    #[test]
    fn cancelling_restores_the_document_transform() {
        let v = viewport();
        let canvas = (1600, 900);
        let mut e = edit();
        let q = quad(&e, canvas);
        e.begin(Handle::Body, v.rect.center(), &v, canvas, &q);
        e.update(
            v.rect.center() + Vec2::new(120.0, 0.0),
            &v,
            canvas,
            false,
            &SnapTargets::for_canvas(canvas),
        );
        assert!(e.working.position.x > 0.0);
        e.cancel();
        assert_eq!(e.working, e.base);
        assert!(e.gesture.is_none());
    }

    #[test]
    fn corner_scaling_keeps_the_opposite_corner_fixed() {
        let v = viewport();
        let canvas = (1600, 900);
        let mut e = edit();
        e.working.scale = arc_core::model::Vec2 { x: 0.5, y: 0.5 };
        e.base = e.working;
        let q = quad(&e, canvas);
        let pivot = q.corners[2];
        let handle_screen =
            v.project_to_screen(Pos2::new(q.corners[0].x as f32, q.corners[0].y as f32));
        e.begin(Handle::TopLeft, handle_screen, &v, canvas, &q);
        // Drag the top-left corner away from the centre by 100 screen points.
        e.update(
            handle_screen - Vec2::new(100.0, 56.0),
            &v,
            canvas,
            false,
            &SnapTargets::for_canvas(canvas),
        );
        let after = e.active_quad(canvas).expect("quad");
        assert!(
            (after.corners[2].x - pivot.x).abs() < 2.0
                && (after.corners[2].y - pivot.y).abs() < 2.0,
            "pivot moved: {:?} → {:?}",
            pivot,
            after.corners[2]
        );
        assert!(e.working.scale.x > 0.5);
    }

    #[test]
    fn rotation_tracks_the_pointer_angle() {
        let v = viewport();
        let canvas = (1600, 900);
        let mut e = edit();
        e.working.scale = arc_core::model::Vec2 { x: 0.4, y: 0.4 };
        e.base = e.working;
        let q = quad(&e, canvas);
        let centre = v.project_to_screen(Pos2::new(q.center().x as f32, q.center().y as f32));
        e.begin(
            Handle::Rotate,
            centre + Vec2::new(0.0, -60.0),
            &v,
            canvas,
            &q,
        );
        // From straight up to straight right is a quarter turn clockwise.
        e.update(
            centre + Vec2::new(60.0, 0.0),
            &v,
            canvas,
            false,
            &SnapTargets::for_canvas(canvas),
        );
        let t = e.finish().expect("rotated");
        assert!(
            (t.rotation_deg - 90.0).abs() < 2.0,
            "rotation {}",
            t.rotation_deg
        );
    }

    #[test]
    fn move_snaps_the_centre_to_the_canvas_centre() {
        let v = viewport();
        let canvas = (1600, 900);
        let mut e = edit();
        // Start with the clip nudged 4 project px off centre; a 4 px snap must pull it back.
        e.base.position.x = 4.0 / 1600.0;
        e.working = e.base;
        let q = quad(&e, canvas);
        assert!(e.begin(Handle::Body, v.rect.center(), &v, canvas, &q));
        e.update(
            v.rect.center(),
            &v,
            canvas,
            true,
            &SnapTargets::for_canvas(canvas),
        );
        assert!(!e.guides.is_empty(), "a guide is shown while snapping");
        let t = e.finish().expect("snapped");
        assert!(
            t.position.x.abs() < 1e-6,
            "snapped to centre: {:?}",
            t.position
        );
        assert!(
            e.guides.is_empty(),
            "guides disappear when the gesture ends"
        );
    }

    #[test]
    fn a_title_edits_on_its_placed_glyph_box() {
        let v = viewport();
        let canvas = (1600, 900);
        let mut e = edit();
        e.is_title = true;
        // A 300×60 glyph image, placed in the lower third by its style.
        e.source = Some((300, 60));
        e.placement =
            arc_render::geometry::title_transform("lower_third", (300, 60), 1600.0, 900.0);
        e.base = Transform::default();
        e.working = Transform::default();
        let q = arc_render::geometry::compose_title(&e.placement, &e.working);
        let quad = arc_render::geometry::quad_corners(&q, 300.0, 60.0, 1600.0, 900.0);
        assert!(e.begin(Handle::Body, v.rect.center(), &v, canvas, &quad));
        // Without a rasterised size there is nothing to draw a box around.
        let mut none = e.clone();
        none.source = None;
        assert!(none.active_quad(canvas).is_none());
    }

    #[test]
    fn a_media_clip_without_a_known_size_cannot_be_edited_yet() {
        let v = viewport();
        let canvas = (1600, 900);
        let mut e = edit();
        e.source = None;
        let q = arc_render::geometry::quad_corners(&Transform::default(), 1.0, 1.0, 1600.0, 900.0);
        assert!(!e.begin(Handle::Body, v.rect.center(), &v, canvas, &q));
    }
}
