//! Arcline audio envelope: parameters, screen controls, hit zones and a local gesture history.
//!
//! The data type is `arc_core::model::ClipAudio`, the same struct consumed by `arc-audio`'s
//! mixer and `arc-cli`'s exporter. This module only maps it to the timeline.

use super::interaction::{ClipGeometry, ClipRef, HitZone};
use arc_core::model::ClipAudio;
use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, Vec2};

pub const DB_MIN: f64 = -60.0;
pub const DB_MAX: f64 = 12.0;
/// Visual full-scale amplitude: +2 dB is the top of the audio region.
const AMP_FULL: f32 = 1.2589;

pub fn db_to_amp(db: f64) -> f32 {
    10f64.powf(db / 20.0) as f32
}

/// Envelope multiplier at clip-local time `t` (seconds).
pub fn fade_gain(t: f64, duration: f64, fade_in: f64, fade_out: f64) -> f32 {
    let mut g = 1.0f32;
    if fade_in > 0.0 && t < fade_in {
        g *= (t / fade_in).clamp(0.0, 1.0) as f32;
    }
    let remaining = duration - t;
    if fade_out > 0.0 && remaining < fade_out {
        g *= (remaining / fade_out).clamp(0.0, 1.0) as f32;
    }
    g
}

pub fn time_secs(t: arc_core::time::Time) -> f64 {
    t.to_f64_lossy()
}

pub fn secs_to_time(secs: f64) -> arc_core::time::Time {
    arc_core::time::Time::new((secs * 1_000_000.0).round() as i64, 1_000_000)
        .unwrap_or(arc_core::time::Time::ZERO)
}

#[derive(Debug, Clone, Copy)]
pub struct AudioControls {
    pub region: Rect,
    pub baseline: f32,
    pub line_y: f32,
    pub fade_in_x: f32,
    pub fade_out_x: f32,
    pub volume_node: Rect,
    pub fade_in_node: Rect,
    pub fade_out_node: Rect,
    pub fade_in: f32,
    pub fade_out: f32,
}

pub fn controls(g: &ClipGeometry, audio: &ClipAudio, duration: f64) -> Option<AudioControls> {
    let region = g.audio.or(g.wave)?;
    if region.width() < 28.0 || region.height() < 12.0 || duration <= 0.0 {
        return None;
    }
    let baseline = region.bottom() - 1.0;
    let amp = db_to_amp(audio.gain_db).clamp(0.0, AMP_FULL);
    let usable = (region.height() - 4.0).max(1.0);
    let line_y = (baseline - amp / AMP_FULL * usable).clamp(region.top() + 3.0, baseline);
    let fade_in = time_secs(audio.fade_in).clamp(0.0, duration);
    let fade_out = time_secs(audio.fade_out).clamp(0.0, duration);
    let width = region.width();
    let fade_in_x = (region.left() + (fade_in / duration) as f32 * width)
        .clamp(region.left() + 8.0, region.right() - 8.0);
    let fade_out_x = (region.right() - (fade_out / duration) as f32 * width)
        .clamp(region.left() + 8.0, region.right() - 8.0);
    let node = |c: Pos2, r: f32| Rect::from_center_size(c, Vec2::splat(r));
    Some(AudioControls {
        region,
        baseline,
        line_y,
        fade_in_x,
        fade_out_x,
        volume_node: node(egui::pos2(region.center().x, line_y), 18.0),
        fade_in_node: node(egui::pos2(fade_in_x, line_y), 10.0),
        fade_out_node: node(egui::pos2(fade_out_x, line_y), 10.0),
        fade_in: fade_in as f32,
        fade_out: fade_out as f32,
    })
}

/// Hit test for the visible audio controls; called only when the pointer is in the audio region.
pub fn hit_test(c: &AudioControls, p: Pos2) -> Option<HitZone> {
    if c.fade_in_node.expand(2.0).contains(p) {
        return Some(HitZone::FadeIn);
    }
    if c.fade_out_node.expand(2.0).contains(p) {
        return Some(HitZone::FadeOut);
    }
    if c.volume_node.expand(2.0).contains(p) {
        return Some(HitZone::Volume);
    }
    if (p.y - c.line_y).abs() <= 4.0 && p.x >= c.fade_in_x - 4.0 && p.x <= c.fade_out_x + 4.0 {
        return Some(HitZone::Volume);
    }
    None
}

/// A short white horizontal line: no arrow, base, shadow or glow. It floats directly on the blue
/// envelope and stays visibly wider than a trim bar, so it remains easy to grab.
fn draw_volume_grip(painter: &Painter, c: &AudioControls, active: bool) {
    let center = c.volume_node.center();
    let half = 8.0;
    let stroke = Stroke::new(
        if active { 2.6 } else { 2.2 },
        if active {
            Color32::WHITE
        } else {
            Color32::from_white_alpha(235)
        },
    );
    let a = egui::pos2(center.x - half, center.y);
    let b = egui::pos2(center.x + half, center.y);
    painter.line_segment([a, b], stroke);
    painter.circle_filled(a, stroke.width * 0.5, stroke.color);
    painter.circle_filled(b, stroke.width * 0.5, stroke.color);
}

/// Split the envelope at the two diamond centres so the white line never runs through a
/// transparent diamond. `gap` is measured along the segment, just larger than the diamond radius.
fn curve_segments(points: [Pos2; 4], gap: f32) -> Vec<[Pos2; 2]> {
    let mut out = Vec::with_capacity(3);
    for i in 0..3 {
        let start_gap = if i == 1 || i == 2 { gap } else { 0.0 };
        let end_gap = if i == 0 || i == 1 { gap } else { 0.0 };
        let (a, b) = (points[i], points[i + 1]);
        let len = (b - a).length();
        if len <= start_gap + end_gap + 0.25 {
            continue;
        }
        let dir = (b - a) / len;
        out.push([a + dir * start_gap, b - dir * end_gap]);
    }
    out
}

pub fn draw(
    painter: &Painter,
    c: &AudioControls,
    audio: &ClipAudio,
    hovered: Option<HitZone>,
    dragging: bool,
) {
    let left = c.region.left();
    let right = c.region.right();
    let y = c.line_y;
    let start_y = if c.fade_in > 0.0 { c.baseline } else { y };
    let end_y = if c.fade_out > 0.0 { c.baseline } else { y };

    // Fade regions: light fill under the two ramps, never clipping the waveform.
    let fill = Color32::from_white_alpha(12);
    if c.fade_in > 0.0 {
        painter.add(Shape::convex_polygon(
            vec![
                egui::pos2(left, c.baseline),
                egui::pos2(c.fade_in_x, y),
                egui::pos2(c.fade_in_x, c.baseline),
            ],
            fill,
            Stroke::NONE,
        ));
    }
    if c.fade_out > 0.0 {
        painter.add(Shape::convex_polygon(
            vec![
                egui::pos2(c.fade_out_x, y),
                egui::pos2(right, c.baseline),
                egui::pos2(c.fade_out_x, c.baseline),
            ],
            fill,
            Stroke::NONE,
        ));
    }

    let curve = [
        egui::pos2(left, start_y),
        egui::pos2(c.fade_in_x, y),
        egui::pos2(c.fade_out_x, y),
        egui::pos2(right, end_y),
    ];
    let segments = curve_segments(curve, 6.0);
    for [a, b] in &segments {
        painter.line_segment(
            [*a, *b],
            Stroke::new(3.5, Color32::from_black_alpha(105)),
        );
    }
    for [a, b] in segments {
        painter.line_segment([a, b], Stroke::new(1.8, Color32::WHITE));
    }

    // Fades: white diamond outlines with a transparent centre.
    for (zone, rect) in [
        (HitZone::FadeIn, c.fade_in_node),
        (HitZone::FadeOut, c.fade_out_node),
    ] {
        let active = dragging || hovered == Some(zone);
        let center = rect.center();
        let r = 5.0;
        painter.add(Shape::convex_polygon(
            vec![
                egui::pos2(center.x, center.y - r),
                egui::pos2(center.x + r, center.y),
                egui::pos2(center.x, center.y + r),
                egui::pos2(center.x - r, center.y),
            ],
            Color32::TRANSPARENT,
            Stroke::new(if active { 1.7 } else { 1.2 }, Color32::WHITE),
        ));
    }

    // A compact live readout sits above the line; no permanent canvas chrome.
    let text = format!("{:.1} dB", audio.gain_db);
    let readout = Rect::from_min_size(
        egui::pos2(
            (c.region.right() - 52.0).max(c.region.left() + 2.0),
            (c.baseline - 15.0).max(c.region.top() + 1.0),
        ),
        Vec2::new(48.0, 13.0),
    );
    painter.rect_filled(
        readout,
        CornerRadius::same(2),
        Color32::from_black_alpha(160),
    );
    painter.text(
        readout.center(),
        egui::Align2::CENTER_CENTER,
        text,
        egui::FontId::monospace(8.5),
        Color32::WHITE,
    );

    // White line grip. No base, fill, shadow or glow.
    draw_volume_grip(painter, c, dragging || hovered == Some(HitZone::Volume));
}

#[derive(Debug, Clone, Copy)]
pub struct AudioEdit {
    pub r: ClipRef,
    pub before: ClipAudio,
    pub after: ClipAudio,
}

/// Active audio gesture. `start` is in screen points; `before` is restored on Escape.
#[derive(Debug, Clone, Copy)]
pub struct AudioDrag {
    pub r: ClipRef,
    pub zone: HitZone,
    pub before: ClipAudio,
    pub start: Pos2,
}

/// Small, local undo stack for inspector/timeline audio gestures. Project-level Ctrl+Z remains the
/// engine's history; this stack only owns in-progress mock-timeline audio edits.
#[derive(Debug, Clone, Default)]
pub struct AudioHistory {
    undo: Vec<AudioEdit>,
    redo: Vec<AudioEdit>,
}

impl AudioHistory {
    pub fn push(&mut self, edit: AudioEdit) {
        if edit.before == edit.after {
            return;
        }
        self.undo.push(edit);
        self.redo.clear();
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
    }

    pub fn undo(&mut self) -> Option<AudioEdit> {
        let edit = self.undo.pop()?;
        self.redo.push(edit);
        Some(edit)
    }

    pub fn redo(&mut self) -> Option<AudioEdit> {
        let edit = self.redo.pop()?;
        self.undo.push(edit);
        Some(edit)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeline::model::TrackKind;

    fn geometry() -> ClipGeometry {
        let rect = Rect::from_min_size(egui::pos2(100.0, 20.0), egui::vec2(300.0, 72.0));
        crate::timeline::interaction::clip_geometry(TrackKind::Audio, rect, false)
    }

    #[test]
    fn gain_mapping_and_fade_envelope() {
        assert!((db_to_amp(0.0) - 1.0).abs() < 1e-6);
        assert!((db_to_amp(-6.0206) - 0.5).abs() < 1e-3);
        assert_eq!(fade_gain(0.0, 10.0, 2.0, 2.0), 0.0);
        assert_eq!(fade_gain(1.0, 10.0, 2.0, 2.0), 0.5);
        assert_eq!(fade_gain(5.0, 10.0, 2.0, 2.0), 1.0);
        assert_eq!(fade_gain(8.0, 10.0, 2.0, 2.0), 1.0);
        assert_eq!(fade_gain(9.0, 10.0, 2.0, 2.0), 0.5);
        assert_eq!(fade_gain(10.0, 10.0, 2.0, 2.0), 0.0);
    }

    #[test]
    fn controls_expose_gain_and_both_fade_nodes() {
        let a = ClipAudio {
            gain_db: -6.0,
            pan: 0.0,
            fade_in: arc_core::time::Time::new(1, 1).unwrap(),
            fade_out: arc_core::time::Time::new(2, 1).unwrap(),
        };
        let c = controls(&geometry(), &a, 10.0).expect("controls");
        assert!(c.line_y < c.baseline);
        assert!(c.fade_in_node.left() >= c.region.left() + 8.0);
        assert!(c.fade_out_node.right() <= c.region.right() - 8.0);
        assert_eq!(hit_test(&c, c.fade_in_node.center()), Some(HitZone::FadeIn));
        assert_eq!(
            hit_test(&c, c.fade_out_node.center()),
            Some(HitZone::FadeOut)
        );
        assert_eq!(hit_test(&c, c.volume_node.center()), Some(HitZone::Volume));
    }

    #[test]
    fn envelope_stops_at_diamond_edges() {
        let p = [
            egui::pos2(0.0, 40.0),
            egui::pos2(100.0, 10.0),
            egui::pos2(200.0, 10.0),
            egui::pos2(300.0, 40.0),
        ];
        let segs = curve_segments(p, 6.0);
        assert_eq!(segs.len(), 3);
        for seg in segs {
            for end in seg {
                assert!(
                    end.distance(p[1]) >= 5.9 && end.distance(p[2]) >= 5.9,
                    "line enters a diamond at {end:?}"
                );
            }
        }
    }

    #[test]
    fn local_history_undoes_and_redoes() {
        let before = ClipAudio::default();
        let after = ClipAudio {
            gain_db: -3.0,
            ..before
        };
        let r = ClipRef { track: 0, clip: 0 };
        let mut h = AudioHistory::default();
        h.push(AudioEdit { r, before, after });
        assert!(h.can_undo());
        let u = h.undo().expect("undo");
        assert_eq!(u.before, before);
        assert!(h.can_redo());
        assert_eq!(h.redo().expect("redo").after, after);
    }
}
