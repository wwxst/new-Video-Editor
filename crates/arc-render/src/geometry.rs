//! Pure geometry shared by the compositor and the editor's canvas overlay.
//!
//! The compositor draws a source image through [`Transform`]; the editor draws the selection box,
//! handles and alignment guides around the same quad. If the editor re-derived the mapping on its
//! own, the two could drift apart (a handle that is a pixel off, a box that ignores rotation).
//! Both therefore call [`quad_corners`]: one formula, one truth. No GPU, no UI types here.

use arc_core::model::Transform;

/// A point in output-frame pixels, origin at the top-left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// The four corners of a transformed source quad, in output-frame pixels:
/// `[top-left, top-right, bottom-right, bottom-left]`, in the source image's own orientation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quad {
    pub corners: [Point; 4],
}

impl Quad {
    /// Axis-aligned bounds of the rotated quad.
    pub fn bounds(&self) -> (Point, Point) {
        let mut min = self.corners[0];
        let mut max = self.corners[0];
        for p in &self.corners[1..] {
            min.x = min.x.min(p.x);
            min.y = min.y.min(p.y);
            max.x = max.x.max(p.x);
            max.y = max.y.max(p.y);
        }
        (min, max)
    }

    pub fn center(&self) -> Point {
        let sum = self
            .corners
            .iter()
            .fold(Point { x: 0.0, y: 0.0 }, |a, p| Point {
                x: a.x + p.x,
                y: a.y + p.y,
            });
        Point {
            x: sum.x / 4.0,
            y: sum.y / 4.0,
        }
    }

    /// Edge midpoints `[top, right, bottom, left]`, for the eight resize handles.
    pub fn edge_midpoints(&self) -> [Point; 4] {
        let c = &self.corners;
        let mid = |a: Point, b: Point| Point {
            x: (a.x + b.x) * 0.5,
            y: (a.y + b.y) * 0.5,
        };
        [
            mid(c[0], c[1]),
            mid(c[1], c[2]),
            mid(c[2], c[3]),
            mid(c[3], c[0]),
        ]
    }

    /// True when `p` (same space) is inside the quad, using a consistent winding test.
    pub fn contains(&self, p: Point) -> bool {
        let c = &self.corners;
        let mut sign = 0.0f64;
        for i in 0..4 {
            let a = c[i];
            let b = c[(i + 1) % 4];
            let cross = (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
            if cross.abs() < 1e-9 {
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

/// Fit a `sw×sh` source into a `w×h` output, the way the compositor does before applying the
/// clip transform: scale by `min(w/sw, h/sh)` on both axes (letterbox, never stretch).
pub fn fit_scale(sw: f64, sh: f64, w: f64, h: f64) -> f64 {
    if sw <= 0.0 || sh <= 0.0 || w <= 0.0 || h <= 0.0 {
        return 0.0;
    }
    (w / sw).min(h / sh)
}

/// The source box a clip occupies in the output frame, before scale/rotation.
///
/// A still or a video has a real source size. A title has no media, so the renderer gives it a
/// full-frame canvas (its text is drawn inside that box). `None` means the source size is unknown
/// yet — the decoder has not reported it — and the editor must not draw a transform box from a
/// guessed size.
pub fn source_box(
    asset_kind: Option<arc_core::model::AssetKind>,
    source_size: Option<(u32, u32)>,
    w: f64,
    h: f64,
) -> Option<(f64, f64)> {
    use arc_core::model::AssetKind;
    match (asset_kind, source_size) {
        (Some(AssetKind::Image | AssetKind::Video), Some((sw, sh))) if sw > 0 && sh > 0 => {
            Some((sw as f64, sh as f64))
        }
        (None, _) => Some((w, h)),
        _ => None,
    }
}

/// The quad a clip covers in the output frame, given its source box.
pub fn clip_quad(t: &Transform, source_box: (f64, f64), w: f64, h: f64) -> Quad {
    quad_corners(t, source_box.0, source_box.1, w, h)
}

/// Title text height as a fraction of the canvas height. Shared by the preview, the exporter and
/// the editor so the selection box and the rendered glyphs are the same size.
pub const TITLE_HEIGHT_FRACTION: f64 = 0.055;

/// Pixel height of a title's glyph raster for a canvas of height `h`.
pub fn title_px(h: f64) -> f64 {
    (h * TITLE_HEIGHT_FRACTION).round().max(8.0)
}

/// Placement of a title's glyph image in the frame.
///
/// The rasteriser sizes the image in output pixels already, so a title must be drawn at its
/// natural size — not fitted to fill the frame like a video source. This returns the base
/// transform that does that, with the vertical position taken from the title style:
/// `lower_third` sits below centre, `title` above centre, anything else is centred.
pub fn title_transform(style: &str, image: (u32, u32), w: f64, h: f64) -> Transform {
    let (sw, sh) = (image.0 as f64, image.1 as f64);
    let fit = fit_scale(sw, sh, w, h);
    let y = match style {
        "lower_third" => 0.30,
        "title" | "headline" => -0.22,
        _ => 0.0,
    };
    if fit <= 0.0 || sw <= 0.0 || sh <= 0.0 {
        return Transform {
            position: arc_core::model::Vec2 { x: 0.0, y },
            ..Transform::default()
        };
    }
    // Natural size, but never wider than 90 % of the frame.
    let desired_w = sw.min(w * 0.9);
    let factor = desired_w / sw / fit;
    Transform {
        position: arc_core::model::Vec2 { x: 0.0, y },
        scale: arc_core::model::Vec2 {
            x: factor,
            y: factor,
        },
        rotation_deg: 0.0,
        anchor: arc_core::model::Vec2 { x: 0.5, y: 0.5 },
        opacity: 1.0,
    }
}

/// The clip transform applied on top of a title's base placement.
///
/// A title's screen placement is derived from its style, so the stored clip transform is an
/// *offset*: moving the clip nudges the placed title, scaling multiplies the placed size, and
/// rotation turns the placed glyphs. For media clips the base is the identity and this is simply
/// the clip transform.
pub fn compose_title(base: &Transform, clip: &Transform) -> Transform {
    Transform {
        position: arc_core::model::Vec2 {
            x: base.position.x + clip.position.x,
            y: base.position.y + clip.position.y,
        },
        scale: arc_core::model::Vec2 {
            x: base.scale.x * clip.scale.x,
            y: base.scale.y * clip.scale.y,
        },
        rotation_deg: base.rotation_deg + clip.rotation_deg,
        anchor: base.anchor,
        opacity: base.opacity * clip.opacity,
    }
}

/// Convert a screen-space drag into the normalized `position` delta the document stores.
///
/// `view_scale` is screen points per output pixel and `(w, h)` the output size, so a full-frame
/// drag yields ±1 on that axis. Used by the canvas move gesture.
pub fn position_delta(screen_delta: (f64, f64), view_scale: f64, w: f64, h: f64) -> (f64, f64) {
    if view_scale <= 0.0 || w <= 0.0 || h <= 0.0 {
        return (0.0, 0.0);
    }
    (
        screen_delta.0 / view_scale / w,
        screen_delta.1 / view_scale / h,
    )
}

/// The compositor's quad: source `sw×sh` fitted into `w×h`, then the clip transform.
///
/// This is the single formula behind both rendering and the editor overlay. `position` is a
/// fraction of the output size from the centre, `scale` multiplies the fitted size, `anchor` is
/// the point of the source pinned at `position` (0.5,0.5 = centre), and `rotation_deg` turns the
/// quad clockwise around that anchor.
pub fn quad_corners(t: &Transform, sw: f64, sh: f64, w: f64, h: f64) -> Quad {
    let fit = fit_scale(sw, sh, w, h);
    let (qw, qh) = (sw * fit * t.scale.x, sh * fit * t.scale.y);
    let (cx, cy) = (w / 2.0 + t.position.x * w, h / 2.0 + t.position.y * h);
    let (s, c) = t.rotation_deg.to_radians().sin_cos();
    let point = |u: f64, v: f64| {
        let (lx, ly) = ((u - t.anchor.x) * qw, (v - t.anchor.y) * qh);
        Point {
            x: cx + c * lx - s * ly,
            y: cy + s * lx + c * ly,
        }
    };
    Quad {
        corners: [
            point(0.0, 0.0),
            point(1.0, 0.0),
            point(1.0, 1.0),
            point(0.0, 1.0),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arc_core::model::Vec2;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn default_transform_fits_the_source_into_the_frame() {
        // 16:9 source into a 16:9 frame fills it exactly.
        let q = quad_corners(&Transform::default(), 1920.0, 1080.0, 1920.0, 1080.0);
        assert!(close(q.corners[0].x, 0.0) && close(q.corners[0].y, 0.0));
        assert!(close(q.corners[2].x, 1920.0) && close(q.corners[2].y, 1080.0));
    }

    #[test]
    fn portrait_source_is_letterboxed_not_stretched() {
        // 9:16 source in a 16:9 frame: fitted to the height, centred, with bars at the sides.
        let q = quad_corners(&Transform::default(), 1080.0, 1920.0, 1920.0, 1080.0);
        let (min, max) = q.bounds();
        assert!(
            close(min.y, 0.0) && close(max.y, 1080.0),
            "fills the height"
        );
        assert!(close(max.x - min.x, 607.5), "width keeps the source ratio");
        assert!(close((min.x + max.x) / 2.0, 960.0), "centred horizontally");
    }

    #[test]
    fn position_scale_anchor_and_rotation_compose() {
        let t = Transform {
            position: Vec2 { x: 0.25, y: -0.1 },
            scale: Vec2 { x: 0.5, y: 0.5 },
            rotation_deg: 90.0,
            anchor: Vec2 { x: 0.5, y: 0.5 },
            opacity: 1.0,
        };
        let q = quad_corners(&t, 100.0, 100.0, 1000.0, 1000.0);
        // 100×100 source fitted into 1000×1000 → 1000 px, halved → 500 px, rotated 90°.
        let (min, max) = q.bounds();
        assert!(close(max.x - min.x, 500.0) && close(max.y - min.y, 500.0));
        // Centre at (500 + 0.25·1000, 500 − 0.1·1000).
        let c = q.center();
        assert!(close(c.x, 750.0) && close(c.y, 400.0));
        // A clockwise 90° turn maps the source's top-left corner to the right of the centre and
        // above it: the local x axis now points down, the local y axis points left.
        assert!(q.corners[0].x > c.x && close(q.corners[0].y, c.y - 250.0));
        assert!(close(q.corners[0].x, c.x + 250.0));
    }

    #[test]
    fn anchor_pins_the_named_source_point_at_position() {
        let t = Transform {
            position: Vec2 { x: 0.0, y: 0.0 },
            scale: Vec2 { x: 1.0, y: 1.0 },
            rotation_deg: 0.0,
            anchor: Vec2 { x: 0.0, y: 0.0 },
            opacity: 1.0,
        };
        let q = quad_corners(&t, 200.0, 200.0, 200.0, 200.0);
        // With anchor 0,0 the source's top-left sits on the frame centre.
        assert!(close(q.corners[0].x, 100.0) && close(q.corners[0].y, 100.0));
    }

    #[test]
    fn contains_respects_rotation() {
        let t = Transform {
            scale: Vec2 { x: 0.5, y: 0.5 },
            rotation_deg: 45.0,
            ..Transform::default()
        };
        let q = quad_corners(&t, 100.0, 100.0, 100.0, 100.0);
        assert!(q.contains(q.center()));
        // A corner of the unrotated box lies outside the rotated diamond.
        assert!(!q.contains(Point { x: 2.0, y: 2.0 }));
    }

    #[test]
    fn source_box_is_known_only_for_media_with_a_size_or_for_titles() {
        use arc_core::model::AssetKind;
        assert_eq!(
            source_box(Some(AssetKind::Video), Some((1920, 1080)), 1920.0, 1080.0),
            Some((1920.0, 1080.0))
        );
        assert_eq!(
            source_box(Some(AssetKind::Video), None, 1920.0, 1080.0),
            None,
            "a decoder that has not reported a size cannot be guessed at"
        );
        assert_eq!(
            source_box(None, None, 1920.0, 1080.0),
            Some((1920.0, 1080.0)),
            "a title's canvas is the frame itself"
        );
    }

    #[test]
    fn a_title_is_drawn_at_its_rasterised_size_in_the_lower_third() {
        // A 300×60 glyph image on a 1920×1080 frame: drawn 300 px wide, 30 % below centre.
        let t = title_transform("lower_third", (300, 60), 1920.0, 1080.0);
        let q = quad_corners(&t, 300.0, 60.0, 1920.0, 1080.0);
        let (min, max) = q.bounds();
        assert!(
            close(max.x - min.x, 300.0),
            "natural width, got {}",
            max.x - min.x
        );
        assert!(close(max.y - min.y, 60.0));
        assert!(close((min.y + max.y) / 2.0, 1080.0 * 0.8), "lower third");
        assert!(close((min.x + max.x) / 2.0, 960.0), "centred");
    }

    #[test]
    fn a_wide_title_is_capped_to_the_frame_width() {
        let t = title_transform("lower_third", (4000, 200), 1920.0, 1080.0);
        let q = quad_corners(&t, 4000.0, 200.0, 1920.0, 1080.0);
        let (min, max) = q.bounds();
        assert!(close(max.x - min.x, 1920.0 * 0.9));
    }

    #[test]
    fn title_styles_pick_a_vertical_band() {
        let lower = title_transform("lower_third", (200, 40), 1920.0, 1080.0);
        let headline = title_transform("title", (200, 40), 1920.0, 1080.0);
        assert!(lower.position.y > 0.0);
        assert!(headline.position.y < 0.0);
    }

    #[test]
    fn a_clip_offset_composes_with_the_title_placement() {
        let base = title_transform("lower_third", (300, 60), 1920.0, 1080.0);
        let clip = Transform {
            position: arc_core::model::Vec2 { x: 0.1, y: -0.05 },
            scale: arc_core::model::Vec2 { x: 2.0, y: 2.0 },
            rotation_deg: 15.0,
            ..Transform::default()
        };
        let composed = compose_title(&base, &clip);
        assert!(close(composed.position.x, base.position.x + 0.1));
        assert!(close(composed.position.y, base.position.y - 0.05));
        assert!(close(composed.scale.x, base.scale.x * 2.0));
        assert!(close(composed.rotation_deg, 15.0));
    }

    #[test]
    fn title_pixel_height_scales_with_the_canvas() {
        assert!(close(
            title_px(1080.0),
            (1080.0 * TITLE_HEIGHT_FRACTION).round()
        ));
        assert!(title_px(1080.0) < title_px(2160.0));
        assert!(
            title_px(1.0) >= 8.0,
            "a tiny canvas still rasterises something"
        );
    }

    #[test]
    fn a_screen_drag_maps_to_the_documents_normalized_position() {
        // Dragging 96 screen points at 0.5 points/pixel is 192 output pixels: 0.1 of a 1920 frame.
        let (dx, dy) = position_delta((96.0, 54.0), 0.5, 1920.0, 1080.0);
        assert!(close(dx, 0.1) && close(dy, 0.1));
        assert_eq!(
            position_delta((10.0, 10.0), 0.0, 1920.0, 1080.0),
            (0.0, 0.0)
        );
    }

    #[test]
    fn degenerate_inputs_do_not_produce_nan() {
        let q = quad_corners(&Transform::default(), 0.0, 100.0, 100.0, 100.0);
        assert!(q.corners.iter().all(|p| p.x.is_finite() && p.y.is_finite()));
    }
}
