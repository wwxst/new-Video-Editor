//! Editing overlay drawn above the composed frame: selection box, handles, alignment guides and
//! safe areas.
//!
//! This layer is presentation only. It reads a clip's quad from `arc_render::geometry` — the same
//! function the compositor renders with — maps it through the viewport, and paints. It never
//! touches the document, and it is never part of an export: the exporter calls the compositor
//! directly, with no overlay code in the path.

use super::viewport::{Viewport, safe_areas};
use arc_core::model::Transform;
use arc_render::geometry::{Point, Quad};
use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Stroke, Vec2};

/// Selection colour: the accent, matching the timeline's selection border.
pub const SELECTION: Color32 = Color32::from_rgb(0x4c, 0x8d, 0xff);
/// Guide colour: a light blue that reads over bright footage.
pub const GUIDE: Color32 = Color32::from_rgb(0x6a, 0xa0, 0xff);
/// Safe-area colour: a quiet white.
pub const SAFE: Color32 = Color32::from_rgba_premultiplied(0x9a, 0x9a, 0x9a, 40);
/// Handle fill.
pub const HANDLE_FILL: Color32 = Color32::from_rgb(0xf2, 0xf4, 0xf6);

/// Which handle a pointer is over (or dragging).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
    /// Inside the quad: move.
    Body,
    /// Above the top edge, outside the corner handles: rotate.
    Rotate,
}

impl Handle {
    /// Screen-space handle positions from the quad's four corners (in order TL, TR, BR, BL).
    pub fn positions(corners: [Pos2; 4]) -> [Pos2; 8] {
        let [tl, tr, br, bl] = corners;
        let mid = |a: Pos2, b: Pos2| Pos2::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
        [
            tl,
            mid(tl, tr),
            tr,
            mid(tr, br),
            br,
            mid(br, bl),
            bl,
            mid(bl, tl),
        ]
    }
}

/// Screen-space geometry of a selected clip, produced from the shared compositor quad.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SelectionGeometry {
    /// The four corners in screen points, in source order TL, TR, BR, BL.
    pub corners: [Pos2; 4],
    /// The quad centre in screen points (the rotation pivot, at the anchor).
    pub centre: Pos2,
    /// Radius of the rotation handle above the top edge, in points.
    pub rotate_radius: f32,
}

impl SelectionGeometry {
    /// Build the screen geometry from the shared quad and the viewport.
    pub fn new(quad: &Quad, anchor: Point, viewport: &Viewport) -> SelectionGeometry {
        let to_screen = |p: Point| viewport.project_to_screen(Pos2::new(p.x as f32, p.y as f32));
        let corners = quad.corners.map(to_screen);
        let centre = viewport.project_to_screen(Pos2::new(anchor.x as f32, anchor.y as f32));
        SelectionGeometry {
            corners,
            centre,
            rotate_radius: 22.0,
        }
    }

    /// Handle hit test: returns the handle under `p`, or `None` when outside.
    ///
    /// Corners win over edges, edges over the body. The rotation zone is above the top edge, at
    /// the midpoint, so it never overlaps a corner handle.
    pub fn hit(&self, p: Pos2) -> Option<Handle> {
        const CORNER: f32 = 9.0;
        const EDGE: f32 = 7.0;
        let positions = Handle::positions(self.corners);
        let names = [
            Handle::TopLeft,
            Handle::Top,
            Handle::TopRight,
            Handle::Right,
            Handle::BottomRight,
            Handle::Bottom,
            Handle::BottomLeft,
            Handle::Left,
        ];
        // Corners first.
        for (i, name) in [
            (0, Handle::TopLeft),
            (2, Handle::TopRight),
            (4, Handle::BottomRight),
            (6, Handle::BottomLeft),
        ] {
            if positions[i].distance(p) <= CORNER {
                return Some(name);
            }
        }
        // Then edge midpoints.
        for (i, name) in [
            (1, Handle::Top),
            (3, Handle::Right),
            (5, Handle::Bottom),
            (7, Handle::Left),
        ] {
            if positions[i].distance(p) <= EDGE {
                return Some(name);
            }
        }
        // Rotation: a short band above the top edge midpoint.
        let top = positions[1];
        let band = Rect::from_center_size(
            top - Vec2::new(0.0, self.rotate_radius),
            Vec2::new(28.0, 24.0),
        );
        if band.contains(p) {
            return Some(Handle::Rotate);
        }
        if self.contains(p) {
            return Some(Handle::Body);
        }
        let _ = names;
        None
    }

    /// Point-in-quad using a consistent winding test.
    pub fn contains(&self, p: Pos2) -> bool {
        let c = self.corners;
        let mut sign = 0.0f32;
        for i in 0..4 {
            let a = c[i];
            let b = c[(i + 1) % 4];
            let cross = (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
            if cross.abs() < 1e-6 {
                continue;
            }
            if sign == 0.0 {
                sign = cross.signum();
            } else if cross.signum() != sign {
                return false;
            }
        }
        true
    }
}

/// What to paint for the current selection and gesture.
pub struct Overlay<'a> {
    pub geometry: Option<&'a SelectionGeometry>,
    /// True while the user is editing: guides and handles get emphasis.
    pub active: bool,
    /// Vertical/horizontal alignment guides in screen points, if a snap is active.
    pub guides: &'a [Guide],
    /// Show the centre crosshair (while moving/rotating).
    pub show_centre: bool,
    /// Show safe areas (the preview setting).
    pub safe_areas: bool,
}

/// One alignment guide: a vertical line at `x` or a horizontal line at `y`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Guide {
    Vertical(f32),
    Horizontal(f32),
}

/// Paint the overlay into `canvas` (the on-screen canvas rect).
pub fn paint(painter: &Painter, canvas: Rect, _viewport: &Viewport, overlay: &Overlay<'_>) {
    // Clip to the canvas: an overlay must never spill into the player chrome.
    let painter = painter.with_clip_rect(canvas);
    if overlay.safe_areas {
        let [action, title] = safe_areas(canvas);
        let stroke = Stroke::new(1.0, SAFE);
        for r in [action, title] {
            painter.rect_stroke(r, CornerRadius::ZERO, stroke, egui::StrokeKind::Inside);
        }
    }
    for guide in overlay.guides {
        let (a, b) = match *guide {
            Guide::Vertical(x) => (Pos2::new(x, canvas.top()), Pos2::new(x, canvas.bottom())),
            Guide::Horizontal(y) => (Pos2::new(canvas.left(), y), Pos2::new(canvas.right(), y)),
        };
        painter.line_segment([a, b], Stroke::new(1.0, GUIDE));
    }
    let Some(geometry) = overlay.geometry else {
        return;
    };
    let c = geometry.corners;
    // The box follows the clip's actual quad, including rotation.
    for i in 0..4 {
        painter.line_segment(
            [c[i], c[(i + 1) % 4]],
            Stroke::new(if overlay.active { 1.75 } else { 1.25 }, SELECTION),
        );
    }
    if overlay.show_centre {
        let centre = geometry.centre;
        let s = 5.0;
        painter.line_segment(
            [centre - Vec2::new(s, 0.0), centre + Vec2::new(s, 0.0)],
            Stroke::new(1.0, SELECTION),
        );
        painter.line_segment(
            [centre - Vec2::new(0.0, s), centre + Vec2::new(0.0, s)],
            Stroke::new(1.0, SELECTION),
        );
    }
    // Handles: squares on corners and edges, a circular rotation handle above the top edge.
    let positions = Handle::positions(c);
    for (i, p) in positions.iter().enumerate() {
        let radius = if i % 2 == 0 { 4.0 } else { 3.5 };
        painter.rect_filled(
            Rect::from_center_size(*p, Vec2::splat(radius * 2.0)),
            CornerRadius::same(1),
            HANDLE_FILL,
        );
        painter.rect_stroke(
            Rect::from_center_size(*p, Vec2::splat(radius * 2.0)),
            CornerRadius::same(1),
            Stroke::new(1.0, SELECTION),
            egui::StrokeKind::Inside,
        );
    }
    let top = positions[1];
    let rotate = top - Vec2::new(0.0, geometry.rotate_radius);
    painter.line_segment([top, rotate], Stroke::new(1.0, SELECTION));
    painter.circle_filled(rotate, 4.5, HANDLE_FILL);
    painter.circle_stroke(rotate, 4.5, Stroke::new(1.0, SELECTION));
}

/// Scale a transform by a factor around its anchor. Both axes share one factor unless a modifier
/// asks for non-uniform scaling.
pub fn scale_transform(transform: &Transform, factor: (f64, f64)) -> Transform {
    let mut t = *transform;
    t.scale.x = (t.scale.x * factor.0).clamp(0.01, 20.0);
    t.scale.y = (t.scale.y * factor.1).clamp(0.01, 20.0);
    t
}

#[cfg(test)]
mod tests {
    use super::super::viewport::ZoomMode;
    use super::*;
    use egui::Rect;

    fn viewport() -> Viewport {
        Viewport::new(
            Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 450.0)),
            Vec2::new(1600.0, 900.0),
        )
    }

    fn geometry(viewport: &Viewport, transform: &Transform) -> SelectionGeometry {
        let quad = arc_render::geometry::quad_corners(transform, 1600.0, 900.0, 1600.0, 900.0);
        let anchor = Point {
            x: 800.0 + transform.position.x * 1600.0,
            y: 450.0 + transform.position.y * 900.0,
        };
        SelectionGeometry::new(&quad, anchor, viewport)
    }

    #[test]
    fn a_full_frame_clip_has_a_box_around_the_canvas() {
        let v = viewport();
        let g = geometry(&v, &Transform::default());
        let canvas = v.canvas_rect();
        for corner in g.corners {
            assert!(
                canvas.expand(0.5).contains(corner),
                "{corner:?} vs {canvas:?}"
            );
        }
    }

    #[test]
    fn corners_and_edges_hit_their_handles() {
        let v = viewport();
        let g = geometry(&v, &Transform::default());
        assert_eq!(g.hit(g.corners[0]), Some(Handle::TopLeft));
        assert_eq!(g.hit(g.corners[2]), Some(Handle::BottomRight));
        let top = Handle::positions(g.corners)[1];
        assert_eq!(g.hit(top), Some(Handle::Top));
        assert_eq!(g.hit(g.centre), Some(Handle::Body));
    }

    #[test]
    fn the_rotation_zone_sits_above_the_top_edge() {
        let v = viewport();
        let g = geometry(&v, &Transform::default());
        let top = Handle::positions(g.corners)[1];
        let rotate = top - Vec2::new(0.0, g.rotate_radius);
        assert_eq!(g.hit(rotate), Some(Handle::Rotate));
    }

    #[test]
    fn a_point_outside_the_quad_is_not_a_hit() {
        let v = viewport();
        let t = Transform {
            scale: arc_core::model::Vec2 { x: 0.25, y: 0.25 },
            ..Transform::default()
        };
        let g = geometry(&v, &t);
        assert_eq!(g.hit(g.centre), Some(Handle::Body));
        assert_eq!(g.hit(Pos2::new(5.0, 5.0)), None);
    }

    #[test]
    fn a_rotated_box_still_hits_its_corners() {
        let v = viewport();
        let t = Transform {
            rotation_deg: 30.0,
            scale: arc_core::model::Vec2 { x: 0.5, y: 0.5 },
            ..Transform::default()
        };
        let g = geometry(&v, &t);
        assert_eq!(g.hit(g.corners[0]), Some(Handle::TopLeft));
        assert_eq!(g.hit(g.corners[2]), Some(Handle::BottomRight));
        assert_eq!(g.hit(g.centre), Some(Handle::Body));
    }

    #[test]
    fn scale_helper_clamps_and_leaves_the_source_alone() {
        let t = Transform::default();
        let scaled = scale_transform(&t, (2.0, 2.0));
        assert!((scaled.scale.x - 2.0).abs() < 1e-9);
        assert_eq!(t.scale.x, 1.0, "the source transform is untouched");
    }

    #[test]
    fn zooming_the_viewport_does_not_change_the_transform() {
        let mut v = viewport();
        let t = Transform::default();
        let before = geometry(&v, &t);
        v.zoom_at(v.rect.center(), 3.0);
        assert_eq!(v.mode, ZoomMode::Manual);
        let after = geometry(&v, &t);
        // The box is drawn from the same transform; only its screen size changed.
        let width = |g: &SelectionGeometry| g.corners[1].x - g.corners[0].x;
        assert!(width(&after) > width(&before) * 2.5);
        assert_eq!(t, Transform::default());
    }
}
