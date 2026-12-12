//! Timeline module: toolbar, ruler, track-control column and the lane canvas, driven by mock data.
//!
//! Everything here is presentation and local state (zoom, scroll, selection, audio gestures).
//! The audio parameters use the engine's `ClipAudio` value type but this surface never mutates a
//! live `Project`; the mock model can be replaced by the real document feed later.
//! Lane heights are fixed by content type and are not editable state.

pub mod audio;
pub mod draw;
pub mod interaction;
pub mod media;
pub mod model;

use crate::project_session::{ProbePoll, ProjectSession};
use arc_core::ids::ClipId;
use arc_core::model::ClipAudio;
use arc_core::time::{FrameRate, Time};
use audio::AudioDrag;
use draw::{CANVAS_BG, CONTROLS_BG, DIM, TOOLBAR_BG, ToolbarIcon};
use egui::{Align2, Color32, CornerRadius, FontId, Key, Painter, Rect, Sense, Stroke, Ui, Vec2};
use interaction::{ClipGeometry, ClipHit, ClipRef, HitZone, Marquee, Selection};
use media::MediaHub;
use model::TimelineModel;
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Width of the left track-control column, in points.
pub const CONTROL_W: f32 = 112.0;
/// Fixed width of the cover column between the control column and the time canvas, in points.
/// It is a layout region, not canvas padding: it never scrolls, never zooms, and the time axis
/// starts at its right edge.
pub const COVER_W: f32 = 72.0;
/// Cover entry geometry. The 56 pt entry leaves exactly 8 pt on each side of the 72 pt strip.
const COVER_BUTTON_W: f32 = 56.0;
const COVER_BUTTON_H: f32 = 60.0;
const COVER_ICON: f32 = 24.0;
const COVER_ICON_GAP: f32 = 4.0;
const COVER_LABEL_PT: f32 = 13.0;
/// Toolbar height, in points.
pub const TOOLBAR_H: f32 = 34.0;
/// Ruler height, in points.
pub const RULER_H: f32 = 22.0;
/// Scrollbar thickness, in points.
pub const SCROLLBAR_W: f32 = 9.0;
/// Minimum horizontal zoom, in points per second.
pub const MIN_ZOOM: f32 = 12.0;
/// Right-aligned zoom controls: two 24 pt buttons around a 110 pt horizontal slider.
const ZOOM_BUTTON: f32 = 24.0;
const ZOOM_SLIDER_W: f32 = 110.0;
const ZOOM_GAP: f32 = 2.0;
const TOOLBAR_MARGIN: f32 = 10.0;
/// Right edge of the left-hand tool group, including the gap after the last tool.
const TOOLBAR_TOOLS_W: f32 = 212.0;

/// Poll cadence while the demo media probe worker is still running. The worker cannot wake egui
/// itself, so the timeline schedules a bounded repaint until the channel disconnects.
pub(crate) const PROBE_POLL_INTERVAL: Duration = Duration::from_millis(33);

/// Snap radius in logical points. Deliberately independent of zoom: a constant screen-space
/// tolerance keeps the gesture feeling the same at every zoom level.
pub(crate) const SNAP_DISTANCE_PX: f32 = 8.0;

/// Sub-pixel guard for the radius comparison. Pointer coordinates are `f32`, so a pointer placed
/// exactly on the 8 pt boundary can measure a few millionths of a point over it; this keeps that
/// rounding from flipping the decision without changing the threshold in any visible way.
const SNAP_EPSILON_PX: f64 = 1e-3;

fn tb(ui: &mut Ui, x: &mut f32, y: f32, icon: ToolbarIcon, active: bool) -> egui::Response {
    let r = Rect::from_center_size(egui::pos2(*x + 12.0, y), Vec2::new(24.0, 24.0));
    *x += 26.0;
    tb_at(ui, r, icon, active)
}

fn tb_at(ui: &mut Ui, rect: Rect, icon: ToolbarIcon, active: bool) -> egui::Response {
    let id = ui.make_persistent_id(("tl-toolbar", icon));
    draw::icon_button(ui, rect, id, icon, active)
}

/// Right-hand zoom controls of the toolbar. `None` when the toolbar is too narrow to host them
/// without colliding with the editing tools.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ZoomControls {
    out: Rect,
    slider: Rect,
    input: Rect,
}

fn zoom_controls(toolbar: Rect) -> Option<ZoomControls> {
    let total = ZOOM_BUTTON + ZOOM_GAP + ZOOM_SLIDER_W + ZOOM_GAP + ZOOM_BUTTON;
    let left = toolbar.right() - TOOLBAR_MARGIN - total;
    if left < toolbar.left() + TOOLBAR_TOOLS_W {
        return None;
    }
    let y = toolbar.center().y;
    let button = |x: f32| {
        Rect::from_min_size(
            egui::pos2(x, y - ZOOM_BUTTON * 0.5),
            Vec2::new(ZOOM_BUTTON, ZOOM_BUTTON),
        )
    };
    let out = button(left);
    let slider = Rect::from_min_size(
        egui::pos2(out.right() + ZOOM_GAP, y - 10.0),
        Vec2::new(ZOOM_SLIDER_W, 20.0),
    );
    let input = button(slider.right() + ZOOM_GAP);
    Some(ZoomControls { out, slider, input })
}

/// Slider position of a zoom level, 0 at [`MIN_ZOOM`] and 1 at `max_zoom`.
///
/// The mapping is logarithmic because zoom itself is multiplicative: equal drags feel like equal
/// relative changes, and the whole 12 px/s … frame-max range is reachable.
fn zoom_slider_fraction(zoom: f32, max_zoom: f32) -> f32 {
    let zoom = zoom.clamp(MIN_ZOOM, max_zoom.max(MIN_ZOOM));
    (zoom / MIN_ZOOM).ln() / (max_zoom.max(MIN_ZOOM) / MIN_ZOOM).ln()
}

fn zoom_from_fraction(fraction: f32, max_zoom: f32) -> f32 {
    MIN_ZOOM * (max_zoom.max(MIN_ZOOM) / MIN_ZOOM).powf(fraction.clamp(0.0, 1.0))
}

/// Rectangles of the timeline chrome inside the timeline card.
///
/// The left column is a fixed foreground layer: [`Layout::header`] and [`Layout::controls`] are
/// painted after the canvas, so they cover whatever slides underneath. [`Layout::cover`] is the
/// fixed cover column between them and the canvas — it scrolls and zooms with nothing, and its
/// right edge is the time origin every coordinate uses. [`Layout::canvas`] is the visible content
/// area right of the cover, and [`Layout::underlay`] is the full-width body the canvas paints
/// into, running under both fixed columns.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    pub toolbar: Rect,
    pub ruler: Rect,
    pub header: Rect,
    pub controls: Rect,
    pub cover: Rect,
    pub canvas: Rect,
    pub underlay: Rect,
}

/// Resolve the timeline areas from the card content rect.
pub fn layout(rect: Rect) -> Layout {
    let w = rect.width().max(1.0);
    let h = rect.height().max(1.0);
    let toolbar = Rect::from_min_size(rect.min, Vec2::new(w, TOOLBAR_H.min(h)));
    let column_w = CONTROL_W.min(w - 1.0);
    // The cover column keeps its fixed width whenever there is room; on a card too narrow for
    // both fixed columns it shrinks and leaves at least one point of canvas.
    let cover_w = COVER_W.min((w - column_w - 1.0).max(0.0));
    let content_x = rect.left() + column_w;
    let canvas_x = content_x + cover_w;
    let ruler_h = RULER_H.min((h - TOOLBAR_H).max(0.0));
    let ruler = Rect::from_min_size(
        egui::pos2(canvas_x, rect.top() + TOOLBAR_H),
        Vec2::new((w - column_w - cover_w).max(1.0), ruler_h),
    );
    let header = Rect::from_min_size(
        egui::pos2(rect.left(), rect.top() + TOOLBAR_H),
        Vec2::new(column_w, ruler_h),
    );
    let body_top = rect.top() + TOOLBAR_H + ruler_h;
    let body_h = (h - TOOLBAR_H - ruler_h).max(0.0);
    let controls = Rect::from_min_size(
        egui::pos2(rect.left(), body_top),
        Vec2::new(column_w, body_h),
    );
    // The cover column runs the full body height, including the ruler row above it, so it reads
    // as part of the timeline structure rather than an extra panel between two columns.
    let cover = Rect::from_min_max(
        egui::pos2(content_x, rect.top() + TOOLBAR_H),
        egui::pos2(canvas_x, rect.bottom()),
    );
    let canvas = Rect::from_min_size(
        egui::pos2(canvas_x, body_top),
        Vec2::new((w - column_w - cover_w).max(1.0), body_h),
    );
    let underlay = Rect::from_min_size(egui::pos2(rect.left(), body_top), Vec2::new(w, body_h));
    Layout {
        toolbar,
        ruler,
        header,
        controls,
        cover,
        canvas,
        underlay,
    }
}

/// Time-to-pixel mapping of the timeline canvas: the single formula shared by the ruler handle, the
/// playhead line and the drag hit test.
fn time_to_x(origin: f32, view_start: f64, zoom: f32, time: f64) -> f32 {
    origin + ((time - view_start) as f32 * zoom)
}

/// Inverse of [`time_to_x`].
fn x_to_time(origin: f32, view_start: f64, zoom: f32, x: f32) -> f64 {
    view_start + ((x - origin) / zoom) as f64
}

/// Timeline UI state. All values are in points, so DPI scaling is automatic.
#[derive(Debug, Clone)]
struct MoveItem {
    r: ClipRef,
    id: ClipId,
    kind: model::TrackKind,
    start: Time,
    end: Time,
}

#[derive(Debug, Clone)]
struct MoveDrag {
    items: Vec<MoveItem>,
    base_track: usize,
    start_pointer: egui::Pos2,
    /// Latest pointer position, so the floating preview follows the mouse 1:1 in both axes.
    pointer: egui::Pos2,
    /// Extra horizontal shift applied to the preview when the gesture is clamped at time zero.
    /// It keeps the ghost on the legal boundary while the pointer continues left into the cover
    /// or control column, and returns to zero as soon as the pointer moves right again.
    ghost_clamp_x: f32,
    /// Horizontal scroll at press time. Time mapping adds the scroll delta, so auto-scrolling
    /// during a drag advances the material instead of leaving it behind the pointer.
    start_scroll_x: f32,
    /// Offset from the pointer to the grabbed clip's top-left corner at press time. The preview
    /// keeps this offset, so the clip never jumps under the cursor and never snaps to a lane.
    grab_offset: Vec2,
    /// Each item's top-left corner relative to the grabbed clip's top-left at press time. The whole
    /// selection keeps its internal layout while following the pointer.
    item_offsets: Vec<Vec2>,
    /// Height of the grabbed clip, so the material's vertical centre can be derived from the
    /// pointer and the grab offset without clamping the ghost to a lane.
    grab_height: f32,
    /// Region of the dragged material. Boundaries and drop rules are derived from it, never from
    /// the pointer's lane alone.
    zone: Zone,
    /// Material centre y at the previous update. Boundary activation is a crossing of this centre,
    /// so a drag that starts below a boundary (a clip on the main track) does not open a line, and
    /// a fast drag across a boundary still registers.
    last_centre_y: f32,
    /// Line layer: a boundary line stays active for the rest of the gesture once crossed, even if
    /// the material is dragged back inside. The two directions are independent.
    line_up: bool,
    line_down: bool,
    delta_frames: i64,
    /// Lane the current drop resolves to.
    target_track: usize,
    /// Set when the current drop opens exactly one new lane.
    new_track: Option<NewTrack>,
    /// Lane index each item is previewed on. `None` (a missing entry) means the item cannot be
    /// placed and the preview is invalid.
    target_positions: Vec<Option<usize>>,
    /// Clips displaced by the push, previewed at their new start: `(track, clip index, start)`.
    push: Vec<(usize, usize, Time)>,
    /// The exact Engine batch the release will commit: dragged clips plus pushed clips.
    plan: Vec<(ClipId, arc_core::ids::TrackId, Time)>,
    valid: bool,
    /// Cache key of the last resolved preview. It is the *unrounded* pointer displacement in
    /// points, not the rounded frame delta: two pointer positions inside the same frame can land
    /// on different sides of the 8 pt snap radius, so keying on the frame delta would freeze a
    /// stale snap state. The resolved lane (or lack of one), the line-activation state, the snap
    /// toggle and the zoom are part of the key too.
    validated: Option<(Option<usize>, bool, bool, f64, bool, u32)>,
    /// Engine dry-run results already computed for this gesture, keyed by target track and frame
    /// offset. Pointer motion inside one frame re-resolves the snap state (needed so the guide can
    /// enter and leave), but the same frame offset is never validated twice.
    validated_deltas: std::collections::HashMap<(usize, i64), Result<(), String>>,
    validation_error: Option<String>,
}

/// A lane to be created because the pointer left the track stack during a move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NewTrack {
    /// Insertion index in the **core** track list, as `TrackAdd.index` expects (0 = bottom, as
    /// `docs/02 §3.2` orders tracks bottom→top). The view lists lanes top→bottom, so a new lane at
    /// view gap `g` among `n` core lanes goes to core index `n - g` (the core lanes *below* it).
    core_index: usize,
    /// Lane kind the new track will have.
    kind: model::TrackKind,
    /// View index whose lane position the new lane will occupy (`main` for visual media,
    /// `main + 1` for audio). Used to highlight the lane it will become.
    view_slot: usize,
}

/// The three fixed-region blocks of the timeline, top to bottom. Regions only order the lanes;
/// inside one region the lanes keep their own order and may mix types that share a lane kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Zone {
    /// Text, subtitles, effects, filters and stickers.
    Top,
    /// Video and images. The unique main track is always the bottom lane of this block.
    Middle,
    /// Music, voice-over and sound effects.
    Bottom,
}

impl Zone {
    fn of_kind(kind: model::TrackKind) -> Zone {
        match kind {
            model::TrackKind::Text | model::TrackKind::Effect | model::TrackKind::Sticker => {
                Zone::Top
            }
            model::TrackKind::Video | model::TrackKind::Image => Zone::Middle,
            model::TrackKind::Audio => Zone::Bottom,
        }
    }

    /// The region of a lane. An empty lane has no content type yet, so its core kind decides:
    /// a subtitle core track stays in the top block, an audio core track in the bottom block.
    fn of_track(track: &model::Track) -> Zone {
        match track.kind() {
            Some(kind) => Zone::of_kind(kind),
            None => match track.core_kind {
                arc_core::model::TrackKind::Audio => Zone::Bottom,
                arc_core::model::TrackKind::Subtitle => Zone::Top,
                arc_core::model::TrackKind::Video => Zone::Middle,
            },
        }
    }

    /// The lane kind a new track of this region has. Video and Image share the visual-media lane
    /// type, so a new middle lane reports `Video` (same height and compatibility).
    fn lane_kind(self) -> model::TrackKind {
        match self {
            Zone::Top => model::TrackKind::Text,
            Zone::Middle => model::TrackKind::Video,
            Zone::Bottom => model::TrackKind::Audio,
        }
    }
}

/// The two legal insertion boundaries of a region, as view gap indices.
///
/// Geometry and write targets are deliberately separate: the boundaries follow every lane the
/// region actually displays (including read-only Effect/Sticker presentation lanes), while a new
/// lane is always a core track whose insertion index skips those presentation lanes. The middle
/// block's lower boundary is the gap directly above the main track (a new visual lane is always
/// created above main). A region with no lane puts both boundaries where its first lane would be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ZoneBounds {
    top_gap: usize,
    bottom_gap: usize,
}

/// Where the material's centre currently sits relative to its region's two boundaries. At a
/// boundary counts as outside: "centre exactly on the boundary and release creates a track".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DropSide {
    Above,
    Inside,
    Below,
}

impl DropSide {
    fn of(centre_y: f32, top_y: f32, bottom_y: f32) -> DropSide {
        if centre_y <= top_y {
            DropSide::Above
        } else if centre_y >= bottom_y {
            DropSide::Below
        } else {
            DropSide::Inside
        }
    }
}

/// The full Engine batch a move will commit: the dragged clips plus every clip they push.
#[derive(Debug, Clone, Default)]
struct MovePlan {
    /// Every `MoveClip` to apply, in one atomic batch (one undo entry, one save).
    moves: Vec<(ClipId, arc_core::ids::TrackId, Time)>,
    /// Destination track per dragged item, for the preview.
    positions: Vec<Option<usize>>,
    /// Pushed clips as `(track, clip index, new start)`, for the preview.
    push: Vec<(usize, usize, Time)>,
    /// Frame offset that actually corresponds to `moves`, after same-track tail snapping.
    delta_frames: i64,
}

/// Is this view lane a persisted core track (not a read-only Effect/Sticker presentation lane)?
fn is_core_lane(track: &model::Track) -> bool {
    !matches!(
        track.kind(),
        Some(model::TrackKind::Effect | model::TrackKind::Sticker)
    )
}

/// The two legal insertion boundaries of `zone`, computed from the current lane order.
///
/// The boundaries describe the region as it is *displayed*: presentation-only Effect/Sticker lanes
/// belong to the top region and shape its edges, but they are never write targets. A new lane's
/// index is resolved separately by [`insertion_at`], which skips them. Visual lanes stay above
/// main, audio lanes below it; a region with no displayed lane puts both boundaries where its
/// first lane would be created.
fn zone_bounds(tracks: &[model::Track], zone: Zone) -> ZoneBounds {
    // Every displayed lane of the region, editable or not.
    let displayed: Vec<usize> = tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| Zone::of_track(track) == zone)
        .map(|(index, _)| index)
        .collect();
    // Where a first core lane of the region would go: the first core lane of a later region, or
    // the end of the stack. This keeps a new lane from landing before the presentation lanes.
    let empty_gap = |zone: Zone| {
        tracks
            .iter()
            .position(|track| {
                is_core_lane(track)
                    && matches!(
                        (zone, Zone::of_track(track)),
                        (Zone::Top, Zone::Middle | Zone::Bottom) | (Zone::Middle, Zone::Bottom)
                    )
            })
            .unwrap_or(tracks.len())
    };
    match zone {
        Zone::Top => {
            // Presentation lanes lead the top region, but a core lane can never be inserted above
            // the first core lane: the upper boundary is therefore the later of the region's first
            // displayed lane and the first core gap. The line and the created lane agree.
            let first_core_gap = tracks.iter().position(is_core_lane).unwrap_or(tracks.len());
            let top_gap = displayed
                .first()
                .copied()
                .unwrap_or_else(|| empty_gap(Zone::Top))
                .max(first_core_gap);
            let bottom_gap = displayed.last().map_or(top_gap, |index| index + 1);
            ZoneBounds {
                top_gap,
                bottom_gap: bottom_gap.max(top_gap),
            }
        }
        Zone::Middle => {
            let top_gap = displayed
                .first()
                .copied()
                .unwrap_or_else(|| empty_gap(Zone::Middle));
            let bottom_gap = match tracks.iter().position(|track| track.main) {
                Some(main) => main,
                None => displayed.last().map_or(top_gap, |index| index + 1),
            };
            ZoneBounds {
                top_gap,
                bottom_gap: bottom_gap.max(top_gap),
            }
        }
        Zone::Bottom => {
            let top_gap = displayed.first().copied().unwrap_or(tracks.len());
            // The lower boundary is the bottom edge of the audio block: a new audio lane below it
            // appends after the last audio lane. When the block is empty the insertion point is
            // the end of the stack, so both boundaries coincide there.
            let bottom_gap = displayed.last().map_or(top_gap, |index| index + 1);
            ZoneBounds {
                top_gap,
                bottom_gap,
            }
        }
    }
}

/// The lane `y` belongs to, using mid-line bands so a thin inter-lane gap resolves to the nearest
/// lane. Unlike the old viewport hot bands this has no fixed tolerance: beyond the first/last lane
/// by more than half a gap is genuinely outside the stack.
fn lane_at_y(rows: &[Rect], y: f32) -> Option<usize> {
    for (index, row) in rows.iter().enumerate() {
        let lo = row.top() - model::LANE_GAP * 0.5;
        let hi = row.bottom() + model::LANE_GAP * 0.5;
        if y >= lo && y < hi {
            return Some(index);
        }
    }
    None
}

/// The lane a drop opens at view gap `gap`, in `zone`. `None` when the gap is not one of the
/// region's legal boundaries or would put a core lane above the presentation lanes.
fn insertion_at(tracks: &[model::Track], zone: Zone, gap: usize) -> Option<NewTrack> {
    let first_core_gap = tracks.iter().position(is_core_lane).unwrap_or(tracks.len());
    if gap < first_core_gap || gap > tracks.len() {
        return None;
    }
    // Number of core lanes below the visual gap = how many core lanes sit at view index >= gap.
    // `TrackAdd.index` counts from the bottom (docs/02 §3.2), which is exactly this count.
    let core_index = tracks.iter().skip(gap).filter(|t| is_core_lane(t)).count();
    Some(NewTrack {
        core_index,
        kind: zone.lane_kind(),
        view_slot: gap,
    })
}

/// How a clip's source duration constrains an outward trim.
#[derive(Debug, Clone, Copy)]
enum SourceLimit {
    /// Text, effect, sticker or still: no finite source range.
    Unbounded,
    /// Media without probe data: the source duration is unknown, so no extension is provable.
    Unknown,
    /// Probed media with a real duration.
    Duration(Time),
}

/// Geometric centre of the gap between the lane above and the lane below it. Gap 0 is above the
/// first lane, gap `len` below the last; an inner gap is the midpoint of the inter-lane spacing.
fn gap_centre_y(rows: &[Rect], gap: usize) -> f32 {
    if rows.is_empty() {
        return 0.0;
    }
    if gap == 0 {
        rows[0].top() - model::LANE_GAP * 0.5
    } else if gap >= rows.len() {
        rows[rows.len() - 1].bottom() + model::LANE_GAP * 0.5
    } else {
        (rows[gap - 1].bottom() + rows[gap].top()) * 0.5
    }
}

/// The cover entry's rect for lane `lane`, or `None` when the lane is not the main track, the
/// cover has no room, or the lane's row is entirely scrolled out of the cover strip. The drawing
/// and the tests share this one function so the entry cannot drift from its hit area.
fn cover_button_rect(
    tracks: &[model::Track],
    l: &Layout,
    rows: &[Rect],
    lane: usize,
) -> Option<Rect> {
    if rows.is_empty() || l.cover.width() < 2.0 {
        return None;
    }
    let track = tracks.get(lane)?;
    if !track.main {
        return None;
    }
    let row = rows.get(lane)?;
    let cover = Rect::from_min_max(
        egui::pos2(l.cover.left(), l.cover.top()),
        egui::pos2(l.cover.right(), l.cover.bottom()),
    );
    if row.bottom() < cover.top() || row.top() > cover.bottom() {
        return None;
    }
    // A 56 x 60 entry leaves exactly 8 pt on each side of the 72 pt strip; on a narrower strip
    // (tiny window) it shrinks to keep the same margins.
    let width = (l.cover.width() - 16.0).clamp(16.0, COVER_BUTTON_W);
    let size = Vec2::new(width, COVER_BUTTON_H);
    let rect = Rect::from_center_size(egui::pos2(l.cover.center().x, row.center().y), size)
        .intersect(cover);
    (rect.height() >= 8.0).then_some(rect)
}

/// The cover entry's icon: a 24 x 24 picture frame with a horizon and a sun, drawn as strokes so
/// it stays crisp at small sizes. `left`/`top` is its top-left corner.
fn draw_cover_icon(painter: &Painter, left: f32, top: f32, color: Color32) {
    let frame = Rect::from_min_size(egui::pos2(left, top), Vec2::new(COVER_ICON, COVER_ICON));
    painter.rect_stroke(
        frame,
        CornerRadius::same(3),
        Stroke::new(1.6, color),
        egui::StrokeKind::Inside,
    );
    // Sun.
    painter.circle_stroke(
        egui::pos2(frame.left() + 6.5, frame.top() + 6.0),
        2.4,
        Stroke::new(1.2, color),
    );
    // Horizon: a small peak line across the lower half.
    painter.add(egui::Shape::line(
        vec![
            egui::pos2(frame.left() + 3.5, frame.bottom() - 3.5),
            egui::pos2(frame.left() + 10.0, frame.top() + 10.0),
            egui::pos2(frame.left() + 15.0, frame.bottom() - 6.5),
            egui::pos2(frame.left() + 18.0, frame.top() + 11.0),
            egui::pos2(frame.right() - 3.5, frame.bottom() - 3.5),
        ],
        Stroke::new(1.2, color),
    ));
}

/// What the **track** feedback layer shows. It is derived from the drag state alone and is mutually
/// exclusive: a drop either lands on one existing lane or opens exactly one new lane. The **line**
/// layer (insertion seam) and the **segment** layer (dragged clips) are computed independently, so
/// each can change without disturbing the other two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrackFeedback {
    /// No move in flight.
    None,
    /// The drop lands on this existing lane. `valid` is false when the lane cannot take the clip.
    Target { lane: usize, valid: bool },
    /// The drop opens one new lane at this view gap (the slot the lane will occupy).
    Placeholder {
        slot: usize,
        kind: model::TrackKind,
        valid: bool,
    },
}

/// Translucent wash drawn over the clip left behind by a move, so it reads as lower opacity while
/// still showing its real content through it. The alpha is a lift of the lane background, not a
/// black overlay, so it stays consistent with the lane underneath.
fn fade_over_lane(lane: usize) -> Color32 {
    let bg = draw::lane_bg(lane);
    Color32::from_rgba_unmultiplied(
        bg.r().saturating_add(0x0a),
        bg.g().saturating_add(0x0a),
        bg.b().saturating_add(0x0a),
        150,
    )
}

/// Core track kind a new lane must have for a clip of `kind`. Video and Image both live on a
/// video track (the lane's content type is derived from its clips); audio lives on an audio track;
/// a top-region lane is a subtitle track.
fn core_kind_for(kind: model::TrackKind) -> arc_core::model::TrackKind {
    match kind {
        model::TrackKind::Audio => arc_core::model::TrackKind::Audio,
        model::TrackKind::Text => arc_core::model::TrackKind::Subtitle,
        _ => arc_core::model::TrackKind::Video,
    }
}

/// True when a move gesture currently involves `track` as a source or a target lane. Audio
/// controls on those lanes are hidden so the volume line and fade diamonds cannot be drawn over
/// the move preview.
fn move_covers_track(drag: Option<&MoveDrag>, track: usize) -> bool {
    let Some(drag) = drag else {
        return false;
    };
    let shift = drag.target_track as isize - drag.base_track as isize;
    drag.items
        .iter()
        .any(|item| item.r.track == track || item.r.track as isize + shift == track as isize)
}

/// Short, human move-conflict message. The Engine's raw error names ClipId/TrackId and command
/// internals; the timeline shows this instead and never draws the raw text on a clip.
fn user_facing_move_error(error: &str) -> String {
    let lower = error.to_ascii_lowercase();
    if lower.contains("overlap") {
        "目标位置已有素材".into()
    } else if lower.contains("not compatible") || lower.contains("track kind") {
        "该轨道不接受此素材".into()
    } else if lower.contains("outside") || lower.contains("unknown track") {
        "超出可用轨道".into()
    } else if lower.contains("locked") {
        "目标轨道已锁定".into()
    } else {
        "无法放置到此处".into()
    }
}

/// Apply rightward moves from the rightmost clip so a multi-selection can pass through an
/// intermediate arrangement whose final positions are legal. Leftward moves use the reverse order.
fn order_moves(moves: &mut [(ClipId, arc_core::ids::TrackId, Time)], forward: bool) {
    moves.sort_by(|a, b| {
        a.2.to_f64_lossy()
            .partial_cmp(&b.2.to_f64_lossy())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    if forward {
        moves.reverse();
    }
}

#[derive(Debug, Clone)]
struct TrimDrag {
    r: ClipRef,
    edge: arc_core::Edge,
    original: model::Clip,
    start_pointer_x: f32,
    /// Horizontal scroll at press time, so auto-scrolling advances the trimmed edge.
    start_scroll_x: f32,
    delta_frames: i64,
    valid: bool,
    /// Cache key of the last resolved preview: the *unrounded* horizontal pointer displacement in
    /// points plus the snap toggle and zoom. Frame-rounding alone would hide pointer motion that
    /// crosses the 8 pt boundary while staying inside one frame.
    validated: Option<(f64, bool, u32)>,
    /// Engine dry-run results already computed for this gesture, keyed by frame offset. The
    /// preview is a pure function of the offset, so a repeated offset is never validated twice.
    validated_deltas: std::collections::HashMap<i64, Result<TrimPreview, String>>,
    error: Option<String>,
}

#[derive(Debug, Clone, Copy)]
struct TrimPreview {
    start: Time,
    duration: Time,
    source_in: Time,
    to: Time,
}

pub struct Timeline {
    pub model: TimelineModel,
    /// Horizontal scale: points per second.
    pub zoom: f32,
    /// Scroll offsets in points.
    pub scroll: Vec2,
    /// Multi-selection with a primary item. Phase 3A state only; no project mutation.
    pub selection: Selection,
    /// Pointer hover for this frame. Recomputed from geometry, never cached by screen position.
    hover: Option<ClipHit>,
    /// Active marquee, if the user is dragging on empty lane space.
    marquee: Option<Marquee>,
    /// Active volume/fade gesture.
    audio_drag: Option<AudioDrag>,
    /// Live document + Engine; audio edits go through this session.
    session: Option<Rc<RefCell<ProjectSession>>>,
    /// Preview-only clip movement; committed on release.
    move_drag: Option<MoveDrag>,
    /// Preview-only edge trim; committed on release.
    trim_drag: Option<TrimDrag>,
    /// Time of the active snap guide; only set while a move/trim drag is snapped.
    snap_guide: Option<Time>,
    /// Last save/apply error, shown in the Inspector rather than silently swallowed.
    project_error: Option<String>,
    /// Path of the last journal-recovery copy, shown after a successful recovery.
    recovery_copy: Option<String>,
    pub select_mode: bool,
    pub snap: bool,
    pub link: bool,
    /// Decoder workers and texture caches; created on the first painted frame so an unpainted
    /// timeline (tests, headless use) never starts threads.
    media: Option<MediaHub>,
    /// True while the user is scrubbing the ruler this frame. The player reads it to pause
    /// playback and to skip writing its own clock back over the user's seek.
    seeking: bool,
    /// Extra right-hand canvas while a drag auto-scrolls past the project end. Presentation only:
    /// it never changes the project duration, and it resets when the gesture ends.
    drag_extra_width: f32,
    /// Instant of the previous auto-scroll tick, for elapsed-time-based speed.
    last_scroll_tick: Option<Instant>,
}

impl std::fmt::Debug for Timeline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Timeline")
            .field("model", &self.model)
            .field("zoom", &self.zoom)
            .field("scroll", &self.scroll)
            .field("selection", &self.selection)
            .field("hover", &self.hover)
            .field("audio_drag", &self.audio_drag)
            .field("move_drag", &self.move_drag)
            .field("trim_drag", &self.trim_drag)
            .field("snap_guide", &self.snap_guide)
            .field("session", &self.session)
            .field("media", &self.media)
            .finish()
    }
}

impl Clone for Timeline {
    fn clone(&self) -> Timeline {
        Timeline {
            model: self.model.clone(),
            zoom: self.zoom,
            scroll: self.scroll,
            selection: self.selection.clone(),
            hover: self.hover,
            marquee: self.marquee.clone(),
            audio_drag: self.audio_drag,
            move_drag: self.move_drag.clone(),
            trim_drag: self.trim_drag.clone(),
            snap_guide: self.snap_guide,
            session: self.session.clone(),
            project_error: self.project_error.clone(),
            recovery_copy: self.recovery_copy.clone(),
            select_mode: self.select_mode,
            snap: self.snap,
            link: self.link,
            // The clone starts its own decode workers on its first painted frame.
            media: None,
            seeking: false,
            drag_extra_width: 0.0,
            last_scroll_tick: None,
        }
    }
}

impl Default for Timeline {
    fn default() -> Self {
        let mut model = TimelineModel::mock();
        model.ensure_ids();
        Timeline {
            model,
            zoom: 58.0,
            scroll: Vec2::ZERO,
            selection: Selection::default(),
            hover: None,
            marquee: None,
            audio_drag: None,
            move_drag: None,
            trim_drag: None,
            snap_guide: None,
            session: None,
            project_error: None,
            recovery_copy: None,
            select_mode: true,
            snap: true,
            link: false,
            media: None,
            seeking: false,
            drag_extra_width: 0.0,
            last_scroll_tick: None,
        }
    }
}

// The `impl Timeline` body is split by responsibility into the modules below. Each contributes
// methods to the same type; private fields declared here are visible to them.
#[path = "timeline/edit.rs"]
mod edit;
#[path = "timeline/paint.rs"]
mod paint;
#[path = "timeline/parts.rs"]
mod parts;
#[path = "timeline/view.rs"]
mod view;

/// Header rect a clip label may occupy, clipped to the visible content area.
///
/// The intersection with `content` is what keeps the label at the leftmost visible part of a
/// horizontally scrolled clip and off the fixed control column. Text/effect/sticker clips use the
/// whole clip; media clips use their dedicated header strip.
fn clip_label_rect(kind: model::TrackKind, clip_rect: Rect, content: Rect) -> Rect {
    let label = match kind {
        model::TrackKind::Video => Rect::from_min_size(
            clip_rect.min,
            Vec2::new(clip_rect.width(), draw::VIDEO_HEADER_H),
        ),
        model::TrackKind::Image => Rect::from_min_size(
            clip_rect.min,
            Vec2::new(clip_rect.width(), draw::IMAGE_HEADER_H),
        ),
        model::TrackKind::Audio => Rect::from_min_size(
            clip_rect.min,
            Vec2::new(clip_rect.width(), draw::AUDIO_HEADER_H),
        ),
        _ => clip_rect,
    };
    label.intersect(content)
}

/// Label of one clip: actual text/effect/sticker content and `HH:MM:SS:FF` durations, never a
/// decimal duration. Text clips carry only their text; media, effects and stickers also show the
/// clip duration on the same line when the clip is wide enough.
fn clip_label(clip: &model::Clip, frame_rate: FrameRate) -> String {
    let duration = draw::timecode_ndf(clip.duration, frame_rate);
    match clip.kind {
        model::TrackKind::Text => clip.name.clone(),
        model::TrackKind::Effect | model::TrackKind::Sticker => {
            format!("{}  {duration}", clip.name)
        }
        _ => {
            let name = clip.source_name().unwrap_or_else(|| clip.name.clone());
            format!("{name}  {duration}")
        }
    }
}

/// Paint the decoded media of one clip into its internal regions. The clip rectangle is the full
/// clip; the painter is already clipped to the canvas body. Missing or undecodable sources get the
/// explicit fallback, never a fake thumbnail or waveform.
mod clip_paint;

#[cfg(test)]
mod tests;
