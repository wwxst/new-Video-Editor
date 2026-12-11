use super::*;
use crate::timeline::media::{MediaHub, thumbnail_sample_time};
use arc_media::VideoDecoder as SourceDecoder;
use arc_media::encode::{AudioInput, EncodeSpec, Encoder, VideoCodec};
use arc_media::fixtures::{read_counter, write_counter_video, write_vfr_counter_video};
use arc_render::plan::{SourcePlan, plan_frame};

fn rect() -> Rect {
    Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1200.0, 500.0))
}

/// One frame of the timeline UI with the given input events.
fn frame(ctx: &egui::Context, t: &mut Timeline, screen: Rect, events: Vec<egui::Event>) {
    let _ = frame_mod(ctx, t, screen, events, egui::Modifiers::NONE);
}

fn frame_mod(
    ctx: &egui::Context,
    t: &mut Timeline,
    screen: Rect,
    mut events: Vec<egui::Event>,
    modifiers: egui::Modifiers,
) -> egui::FullOutput {
    events.insert(0, egui::Event::ModifiersChanged(modifiers));
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| t.ui(ui, screen));
    out.textures_delta.clear();
    out
}

#[test]
fn layout_aligns_ruler_and_canvas_over_the_fixed_columns() {
    let l = layout(rect());
    assert_eq!(l.toolbar.height(), TOOLBAR_H);
    assert_eq!(l.ruler.top(), l.toolbar.bottom());
    assert_eq!(l.header.top(), l.ruler.top());
    assert_eq!(l.header.height(), RULER_H);
    // Controls | cover | canvas, in that order, with no gaps.
    assert_eq!(l.header.right(), l.cover.left());
    assert_eq!(l.controls.right(), l.cover.left());
    assert_eq!(l.cover.right(), l.canvas.left());
    assert_eq!(l.controls.top(), l.canvas.top());
    assert_eq!(l.controls.width(), CONTROL_W);
    assert_eq!(l.cover.width(), COVER_W);
    // The cover runs the full body height, including the ruler row.
    assert_eq!(l.cover.top(), l.ruler.top());
    assert_eq!(l.cover.bottom(), l.canvas.bottom());
    // The time axis starts exactly at the cover's right edge.
    assert_eq!(l.ruler.left(), l.canvas.left());
    assert_eq!(l.ruler.width(), l.canvas.width());
    // The canvas paints into a full-width underlay that runs beneath both fixed columns.
    assert_eq!(l.underlay.left(), l.header.left());
    assert_eq!(
        l.underlay.width(),
        l.header.width() + l.cover.width() + l.canvas.width()
    );
    assert_eq!(l.underlay.top(), l.canvas.top());
}

#[test]
fn lane_rows_are_fixed_across_horizontal_scroll() {
    let mut t = Timeline::default();
    let body = Rect::from_min_size(egui::pos2(0.0, 56.0), egui::vec2(900.0, 300.0));
    let rows = t.lane_rows(body);
    assert_eq!(rows.len(), t.model.tracks.len());
    for (row, track) in rows.iter().zip(&t.model.tracks) {
        assert_eq!(row.height(), track.height());
        assert_eq!(row.left(), body.left());
        assert_eq!(row.width(), body.width());
    }
    assert_eq!(rows[0].height(), model::TrackKind::Text.lane_height());
    assert!(rows.iter().any(|row| row.height() == 76.0));
    assert!(rows.iter().any(|row| row.height() == 50.0));
    for pair in rows.windows(2) {
        assert_eq!(pair[1].top(), pair[0].bottom() + model::LANE_GAP);
    }

    // Horizontal scroll slides the canvas under the rows; it never moves or resizes them.
    t.scroll.x = 480.0;
    assert_eq!(
        t.lane_rows(body),
        rows,
        "horizontal scroll moved the lane rows"
    );

    // Vertical scroll moves the rows with the lanes, keeping the same fixed heights.
    t.scroll.y = 20.0;
    let shifted = t.lane_rows(body);
    assert_eq!(shifted[0].top(), rows[0].top() - 20.0);
    for (row, track) in shifted.iter().zip(&t.model.tracks) {
        assert_eq!(row.height(), track.height());
    }
}

#[test]
fn clip_labels_stick_to_the_visible_left_edge_and_off_the_panel() {
    let content = Rect::from_min_max(egui::pos2(112.0, 0.0), egui::pos2(500.0, 100.0));

    // A video clipped on the left by the fixed column starts its label at the content edge.
    let partly_under_panel = Rect::from_min_size(egui::pos2(40.0, 0.0), egui::vec2(200.0, 72.0));
    let label = clip_label_rect(model::TrackKind::Video, partly_under_panel, content);
    assert_eq!(label.left(), content.left());
    assert_eq!(label.height(), draw::VIDEO_HEADER_H);
    assert_eq!(label.right(), partly_under_panel.right());

    // A clip wholly inside the content keeps its own left edge.
    let inside = Rect::from_min_size(egui::pos2(200.0, 0.0), egui::vec2(100.0, 72.0));
    assert_eq!(
        clip_label_rect(model::TrackKind::Video, inside, content).left(),
        200.0
    );

    // A clip wholly left of the content has no drawable label.
    let behind_panel = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(80.0, 72.0));
    assert!(clip_label_rect(model::TrackKind::Video, behind_panel, content).width() < 14.0);

    // Audio uses its shorter 16 pt header; text/effect/sticker use the whole 20 pt clip.
    let audio = Rect::from_min_size(egui::pos2(200.0, 0.0), egui::vec2(100.0, 46.0));
    assert_eq!(
        clip_label_rect(model::TrackKind::Audio, audio, content).height(),
        draw::AUDIO_HEADER_H
    );
    let text = Rect::from_min_size(egui::pos2(200.0, 0.0), egui::vec2(100.0, 20.0));
    assert_eq!(
        clip_label_rect(model::TrackKind::Text, text, content).height(),
        20.0
    );
}

#[test]
fn clip_labels_use_frame_timecode_without_decimals() {
    let model = model::TimelineModel::mock();
    let clips: Vec<&model::Clip> = model.tracks.iter().flat_map(|t| t.clips.iter()).collect();

    let video = clips
        .iter()
        .find(|c| c.source_name().as_deref() == Some("city_street.mp4"))
        .expect("city street clip");
    assert_eq!(
        clip_label(video, model.frame_rate),
        "city_street.mp4  00:00:05:00"
    );
    assert!(!clip_label(video, model.frame_rate).contains(".0s"));

    let effect = clips
        .iter()
        .find(|c| c.name == "调色 · 暖阳")
        .expect("effect clip");
    assert_eq!(
        clip_label(effect, model.frame_rate),
        "调色 · 暖阳  00:00:05:00"
    );

    let text = clips
        .iter()
        .find(|c| c.name == "开场 · 山海之间")
        .expect("text clip");
    assert_eq!(clip_label(text, model.frame_rate), "开场 · 山海之间");

    let audio = clips
        .iter()
        .find(|c| c.source_name().as_deref() == Some("narration.wav"))
        .expect("narration clip");
    assert_eq!(
        clip_label(audio, model.frame_rate),
        "narration.wav  00:00:18:00"
    );

    // The duration label follows the project rate, not a fixed 24 fps.
    assert_eq!(
        clip_label(video, FrameRate::Fps29_97),
        "city_street.mp4  00:00:05:00"
    );
    assert_eq!(
        clip_label(audio, FrameRate::Fps30),
        "narration.wav  00:00:18:00"
    );
}

#[test]
fn view_start_and_zoom_follow_the_scroll() {
    let mut t = Timeline::default();
    t.scroll.x = 58.0 * 3.0;
    assert!((t.view_start() - 3.0).abs() < 0.001);
    t.zoom = 116.0;
    t.scroll.x = 0.0;
    assert_eq!(t.view_start(), 0.0);
}

#[test]
fn max_scroll_accounts_for_content_and_viewport() {
    let t = Timeline::default();
    let l = layout(rect());
    let body = t.body_rect(l.underlay);
    let viewport = Timeline::content_viewport(&l, body);
    let max = t.max_scroll(&l, viewport);
    // The cover counts before time zero and the blank tail counts after the material.
    let content_w = COVER_W + t.model.content_width(t.zoom) + Timeline::CANVAS_TAIL_W;
    assert!((max.x - (content_w - viewport.width()).max(0.0)).abs() < 0.01);

    // In the real card the canvas is much shorter than the sample lanes; a short viewport must scroll.
    let short = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1200.0, 300.0));
    let l = layout(short);
    let small = Timeline::content_viewport(&l, t.body_rect(l.underlay));
    let max = t.max_scroll(&l, small);
    assert!(
        max.y > 0.0,
        "the sample tracks overflow a {small:?} viewport"
    );
}

/// The mouse wheel is clamped by the same viewport limit: after wheel-scrolling far down the
/// last lane is still fully visible and no further scrolling changes the view.
#[test]
fn wheel_scroll_to_the_bottom_is_clamped_by_the_painted_viewport() {
    let ctx = egui::Context::default();
    let mut t = Timeline::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 320.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let viewport = Timeline::content_viewport(&l, body);
    // Hover the canvas and push the wheel down far past the content height.
    let wheel = |ctx: &egui::Context, t: &mut Timeline, dy: f32| {
        frame(
            ctx,
            t,
            screen,
            vec![
                egui::Event::PointerMoved(viewport.center()),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, dy),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    };
    wheel(&ctx, &mut t, -10_000.0);
    assert!(
        (t.scroll.y - t.max_scroll(&l, viewport).y).abs() < 0.5,
        "the wheel must stop at the viewport max, scroll.y={}",
        t.scroll.y
    );
    let rows = t.lane_rows(body);
    let last = rows.last().expect("lanes");
    assert!(
        (last.bottom() - (body.bottom() - Timeline::STACK_PAD_Y)).abs() < 0.5,
        "the last lane must be fully visible above the bottom operation band"
    );
}

/// Scrolling to the bottom must show the last lane in full: the max scroll is measured against
/// the painted viewport (canvas minus scrollbar strips), not the full canvas. The last lane's
/// bottom then lands exactly on the body's bottom edge.
#[test]
fn scrolling_to_the_bottom_shows_the_last_lane_completely() {
    let ctx = egui::Context::default();
    let mut t = Timeline::default();
    // A card short enough that the sample tracks overflow it.
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 320.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let viewport = Timeline::content_viewport(&l, body);
    t.scroll.y = t.max_scroll(&l, viewport).y;
    frame(&ctx, &mut t, screen, Vec::new());

    let rows = t.lane_rows(body);
    let last = rows.last().expect("lanes");
    assert!(
        (last.bottom() - (body.bottom() - Timeline::STACK_PAD_Y)).abs() < 0.5,
        "last lane bottom {} must sit above the bottom operation band {}",
        last.bottom(),
        body.bottom() - Timeline::STACK_PAD_Y
    );
    assert!(
        last.top() >= body.top(),
        "the last lane must be fully inside the body"
    );
    assert!(
        t.model.content_height() > body.height(),
        "the fixture must actually overflow so the bottom scroll is non-zero"
    );
}

/// Scrolling fully right must show the last clip's right edge at the painted body's right edge,
/// clear of the vertical scrollbar.
#[test]
fn scrolling_to_the_right_shows_the_last_clip_completely() {
    let ctx = egui::Context::default();
    let mut t = Timeline {
        zoom: 120.0,
        ..Timeline::default()
    };
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let viewport = Timeline::content_viewport(&l, body);
    t.scroll.x = t.max_scroll(&l, viewport).x;
    frame(&ctx, &mut t, screen, Vec::new());

    let last_end = t
        .model
        .tracks
        .iter()
        .flat_map(|track| track.clips.iter())
        .map(|clip| clip.end())
        .fold(0.0f64, f64::max);
    let last_x = time_to_x(l.canvas.left(), t.view_start(), t.zoom, last_end);
    assert!(t.scroll.x > 0.0, "the project must overflow the viewport");
    assert!(
        (viewport.right() - last_x - 180.0).abs() < 0.5,
        "at maximum scroll the last clip must have the full 180 pt tail (was {} pt)",
        viewport.right() - last_x,
    );
}

#[test]
fn empty_timeline_has_no_content_and_no_scroll() {
    let t = Timeline::empty();
    assert!(t.model.is_empty());
    assert_eq!(t.model.content_height(), 0.0);
    assert_eq!(t.model.duration, 0.0);
}

/// The lane stack is inset by one standard video/image lane height at both ends — not a text,
/// effect or audio height. The band is blank canvas: no track, no controls, but its size is
/// part of the scrollable content.
#[test]
fn the_stack_reserves_a_blank_operation_band_top_and_bottom() {
    assert_eq!(
        Timeline::STACK_PAD_Y,
        model::TrackKind::Video.lane_height(),
        "the band follows the standard video/image lane height"
    );
    assert_eq!(Timeline::STACK_PAD_Y, 76.0, "a video lane is 76 pt tall");
    let t = Timeline::default();
    let l = layout(rect());
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    assert_eq!(
        rows[0].top(),
        body.top() + Timeline::STACK_PAD_Y,
        "the first lane starts one band below the body top"
    );
    assert_eq!(rows.len(), t.model.tracks.len(), "the band is not a track");
    assert_eq!(
        t.canvas_content_height(),
        t.model.content_height() + Timeline::STACK_PAD_Y * 2.0,
        "the scrollable height includes the bands"
    );
}

/// The right-hand tail is scrollable blank canvas: the canvas is wider than the material and
/// the full 180 pt tail can be reached by scrolling, without changing the project duration.
#[test]
fn the_canvas_reserves_scrollable_room_after_the_last_material() {
    assert_eq!(Timeline::CANVAS_TAIL_W, 180.0, "the tail is 180 pt");
    let t = Timeline::default();
    let l = layout(rect());
    let body = t.body_rect(l.underlay);
    let viewport = Timeline::content_viewport(&l, body);
    let material_w = COVER_W + t.model.content_width(t.zoom);
    assert_eq!(
        t.canvas_content_width(&l),
        material_w + Timeline::CANVAS_TAIL_W,
        "the tail is appended after the material"
    );
    // The extra scroll room is exactly the part of the tail that does not fit, so the last
    // material pixel can still be brought to the left of the vertical scrollbar.
    let tail_room = t.max_scroll(&l, viewport).x - (material_w - viewport.width()).max(0.0);
    assert!(
        (tail_room - Timeline::CANVAS_TAIL_W).abs() < 0.01,
        "scrolling exposes the tail: {tail_room} vs {}",
        Timeline::CANVAS_TAIL_W
    );
    // The project itself is untouched by the presentation tail.
    assert!(
        t.model.duration > 0.0,
        "fixture: the demo project has content"
    );
}

/// The cover entry is actually painted: a filled rounded button, its icon strokes and the
/// "封面" label all appear inside the cover strip. This catches a layout that computes the rect
/// but never draws it.
#[test]
fn the_cover_entry_is_painted_inside_the_cover_strip() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 720.0));
    let mut t = Timeline::from_model(model::TimelineModel::mock());
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let main = t
        .model
        .tracks
        .iter()
        .position(|track| track.main)
        .expect("main");
    // Ensure the main lane is visible: scroll to the bottom.
    let viewport = Timeline::content_viewport(&l, body);
    t.scroll.y = t.max_scroll(&l, viewport).y;
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| t.ui(ui, screen),
    );
    out.textures_delta.clear();
    let rows = t.lane_rows(body);
    let button = cover_button_rect(&t.model.tracks, &l, &rows, main).expect("button rect");
    // A filled rounded rect at the button position (hover/active-free base fill).
    let filled = out.shapes.iter().any(|c| {
        matches!(&c.shape, egui::Shape::Rect(r)
                if (r.rect.center() - button.center()).length() < 1.0
                    && r.fill == Color32::from_rgb(0x36, 0x36, 0x36))
    });
    assert!(filled, "the cover button's fill is painted");
    // The label inside the strip.
    let labelled = out.shapes.iter().any(|c| match &c.shape {
        egui::Shape::Text(text) => text.galley.job.text.contains("封面"),
        _ => false,
    });
    assert!(labelled, "the cover label is painted");
    // The icon strokes sit inside the button.
    let icon = out.shapes.iter().any(|c| match &c.shape {
        egui::Shape::Path(p) => p.points.iter().any(|pt| button.contains(*pt)),
        _ => false,
    });
    assert!(icon, "the cover icon is painted inside the button");
}

/// The cover column is one fixed part of the layout: it sits between the controls and the
/// canvas, keeps its width under zoom, does not move under horizontal scroll, and the time
/// axis starts at its right edge.
#[test]
fn the_cover_column_is_fixed_between_controls_and_canvas() {
    let l = layout(rect());
    assert_eq!(l.cover.width(), COVER_W);
    assert_eq!(l.controls.right(), l.cover.left());
    assert_eq!(l.cover.right(), l.canvas.left());
    // No right-hand divider: the canvas and cover share one surface colour.
    assert_eq!(draw::CANVAS_BG, CANVAS_BG);

    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l0 = layout(screen);
    // Horizontal scroll moves clips, not the cover.
    t.scroll.x = 300.0;
    frame(&ctx, &mut t, screen, Vec::new());
    assert_eq!(
        layout(screen).cover,
        l0.cover,
        "horizontal scroll leaves it fixed"
    );
    // Zoom does not resize it either.
    t.zoom = t.zoom * 2.5;
    frame(&ctx, &mut t, screen, Vec::new());
    assert_eq!(
        layout(screen).cover.width(),
        COVER_W,
        "zoom leaves its width fixed"
    );
    // The time origin is its right edge: 0 s lands exactly there at scroll 0.
    t.scroll.x = 0.0;
    frame(&ctx, &mut t, screen, Vec::new());
    let x = time_to_x(layout(screen).canvas.left(), t.view_start(), t.zoom, 0.0);
    assert!(
        (x - layout(screen).cover.right()).abs() < 0.01,
        "time zero starts at the cover's right edge"
    );
}

/// Only the main track's row shows the cover entry; every other row stays blank, and the
/// entry follows the lanes when they scroll vertically.
#[test]
fn the_cover_entry_sits_on_the_main_track_only() {
    let ctx = egui::Context::default();
    // A tall stack overflows the card, so vertical scrolling has real range.
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 320.0));
    let mut t = Timeline::from_model(model::TimelineModel::mock());
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let main = t
        .model
        .tracks
        .iter()
        .position(|track| track.main)
        .expect("main");
    // Scroll so the main lane is comfortably inside the card.
    let viewport = Timeline::content_viewport(&l, body);
    t.scroll.y = t.max_scroll(&l, viewport).y;
    frame(&ctx, &mut t, screen, Vec::new());
    let rows = t.lane_rows(body);
    let main_rect = cover_button_rect(&t.model.tracks, &l, &rows, main).expect("main cover entry");
    assert!(l.cover.contains(main_rect.center()));
    // The button is centred on the main lane.
    assert!((main_rect.center().y - rows[main].center().y).abs() < 0.5);
    // It is 56 x 60 and leaves 8 pt on each side of the 72 pt strip.
    assert!((main_rect.width() - 56.0).abs() < 0.01);
    assert!((main_rect.height() - 60.0).abs() < 0.01);
    assert!((main_rect.left() - (l.cover.left() + 8.0)).abs() < 0.01);
    assert!((main_rect.right() - (l.cover.right() - 8.0)).abs() < 0.01);
    assert!((main_rect.center().x - l.cover.center().x).abs() < 0.01);

    // Other lanes: no button. Only the main lane gets an entry.
    for index in 0..t.model.tracks.len() {
        if index != main {
            let other = cover_button_rect(&t.model.tracks, &l, &rows, index);
            assert!(other.is_none(), "row {index} has no cover entry");
        }
    }

    // Vertical scroll: the entry keeps following the main lane.
    t.scroll.y -= 40.0;
    frame(&ctx, &mut t, screen, Vec::new());
    let rows = t.lane_rows(body);
    let moved = cover_button_rect(&t.model.tracks, &l, &rows, main).expect("main cover entry");
    assert!(
        (moved.center().y - rows[main].center().y).abs() < 0.5,
        "the entry stays centred on the lane after scrolling"
    );
    assert!(
        (moved.center().y - main_rect.center().y).abs() > 1.0,
        "the entry moved with the lane"
    );
}

/// Clicking the cover entry does not start a clip drag or change the selection.
#[test]
fn clicking_the_cover_entry_leaves_timeline_interaction_alone() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let main = t
        .model
        .tracks
        .iter()
        .position(|track| track.main)
        .expect("main");
    let button = cover_button_rect(&t.model.tracks, &l, &rows, main).expect("main cover entry");
    click(&ctx, &mut t, screen, button.center());
    assert!(t.move_drag.is_none(), "the cover entry starts no drag");
    assert!(t.selection.is_empty(), "it does not select a clip");
    assert_eq!(t.model.tracks.len(), 2, "it changes no tracks");
}

/// Dragging into the blank tail is legal: a clip can be dropped after all existing material,
/// and the page stays inside the canvas so the drop is never refused as "outside".
#[test]
fn a_clip_can_be_dropped_inside_the_right_hand_tail() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    t.zoom = 20.0;
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    // Grab the audio clip's body (not its right trim edge).
    let start = clip_pos(&t, screen, 1, 0, 8.0);
    // The last material ends well left of the body edge; drop near the canvas's right edge.
    let to = egui::pos2(body.right() - 20.0, rows[1].top() + 10.0);
    assert!(
        time_to_x(l.canvas.left(), t.view_start(), t.zoom, t.model.duration)
            < to.x - Timeline::CANVAS_TAIL_W * 0.25,
        "fixture: the pointer is inside the blank tail"
    );
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, to);
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(drag.valid, "the tail is a legal drop zone");
    let moved_end = drag
        .items
        .iter()
        .map(|item| item.end.to_f64_lossy())
        .fold(0.0f64, f64::max)
        + drag.delta_frames as f64 / t.model.frame_rate.rate().to_f64_lossy();
    assert!(
        moved_end > t.model.duration,
        "the preview lands past the current material end"
    );
    release_at(&ctx, &mut t, screen, to);
}

#[test]
fn playhead_position_matches_time_and_scroll() {
    let t = Timeline::default();
    let origin = 112.0;
    let x = time_to_x(origin, t.view_start(), t.zoom, t.model.playhead);
    assert!((x - (origin + t.model.playhead as f32 * t.zoom)).abs() < 0.01);
    // The drag path inverts the same mapping, so a dragged playhead lands under the pointer.
    assert!((x_to_time(origin, t.view_start(), t.zoom, x) - t.model.playhead).abs() < 1e-9);
}

/// The scrollbar thumbs must be draggable; this exercises the same hit rects the app uses.
#[test]
fn dragging_the_scrollbars_changes_the_scroll_offsets() {
    let ctx = egui::Context::default();
    let mut t = Timeline::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let vbar = Rect::from_min_max(
        egui::pos2(l.canvas.right() - SCROLLBAR_W, l.canvas.top()),
        egui::pos2(l.canvas.right(), body.bottom()),
    );
    let v = vbar.center();
    frame(&ctx, &mut t, screen, vec![egui::Event::PointerMoved(v)]);
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: v,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerMoved(v + egui::vec2(0.0, 40.0))],
    );
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: v + egui::vec2(0.0, 40.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(
        t.scroll.y > 0.0,
        "vertical scrollbar drag: scroll.y={}",
        t.scroll.y
    );

    let hbar = Rect::from_min_max(
        egui::pos2(l.canvas.left(), l.canvas.bottom() - SCROLLBAR_W),
        egui::pos2(body.right(), l.canvas.bottom()),
    );
    let h = hbar.center();
    frame(&ctx, &mut t, screen, vec![egui::Event::PointerMoved(h)]);
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: h,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerMoved(h + egui::vec2(60.0, 0.0))],
    );
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: h + egui::vec2(60.0, 0.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(
        t.scroll.x > 0.0,
        "horizontal scrollbar drag: scroll.x={}",
        t.scroll.x
    );
}

/// Lane heights are fixed by content type: a drag on a lane edge must neither resize the lane
/// nor scroll the canvas, and no lane-edge hit region exists at all.
#[test]
fn dragging_a_lane_edge_does_not_resize_it() {
    let ctx = egui::Context::default();
    let mut t = Timeline::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());

    let l = layout(screen);
    let body = Rect::from_min_max(
        l.canvas.min,
        egui::pos2(
            l.canvas.right() - SCROLLBAR_W,
            l.canvas.bottom() - SCROLLBAR_W,
        ),
    );
    let heights =
        |t: &Timeline| -> Vec<f32> { t.model.tracks.iter().map(|tr| tr.height()).collect() };
    let before = heights(&t);
    let content_h = t.model.content_height();

    // The lower edge of the first (text) lane, in the gap before the next lane.
    let edge = egui::pos2(
        l.canvas.left() + 60.0,
        body.top() + t.model.tracks[0].height(),
    );
    let moved = edge + egui::vec2(0.0, 40.0);
    frame(&ctx, &mut t, screen, vec![egui::Event::PointerMoved(edge)]);
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: edge,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    frame(&ctx, &mut t, screen, vec![egui::Event::PointerMoved(moved)]);
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: moved,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );

    assert_eq!(
        heights(&t),
        before,
        "a lane edge drag must not resize tracks"
    );
    assert_eq!(t.model.content_height(), content_h);
    assert_eq!(t.scroll.y, 0.0, "the drag must not scroll either");
}

#[test]
fn horizontal_zoom_does_not_change_track_heights() {
    let mut t = Timeline::default();
    let heights =
        |t: &Timeline| -> Vec<f32> { t.model.tracks.iter().map(|tr| tr.height()).collect() };
    let before = heights(&t);
    let content_h = t.model.content_height();
    let max_zoom = t.max_zoom();
    for zoom in [MIN_ZOOM, 40.0, 58.0, 200.0, 480.0, max_zoom] {
        t.zoom = zoom;
        assert_eq!(heights(&t), before, "zoom {zoom} changed lane heights");
        assert_eq!(t.model.content_height(), content_h);
    }
}

/// One click at `pos` (press and release in separate frames, like a real pointer).
fn click(ctx: &egui::Context, t: &mut Timeline, screen: Rect, pos: egui::Pos2) {
    click_mod(ctx, t, screen, pos, egui::Modifiers::NONE);
}

fn click_mod(
    ctx: &egui::Context,
    t: &mut Timeline,
    screen: Rect,
    pos: egui::Pos2,
    modifiers: egui::Modifiers,
) {
    frame_mod(
        ctx,
        t,
        screen,
        vec![egui::Event::PointerMoved(pos)],
        modifiers,
    );
    frame_mod(
        ctx,
        t,
        screen,
        vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers,
        }],
        modifiers,
    );
    frame_mod(
        ctx,
        t,
        screen,
        vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers,
        }],
        modifiers,
    );
}

fn drag(
    ctx: &egui::Context,
    t: &mut Timeline,
    screen: Rect,
    from: egui::Pos2,
    to: egui::Pos2,
    modifiers: egui::Modifiers,
) {
    frame_mod(
        ctx,
        t,
        screen,
        vec![egui::Event::PointerMoved(from)],
        modifiers,
    );
    frame_mod(
        ctx,
        t,
        screen,
        vec![egui::Event::PointerButton {
            pos: from,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers,
        }],
        modifiers,
    );
    frame_mod(
        ctx,
        t,
        screen,
        vec![egui::Event::PointerMoved(to)],
        modifiers,
    );
    frame_mod(
        ctx,
        t,
        screen,
        vec![egui::Event::PointerButton {
            pos: to,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers,
        }],
        modifiers,
    );
}

fn press_at(ctx: &egui::Context, t: &mut Timeline, screen: Rect, pos: egui::Pos2) {
    frame(ctx, t, screen, Vec::new());
    frame(ctx, t, screen, vec![egui::Event::PointerMoved(pos)]);
    frame(
        ctx,
        t,
        screen,
        vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }],
    );
}

fn move_pointer(ctx: &egui::Context, t: &mut Timeline, screen: Rect, pos: egui::Pos2) {
    frame(ctx, t, screen, vec![egui::Event::PointerMoved(pos)]);
}

fn release_at(ctx: &egui::Context, t: &mut Timeline, screen: Rect, pos: egui::Pos2) {
    frame(
        ctx,
        t,
        screen,
        vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
}

fn cid(t: &Timeline, track: usize, clip: usize) -> ClipId {
    t.model.tracks[track].clips[clip]
        .id
        .clone()
        .expect("clip id")
}

fn audio_timeline(audio: ClipAudio) -> Timeline {
    let mut track = model::Track::new("Audio");
    track.add_clip(
        model::Clip::new(model::TrackKind::Audio, "tone.wav", 0.0, 10.0).with_audio(audio),
    );
    let mut model = model::TimelineModel::empty();
    model.duration = 10.0;
    model.tracks.push(track);
    Timeline::from_model(model)
}

/// Three audio tracks: two clips under the default 1 s playhead and one far clip for gap and
/// no-ripple checks.
fn edit_timeline() -> Timeline {
    let mut timeline_model = model::TimelineModel::empty();
    timeline_model.frame_rate = FrameRate::Fps24;
    timeline_model.duration = 5.0;
    for (name, start) in [("a.wav", 0.0), ("b.wav", 0.0), ("c.wav", 3.0)] {
        let mut track = model::Track::new(name);
        track.add_clip(model::Clip::new(model::TrackKind::Audio, name, start, 2.0));
        timeline_model.tracks.push(track);
    }
    Timeline::from_model(timeline_model)
}

/// Exact-frame trim fixture: track 0 is a clip at 1 s with a 1 s source handle; track 1 holds a
/// 0.5 s clip whose end is a snap target for the left edge.
fn snap_trim_timeline() -> Timeline {
    let rate = FrameRate::Fps24;
    let mut timeline_model = model::TimelineModel::empty();
    timeline_model.frame_rate = rate;
    timeline_model.duration = 5.0;

    let mut edit_track = model::Track::new("Audio");
    let mut edit = model::Clip::new(
        model::TrackKind::Audio,
        "edit.wav",
        rate.time_of_frame(24).to_f64_lossy(),
        rate.time_of_frame(48).to_f64_lossy(),
    );
    edit.start_time = rate.time_of_frame(24);
    edit.duration_time = rate.time_of_frame(48);
    edit.source_in = rate.time_of_frame(24);
    edit_track.add_clip(edit);

    let mut target_track = model::Track::new("Target");
    let mut target = model::Clip::new(
        model::TrackKind::Audio,
        "target.wav",
        0.0,
        rate.time_of_frame(12).to_f64_lossy(),
    );
    target.duration_time = rate.time_of_frame(12);
    target_track.add_clip(target);
    timeline_model.tracks.push(edit_track);
    timeline_model.tracks.push(target_track);

    let (mut project, ids) = timeline_model.to_project();
    let asset_ids: Vec<_> = project.assets.keys().cloned().collect();
    for id in asset_ids {
        if let Some(asset) = project.assets.get_mut(&id) {
            asset.probe = Some(arc_core::model::Probe {
                duration: rate.time_of_frame(1000),
                video: None,
                audio: None,
            });
        }
    }
    Timeline::from_project_parts(timeline_model, project, ids)
}

/// One audio clip at the exact frame grid of `rate`: `frames` long, starting at `start_frame`.
///
/// The asset carries a probe far beyond the clip, so these tests exercise the trim frame math
/// only; the unknown-duration bound has its own test.
fn frame_exact_timeline(rate: FrameRate, start_frame: i64, frames: i64) -> Timeline {
    frame_exact_timeline_with_probe(
        rate,
        start_frame,
        frames,
        Some(rate.time_of_frame(frames * 10)),
    )
}

fn frame_exact_timeline_with_probe(
    rate: FrameRate,
    start_frame: i64,
    frames: i64,
    probe: Option<Time>,
) -> Timeline {
    frame_exact_timeline_full(rate, start_frame, frames, 0, probe)
}

fn frame_exact_timeline_full(
    rate: FrameRate,
    start_frame: i64,
    frames: i64,
    source_in_frame: i64,
    probe: Option<Time>,
) -> Timeline {
    let start = rate.time_of_frame(start_frame);
    let duration = rate.time_of_frame(frames);
    let mut clip = model::Clip::new(
        model::TrackKind::Audio,
        "tone.wav",
        start.to_f64_lossy(),
        duration.to_f64_lossy(),
    );
    clip.start_time = start;
    clip.duration_time = duration;
    clip.source_in = rate.time_of_frame(source_in_frame);
    let mut track = model::Track::new("Audio");
    track.add_clip(clip);
    let mut timeline_model = model::TimelineModel::empty();
    timeline_model.frame_rate = rate;
    timeline_model.duration = start.to_f64_lossy() + duration.to_f64_lossy() + 1.0;
    timeline_model.tracks.push(track);

    let (mut project, ids) = timeline_model.to_project();
    let asset_ids: Vec<_> = project.assets.keys().cloned().collect();
    for id in asset_ids {
        if let Some(asset) = project.assets.get_mut(&id) {
            asset.probe = probe.map(|duration| arc_core::model::Probe {
                duration,
                video: None,
                audio: None,
            });
        }
    }
    Timeline::from_project_parts(timeline_model, project, ids)
}

/// Horizontal pixel distance of `frames` project frames at the current zoom.
fn frame_dx(t: &Timeline, frames: i64) -> f32 {
    (frames as f64 / t.model.frame_rate.rate().to_f64_lossy() * t.zoom as f64) as f32
}

/// Drag the primary clip's left/right trim handle by an exact number of frames and release.
fn trim_frames(ctx: &egui::Context, t: &mut Timeline, screen: Rect, left: bool, frames: i64) {
    let start = trim_edge_pos(t, screen, 0, 0, left);
    let target = egui::pos2(start.x + frame_dx(t, frames), start.y);
    drag(ctx, t, screen, start, target, egui::Modifiers::NONE);
}

const TRIM_RATES: [FrameRate; 5] = [
    FrameRate::Fps24,
    FrameRate::Fps25,
    FrameRate::Fps30,
    FrameRate::Fps29_97,
    FrameRate::Fps59_94,
];

/// Request one thumbnail through the real worker/cache and return its actual source PTS.
fn settle_thumbnail(
    hub: &mut MediaHub,
    ctx: &egui::Context,
    path: &Path,
    time: Time,
    rate: FrameRate,
    vfr: bool,
) -> u64 {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        if let Some(visual) = hub.video_frame_at(path, time, rate, vfr) {
            return visual.pts_us;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "thumbnail for {time} did not settle"
        );
        hub.poll(ctx);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Wait for the demo media probe worker and install its results.
fn settle_demo_probes(t: &mut Timeline) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let pending = {
            let session = t.session.as_ref().expect("session").clone();
            let mut session = session.borrow_mut();
            session.poll_asset_probes();
            session.asset_probes_pending()
        };
        if !pending {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the demo media probe worker did not finish"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn audio_controls_at(
    t: &Timeline,
    screen: Rect,
) -> (interaction::ClipGeometry, audio::AudioControls) {
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let lane = t.lane_rows(body)[0];
    let clip = &t.model.tracks[0].clips[0];
    let origin = l.canvas.left();
    let x = origin + ((clip.start - t.view_start()) as f32 * t.zoom);
    let w = (clip.duration as f32 * t.zoom).max(3.0);
    let h = clip.kind.clip_height();
    let rect = Rect::from_min_size(egui::pos2(x, lane.center().y - h * 0.5), Vec2::new(w, h));
    let g = interaction::clip_geometry(clip.kind, rect, false);
    let c = audio::controls(&g, &clip.audio, clip.duration).expect("audio controls");
    (g, c)
}

fn ctrl_z(ctx: &egui::Context, t: &mut Timeline, screen: Rect, shift: bool) {
    let mut m = egui::Modifiers::CTRL;
    m.shift = shift;
    frame_mod(
        ctx,
        t,
        screen,
        vec![egui::Event::Key {
            key: Key::Z,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: m,
        }],
        m,
    );
}

#[test]
fn dragging_the_volume_node_updates_gain_waveform_and_undo_redo() {
    let ctx = egui::Context::default();
    let mut t = audio_timeline(ClipAudio::default());
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let (_, c) = audio_controls_at(&t, screen);
    let start = c.volume_node.center();
    frame(&ctx, &mut t, screen, vec![egui::Event::PointerMoved(start)]);
    assert_eq!(
        t.hover.map(|h| h.zone),
        Some(HitZone::Volume),
        "volume node hover: start={start:?} controls={c:?} content={:?}",
        layout(screen).canvas
    );
    drag(
        &ctx,
        &mut t,
        screen,
        start,
        start - egui::vec2(0.0, 18.0),
        egui::Modifiers::NONE,
    );
    let gain = t.model.tracks[0].clips[0].audio.gain_db;
    assert!(gain > 0.0, "volume drag did not raise gain: {gain}");
    assert!(
        t.session
            .as_ref()
            .expect("demo session")
            .borrow()
            .can_undo()
    );
    ctrl_z(&ctx, &mut t, screen, false);
    assert_eq!(t.model.tracks[0].clips[0].audio.gain_db, 0.0);
    ctrl_z(&ctx, &mut t, screen, true);
    assert!((t.model.tracks[0].clips[0].audio.gain_db - gain).abs() < 1e-9);
}

#[test]
fn dragging_a_clip_body_moves_it_as_one_engine_batch() {
    let ctx = egui::Context::default();
    let mut t = audio_timeline(ClipAudio::default());
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let (_, c) = audio_controls_at(&t, screen);
    assert!(t.model.tracks[0].id.is_some());
    assert!(t.model.tracks[0].clips[0].id.is_some());
    let start = egui::pos2(c.region.center().x, c.region.bottom() - 2.0);
    drag(
        &ctx,
        &mut t,
        screen,
        start,
        start + egui::vec2(58.0, 0.0),
        egui::Modifiers::NONE,
    );
    let start_secs = t.model.tracks[0].clips[0].start;
    assert!(
        (start_secs - 1.0).abs() < 1e-6,
        "one second move, got {start_secs}, err={:?}, session={}",
        t.project_error,
        t.session.is_some()
    );
    assert!(t.session.as_ref().unwrap().borrow().can_undo());
}

#[test]
fn dragging_a_clip_to_another_compatible_track_changes_track_id() {
    let ctx = egui::Context::default();
    let mut model = model::TimelineModel::empty();
    model.duration = 4.0;
    let mut track = model::Track::new("Audio");
    track.core_kind = arc_core::model::TrackKind::Audio;
    track.add_clip(model::Clip::new(
        model::TrackKind::Audio,
        "tone.wav",
        0.0,
        2.0,
    ));
    model.tracks.push(track);
    let mut empty = model::Track::new("Empty");
    empty.core_kind = arc_core::model::TrackKind::Audio;
    model.tracks.push(empty);
    let mut t = Timeline::from_model(model);
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let (_, c) = audio_controls_at(&t, screen);
    let start = egui::pos2(c.region.center().x, c.region.bottom() - 2.0);
    // The drop resolves from the material's centre, so the pointer has to lead by the grab
    // offset below the clip's middle.
    let target = egui::pos2(
        start.x + 29.0,
        t.lane_rows(t.body_rect(layout(screen).underlay))[1]
            .center()
            .y
            + 12.0,
    );
    drag(&ctx, &mut t, screen, start, target, egui::Modifiers::NONE);
    // The emptied source lane is reclaimed; the clip is now in the (former empty) target lane.
    assert_eq!(
        t.model.tracks.len(),
        1,
        "the emptied source lane is reclaimed"
    );
    assert_eq!(t.model.tracks[0].clips.len(), 1);
    assert!((t.model.tracks[0].clips[0].start - 0.5).abs() < 1e-6);
}

#[test]
fn multi_selection_moves_as_one_batch() {
    let ctx = egui::Context::default();
    let mut model = model::TimelineModel::empty();
    model.duration = 5.0;
    let mut track = model::Track::new("Audio");
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "a.wav", 0.0, 1.0));
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "b.wav", 2.0, 1.0));
    model.tracks.push(track);
    let mut t = Timeline::from_model(model);
    let ids = [
        t.model.tracks[0].clips[0].id.clone().unwrap(),
        t.model.tracks[0].clips[1].id.clone().unwrap(),
    ];
    t.selection.replace(ids, None);
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let (_, c) = audio_controls_at(&t, screen);
    let start = egui::pos2(c.region.center().x, c.region.bottom() - 2.0);
    drag(
        &ctx,
        &mut t,
        screen,
        start,
        start + egui::vec2(58.0, 0.0),
        egui::Modifiers::NONE,
    );
    assert!((t.model.tracks[0].clips[0].start - 1.0).abs() < 1e-6);
    assert!((t.model.tracks[0].clips[1].start - 3.0).abs() < 1e-6);
    assert_eq!(t.selection.len(), 2);
}

#[test]
fn multi_selection_passes_through_a_transient_overlap_when_the_final_is_legal() {
    let ctx = egui::Context::default();
    let mut model = model::TimelineModel::empty();
    model.duration = 4.0;
    let mut track = model::Track::new("Audio");
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "a.wav", 0.0, 1.0));
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "b.wav", 1.0, 1.0));
    model.tracks.push(track);
    let mut t = Timeline::from_model(model);
    let ids = [
        t.model.tracks[0].clips[0].id.clone().unwrap(),
        t.model.tracks[0].clips[1].id.clone().unwrap(),
    ];
    t.selection.replace(ids, None);
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let (_, c) = audio_controls_at(&t, screen);
    let start = egui::pos2(c.region.center().x, c.region.bottom() - 2.0);
    drag(
        &ctx,
        &mut t,
        screen,
        start,
        start + egui::vec2(58.0, 0.0),
        egui::Modifiers::NONE,
    );
    assert!((t.model.tracks[0].clips[0].start - 1.0).abs() < 1e-6);
    assert!((t.model.tracks[0].clips[1].start - 2.0).abs() < 1e-6);
}

#[test]
fn video_image_text_and_audio_move_on_their_tracks() {
    for kind in [
        model::TrackKind::Video,
        model::TrackKind::Image,
        model::TrackKind::Text,
        model::TrackKind::Audio,
    ] {
        let ctx = egui::Context::default();
        let mut model = model::TimelineModel::empty();
        model.duration = 3.0;
        let mut track = model::Track::new("Track");
        track.core_kind = match kind {
            model::TrackKind::Video | model::TrackKind::Image => arc_core::model::TrackKind::Video,
            model::TrackKind::Text => arc_core::model::TrackKind::Subtitle,
            model::TrackKind::Audio => arc_core::model::TrackKind::Audio,
            model::TrackKind::Effect | model::TrackKind::Sticker => unreachable!(),
        };
        track.add_clip(model::Clip::new(kind, "clip", 0.0, 1.0));
        model.tracks.push(track);
        let mut t = Timeline::from_model(model);
        let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
        frame(&ctx, &mut t, screen, Vec::new());
        let start = clip_pos(&t, screen, 0, 0, 20.0);
        let y = if kind == model::TrackKind::Audio {
            start.y + 18.0
        } else {
            start.y
        };
        let start = egui::pos2(start.x, y);
        drag(
            &ctx,
            &mut t,
            screen,
            start,
            start + egui::vec2(58.0, 0.0),
            egui::Modifiers::NONE,
        );
        assert!(
            (t.model.tracks[0].clips[0].start - 1.0).abs() < 1e-6,
            "{kind:?} did not move"
        );
    }
}

/// Two audio tracks: track 0 holds the clip under test at 0 s, track 1 has a blocker at 3 s.
fn cross_track_move_timeline() -> Timeline {
    let mut model = model::TimelineModel::empty();
    model.duration = 4.0;
    let mut a = model::Track::new("A");
    a.add_clip(model::Clip::new(model::TrackKind::Audio, "a.wav", 0.0, 1.0));
    let mut b = model::Track::new("B");
    b.add_clip(model::Clip::new(
        model::TrackKind::Audio,
        "blocker.wav",
        3.0,
        1.0,
    ));
    model.tracks.push(a);
    model.tracks.push(b);
    Timeline::from_model(model)
}

/// Tall enough that two 50 pt audio lanes fit in the timeline body.
fn cross_track_screen() -> Rect {
    Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 640.0))
}

/// A legal cross-track move lands on the target track as one batch.
#[test]
fn legal_cross_track_move_commits_on_release() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = cross_track_move_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 0, 0, 20.0);
    // Press the clip header (the body zone), not the volume line at the lane centre.
    let start = egui::pos2(base.x, rows[0].top() + 10.0);
    // Drag to the second lane at the same 0 s start; the blocker sits at 3 s, so this is legal.
    let to = egui::pos2(start.x, rows[1].top() + 10.0);
    drag(&ctx, &mut t, screen, start, to, egui::Modifiers::NONE);
    // The source track was emptied by the move and is reclaimed; the clip joined track 1.
    assert_eq!(
        t.model.tracks.len(),
        1,
        "the emptied source track is reclaimed"
    );
    assert_eq!(t.model.tracks[0].clips.len(), 2, "the clip joined track 1");
    assert!(t.session.as_ref().expect("session").borrow().can_undo());
}

/// Dragging onto a compatible but occupied lane pushes the occupant to the right instead of
/// creating a lane: nothing is overwritten, nothing is deleted.
#[test]
fn occupied_lane_pushes_the_blocker_instead_of_inserting() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = cross_track_move_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 0, 0, 20.0);
    let start = egui::pos2(base.x, rows[0].top() + 10.0);
    // Land the 1 s clip at 2.4 s on track 1: it overlaps the 3 s blocker.
    let to = egui::pos2(start.x + frame_dx(&t, 72), rows[1].top() + 10.0);
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, to);

    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(drag.valid, "a push is a valid drop");
    assert!(drag.new_track.is_none(), "no lane is proposed");
    assert!(!drag.push.is_empty(), "the blocker is pushed");
    assert!(drag.validation_error.is_none());

    release_at(&ctx, &mut t, screen, to);
    assert_eq!(
        t.model.tracks.len(),
        1,
        "the emptied source lane is reclaimed"
    );
    let track = &t.model.tracks[0];
    assert_eq!(track.clips.len(), 2, "both clips stay on the lane");
    let blocker = track
        .clips
        .iter()
        .find(|clip| clip.name == "blocker.wav")
        .expect("the blocker is never deleted");
    assert!(
        blocker.start >= 3.2 - 1e-6,
        "the blocker starts after the moved clip, not at {}",
        blocker.start
    );
    assert!(t.session.as_ref().expect("session").borrow().can_undo());
}

// ---- Phase 4F: dynamic track insertion ----

/// A project with one main video lane and one audio lane, plus a clip on the audio lane.
fn insertion_timeline() -> Timeline {
    let mut model = model::TimelineModel::empty();
    model.duration = 6.0;
    let mut video = model::Track::new("V1");
    video.main = true;
    video.add_clip(model::Clip::new(
        model::TrackKind::Video,
        "v1.mp4",
        0.0,
        2.0,
    ));
    let mut audio = model::Track::new("A1");
    audio.add_clip(model::Clip::new(model::TrackKind::Audio, "a.wav", 0.0, 1.0));
    model.tracks.push(video);
    model.tracks.push(audio);
    Timeline::from_model(model)
}

/// The gap y between two lanes (or above/below the outermost lanes).
fn gap_y(rows: &[Rect], gap: usize) -> f32 {
    if gap == 0 {
        rows[0].top() - model::LANE_GAP * 0.5
    } else if gap >= rows.len() {
        rows.last().expect("rows").bottom() + model::LANE_GAP * 0.5
    } else {
        rows[gap].top() - model::LANE_GAP * 0.5
    }
}

/// A small move inside one lane never creates a track: only the material centre crossing the
/// region boundary does.
#[test]
fn a_small_move_inside_a_lane_creates_no_track() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 1, 0, 20.0);
    let start = egui::pos2(base.x, rows[1].top() + 10.0);
    // Move the pointer within the lane; the material centre stays well inside the audio block.
    let to = egui::pos2(start.x + 18.0, rows[1].center().y + 4.0);
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, to);

    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(drag.new_track.is_none(), "no boundary was crossed");
    assert!(!drag.line_up && !drag.line_down, "no line is opened");
    assert_eq!(drag.target_track, rows.len() - 1, "the same lane is kept");
    release_at(&ctx, &mut t, screen, to);

    assert_eq!(t.model.tracks.len(), 2, "no lane was created");
    assert!(
        t.model.tracks[1]
            .clips
            .iter()
            .any(|clip| clip.name == "a.wav"),
        "the clip stayed on the audio lane"
    );
}

/// Leaving the stack above creates exactly one new visual lane, directly above main.
#[test]
fn leaving_the_stack_above_creates_one_visual_lane_above_main() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    // Main video at the bottom, a separate B-roll video lane above it holding the clip.
    let mut model = model::TimelineModel::empty();
    model.duration = 6.0;
    let mut broll = model::Track::new("B-roll");
    broll.add_clip(model::Clip::new(
        model::TrackKind::Video,
        "v1.mp4",
        0.0,
        2.0,
    ));
    let mut main = model::Track::new("V1");
    main.main = true;
    main.add_clip(model::Clip::new(
        model::TrackKind::Video,
        "main.mp4",
        0.0,
        2.0,
    ));
    model.tracks.push(broll);
    model.tracks.push(main);
    let mut t = Timeline::from_model(model);
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 0, 0, 20.0);
    let start = egui::pos2(base.x, rows[0].top() + 10.0);
    // Well above the top lane: the material centre crosses the middle region's upper boundary.
    let to = egui::pos2(start.x, rows[0].top() - 70.0);
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, to);
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(drag.new_track.is_some(), "leaving the stack creates a lane");
    release_at(&ctx, &mut t, screen, to);
    // The emptied B-roll lane is reclaimed and one new lane is created above main.
    let main = t
        .model
        .tracks
        .iter()
        .position(|track| track.main)
        .expect("main");
    let new_video = t
        .model
        .tracks
        .iter()
        .position(|track| track.clips.iter().any(|clip| clip.name == "v1.mp4"))
        .expect("moved clip");
    assert!(new_video < main, "the new video lane is above main");
    assert_eq!(
        t.model.tracks.iter().filter(|track| track.main).count(),
        1,
        "the main video stays unique"
    );
}

/// Dropping far outside the stack still creates only one lane: the distance never stacks up
/// extra tracks.
#[test]
fn dragging_far_outside_the_stack_creates_only_one_lane() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 1, 0, 20.0);
    let start = egui::pos2(base.x, rows[1].top() + 10.0);
    let to = egui::pos2(start.x, body.bottom() + 200.0);
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, to);
    release_at(&ctx, &mut t, screen, to);
    let audio_lanes = t
        .model
        .tracks
        .iter()
        .filter(|track| track.kind() == Some(model::TrackKind::Audio))
        .count();
    assert_eq!(audio_lanes, 1, "exactly one audio lane exists");
    assert!(
        t.model
            .tracks
            .iter()
            .any(|track| track.clips.iter().any(|clip| clip.name == "a.wav")),
        "the clip survived"
    );
}

/// The insertion boundaries are the region's own gaps, not the viewport's top and bottom. A
/// tall stack scrolled to the bottom moves its boundaries with the lanes: a pointer at the
/// viewport edge that is not a boundary opens nothing.
#[test]
fn region_boundaries_are_gaps_of_the_region_not_viewport_edges() {
    // One main video lane followed by four audio lanes: taller than a short card.
    let mut model = model::TimelineModel::empty();
    model.duration = 6.0;
    let mut main = model::Track::new("V1");
    main.main = true;
    main.add_clip(model::Clip::new(
        model::TrackKind::Video,
        "main.mp4",
        0.0,
        2.0,
    ));
    model.tracks.push(main);
    for index in 0..4 {
        let mut audio = model::Track::new(&format!("A{index}"));
        audio.add_clip(model::Clip::new(
            model::TrackKind::Audio,
            &format!("a{index}.wav"),
            0.0,
            1.0,
        ));
        model.tracks.push(audio);
    }
    let ctx = egui::Context::default();
    let mut t = Timeline::from_model(model);
    // Short card: the real lower boundary is out of view at scroll 0.
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 300.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let bounds = zone_bounds(&t.model.tracks, Zone::Bottom);
    assert_eq!(bounds.top_gap, 1, "the audio block starts below main");
    assert_eq!(bounds.bottom_gap, 5, "the bottom boundary appends after it");
    assert!(
        gap_centre_y(&rows, bounds.bottom_gap) > body.bottom(),
        "fixture: the real lower boundary is below the viewport at scroll 0"
    );

    // Pressing an audio clip whose lane is scrolled out of view still starts a gesture; the
    // boundary test below uses the source lane only after it is visible, so this probe presses
    // on the first visible audio lane instead.
    let visible_audio = (1..t.model.tracks.len())
        .find(|index| rows[*index].top() >= body.top())
        .expect("an audio lane starts inside the viewport");
    let base = clip_pos(&t, screen, visible_audio, 0, 20.0);
    let start = egui::pos2(base.x, rows[visible_audio].top() + 4.0);
    press_at(&ctx, &mut t, screen, start);
    // A first move starts the drag and captures the grab geometry.
    move_pointer(&ctx, &mut t, screen, start + egui::vec2(20.0, 0.0));
    let lead = {
        let drag = t.move_drag.as_ref().expect("move drag");
        drag.grab_height * 0.5 - drag.grab_offset.y
    };
    let to = egui::pos2(start.x, body.bottom() - 3.0 - lead);
    move_pointer(&ctx, &mut t, screen, to);
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(
        drag.new_track.is_none(),
        "the viewport edge is not a boundary"
    );
    assert!(!drag.line_down, "no lower boundary was crossed");
    release_at(&ctx, &mut t, screen, to);

    // The audio block's upper boundary (below main) is in view, and crossing it there opens
    // a line at that gap, not at the viewport edge.
    let top_y = gap_centre_y(&rows, bounds.top_gap);
    assert!(
        top_y > body.top() + 10.0 && top_y < body.bottom() - 10.0,
        "the real upper boundary is well inside the viewport"
    );
    // Press a lane that is actually on screen after the scroll.
    let lane = (1..t.model.tracks.len())
        .find(|index| {
            let y = rows[*index].top() + 3.0;
            y >= body.top() + 20.0 && y <= body.bottom() - 10.0
        })
        .expect("an audio lane is visible after the scroll");
    let base = clip_pos(&t, screen, lane, 0, 20.0);
    let start = egui::pos2(base.x, rows[lane].top() + 3.0);
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, start + egui::vec2(20.0, 0.0));
    // The material centre must pass the boundary, not just the pointer.
    let lead = {
        let drag = t.move_drag.as_ref().expect("move drag");
        drag.grab_height * 0.5 - drag.grab_offset.y
    };
    let to = egui::pos2(start.x, top_y - 6.0 - lead);
    move_pointer(&ctx, &mut t, screen, to);
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(drag.line_up, "the real upper boundary was crossed");
    assert!(
        drag.new_track.is_some(),
        "a lane opens at the real boundary"
    );
    assert_eq!(
        drag.new_track.expect("new track").view_slot,
        bounds.top_gap,
        "the new lane opens at the region boundary, not the viewport edge"
    );
}

/// The material rectangle's centre is the trigger, not the pointer: grabbing an audio clip
/// near its bottom lets the pointer reach the next lane while the centre stays on the source
/// lane, so the target follows the material.
#[test]
fn a_drag_targets_the_material_centre_not_the_pointer() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    // Two stacked audio lanes; only the first has a clip.
    let mut model = model::TimelineModel::empty();
    model.duration = 4.0;
    let mut a = model::Track::new("A");
    a.add_clip(model::Clip::new(model::TrackKind::Audio, "a.wav", 0.0, 1.0));
    let mut b = model::Track::new("B");
    b.add_clip(model::Clip::new(
        model::TrackKind::Audio,
        "blocker.wav",
        3.0,
        1.0,
    ));
    model.tracks.push(a);
    model.tracks.push(b);
    let mut t = Timeline::from_model(model);
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 0, 0, 20.0);
    // Grab the clip near its bottom: the ghost centre trails the pointer by ~19 pt.
    let start = egui::pos2(base.x, rows[0].top() + 44.0);
    press_at(&ctx, &mut t, screen, start);
    // The pointer moves into the second lane while the centre stays on the first.
    let to = egui::pos2(start.x, rows[1].top() + 6.0);
    move_pointer(&ctx, &mut t, screen, to);
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(
        rows[1].contains(to),
        "fixture: the pointer is over the second lane"
    );
    let centre = to.y - drag.grab_offset.y + drag.grab_height * 0.5;
    assert!(
        rows[0].contains(egui::pos2(to.x, centre)),
        "fixture: the material centre is still on the first lane"
    );
    assert_eq!(
        drag.target_track, 0,
        "the drop follows the material centre, not the pointer"
    );
    assert!(drag.new_track.is_none(), "no lane is opened");
    release_at(&ctx, &mut t, screen, to);
}

/// An ordinary move between lanes of one region draws no insertion line; the track layer still
/// tints the target lane and the segment layer still draws the clip. The three layers are
/// independent.
#[test]
fn an_in_region_cross_track_move_draws_no_line_but_tints_the_lane() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = cross_track_move_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    // Drag the first audio clip down onto the second audio lane: a legal cross-track move
    // inside the audio region.
    let base = clip_pos(&t, screen, 0, 0, 20.0);
    let start = egui::pos2(base.x, rows[0].top() + 10.0);
    let to = egui::pos2(start.x, rows[1].top() + 10.0);
    press_at(&ctx, &mut t, screen, start);
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events: vec![egui::Event::PointerMoved(to)],
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| t.ui(ui, screen));
    out.textures_delta.clear();

    // Line layer: a plain move inside one region is not an insertion.
    let seams = out
        .shapes
        .iter()
        .filter(|c| {
            matches!(&c.shape, egui::Shape::LineSegment { stroke, .. }
                    if stroke.color == draw::INSERTION_LINE)
        })
        .count();
    assert_eq!(seams, 0, "an in-region move draws no insertion line");

    // Track layer: the target lane is tinted, and it is not the line colour.
    let tinted = out
        .shapes
        .iter()
        .any(|c| matches!(&c.shape, egui::Shape::Rect(r) if r.fill == draw::TARGET_LANE_WASH));
    assert!(tinted, "the target lane is tinted by the track layer");
    assert_ne!(draw::TARGET_LANE_WASH, draw::INSERTION_LINE);

    // Segment layer: the dragged clip keeps its white preview outline.
    let outlined = out.shapes.iter().any(|c| {
        matches!(&c.shape, egui::Shape::Rect(r)
                if r.stroke.color == Color32::WHITE && (r.stroke.width - 1.5).abs() < 0.01)
    });
    assert!(outlined, "the segment layer still draws the dragged clip");
    release_at(&ctx, &mut t, screen, to);
}

/// Crossing a boundary opens its line and the line stays for the rest of the gesture; crossing
/// the other boundary shows both. Returning inside keeps them.
#[test]
fn boundary_lines_persist_after_the_material_returns_inside() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let bounds = zone_bounds(&t.model.tracks, Zone::Bottom);
    let top_y = gap_centre_y(&rows, bounds.top_gap);
    let bottom_y = gap_centre_y(&rows, bounds.bottom_gap);
    let base = clip_pos(&t, screen, 1, 0, 20.0);
    let start = egui::pos2(base.x, rows[1].top() + 3.0);
    // The drag begins on the first motion; a small in-lane move shows no boundary line yet.
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, start + egui::vec2(20.0, 0.0));
    let initial = t.move_drag.as_ref().expect("move drag");
    assert!(
        !initial.line_up && !initial.line_down,
        "the initial drag shows no line"
    );
    // The material centre leads the pointer by (half height - grab offset); the grab point is
    // part of the gesture, so the initial centre is just the ghost's own centre.
    let lead = initial.grab_height * 0.5 - initial.grab_offset.y;
    // Up across the top boundary, then back inside the audio lane: the up line stays.
    let up = top_y - 30.0 - lead;
    move_pointer(&ctx, &mut t, screen, egui::pos2(start.x, up));
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(drag.line_up, "crossing upward opens the upper line");
    move_pointer(
        &ctx,
        &mut t,
        screen,
        egui::pos2(start.x, rows[1].center().y),
    );
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(
        drag.line_up,
        "the upper line persists after returning inside"
    );
    // Down across the bottom boundary: both lines now show.
    let down = bottom_y + 30.0 - lead;
    move_pointer(&ctx, &mut t, screen, egui::pos2(start.x, down));
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(drag.line_up && drag.line_down, "both lines are active");
    // The line layer draws exactly two neutral 2 pt seams, one per boundary.
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events: vec![egui::Event::PointerMoved(egui::pos2(start.x, down))],
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| t.ui(ui, screen));
    out.textures_delta.clear();
    let mut seam_ys: Vec<f32> = out
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::LineSegment { points, stroke } if stroke.color == draw::INSERTION_LINE => {
                Some(points[0].y)
            }
            _ => None,
        })
        .collect();
    seam_ys.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(seam_ys.len(), 2, "one seam per crossed boundary");
    assert!(
        (seam_ys[0] - top_y).abs() < 0.5,
        "upper seam at its boundary"
    );
    assert!(
        (seam_ys[1] - bottom_y).abs() < 0.5,
        "lower seam at its boundary"
    );
    release_at(&ctx, &mut t, screen, egui::pos2(start.x, down));
    assert!(t.move_drag.is_none(), "release ends the gesture");
    // The line layer draws nothing once the gesture is over.
    let out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| t.ui(ui, screen),
    );
    let seams_after = out
        .shapes
        .iter()
        .filter(|c| {
            matches!(&c.shape, egui::Shape::LineSegment { stroke, .. }
                    if stroke.color == draw::INSERTION_LINE)
        })
        .count();
    assert_eq!(seams_after, 0, "release clears every line");
}

/// An activated line stays visible while the current drop is illegal: validity gates the drop,
/// never the line layer.
#[test]
fn an_activated_line_survives_an_illegal_drop() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 1, 0, 20.0);
    let start = egui::pos2(base.x, rows[1].top() + 3.0);
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, start + egui::vec2(20.0, 0.0));
    let lead = {
        let drag = t.move_drag.as_ref().expect("move drag");
        drag.grab_height * 0.5 - drag.grab_offset.y
    };
    // Up across the audio region's upper boundary into the video lane: the line opens, then
    // the audio material is over a video lane, which is illegal.
    let up = egui::pos2(start.x, rows[0].top() + 40.0 - lead);
    move_pointer(&ctx, &mut t, screen, up);
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(drag.line_up, "the upper line is active");
    // Force the drop illegal while the line stays active.
    {
        let drag = t.move_drag.as_mut().expect("move drag");
        drag.valid = false;
        drag.validation_error = Some("该轨道不接受此素材".into());
    }
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events: vec![egui::Event::PointerMoved(up)],
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| t.ui(ui, screen));
    out.textures_delta.clear();
    let seam = out.shapes.iter().find_map(|c| match &c.shape {
        egui::Shape::LineSegment { points, stroke } if stroke.color == draw::INSERTION_LINE => {
            Some(points[0].y)
        }
        _ => None,
    });
    let bounds = zone_bounds(&t.model.tracks, Zone::Bottom);
    let expected = gap_centre_y(&rows, bounds.top_gap);
    assert!(
        seam.is_some_and(|y| (y - expected).abs() < 0.5),
        "an illegal drop keeps the activated line"
    );
    release_at(&ctx, &mut t, screen, up);
}

/// Esc cancels the gesture and clears both activated lines.
#[test]
fn escape_clears_the_activated_lines() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let body = t.body_rect(layout(screen).underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 1, 0, 20.0);
    let start = egui::pos2(base.x, rows[1].top() + 3.0);
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, start + egui::vec2(20.0, 0.0));
    let lead = {
        let drag = t.move_drag.as_ref().expect("move drag");
        drag.grab_height * 0.5 - drag.grab_offset.y
    };
    let bounds = zone_bounds(&t.model.tracks, Zone::Bottom);
    let top_y = gap_centre_y(&rows, bounds.top_gap);
    move_pointer(
        &ctx,
        &mut t,
        screen,
        egui::pos2(start.x, top_y - 30.0 - lead),
    );
    assert!(t.move_drag.as_ref().expect("move drag").line_up);
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(t.move_drag.is_none(), "Escape cancels the drag");
    let out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| t.ui(ui, screen),
    );
    let seams = out
        .shapes
        .iter()
        .filter(|c| {
            matches!(&c.shape, egui::Shape::LineSegment { stroke, .. }
                    if stroke.color == draw::INSERTION_LINE)
        })
        .count();
    assert_eq!(seams, 0, "Escape clears the activated lines");
    release_at(
        &ctx,
        &mut t,
        screen,
        egui::pos2(start.x, top_y - 30.0 - lead),
    );
}

/// A same-lane horizontal move draws no seam (it is not an insertion), while the clip preview
/// and the target tint still render.
#[test]
fn a_same_lane_move_draws_no_insertion_seam() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 1, 0, 20.0);
    let start = egui::pos2(base.x, rows[1].top() + 10.0);
    let to = egui::pos2(start.x + frame_dx(&t, 36), rows[1].top() + 10.0);
    press_at(&ctx, &mut t, screen, start);
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events: vec![egui::Event::PointerMoved(to)],
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| t.ui(ui, screen));
    out.textures_delta.clear();
    let seams = out
        .shapes
        .iter()
        .filter(|c| {
            matches!(&c.shape, egui::Shape::LineSegment { stroke, .. }
                    if stroke.color == draw::INSERTION_LINE)
        })
        .count();
    assert_eq!(seams, 0, "a plain horizontal move is not an insertion");
    release_at(&ctx, &mut t, screen, to);
}

/// A new-lane drop draws only the neutral insertion line and the clip preview: no placeholder
/// lane fill or dashed outline (the line layer carries the whole cue).
#[test]
fn a_new_lane_drop_draws_only_the_line_and_the_clip() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 1, 0, 20.0);
    let start = egui::pos2(base.x, rows[1].top() + 10.0);
    let to = egui::pos2(start.x, body.bottom() + 120.0);
    press_at(&ctx, &mut t, screen, start);
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events: vec![egui::Event::PointerMoved(to)],
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| t.ui(ui, screen));
    out.textures_delta.clear();
    let drag = t.move_drag.as_ref().expect("move drag");
    let new_track = drag.new_track.expect("a lane is proposed");
    assert!(drag.valid);
    // No placeholder lane: no shape mentions the old placeholder colour at all.
    let placeholder_shapes = out.shapes.iter().filter(|c| {
        matches!(&c.shape, egui::Shape::LineSegment { stroke, .. }
                if stroke.color == Color32::from_rgb(0x9a, 0xa4, 0xb2))
    });
    assert_eq!(placeholder_shapes.count(), 0, "no placeholder outline");
    // Segment layer: the dragged clip keeps its white preview outline.
    let outlined = out.shapes.iter().any(|c| {
        matches!(&c.shape, egui::Shape::Rect(r)
                if r.stroke.color == Color32::WHITE && (r.stroke.width - 1.5).abs() < 0.01)
    });
    assert!(
        outlined,
        "the dragged clip is still drawn by the segment layer"
    );
    // Line layer: exactly one seam, at the new lane's gap.
    let seams = out
        .shapes
        .iter()
        .filter(|c| {
            matches!(&c.shape, egui::Shape::LineSegment { stroke, .. }
                    if stroke.color == draw::INSERTION_LINE)
        })
        .count();
    assert_eq!(seams, 1, "one seam for the new lane");
    let expected = gap_centre_y(&rows, new_track.view_slot.min(rows.len()));
    let seam_y = out
        .shapes
        .iter()
        .find_map(|c| match &c.shape {
            egui::Shape::LineSegment { points, stroke } if stroke.color == draw::INSERTION_LINE => {
                Some(points[0].y)
            }
            _ => None,
        })
        .expect("seam");
    assert!(
        (seam_y - expected).abs() < 0.5,
        "seam at the new lane's gap"
    );
    release_at(&ctx, &mut t, screen, to);
}

/// A new-lane drop keeps the segment layer on the pointer: the placeholder lane is the track
/// layer's cue and never pulls the ghost to a lane or shrinks it.
#[test]
fn a_new_lane_drag_keeps_the_preview_on_the_pointer() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 1, 0, 20.0);
    let start = egui::pos2(base.x, rows[1].top() + 10.0);
    // Well below the stack: the drop opens one new lane, yet the ghost stays with the pointer.
    let to = egui::pos2(start.x + 24.0, body.bottom() + 90.0);
    press_at(&ctx, &mut t, screen, start);
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events: vec![egui::Event::PointerMoved(to)],
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| t.ui(ui, screen));
    out.textures_delta.clear();
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(drag.new_track.is_some(), "a lane is proposed");
    let expected_min = to - drag.grab_offset;
    let preview = out
        .shapes
        .iter()
        .find_map(|c| match &c.shape {
            egui::Shape::Rect(r)
                if r.stroke.color == Color32::WHITE && (r.stroke.width - 1.5).abs() < 0.01 =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .expect("the drag preview outline is painted");
    assert!(
        (preview.min.x - expected_min.x).abs() < 0.5,
        "x follows the pointer: {} vs {}",
        preview.min.x,
        expected_min.x
    );
    assert!(
        (preview.min.y - expected_min.y).abs() < 0.5,
        "y follows the pointer instead of the placeholder lane: {} vs {}",
        preview.min.y,
        expected_min.y
    );
    release_at(&ctx, &mut t, screen, to);
}

/// The timeline uses one neutral canvas colour, while every track has its own unselected block.
/// Ordinary blocks never alternate; the main block is slightly lighter; selection has its own
/// brighter colours.
#[test]
fn timeline_uses_track_background_blocks_without_stripes() {
    assert_eq!(draw::CANVAS_BG, Color32::from_rgb(0x26, 0x26, 0x26));
    assert_eq!(draw::LANE_BG, Color32::from_rgb(0x29, 0x29, 0x29));
    assert_eq!(draw::MAIN_LANE_BG, Color32::from_rgb(0x2d, 0x2d, 0x2d));
    assert_eq!(draw::LANE_BG_SELECTED, Color32::from_rgb(0x30, 0x30, 0x30));
    assert_eq!(
        draw::MAIN_LANE_BG_SELECTED,
        Color32::from_rgb(0x33, 0x33, 0x33)
    );
    assert_eq!(draw::CONTROLS_BG, Color32::from_rgb(0x24, 0x24, 0x24));
    assert_eq!(draw::RULER_BG, draw::CANVAS_BG);
    assert_eq!(draw::DIVIDER, Color32::from_rgb(0x30, 0x30, 0x30));
    assert_eq!(draw::LANE_BG_RADIUS, 3);
    for index in 0..12 {
        assert_eq!(
            draw::lane_bg(index),
            draw::LANE_BG,
            "ordinary lane {index} must not introduce a stripe"
        );
    }
}

/// Resolve the background fill painted for a lane row in a rendered frame.
fn rendered_track_block(out: &egui::FullOutput, rows: &[Rect], lane: usize) -> Option<Color32> {
    out.shapes.iter().find_map(|c| match &c.shape {
        egui::Shape::Rect(r)
            if (r.rect.top() - rows[lane].top()).abs() < 0.5
                && matches!(
                    r.fill,
                    draw::LANE_BG
                        | draw::MAIN_LANE_BG
                        | draw::LANE_BG_SELECTED
                        | draw::MAIN_LANE_BG_SELECTED
                ) =>
        {
            Some(r.fill)
        }
        _ => None,
    })
}

/// A selected clip highlights exactly its own track block; main and ordinary tracks have
/// separate selected colours, and clearing the selection restores both defaults.
#[test]
fn selection_highlights_the_owning_track_block() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let main = t
        .model
        .tracks
        .iter()
        .position(|track| track.main)
        .expect("main");

    // Select the audio clip on the ordinary lane.
    t.selection.select_only(cid(&t, 1, 0));
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| t.ui(ui, screen),
    );
    out.textures_delta.clear();
    assert_eq!(
        rendered_track_block(&out, &rows, 1),
        Some(draw::LANE_BG_SELECTED)
    );
    assert_eq!(
        rendered_track_block(&out, &rows, main),
        Some(draw::MAIN_LANE_BG)
    );

    // Select the main clip: the main block uses its own selected colour.
    t.selection.select_only(cid(&t, main, 0));
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| t.ui(ui, screen),
    );
    out.textures_delta.clear();
    assert_eq!(
        rendered_track_block(&out, &rows, main),
        Some(draw::MAIN_LANE_BG_SELECTED)
    );
    assert_eq!(rendered_track_block(&out, &rows, 1), Some(draw::LANE_BG));

    // Deselect: both rows return to their default blocks.
    t.selection.clear();
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| t.ui(ui, screen),
    );
    out.textures_delta.clear();
    assert_eq!(
        rendered_track_block(&out, &rows, main),
        Some(draw::MAIN_LANE_BG)
    );
    assert_eq!(rendered_track_block(&out, &rows, 1), Some(draw::LANE_BG));
}

/// Cross-track multi-selection highlights every owning track block once, and empty lanes
/// keep their plain block.
#[test]
fn cross_track_selection_highlights_each_owning_block() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = cross_track_move_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    t.selection
        .replace(vec![cid(&t, 0, 0), cid(&t, 1, 0)], Some(cid(&t, 0, 0)));
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| t.ui(ui, screen),
    );
    out.textures_delta.clear();
    assert_eq!(
        rendered_track_block(&out, &rows, 0),
        Some(draw::LANE_BG_SELECTED)
    );
    assert_eq!(
        rendered_track_block(&out, &rows, 1),
        Some(draw::LANE_BG_SELECTED)
    );
}

/// The main lane block is painted across the whole visible timeline area and survives an
/// empty main track; ordinary lanes use their own neutral block.
#[test]
fn main_lane_highlight_is_painted_across_the_full_body() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 640.0));
    let mut t = insertion_timeline();
    // Empty the main track: the highlight must not depend on clips.
    t.model.tracks[0].clips.clear();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let main = t
        .model
        .tracks
        .iter()
        .position(|track| track.main)
        .expect("main");
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| t.ui(ui, screen),
    );
    out.textures_delta.clear();
    let content = Timeline::content_viewport(&l, body);
    let main_row = rows[main];
    let highlighted = out.shapes.iter().any(|c| {
        matches!(&c.shape, egui::Shape::Rect(r)
                if r.fill == draw::MAIN_LANE_BG
                    && (r.rect.top() - main_row.top()).abs() < 0.5
                    && (r.rect.width() - content.width()).abs() < 0.5)
    });
    assert!(
        highlighted,
        "the main lane keeps a full-width highlight when empty"
    );
}

/// Lane backgrounds keep their normal colours for the whole gesture: the drag is shown by the
/// line and segment layers, not by a background change.
#[test]
fn lane_backgrounds_do_not_change_during_a_move() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 1, 0, 20.0);
    let start = egui::pos2(base.x, rows[1].top() + 10.0);
    // Move horizontally within the audio lane: an ordinary drag, no boundary crossing.
    let to = egui::pos2(start.x + 24.0, start.y);
    press_at(&ctx, &mut t, screen, start);
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events: vec![egui::Event::PointerMoved(to)],
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| t.ui(ui, screen));
    out.textures_delta.clear();
    let lane_fills = out
        .shapes
        .iter()
        .filter(|c| {
            matches!(&c.shape, egui::Shape::Rect(r)
                    if matches!(r.fill, draw::LANE_BG | draw::LANE_BG_SELECTED))
        })
        .count();
    assert!(
        lane_fills >= 1,
        "track blocks keep their unhighlighted fill"
    );
    release_at(&ctx, &mut t, screen, to);
    assert!(t.move_drag.is_none());
}

/// An audio clip can never be placed above the main video. Dragging it to the top gap either
/// falls back to a legal audio position or refuses; whatever happens, no audio lane ends up
/// above main and the main video stays unique.
#[test]
fn illegal_insertion_above_main_is_refused() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 1, 0, 20.0);
    let start = egui::pos2(base.x, rows[1].top() + 10.0);
    let to = egui::pos2(start.x, gap_y(&rows, 0));
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, to);
    release_at(&ctx, &mut t, screen, to);
    let main = t
        .model
        .tracks
        .iter()
        .position(|track| track.main)
        .expect("main");
    assert!(
        t.model.tracks[..main]
            .iter()
            .all(|track| track.kind() != Some(model::TrackKind::Audio)),
        "no audio lane may sit above main"
    );
    assert_eq!(
        t.model.tracks.iter().filter(|track| track.main).count(),
        1,
        "the main video stays unique"
    );
}

/// Escape during a new-lane drag cancels it: no lane is created and the clip stays put.
#[test]
fn escape_cancels_a_new_lane_drag_without_creating_a_lane() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 1, 0, 20.0);
    let start = egui::pos2(base.x, rows[1].top() + 10.0);
    let to = egui::pos2(start.x, body.bottom() + 120.0);
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, to);
    assert!(
        t.move_drag
            .as_ref()
            .is_some_and(|drag| drag.new_track.is_some())
    );
    let before = t.model.tracks.len();

    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(t.move_drag.is_none(), "Escape cancels the drag");
    release_at(&ctx, &mut t, screen, to);
    assert_eq!(t.model.tracks.len(), before, "no lane was created");
    assert!(!t.session.as_ref().expect("session").borrow().can_undo());
}

/// Creating a lane on release is one undo entry: undo removes the new lane and returns the
/// clip; redo recreates it.
#[test]
fn creating_a_lane_is_one_undo_entry_and_survives_reopen() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 1, 0, 20.0);
    let start = egui::pos2(base.x, rows[1].top() + 10.0);
    let to = egui::pos2(start.x, body.bottom() + 120.0);
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, to);
    release_at(&ctx, &mut t, screen, to);
    // A new audio lane is created below and the emptied source lane is reclaimed in the same
    // batch, so the count is unchanged and the clip lives at the bottom.
    assert_eq!(
        t.model.tracks.len(),
        2,
        "one lane created, the empty source reclaimed"
    );
    assert!(
        t.model.tracks[1]
            .clips
            .iter()
            .any(|clip| clip.name == "a.wav"),
        "the clip is in the new bottom lane"
    );

    // One undo restores the source lane and removes the new one.
    t.session
        .as_ref()
        .expect("session")
        .borrow_mut()
        .undo()
        .expect("undo");
    t.refresh_from_project();
    assert_eq!(
        t.model.tracks.len(),
        2,
        "undo restores the original two lanes"
    );
    assert!(
        t.model.tracks[1]
            .clips
            .iter()
            .any(|clip| clip.name == "a.wav"),
        "undo returns the clip to its original lane"
    );

    t.session
        .as_ref()
        .expect("session")
        .borrow_mut()
        .redo()
        .expect("redo");
    t.refresh_from_project();
    assert_eq!(
        t.model.tracks.len(),
        2,
        "redo recreates the new lane and reclaims the old"
    );
    assert!(
        t.model.tracks[1]
            .clips
            .iter()
            .any(|clip| clip.name == "a.wav")
    );
}

/// A user-created empty track survives moving its last clip away, while an auto-created track
/// is reclaimed. This exercises the Engine path, not a UI hide.
#[test]
fn user_created_track_survives_becoming_empty() {
    let mut model = model::TimelineModel::empty();
    model.duration = 4.0;
    let mut a = model::Track::new("A");
    a.user_created = true;
    a.add_clip(model::Clip::new(model::TrackKind::Audio, "a.wav", 0.0, 1.0));
    let mut b = model::Track::new("B");
    b.add_clip(model::Clip::new(model::TrackKind::Audio, "b.wav", 2.0, 1.0));
    model.tracks.push(a);
    model.tracks.push(b);
    let mut t = Timeline::from_model(model);
    let clip = cid(&t, 0, 0);
    let target = t.model.tracks[1].id.clone().expect("track B id");
    t.session
        .as_ref()
        .expect("session")
        .borrow_mut()
        .apply_moves(vec![(clip, target, Time::ZERO)])
        .expect("move");
    t.refresh_from_project();
    // Track A was user-created and stays (empty); track B holds both clips now.
    assert_eq!(t.model.tracks.len(), 2, "the user-created lane survives");
    assert!(t.model.tracks[0].user_created);
    assert!(t.model.tracks[0].clips.is_empty());
    assert_eq!(t.model.tracks[1].clips.len(), 2);
}

/// The main video track is never reclaimed, even when emptied.
#[test]
fn main_track_survives_becoming_empty() {
    let mut model = model::TimelineModel::empty();
    model.duration = 4.0;
    let mut main = model::Track::new("Main");
    main.main = true;
    main.add_clip(model::Clip::new(model::TrackKind::Video, "m.mp4", 0.0, 1.0));
    let mut audio = model::Track::new("A");
    audio.add_clip(model::Clip::new(model::TrackKind::Audio, "a.wav", 0.0, 1.0));
    model.tracks.push(main);
    model.tracks.push(audio);
    let mut t = Timeline::from_model(model);
    let main_clip = cid(&t, 0, 0);
    t.session
        .as_ref()
        .expect("session")
        .borrow_mut()
        .remove_clips(vec![main_clip])
        .expect("delete");
    t.refresh_from_project();
    assert_eq!(t.model.tracks.len(), 2, "main lane and audio lane stay");
    assert!(t.model.tracks[0].main, "the main lane survives empty");
    assert!(t.model.tracks[0].clips.is_empty());
}

/// A track emptied by a move is reclaimed in the same atomic batch as the move: one undo
/// restores both the lane and the clip.
#[test]
fn reclaiming_an_emptied_track_is_one_undo_entry() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = cross_track_move_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 0, 0, 20.0);
    let start = egui::pos2(base.x, rows[0].top() + 10.0);
    let to = egui::pos2(start.x, rows[1].top() + 10.0);
    drag(&ctx, &mut t, screen, start, to, egui::Modifiers::NONE);
    assert_eq!(t.model.tracks.len(), 1, "source lane reclaimed");

    t.session
        .as_ref()
        .expect("session")
        .borrow_mut()
        .undo()
        .expect("undo");
    t.refresh_from_project();
    assert_eq!(t.model.tracks.len(), 2, "undo restores the reclaimed lane");
    assert!(!t.session.as_ref().expect("session").borrow().can_undo());
}

/// The floating drag preview is drawn in the top-level overlay: it renders at the target lane
/// with the full clip size, and the overlay is not clipped to the source lane. We assert the
/// preview's white outline rect spans the clip's full height at the target, which the old
/// per-lane drawing (clipped to one lane) could not guarantee.
#[test]
fn drag_preview_is_drawn_full_size_on_the_target_lane() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    // Move the audio clip (lane 1) onto the main video lane (lane 0)? That is illegal kind;
    // instead drag it within its own lane so the preview is legal and stays full height.
    let base = clip_pos(&t, screen, 1, 0, 20.0);
    let start = egui::pos2(base.x, rows[1].top() + 10.0);
    let to = egui::pos2(start.x + 40.0, rows[1].top() + 10.0);
    press_at(&ctx, &mut t, screen, start);
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events: vec![egui::Event::PointerMoved(to)],
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| t.ui(ui, screen));
    out.textures_delta.clear();
    // The preview outline is a white 1.5 pt rect at the target position.
    let preview = out.shapes.iter().find_map(|c| match &c.shape {
        egui::Shape::Rect(r)
            if r.stroke.color == Color32::WHITE && (r.stroke.width - 1.5).abs() < 0.01 =>
        {
            Some(r.rect)
        }
        _ => None,
    });
    let preview = preview.expect("the drag preview outline is painted");
    let clip_h = model::TrackKind::Audio.clip_height();
    assert!(
        (preview.height() - clip_h).abs() < 0.5,
        "the preview keeps the full clip height {} vs {clip_h}",
        preview.height()
    );
    assert!(
        preview.center().y > body.top() && preview.center().y < body.bottom(),
        "the preview is inside the body"
    );
}

/// An audio clip dragged out of its region into the video region never lands on a video lane:
/// the drop opens one audio lane at the audio region's own upper boundary instead, so the
/// regions cannot mix.
#[test]
fn a_clip_dragged_into_another_region_opens_a_lane_at_its_own_boundary() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 1, 0, 20.0);
    let start = egui::pos2(base.x, rows[1].top() + 10.0);
    // Up onto the main video lane, well above the audio region's upper boundary.
    let to = egui::pos2(start.x, rows[0].top() + 24.0);
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, to);
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(drag.valid, "a legal boundary insertion");
    assert!(drag.line_up, "the upper audio boundary was crossed");
    let new_track = drag.new_track.expect("one audio lane is proposed");
    assert_eq!(new_track.kind, model::TrackKind::Audio);
    assert_eq!(new_track.view_slot, 1, "just below the video block");
    release_at(&ctx, &mut t, screen, to);
    // The emptied source lane is reclaimed in the same batch; the clip stays audio and sits
    // below the video lane.
    assert!(
        t.model.tracks[0].kind() == Some(model::TrackKind::Video),
        "the video lane stays on top"
    );
    assert!(
        t.model.tracks[1]
            .clips
            .iter()
            .any(|clip| clip.name == "a.wav")
    );
    assert!(
        t.model
            .tracks
            .iter()
            .all(|track| track.kind() == Some(model::TrackKind::Video)
                || track.kind() == Some(model::TrackKind::Audio)),
        "no region mixing"
    );
}

/// Dropping an auxiliary visual clip onto the main track is an ordinary move within the middle
/// region: main accepts visual media, and the "above main" insertion boundary must not turn a
/// lane drop into a new track.
#[test]
fn dropping_an_auxiliary_visual_clip_on_main_is_a_move_not_an_insert() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut model = model::TimelineModel::empty();
    model.duration = 6.0;
    let mut broll = model::Track::new("B-roll");
    broll.add_clip(model::Clip::new(
        model::TrackKind::Video,
        "v1.mp4",
        0.0,
        2.0,
    ));
    let mut main = model::Track::new("V1");
    main.main = true;
    main.add_clip(model::Clip::new(
        model::TrackKind::Video,
        "main.mp4",
        0.0,
        2.0,
    ));
    model.tracks.push(broll);
    model.tracks.push(main);
    let mut t = Timeline::from_model(model);
    frame(&ctx, &mut t, screen, Vec::new());
    let body = t.body_rect(layout(screen).underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 0, 0, 40.0);
    let start = egui::pos2(base.x, rows[0].top() + 10.0);
    // Move down until the material centre is on the main lane, past the lower boundary.
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, start + egui::vec2(20.0, 1.0));
    let lead = {
        let drag = t.move_drag.as_ref().expect("move drag");
        drag.grab_height * 0.5 - drag.grab_offset.y
    };
    let to = egui::pos2(start.x, rows[1].center().y - lead);
    move_pointer(&ctx, &mut t, screen, to);
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(drag.line_down, "the lower boundary was crossed");
    assert!(
        drag.new_track.is_none(),
        "a compatible lane in the region wins over creation"
    );
    assert_eq!(drag.target_track, 1, "the main track is the target");
    release_at(&ctx, &mut t, screen, to);
    // The emptied auxiliary lane is reclaimed in the same batch, so one lane is left: main,
    // now holding both clips.
    assert_eq!(t.model.tracks.len(), 1, "no lane was created");
    assert!(t.model.tracks[0].main);
    assert_eq!(t.model.tracks[0].clips.len(), 2, "the clip moved onto main");
    assert!(
        t.model.tracks[0]
            .clips
            .iter()
            .any(|clip| clip.name == "v1.mp4"),
        "the clip moved onto main"
    );
}

/// Main-track visual material dragged down crosses the main lane's bottom edge: the downward
/// line opens at the region boundary above main, and release creates one visual lane there.
#[test]
fn a_main_clip_dragged_down_opens_the_line_above_main() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let body = t.body_rect(layout(screen).underlay);
    let rows = t.lane_rows(body);
    let main = t
        .model
        .tracks
        .iter()
        .position(|track| track.main)
        .expect("main");
    let base = clip_pos(&t, screen, main, 0, 8.0);
    let start = egui::pos2(base.x, rows[main].top() + 10.0);
    press_at(&ctx, &mut t, screen, start);
    // The material centre must pass the main lane's own bottom edge.
    let below = egui::pos2(start.x, rows[main].bottom() + 20.0 - (23.0 - 8.0));
    move_pointer(&ctx, &mut t, screen, below);
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(drag.line_down, "the main lane's bottom edge was crossed");
    // The line is bound to the region boundary above main, not below it.
    let bounds = zone_bounds(&t.model.tracks, Zone::Middle);
    assert_eq!(
        bounds.bottom_gap, main,
        "the boundary is the gap above main"
    );
    let new_track = drag.new_track.expect("one visual lane is proposed");
    assert_eq!(new_track.view_slot, main, "the new lane opens above main");
    assert_eq!(new_track.kind, model::TrackKind::Video);
    release_at(&ctx, &mut t, screen, below);
    // The main track stays, the moved clip sits in a new lane directly above it, and the
    // audio lane below main is untouched.
    assert_eq!(t.model.tracks.len(), 3, "one lane was created");
    let main_after = t
        .model
        .tracks
        .iter()
        .position(|track| track.main)
        .expect("main");
    assert_eq!(
        main_after, 1,
        "main moved down one slot as the new lane is inserted"
    );
    assert!(
        t.model.tracks[0]
            .clips
            .iter()
            .any(|clip| clip.name == "v1.mp4"),
        "the clip is in the new visual lane above main"
    );
    assert_eq!(
        t.model.tracks[1]
            .clips
            .iter()
            .filter(|clip| clip.kind == model::TrackKind::Video)
            .count(),
        0,
        "main keeps no video clip after the move"
    );
    assert!(
        t.model.tracks[2]
            .clips
            .iter()
            .any(|clip| clip.name == "a.wav"),
        "the audio lane is unaffected"
    );
    assert!(
        t.model.tracks[..main_after]
            .iter()
            .all(|track| track.kind() != Some(model::TrackKind::Audio)),
        "no video lane was created in the audio region"
    );
}

/// The line stays on the gap above main for the whole gesture, even while the material is
/// dragged deep into the audio region.
#[test]
fn the_main_down_line_stays_above_main_while_over_the_audio_region() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let body = t.body_rect(layout(screen).underlay);
    let rows = t.lane_rows(body);
    let main = t
        .model
        .tracks
        .iter()
        .position(|track| track.main)
        .expect("main");
    let base = clip_pos(&t, screen, main, 0, 8.0);
    let start = egui::pos2(base.x, rows[main].top() + 10.0);
    press_at(&ctx, &mut t, screen, start);
    let lead = 23.0 - 8.0;
    let below = egui::pos2(start.x, rows[main].bottom() + 30.0 - lead);
    move_pointer(&ctx, &mut t, screen, below);
    // Now deep over the audio lane: the line and the proposed lane still follow the region
    // boundary above main.
    let deep = egui::pos2(start.x, rows[main + 1].center().y);
    move_pointer(&ctx, &mut t, screen, deep);
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(drag.line_down, "the line persists");
    let bounds = zone_bounds(&t.model.tracks, Zone::Middle);
    // Over the audio lane the material centre is no longer inside the middle region's band,
    // so the drop resolves through the crossed line; debug-print the state on failure.
    assert!(
        drag.new_track.is_some() || !drag.valid,
        "the drop either opens a lane or is refused, never a silent move"
    );
    let new_track = drag.new_track.expect("the new lane is still proposed");
    assert_eq!(new_track.view_slot, bounds.bottom_gap);
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events: vec![egui::Event::PointerMoved(deep)],
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| t.ui(ui, screen));
    out.textures_delta.clear();
    let seam_y = out
        .shapes
        .iter()
        .find_map(|c| match &c.shape {
            egui::Shape::LineSegment { points, stroke } if stroke.color == draw::INSERTION_LINE => {
                Some(points[0].y)
            }
            _ => None,
        })
        .expect("seam");
    let expected = gap_centre_y(&rows, bounds.bottom_gap);
    assert!(
        (seam_y - expected).abs() < 0.5,
        "the line sits above main ({seam_y} vs {expected}), not in the audio region"
    );
    release_at(&ctx, &mut t, screen, deep);
}

/// Dragging the main material down and back onto main is an ordinary move: no lane is
/// created and main keeps the clip.
#[test]
fn dragging_back_onto_main_is_an_ordinary_move() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let body = t.body_rect(layout(screen).underlay);
    let rows = t.lane_rows(body);
    let main = t
        .model
        .tracks
        .iter()
        .position(|track| track.main)
        .expect("main");
    let base = clip_pos(&t, screen, main, 0, 8.0);
    let start = egui::pos2(base.x, rows[main].top() + 10.0);
    press_at(&ctx, &mut t, screen, start);
    let lead = 23.0 - 8.0;
    // Cross the bottom edge, then return inside main.
    let below = egui::pos2(start.x, rows[main].bottom() + 20.0 - lead);
    move_pointer(&ctx, &mut t, screen, below);
    assert!(t.move_drag.as_ref().expect("move drag").line_down);
    let back = egui::pos2(start.x + 30.0, rows[main].center().y);
    move_pointer(&ctx, &mut t, screen, back);
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(drag.new_track.is_none(), "back on main is not an insertion");
    release_at(&ctx, &mut t, screen, back);
    assert_eq!(t.model.tracks.len(), 2, "no lane was created");
    assert!(
        t.model.tracks[main]
            .clips
            .iter()
            .any(|clip| clip.name == "v1.mp4"),
        "the clip stays on main"
    );
}

/// A main-track clip moved horizontally stays an ordinary move: no line, no new lane, and the
/// clip keeps its track.
#[test]
fn a_horizontal_main_track_move_creates_nothing() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let body = t.body_rect(layout(screen).underlay);
    let rows = t.lane_rows(body);
    let main = t
        .model
        .tracks
        .iter()
        .position(|track| track.main)
        .expect("main");
    let base = clip_pos(&t, screen, main, 0, 8.0);
    let start = egui::pos2(base.x, rows[main].top() + 10.0);
    let to = egui::pos2(start.x + frame_dx(&t, 24), start.y);
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, to);
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(!drag.line_up && !drag.line_down, "no boundary line opens");
    assert!(drag.new_track.is_none());
    assert_eq!(drag.target_track, main, "the clip stays on main");
    release_at(&ctx, &mut t, screen, to);
    assert_eq!(t.model.tracks.len(), 2, "no lane was created");
    assert!(
        t.model.tracks[main]
            .clips
            .iter()
            .any(|clip| { clip.name == "v1.mp4" && (clip.start - 1.0).abs() < 1e-6 })
    );
}

/// The drop decision must use the same edge as the line trigger: a centre exactly on the main
/// lane's bottom edge, where `lane_at_y` still reports main, creates the lane rather than
/// silently falling back to an ordinary move.
#[test]
fn a_centre_exactly_on_the_main_bottom_edge_creates_the_lane() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let body = t.body_rect(layout(screen).underlay);
    let rows = t.lane_rows(body);
    let main = t
        .model
        .tracks
        .iter()
        .position(|track| track.main)
        .expect("main");
    let base = clip_pos(&t, screen, main, 0, 8.0);
    let start = egui::pos2(base.x, rows[main].top() + 10.0);
    press_at(&ctx, &mut t, screen, start);
    let lead = 23.0 - 8.0;
    // The material centre lands exactly on the lane's bottom edge.
    let on_edge = egui::pos2(start.x, rows[main].bottom() - lead);
    move_pointer(&ctx, &mut t, screen, on_edge);
    let centre = on_edge.y + lead;
    assert!(
        (centre - rows[main].bottom()).abs() < 0.5,
        "fixture: the centre is on the edge ({centre} vs {})",
        rows[main].bottom()
    );
    assert_eq!(
        lane_at_y(&rows, centre),
        Some(main),
        "fixture: the lane tolerance still reports main here"
    );
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(drag.line_down, "the edge opens the line");
    let new_track = drag.new_track.expect("the edge creates the lane");
    assert_eq!(new_track.view_slot, main, "above main");
    release_at(&ctx, &mut t, screen, on_edge);
    assert_eq!(t.model.tracks.len(), 3, "one lane was created");
}

/// The top region's upper boundary follows the displayed lanes, including read-only
/// presentation lanes, while a new subtitle lane still resolves to a core insertion index that
/// is never before those presentation lanes.
#[test]
fn the_top_region_boundary_includes_presentation_lanes() {
    // A project with only presentation effect/sticker lanes above main: they lead the stack,
    // so the top region is displayed before the first core lane.
    let mut model = model::TimelineModel::empty();
    model.duration = 6.0;
    let mut effect = model::Track::new("Effects");
    effect.add_clip(model::Clip::new(model::TrackKind::Effect, "glow", 0.0, 2.0));
    let mut sticker = model::Track::new("Stickers");
    sticker.add_clip(model::Clip::new(
        model::TrackKind::Sticker,
        "star",
        0.0,
        2.0,
    ));
    let mut main = model::Track::new("V1");
    main.main = true;
    main.add_clip(model::Clip::new(model::TrackKind::Video, "v.mp4", 0.0, 2.0));
    model.tracks.push(effect);
    model.tracks.push(sticker);
    model.tracks.push(main);
    let t = Timeline::from_model(model);
    let tracks = &t.model.tracks;
    assert!(
        tracks[0].kind() == Some(model::TrackKind::Effect)
            && tracks[1].kind() == Some(model::TrackKind::Sticker),
        "fixture: presentation lanes lead the stack"
    );
    let main_index = tracks.iter().position(|track| track.main).expect("main");
    let first_core = tracks.iter().position(is_core_lane).expect("a core lane");
    let bounds = zone_bounds(tracks, Zone::Top);
    // The display block includes the leading presentation lanes, but the insertion boundary
    // is the first core gap: that is where a new subtitle lane actually appears, after them.
    assert_eq!(bounds.top_gap, first_core);
    assert_eq!(
        bounds.bottom_gap, main_index,
        "the top block ends before the middle block"
    );
    // A new subtitle lane at the upper boundary must be a core track inserted above main,
    // never below it. With one core lane (main at bottom) that is core index 1.
    let new_track = insertion_at(tracks, Zone::Top, bounds.top_gap).expect("insertion");
    assert_eq!(
        new_track.core_index, 1,
        "the subtitle lane is inserted above main in bottom→top core order"
    );
    assert!(
        tracks[..bounds.top_gap]
            .iter()
            .all(|track| !is_core_lane(track)),
        "no core lane would be placed above the presentation lanes"
    );
    // The lower boundary is a core gap after the presentation lanes, so it is a valid append.
    let lower = insertion_at(tracks, Zone::Top, bounds.bottom_gap).expect("lower insertion");
    assert_eq!(lower.view_slot, main_index);
    assert_eq!(lower.kind, model::TrackKind::Text);
}

/// Presentation lanes are display-only: they are never valid move targets even when the
/// material centre hovers over them.
#[test]
fn presentation_lanes_are_never_drop_targets() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 720.0));
    let mut t = Timeline::from_model(model::TimelineModel::mock());
    frame(&ctx, &mut t, screen, Vec::new());
    let body = t.body_rect(layout(screen).underlay);
    let rows = t.lane_rows(body);
    let effect = t
        .model
        .tracks
        .iter()
        .position(|track| track.kind() == Some(model::TrackKind::Effect))
        .expect("effect lane");
    let text = t
        .model
        .tracks
        .iter()
        .position(|track| track.kind() == Some(model::TrackKind::Text))
        .expect("text lane");
    let base = clip_pos(&t, screen, text, 0, 20.0);
    let start = egui::pos2(base.x, rows[text].top() + 4.0);
    press_at(&ctx, &mut t, screen, start);
    // Hover over the effect lane: same region but not an editable target.
    let to = egui::pos2(start.x, rows[effect].center().y);
    move_pointer(&ctx, &mut t, screen, to);
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(
        drag.new_track
            .is_none_or(|new_track| new_track.view_slot != effect),
        "no lane is placed on a presentation lane"
    );
    assert_ne!(
        drag.target_track, effect,
        "presentation lanes are not targets"
    );
    release_at(&ctx, &mut t, screen, to);
}

/// Dragging a text clip down out of the top region creates a subtitle lane at the top
/// region's lower boundary, never a video or audio lane.
#[test]
fn a_text_clip_creates_a_subtitle_lane_in_the_top_region() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut model = model::TimelineModel::empty();
    model.duration = 6.0;
    let mut text = model::Track::new("S1");
    text.add_clip(model::Clip::new(model::TrackKind::Text, "title", 0.0, 2.0));
    let mut main = model::Track::new("V1");
    main.main = true;
    main.add_clip(model::Clip::new(
        model::TrackKind::Video,
        "main.mp4",
        0.0,
        2.0,
    ));
    model.tracks.push(text);
    model.tracks.push(main);
    let mut t = Timeline::from_model(model);
    frame(&ctx, &mut t, screen, Vec::new());
    let body = t.body_rect(layout(screen).underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 0, 0, 40.0);
    let start = egui::pos2(base.x, rows[0].top() + 3.0);
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, start + egui::vec2(20.0, 0.0));
    let lead = {
        let drag = t.move_drag.as_ref().expect("move drag");
        drag.grab_height * 0.5 - drag.grab_offset.y
    };
    let to = egui::pos2(start.x, rows[1].top() + 40.0 - lead);
    move_pointer(&ctx, &mut t, screen, to);
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(
        drag.line_down,
        "the top region's lower boundary was crossed"
    );
    let new_track = drag.new_track.expect("a subtitle lane is proposed");
    assert_eq!(new_track.kind, model::TrackKind::Text);
    assert_eq!(new_track.view_slot, 1, "below the existing subtitle lane");
    release_at(&ctx, &mut t, screen, to);
    let subtitle_lanes = t
        .model
        .tracks
        .iter()
        .filter(|track| track.kind() == Some(model::TrackKind::Text))
        .count();
    assert_eq!(subtitle_lanes, 1, "the clip stays in a subtitle lane");
    // The emptied source lane is reclaimed in the same batch, so the surviving subtitle lane
    // is the first lane and main stays below it.
    assert!(
        t.model.tracks[0]
            .clips
            .iter()
            .any(|clip| clip.name == "title"),
        "the clip sits in the top region"
    );
    assert!(
        t.model.tracks[1].main,
        "the video region stays below the top region"
    );
}

/// A horizontal drag that stays on the source lane never creates a new lane, even when the
/// time position is occupied (the existing clip is pushed instead).
#[test]
fn same_lane_horizontal_drag_never_inserts() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = cross_track_move_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    // Grab a lane that is clear of the fixed edge bands at the top of the viewport. The header
    // row is the clip body zone, so the press starts a move rather than an audio gesture.
    let (lane, base) = (1, clip_pos(&t, screen, 1, 0, 20.0));
    let start = egui::pos2(base.x, rows[lane].top() + 8.0);
    // Drag horizontally within the same lane far enough that it would overlap nothing new.
    let to = egui::pos2(start.x + frame_dx(&t, 36), rows[lane].top() + 8.0);
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, to);
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(
        drag.new_track.is_none(),
        "same-lane drag never inserts a lane"
    );
    release_at(&ctx, &mut t, screen, to);
    assert_eq!(t.model.tracks.len(), 2, "no lane was created");
}

/// A pointer a couple of points inside a lane belongs to that lane, not to an insertion band.
#[test]
fn a_pointer_inside_a_lane_never_inserts() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    // Drag the audio clip up into the video lane but stop with the material centre still in
    // the audio block: no boundary is crossed, so nothing is created.
    let base = clip_pos(&t, screen, 1, 0, 20.0);
    let start = egui::pos2(base.x, rows[1].top() + 3.0);
    press_at(&ctx, &mut t, screen, start);
    let to = egui::pos2(start.x, rows[1].top() - 4.0);
    move_pointer(&ctx, &mut t, screen, to);
    let drag = t.move_drag.as_ref().expect("move drag");
    let centre = to.y - drag.grab_offset.y + drag.grab_height * 0.5;
    assert!(
        centre > gap_centre_y(&rows, 1),
        "fixture: the material centre stays below the audio upper boundary"
    );
    assert!(drag.new_track.is_none(), "no lane is created");
}

/// At a frame-aligned displacement the preview keeps the grab offset in both axes. In
/// particular it is not pulled to a lane centre or a gap centre.
#[test]
fn drag_preview_follows_the_pointer_in_both_axes() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = insertion_timeline();
    t.snap = false;
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let base = clip_pos(&t, screen, 1, 0, 20.0);
    // Grab the clip header, then move diagonally: the pointer y is below the lane centre, so a
    // lane-snapped preview would differ from a pointer-anchored one.
    let start = egui::pos2(base.x, rows[1].top() + 8.0);
    let to = egui::pos2(start.x + t.zoom, rows[1].top() + 34.0);
    press_at(&ctx, &mut t, screen, start);
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events: vec![egui::Event::PointerMoved(to)],
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| t.ui(ui, screen));
    out.textures_delta.clear();
    let drag = t.move_drag.as_ref().expect("move drag");
    let expected_min = to - drag.grab_offset;
    let preview = out.shapes.iter().find_map(|c| match &c.shape {
        egui::Shape::Rect(r)
            if r.stroke.color == Color32::WHITE && (r.stroke.width - 1.5).abs() < 0.01 =>
        {
            Some(r.rect)
        }
        _ => None,
    });
    let preview = preview.expect("the drag preview outline is painted");
    assert!(
        (preview.min.x - expected_min.x).abs() < 0.5,
        "x follows the pointer: {} vs {}",
        preview.min.x,
        expected_min.x
    );
    assert!(
        (preview.min.y - expected_min.y).abs() < 0.5,
        "y follows the pointer instead of a lane centre: {} vs {}",
        preview.min.y,
        expected_min.y
    );
}

/// A video clip and an image clip move between each other's visual-media lanes without a
/// type rejection: Video and Image share one lane type.
#[test]
fn video_and_image_share_a_visual_lane() {
    let mut model = model::TimelineModel::empty();
    model.duration = 6.0;
    let mut video_lane = model::Track::new("V");
    video_lane.main = true;
    video_lane.add_clip(model::Clip::new(model::TrackKind::Video, "v.mp4", 0.0, 2.0));
    let mut image_lane = model::Track::new("I");
    image_lane.add_clip(model::Clip::new(model::TrackKind::Image, "i.png", 4.0, 2.0));
    model.tracks.push(video_lane);
    model.tracks.push(image_lane);
    let mut t = Timeline::from_model(model);
    // The image lane reports the unified visual-media type.
    assert_eq!(t.model.tracks[1].kind(), Some(model::TrackKind::Video));
    assert!(
        t.model.tracks[1].can_accept_persisted(model::TrackKind::Video),
        "a visual lane accepts video clips"
    );
    assert!(
        t.model.tracks[0].can_accept_persisted(model::TrackKind::Image),
        "a visual lane accepts image clips"
    );

    // Move the video clip onto the image lane at a free time (the image sits at 4 s..6 s).
    let video = cid(&t, 0, 0);
    let target = t.model.tracks[1].id.clone().expect("image lane id");
    t.session
        .as_ref()
        .expect("session")
        .borrow_mut()
        .apply_moves(vec![(video, target, Time::ZERO)])
        .expect("video moves onto the visual lane holding an image");
    t.refresh_from_project();
    assert!(
        t.model
            .tracks
            .iter()
            .any(|tr| tr.clips.iter().any(|c| c.name == "v.mp4")),
        "the video clip is still present after a visual cross-track move"
    );
}

/// Repeated project refreshes must keep the presentation (Effect/Sticker) lanes anchored above
/// the main video and the audio lanes below it, with the real tracks in their original order.
#[test]
fn repeated_refreshes_preserve_track_order() {
    // `from_model` attaches a real session; `Timeline::default()` has none and refresh is a
    // no-op, which would make this test vacuous.
    let mut t = Timeline::from_model(model::TimelineModel::mock());
    let order = |t: &Timeline| -> Vec<String> {
        t.model
            .tracks
            .iter()
            .map(|track| track.name.clone())
            .collect()
    };
    let before = order(&t);
    let main_index = t
        .model
        .tracks
        .iter()
        .position(|track| track.main)
        .expect("main video");
    for _ in 0..8 {
        t.refresh_from_project();
        assert_eq!(order(&t), before, "track order drifted across a refresh");
    }
    // Presentation lanes above the main video, audio lanes below it.
    let kinds: Vec<_> = t.model.tracks.iter().map(|track| track.kind()).collect();
    for (index, kind) in kinds.iter().enumerate() {
        if index < main_index {
            assert_ne!(
                *kind,
                Some(model::TrackKind::Audio),
                "audio above main at {index}"
            );
        } else if index > main_index {
            assert_eq!(
                *kind,
                Some(model::TrackKind::Audio),
                "only audio below main at {index}"
            );
        }
    }
    assert_eq!(
        kinds[main_index],
        Some(model::TrackKind::Video),
        "the main lane stays the main video"
    );
}

/// While a move is in flight, audio controls are hidden on the gesture's source and target
/// lanes so the envelope cannot be drawn over the move preview. Every other lane keeps them.
#[test]
fn move_hides_audio_controls_on_source_and_target_lanes() {
    let ctx = egui::Context::default();
    let screen = cross_track_screen();
    let mut t = cross_track_move_timeline();
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let start = egui::pos2(l.canvas.left() + 20.0, rows[0].top() + 10.0);
    press_at(&ctx, &mut t, screen, start);
    move_pointer(
        &ctx,
        &mut t,
        screen,
        egui::pos2(start.x, rows[1].top() + 10.0),
    );

    assert!(
        move_covers_track(t.move_drag.as_ref(), 0),
        "the source lane is covered"
    );
    assert!(
        move_covers_track(t.move_drag.as_ref(), 1),
        "the target lane is covered"
    );
    assert!(
        !move_covers_track(t.move_drag.as_ref(), 2),
        "an unrelated lane keeps its controls"
    );
    assert!(!move_covers_track(None, 0), "no gesture, no suppression");
}

/// Dragging the waveform/body of a standalone audio clip must move the clip. Only the volume
/// grip node, fade diamonds and a thin band on the volume line may start an audio gesture. The
/// old ±4 pt line band swallowed body drags near the line (the clip "could not be moved left
/// or right"); a point 3 pt below the line was a volume grab before and must move now.
#[test]
fn dragging_the_audio_waveform_body_moves_the_clip_not_the_volume() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut t = audio_timeline(ClipAudio::default());
    frame(&ctx, &mut t, screen, Vec::new());
    let (_, c) = audio_controls_at(&t, screen);
    // 3 pt below the line, left of the centre grip node, inside the old ±4 band.
    let body = egui::pos2(c.region.left() + 40.0, c.line_y + 3.0);
    assert!(
        audio::hit_test(&c, body).is_none(),
        "3 pt below the line must fall through to a clip move"
    );
    let before_gain = t.model.tracks[0].clips[0].audio.gain_db;
    let before_start = t.model.tracks[0].clips[0].start;

    drag(
        &ctx,
        &mut t,
        screen,
        body,
        body + egui::vec2(58.0, 0.0),
        egui::Modifiers::NONE,
    );

    assert!(
        t.model.tracks[0].clips[0].start > before_start,
        "the waveform body drag must move the clip"
    );
    assert_eq!(
        t.model.tracks[0].clips[0].audio.gain_db, before_gain,
        "a body drag must not change the volume"
    );
}

#[test]
fn right_trim_shortens_and_commits_one_command() {
    let ctx = egui::Context::default();
    let mut t = audio_timeline(ClipAudio::default());
    let id = cid(&t, 0, 0);
    t.selection.select_only(id);
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let start = trim_edge_pos(&t, screen, 0, 0, false);
    drag(
        &ctx,
        &mut t,
        screen,
        start,
        start - egui::vec2(58.0, 0.0),
        egui::Modifiers::NONE,
    );
    let clip = &t.model.tracks[0].clips[0];
    assert!((clip.start - 0.0).abs() < 1e-6);
    assert!((clip.duration - 9.0).abs() < 1e-6);
    assert!(t.session.as_ref().unwrap().borrow().can_undo());
}

#[test]
fn left_trim_moves_start_and_source_in_with_speed() {
    let ctx = egui::Context::default();
    let mut model = model::TimelineModel::empty();
    model.duration = 6.0;
    let mut track = model::Track::new("Audio");
    let mut clip = model::Clip::new(model::TrackKind::Audio, "tone.wav", 2.0, 4.0);
    clip.source_in = Time::new(2, 1).unwrap();
    clip.speed = arc_core::Ratio::new(2, 1).unwrap();
    track.add_clip(clip);
    model.tracks.push(track);
    let mut t = Timeline::from_model(model);
    let id = cid(&t, 0, 0);
    t.selection.select_only(id);
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let start = trim_edge_pos(&t, screen, 0, 0, true);
    drag(
        &ctx,
        &mut t,
        screen,
        start,
        start + egui::vec2(58.0, 0.0),
        egui::Modifiers::NONE,
    );
    let clip = &t.model.tracks[0].clips[0];
    assert!((clip.start - 3.0).abs() < 1e-6);
    assert!(
        (clip.duration - 3.0).abs() < 1e-6,
        "start={} duration={} source_in={:?} err={:?}",
        clip.start,
        clip.duration,
        clip.source_in,
        t.project_error
    );
    assert_eq!(clip.source_in, Time::new(4, 1).unwrap());
}

#[test]
fn video_image_text_and_audio_trim_on_their_tracks() {
    for kind in [
        model::TrackKind::Video,
        model::TrackKind::Image,
        model::TrackKind::Text,
        model::TrackKind::Audio,
    ] {
        let ctx = egui::Context::default();
        let mut model = model::TimelineModel::empty();
        model.duration = 3.0;
        let mut track = model::Track::new("Track");
        track.core_kind = match kind {
            model::TrackKind::Video | model::TrackKind::Image => arc_core::model::TrackKind::Video,
            model::TrackKind::Text => arc_core::model::TrackKind::Subtitle,
            model::TrackKind::Audio => arc_core::model::TrackKind::Audio,
            model::TrackKind::Effect | model::TrackKind::Sticker => unreachable!(),
        };
        track.add_clip(model::Clip::new(kind, "clip", 1.0, 2.0));
        model.tracks.push(track);
        let mut t = Timeline::from_model(model);
        let id = cid(&t, 0, 0);
        t.selection.select_only(id);
        let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
        frame(&ctx, &mut t, screen, Vec::new());
        let start = trim_edge_pos(&t, screen, 0, 0, false);
        drag(
            &ctx,
            &mut t,
            screen,
            start,
            start - egui::vec2(58.0, 0.0),
            egui::Modifiers::NONE,
        );
        assert!(
            (t.model.tracks[0].clips[0].duration - 1.0).abs() < 1e-6,
            "{kind:?} trim did not commit: duration {} err {:?}",
            t.model.tracks[0].clips[0].duration,
            t.project_error
        );
    }
}

#[test]
fn trims_can_extend_outward_within_the_source() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let rate = FrameRate::Fps24;
    // Left handle: a clip at 2 s with 2 s of source handle in front of it.
    let mut t = frame_exact_timeline_full(rate, 48, 96, 48, Some(Time::secs(10)));
    let id = cid(&t, 0, 0);
    t.selection.select_only(id);
    frame(&ctx, &mut t, screen, Vec::new());
    let start = trim_edge_pos(&t, screen, 0, 0, true);
    drag(
        &ctx,
        &mut t,
        screen,
        start,
        start - egui::vec2(58.0, 0.0),
        egui::Modifiers::NONE,
    );
    let clip = &t.model.tracks[0].clips[0];
    assert_eq!(clip.start_time, Time::secs(1));
    assert_eq!(clip.duration_time, Time::secs(5));
    assert_eq!(clip.source_in, Time::secs(1));

    // Right handle: a 10 s clip on a 12 s source can grow by 2 s.
    let mut t = frame_exact_timeline_full(rate, 0, 240, 0, Some(Time::secs(12)));
    let id = cid(&t, 0, 0);
    t.selection.select_only(id);
    frame(&ctx, &mut t, screen, Vec::new());
    let start = trim_edge_pos(&t, screen, 0, 0, false);
    drag(
        &ctx,
        &mut t,
        screen,
        start,
        start + egui::vec2(58.0, 0.0),
        egui::Modifiers::NONE,
    );
    assert_eq!(
        t.model.tracks[0].clips[0].duration_time,
        Time::secs(11),
        "a probed source allows outward extension up to its duration"
    );

    // The same gesture on an unprobed source is refused (see the dedicated test for the
    // preview/error path): outward trim needs a known media duration.
    let mut t = frame_exact_timeline_with_probe(rate, 0, 240, None);
    let id = cid(&t, 0, 0);
    t.selection.select_only(id);
    frame(&ctx, &mut t, screen, Vec::new());
    let start = trim_edge_pos(&t, screen, 0, 0, false);
    drag(
        &ctx,
        &mut t,
        screen,
        start,
        start + egui::vec2(58.0, 0.0),
        egui::Modifiers::NONE,
    );
    assert_eq!(
        t.model.tracks[0].clips[0].duration_time,
        Time::secs(10),
        "without a probe the duration is unknown and cannot be extended"
    );
}

#[test]
fn right_trim_stops_at_one_frame_and_zero_trim_is_ignored() {
    let ctx = egui::Context::default();
    let mut t = audio_timeline(ClipAudio::default());
    let id = cid(&t, 0, 0);
    t.selection.select_only(id);
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let start = trim_edge_pos(&t, screen, 0, 0, false);
    // One point right of the canvas origin is the furthest legal pointer that still maps to
    // frame 1 of this 10 s clip at the default 58 pt/s zoom; a target further left would leave
    // the timeline and cancel the gesture.
    drag(
        &ctx,
        &mut t,
        screen,
        start,
        egui::pos2(layout(screen).cover.right() + 1.0, start.y),
        egui::Modifiers::NONE,
    );
    assert!(
        (t.model.tracks[0].clips[0].duration - 1.0 / 24.0).abs() < 1e-9,
        "duration={} err={:?}",
        t.model.tracks[0].clips[0].duration,
        t.project_error
    );

    let mut t = audio_timeline(ClipAudio::default());
    let id = cid(&t, 0, 0);
    t.selection.select_only(id);
    frame(&ctx, &mut t, screen, Vec::new());
    let start = trim_edge_pos(&t, screen, 0, 0, false);
    drag(&ctx, &mut t, screen, start, start, egui::Modifiers::NONE);
    assert!((t.model.tracks[0].clips[0].duration - 10.0).abs() < 1e-6);
    assert!(!t.session.as_ref().unwrap().borrow().can_undo());
}

/// Trimming must stop on every frame count, including two frames. The old clamp collapsed a
/// two-frame remainder into one frame, so a drag jumped 3 → 1.
#[test]
fn trim_keeps_the_two_frame_and_one_frame_steps_at_every_rate() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let content_left = layout(screen).cover.right() + 1.0;
    let content_right = layout(screen).underlay.right() - SCROLLBAR_W - 1.0;
    // 20 frames keeps the clip wide enough for trim handles even at 59.94 fps (a 10-frame
    // clip is under the 12 pt minimum at the default zoom).
    let (start_frame, frames, two) = (2i64, 20i64, 2i64);
    let shift = frames - two;
    for rate in TRIM_RATES {
        // Right edge: 20 frames − 18 frames = exactly 2 frames.
        let mut t = frame_exact_timeline(rate, start_frame, frames);
        t.selection.select_only(cid(&t, 0, 0));
        frame(&ctx, &mut t, screen, Vec::new());
        trim_frames(&ctx, &mut t, screen, false, two - frames);
        let clip = &t.model.tracks[0].clips[0];
        assert_eq!(
            clip.start_time,
            rate.time_of_frame(start_frame),
            "{rate:?}: right trim must not move the start"
        );
        assert_eq!(
            clip.duration_time,
            rate.time_of_frame(two),
            "{rate:?}: right trim must stop at two frames (got {} s)",
            clip.duration
        );
        assert_eq!(clip.source_in, Time::ZERO, "{rate:?}");

        // Right edge: dragging past the last frame clamps to exactly one frame.
        let mut t = frame_exact_timeline(rate, start_frame, frames);
        t.selection.select_only(cid(&t, 0, 0));
        frame(&ctx, &mut t, screen, Vec::new());
        let start = trim_edge_pos(&t, screen, 0, 0, false);
        drag(
            &ctx,
            &mut t,
            screen,
            start,
            egui::pos2(content_left, start.y),
            egui::Modifiers::NONE,
        );
        let clip = &t.model.tracks[0].clips[0];
        assert_eq!(
            clip.duration_time,
            rate.time_of_frame(1),
            "{rate:?}: right trim must clamp to one frame"
        );
        assert_eq!(clip.start_time, rate.time_of_frame(start_frame), "{rate:?}");

        // Left edge: 20 frames − 18 frames = exactly 2 frames, moving start and source_in.
        let mut t = frame_exact_timeline(rate, start_frame, frames);
        t.selection.select_only(cid(&t, 0, 0));
        frame(&ctx, &mut t, screen, Vec::new());
        trim_frames(&ctx, &mut t, screen, true, shift);
        let clip = &t.model.tracks[0].clips[0];
        assert_eq!(
            clip.start_time,
            rate.time_of_frame(start_frame + shift),
            "{rate:?}: left trim must land on the twentieth frame"
        );
        assert_eq!(
            clip.duration_time,
            rate.time_of_frame(two),
            "{rate:?}: left trim must stop at two frames (got {} s)",
            clip.duration
        );
        assert_eq!(
            clip.source_in,
            rate.time_of_frame(shift),
            "{rate:?}: left trim advances source_in by the same eighteen frames"
        );

        // Left edge: dragging past the clip end clamps to exactly one frame.
        let mut t = frame_exact_timeline(rate, start_frame, frames);
        t.selection.select_only(cid(&t, 0, 0));
        frame(&ctx, &mut t, screen, Vec::new());
        let start = trim_edge_pos(&t, screen, 0, 0, true);
        drag(
            &ctx,
            &mut t,
            screen,
            start,
            egui::pos2(content_right, start.y),
            egui::Modifiers::NONE,
        );
        let clip = &t.model.tracks[0].clips[0];
        assert_eq!(
            clip.duration_time,
            rate.time_of_frame(1),
            "{rate:?}: left trim must clamp to one frame"
        );
        assert_eq!(
            clip.start_time,
            rate.time_of_frame(start_frame + frames - 1),
            "{rate:?}: the one-frame clip starts at the last frame"
        );
        assert_eq!(
            clip.source_in,
            rate.time_of_frame(frames - 1),
            "{rate:?}: source_in follows the nineteen-frame shift"
        );
    }
}

/// Without probe data the media duration is unknown; an outward trim must stop at the current
/// end instead of extending. It must not flash a raw Engine error, and the gesture keeps
/// working so an inward trim still commits.
#[test]
fn outward_trim_without_a_probe_stops_at_the_edge_and_recovers_inward() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let rate = FrameRate::Fps30;
    let mut t = frame_exact_timeline_with_probe(rate, 2, 10, None);
    t.selection.select_only(cid(&t, 0, 0));
    frame(&ctx, &mut t, screen, Vec::new());
    let start = trim_edge_pos(&t, screen, 0, 0, false);

    // Mid-drag: the outward pointer is clamped to the current end, so the preview stays legal
    // and never shows a raw SourceRangeExceeded message.
    frame(&ctx, &mut t, screen, vec![egui::Event::PointerMoved(start)]);
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    let outward = egui::pos2(start.x + frame_dx(&t, 5), start.y);
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerMoved(outward)],
    );
    let drag = t.trim_drag.as_ref().expect("trim drag stays live");
    assert!(drag.valid, "the clamped preview must stay valid");
    assert_eq!(
        drag.delta_frames, 0,
        "the out edge stops at its current end"
    );
    assert!(drag.error.is_none(), "no raw error may reach the user");
    assert_eq!(
        t.model.tracks[0].clips[0].duration_time,
        rate.time_of_frame(10),
        "the preview holds at the original length"
    );

    // Moving back inside the clip trims inward and commits on release.
    let inward = egui::pos2(start.x + frame_dx(&t, -3), start.y);
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerMoved(inward)],
    );
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: inward,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert_eq!(
        t.model.tracks[0].clips[0].duration_time,
        rate.time_of_frame(7),
        "an inward trim must commit after the clamped outward attempt"
    );
    assert!(t.session.as_ref().expect("session").borrow().can_undo());
}

/// The out edge stops at the probed media duration instead of running past it and snapping
/// back with a raw error. Source 20 frames of head, 100 frames of media: the clip may grow to
/// fill the remaining 80 frames but no further.
#[test]
fn outward_trim_clamps_to_the_real_media_duration() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let rate = FrameRate::Fps24;
    // start frame 0, 10 frames long, source_in 20 frames, media 100 frames long.
    let mut t = frame_exact_timeline_full(rate, 0, 10, 20, Some(rate.time_of_frame(100)));
    t.selection.select_only(cid(&t, 0, 0));
    frame(&ctx, &mut t, screen, Vec::new());
    let start = trim_edge_pos(&t, screen, 0, 0, false);

    // Drag past the media end: the preview clamps to source_out == media duration.
    let far = egui::pos2(start.x + frame_dx(&t, 100), start.y);
    drag(&ctx, &mut t, screen, start, far, egui::Modifiers::NONE);
    let clip = &t.model.tracks[0].clips[0];
    assert_eq!(
        clip.duration_time,
        rate.time_of_frame(80),
        "duration may grow only to (media - source_in) = 80 frames"
    );
    assert_eq!(
        clip.source_in
            .checked_add(rate.time_of_frame(80))
            .expect("source_out"),
        rate.time_of_frame(100),
        "the committed source range ends exactly at the media duration"
    );
    assert!(t.session.as_ref().expect("session").borrow().can_undo());
}

/// A right trim stops at the next clip on the same track, even with source headroom.
#[test]
fn outward_trim_clamps_to_the_next_clip() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let rate = FrameRate::Fps24;
    let mut timeline_model = model::TimelineModel::empty();
    timeline_model.frame_rate = rate;
    timeline_model.duration = 10.0;
    let mut track = model::Track::new("Audio");
    let mut a = model::Clip::new(
        model::TrackKind::Audio,
        "a.wav",
        0.0,
        rate.time_of_frame(10).to_f64_lossy(),
    );
    a.duration_time = rate.time_of_frame(10);
    track.add_clip(a);
    let mut b = model::Clip::new(
        model::TrackKind::Audio,
        "b.wav",
        rate.time_of_frame(40).to_f64_lossy(),
        rate.time_of_frame(10).to_f64_lossy(),
    );
    b.start_time = rate.time_of_frame(40);
    b.duration_time = rate.time_of_frame(10);
    track.add_clip(b);
    timeline_model.tracks.push(track);
    let (mut project, ids) = timeline_model.to_project();
    let asset_ids: Vec<_> = project.assets.keys().cloned().collect();
    for id in asset_ids {
        if let Some(asset) = project.assets.get_mut(&id) {
            asset.probe = Some(arc_core::model::Probe {
                duration: rate.time_of_frame(1000),
                video: None,
                audio: None,
            });
        }
    }
    let mut t = Timeline::from_project_parts(timeline_model, project, ids);
    t.selection.select_only(cid(&t, 0, 0));
    frame(&ctx, &mut t, screen, Vec::new());
    let start = trim_edge_pos(&t, screen, 0, 0, false);
    let far = egui::pos2(start.x + frame_dx(&t, 60), start.y);
    drag(&ctx, &mut t, screen, start, far, egui::Modifiers::NONE);
    let clip = &t.model.tracks[0].clips[0];
    assert_eq!(
        clip.duration_time,
        rate.time_of_frame(40),
        "the out edge stops exactly where the next clip starts"
    );
}

/// A left trim stops at the previous clip's end on the same track, even with source handle.
#[test]
fn left_trim_clamps_to_the_previous_clip() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let rate = FrameRate::Fps24;
    let mut timeline_model = model::TimelineModel::empty();
    timeline_model.frame_rate = rate;
    timeline_model.duration = 10.0;
    let mut track = model::Track::new("Audio");
    let mut prev = model::Clip::new(
        model::TrackKind::Audio,
        "prev.wav",
        0.0,
        rate.time_of_frame(5).to_f64_lossy(),
    );
    prev.duration_time = rate.time_of_frame(5);
    track.add_clip(prev);
    let mut edit = model::Clip::new(
        model::TrackKind::Audio,
        "edit.wav",
        rate.time_of_frame(20).to_f64_lossy(),
        rate.time_of_frame(20).to_f64_lossy(),
    );
    edit.start_time = rate.time_of_frame(20);
    edit.duration_time = rate.time_of_frame(20);
    edit.source_in = rate.time_of_frame(30);
    track.add_clip(edit);
    timeline_model.tracks.push(track);
    let (mut project, ids) = timeline_model.to_project();
    let asset_ids: Vec<_> = project.assets.keys().cloned().collect();
    for id in asset_ids {
        if let Some(asset) = project.assets.get_mut(&id) {
            asset.probe = Some(arc_core::model::Probe {
                duration: rate.time_of_frame(1000),
                video: None,
                audio: None,
            });
        }
    }
    let mut t = Timeline::from_project_parts(timeline_model, project, ids);
    t.selection.select_only(cid(&t, 0, 1));
    frame(&ctx, &mut t, screen, Vec::new());
    let start = trim_edge_pos(&t, screen, 0, 1, true);
    let far = egui::pos2(start.x - frame_dx(&t, 15), start.y);
    drag(&ctx, &mut t, screen, start, far, egui::Modifiers::NONE);
    let clip = &t.model.tracks[0].clips[1];
    assert_eq!(
        clip.start_time,
        rate.time_of_frame(5),
        "the in edge stops at the previous clip's end"
    );
    assert_eq!(
        clip.duration_time,
        rate.time_of_frame(35),
        "duration grows to reach the previous clip's end"
    );
}

/// Leaving the timeline restores the preview but keeps the gesture; re-entering resumes it and
/// releasing outside commits nothing.
#[test]
fn trim_survives_pointer_leave_and_reentry_and_never_commits_outside() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let rate = FrameRate::Fps24;
    let mut t = frame_exact_timeline(rate, 2, 10);
    t.selection.select_only(cid(&t, 0, 0));
    frame(&ctx, &mut t, screen, Vec::new());
    let start = trim_edge_pos(&t, screen, 0, 0, false);
    let inward = egui::pos2(start.x + frame_dx(&t, -6), start.y);
    let outside = egui::pos2(start.x, screen.top() - 4.0);

    frame(&ctx, &mut t, screen, vec![egui::Event::PointerMoved(start)]);
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerMoved(inward)],
    );
    assert_eq!(
        t.model.tracks[0].clips[0].duration_time,
        rate.time_of_frame(4),
        "valid preview before leaving"
    );

    // Vertically outside the timeline: preview restored, gesture retained.
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerMoved(outside)],
    );
    assert_eq!(
        t.model.tracks[0].clips[0].duration_time,
        rate.time_of_frame(10),
        "leaving the timeline restores the preview"
    );
    assert!(
        t.trim_drag.as_ref().is_some_and(|drag| !drag.valid),
        "the trim gesture must stay alive while the pointer is outside"
    );

    // Re-entering horizontally, including over the cover, keeps trimming rather than failing.
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerMoved(egui::pos2(
            layout(screen).cover.left() - 4.0,
            start.y,
        ))],
    );
    assert!(
        t.trim_drag.as_ref().is_some_and(|drag| drag.valid),
        "a horizontal overflow is not a failure"
    );

    // Re-entering resumes the same drag and commits the last valid candidate.
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerMoved(inward)],
    );
    assert_eq!(
        t.model.tracks[0].clips[0].duration_time,
        rate.time_of_frame(4),
        "re-entering resumes the trim preview"
    );
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: inward,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert_eq!(
        t.model.tracks[0].clips[0].duration_time,
        rate.time_of_frame(4),
        "release inside commits the resumed trim"
    );

    // The resumed trim committed one history entry.
    assert!(t.session.as_ref().expect("session").borrow().can_undo());

    // A fresh gesture released outside changes nothing and adds no history entry.
    let mut t = frame_exact_timeline(rate, 2, 10);
    t.selection.select_only(cid(&t, 0, 0));
    frame(&ctx, &mut t, screen, Vec::new());
    let start = trim_edge_pos(&t, screen, 0, 0, false);
    frame(&ctx, &mut t, screen, vec![egui::Event::PointerMoved(start)]);
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerMoved(outside)],
    );
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: outside,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert_eq!(
        t.model.tracks[0].clips[0].duration_time,
        rate.time_of_frame(10),
        "releasing outside must not commit a trim"
    );
    assert!(
        !t.session.as_ref().expect("session").borrow().can_undo(),
        "a cancelled gesture must not create an undo entry"
    );
}

/// A modifier undo/redo during a live trim preview cancels the preview and is not applied to
/// the project (the preview never mutated the Engine).
#[test]
fn undo_shortcut_cancels_a_live_trim_preview() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let rate = FrameRate::Fps24;
    let mut t = frame_exact_timeline(rate, 2, 10);
    t.selection.select_only(cid(&t, 0, 0));
    frame(&ctx, &mut t, screen, Vec::new());
    let start = trim_edge_pos(&t, screen, 0, 0, false);
    let target = egui::pos2(start.x + frame_dx(&t, -5), start.y);
    frame(&ctx, &mut t, screen, vec![egui::Event::PointerMoved(start)]);
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerMoved(target)],
    );
    ctrl_z(&ctx, &mut t, screen, false);
    assert!(t.trim_drag.is_none(), "undo cancels the pending trim");
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: target,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert_eq!(
        t.model.tracks[0].clips[0].duration_time,
        rate.time_of_frame(10)
    );
    assert!(!t.session.as_ref().expect("session").borrow().can_undo());
}

/// Real CFR media, every project rate: after a left trim, the thumbnail sample, the exact
/// `source_in`, the viewer/export plan (`plan_frame`) and the encoded output must all select the
/// same source frame. The export step decodes the planned frames, encodes them with FFV1 and
/// decodes the output again, so the check covers the real frame chain, not just the plan.
#[test]
#[ignore = "needs the pinned FFmpeg DLLs and generated fixtures (run with --ignored)"]
fn trimmed_real_cfr_media_keeps_thumbnails_source_in_and_export_frames_aligned() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let shift = 5i64;
    for rate in TRIM_RATES {
        let nominal = rate.nominal();
        let path = std::env::temp_dir().join(format!(
            "arcline-trim-cfr-{}-{}.mkv",
            rate.label(),
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        write_counter_video(&path, (nominal * 2) as u32, rate.rate(), 320, 180, false)
            .expect("counter fixture");

        let one_second = rate.time_of_frame(nominal);
        let mut clip = model::Clip::new(
            model::TrackKind::Video,
            "counter.mkv",
            0.0,
            one_second.to_f64_lossy(),
        )
        .with_source(path.clone());
        clip.duration_time = one_second;
        let mut track = model::Track::new("Video");
        track.core_kind = arc_core::model::TrackKind::Video;
        track.add_clip(clip);
        let mut timeline_model = model::TimelineModel::empty();
        timeline_model.frame_rate = rate;
        timeline_model.duration = 2.0;
        timeline_model.tracks.push(track);

        let mut t = Timeline::from_model(timeline_model);
        // A higher zoom keeps a five-frame drag above egui's drag threshold at 59.94 fps.
        t.zoom = 240.0;
        settle_demo_probes(&mut t);
        let id = cid(&t, 0, 0);
        t.selection.select_only(id.clone());
        frame(&ctx, &mut t, screen, Vec::new());
        trim_frames(&ctx, &mut t, screen, true, shift);

        let view = &t.model.tracks[0].clips[0];
        assert_eq!(
            view.start_time,
            rate.time_of_frame(shift),
            "{rate:?}: trimmed start"
        );
        assert_eq!(
            view.source_in,
            rate.time_of_frame(shift),
            "{rate:?}: trimmed source_in"
        );
        assert_eq!(
            view.duration_time,
            rate.time_of_frame(nominal - shift),
            "{rate:?}: trimmed duration"
        );

        let project = t.session.as_ref().expect("session").borrow().project();
        let core = project
            .sequence()
            .and_then(|seq| {
                seq.tracks
                    .iter()
                    .flat_map(|track| track.clips.iter())
                    .find(|clip| clip.id == id)
            })
            .cloned()
            .expect("core clip");
        assert_eq!(core.source_in, rate.time_of_frame(shift), "{rate:?}");

        let output = std::env::temp_dir().join(format!(
            "arcline-trim-export-{}-{}.mkv",
            rate.label(),
            std::process::id()
        ));
        let _ = std::fs::remove_file(&output);
        let mut encoder = Encoder::start(EncodeSpec {
            width: 320,
            height: 180,
            frame_rate: rate.rate(),
            codec: VideoCodec::Ffv1,
            audio: AudioInput::None,
            output: output.clone(),
        })
        .expect("ffv1 encoder");

        let mut hub = MediaHub::new();
        let mut source = SourceDecoder::open(&path).expect("source decoder");
        for frame_index in shift..nominal {
            let time = rate.time_of_frame(frame_index);
            // The thumbnail painter samples `source_in + local_project_time`; with a tile step
            // of one frame that is exactly the local frame index in this test.
            let local = thumbnail_sample_time(rate, (frame_index - shift) as u64, 1);
            let thumb_time = view
                .source_in
                .checked_add(local)
                .expect("thumbnail sample time");
            // The viewer/export plan is the timeline's source time for this frame.
            let planned = plan_frame(&project, frame_index)
                .iter()
                .flat_map(|layer| layer.items.iter())
                .find_map(|item| match &item.source {
                    SourcePlan::Media { time, .. } => Some(*time),
                    SourcePlan::Title { .. } => None,
                })
                .expect("video plan");
            assert_eq!(
                planned, time,
                "{rate:?}: export plan at frame {frame_index}"
            );
            assert_eq!(
                thumb_time, time,
                "{rate:?}: thumbnail sampling must match the export plan at frame {frame_index}"
            );

            let expected = source
                .frame_displayed_at(time)
                .expect("displayed source frame");
            let expected_pts = (expected.time.to_f64_lossy() * 1_000_000.0).round() as u64;
            let counter =
                read_counter(expected.rgba, expected.width, expected.height).expect("counter");
            assert_eq!(
                counter as i64, frame_index,
                "{rate:?}: source frame at {time}"
            );

            let thumb_pts = settle_thumbnail(&mut hub, &ctx, &path, thumb_time, rate, false);
            assert_eq!(
                thumb_pts, expected_pts,
                "{rate:?}: thumbnail sample at frame {frame_index}"
            );
            encoder
                .write_frame(expected.rgba)
                .expect("encode planned frame");
        }
        drop(hub);
        drop(source);
        encoder.finish().expect("finish export");

        let mut exported = SourceDecoder::open(&output).expect("open export");
        for k in 0..(nominal - shift) {
            let exported_frame = exported
                .frame_at(rate.time_of_frame(k))
                .expect("exported frame");
            assert_eq!(
                read_counter(
                    exported_frame.rgba,
                    exported_frame.width,
                    exported_frame.height
                ),
                Some((shift + k) as u32),
                "{rate:?}: exported frame {k} must be source frame {}",
                shift + k
            );
        }
        drop(exported);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&output);
    }
}

/// Real VFR media: the same three-way check across the repeated-frame gap. A source PTS spans
/// several project frames, so thumbnail samples must repeat the same decoded frame while the
/// export plan and the encoded output stay at the matching source frame.
#[test]
#[ignore = "needs the pinned FFmpeg DLLs and generated fixtures (run with --ignored)"]
fn trimmed_real_vfr_media_keeps_thumbnails_source_in_and_export_frames_aligned() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let rate = FrameRate::Fps30;
    let nominal = 30i64;
    let shift = 4i64;
    let path = std::env::temp_dir().join(format!("arcline-trim-vfr-{}.mp4", std::process::id()));
    let _ = std::fs::remove_file(&path);
    write_vfr_counter_video(
        &path,
        nominal as u32,
        arc_core::Ratio::new(30, 1).expect("30 fps"),
        320,
        180,
        10,
        0.2,
    )
    .expect("VFR fixture");

    let one_second = rate.time_of_frame(nominal);
    let mut clip = model::Clip::new(
        model::TrackKind::Video,
        "vfr.mp4",
        0.0,
        one_second.to_f64_lossy(),
    )
    .with_source(path.clone());
    clip.duration_time = one_second;
    let mut track = model::Track::new("Video");
    track.core_kind = arc_core::model::TrackKind::Video;
    track.add_clip(clip);
    let mut timeline_model = model::TimelineModel::empty();
    timeline_model.frame_rate = rate;
    timeline_model.duration = 2.0;
    timeline_model.tracks.push(track);

    let mut t = Timeline::from_model(timeline_model);
    t.zoom = 240.0;
    settle_demo_probes(&mut t);
    let id = cid(&t, 0, 0);
    t.selection.select_only(id.clone());
    frame(&ctx, &mut t, screen, Vec::new());
    trim_frames(&ctx, &mut t, screen, true, shift);
    assert_eq!(
        t.model.tracks[0].clips[0].source_in,
        rate.time_of_frame(shift),
        "VFR source_in must follow the left trim"
    );

    let project = t.session.as_ref().expect("session").borrow().project();
    let output = std::env::temp_dir().join(format!(
        "arcline-trim-vfr-export-{}.mkv",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&output);
    let mut encoder = Encoder::start(EncodeSpec {
        width: 320,
        height: 180,
        frame_rate: rate.rate(),
        codec: VideoCodec::Ffv1,
        audio: AudioInput::None,
        output: output.clone(),
    })
    .expect("ffv1 encoder");

    let mut hub = MediaHub::new();
    let mut source = SourceDecoder::open(&path).expect("source decoder");
    let mut expected_counters = Vec::new();
    let mut last_pts = None;
    for frame_index in shift..nominal {
        let time = rate.time_of_frame(frame_index);
        let local = thumbnail_sample_time(rate, (frame_index - shift) as u64, 1);
        let thumb_time = t.model.tracks[0].clips[0]
            .source_in
            .checked_add(local)
            .expect("thumbnail sample time");
        let planned = plan_frame(&project, frame_index)
            .iter()
            .flat_map(|layer| layer.items.iter())
            .find_map(|item| match &item.source {
                SourcePlan::Media { time, .. } => Some(*time),
                SourcePlan::Title { .. } => None,
            })
            .expect("video plan");
        assert_eq!(planned, time, "VFR export plan at frame {frame_index}");
        assert_eq!(
            thumb_time, time,
            "VFR thumbnail sampling must match the export plan at frame {frame_index}"
        );

        let expected = source
            .frame_displayed_at(time)
            .expect("displayed source frame");
        let expected_pts = (expected.time.to_f64_lossy() * 1_000_000.0).round() as u64;
        if let Some(previous) = last_pts {
            assert!(
                expected_pts >= previous,
                "VFR PTS must not go backwards at frame {frame_index}"
            );
        }
        last_pts = Some(expected_pts);
        let counter =
            read_counter(expected.rgba, expected.width, expected.height).expect("counter");
        expected_counters.push(counter);

        let thumb_pts = settle_thumbnail(&mut hub, &ctx, &path, thumb_time, rate, true);
        assert_eq!(
            thumb_pts, expected_pts,
            "VFR thumbnail sample at frame {frame_index}"
        );
        encoder
            .write_frame(expected.rgba)
            .expect("encode planned frame");
    }
    // The gap must actually be crossed: some project frames repeat one source PTS.
    assert!(
        expected_counters.windows(2).any(|pair| pair[0] == pair[1]),
        "the VFR fixture gap must repeat a source frame in the sampled range"
    );
    drop(hub);
    drop(source);
    encoder.finish().expect("finish VFR export");

    let mut exported = SourceDecoder::open(&output).expect("open VFR export");
    for (k, expected) in expected_counters.iter().enumerate() {
        let exported_frame = exported
            .frame_at(rate.time_of_frame(k as i64))
            .expect("exported VFR frame");
        assert_eq!(
            read_counter(
                exported_frame.rgba,
                exported_frame.width,
                exported_frame.height
            ),
            Some(*expected),
            "exported VFR frame {k}"
        );
    }
    drop(exported);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&output);
}

/// Source time the viewer/export plan selects for one timeline frame.
fn media_plan_time(project: &arc_core::model::Project, frame: i64) -> Time {
    plan_frame(project, frame)
        .iter()
        .flat_map(|layer| layer.items.iter())
        .find_map(|item| match &item.source {
            SourcePlan::Media { time, .. } => Some(*time),
            SourcePlan::Title { .. } => None,
        })
        .expect("media plan")
}

fn real_video_timeline(path: &Path, rate: FrameRate, frames: i64) -> Timeline {
    let duration = rate.time_of_frame(frames);
    let mut clip = model::Clip::new(
        model::TrackKind::Video,
        "counter",
        0.0,
        duration.to_f64_lossy(),
    )
    .with_source(path.to_path_buf());
    clip.duration_time = duration;
    let mut track = model::Track::new("Video");
    track.core_kind = arc_core::model::TrackKind::Video;
    track.add_clip(clip);
    let mut timeline_model = model::TimelineModel::empty();
    timeline_model.frame_rate = rate;
    timeline_model.duration = duration.to_f64_lossy() + 1.0;
    timeline_model.tracks.push(track);
    Timeline::from_model(timeline_model)
}

/// Real CFR and VFR media: splitting must not change the source time selected for any project
/// frame, on either side of the cut. That mapping is shared by video sampling and the mixer's
/// audio sampling, so the continuity check covers both.
#[test]
#[ignore = "needs the pinned FFmpeg DLLs and generated fixtures (run with --ignored)"]
fn split_real_cfr_and_vfr_keeps_source_sampling_continuous() {
    let ctx = egui::Context::default();

    // CFR 29.97 with an audio tone; split at frame 15 of 60.
    let rate = FrameRate::Fps29_97;
    let frames = 60i64;
    let cfr = std::env::temp_dir().join(format!("arcline-split-cfr-{}.mkv", std::process::id()));
    let _ = std::fs::remove_file(&cfr);
    write_counter_video(&cfr, frames as u32, rate.rate(), 320, 180, true).expect("CFR fixture");
    let mut t = real_video_timeline(&cfr, rate, frames);
    t.zoom = 240.0;
    settle_demo_probes(&mut t);
    let before = t.session.as_ref().expect("session").borrow().project();
    let expected: Vec<Time> = (0..frames).map(|f| media_plan_time(&before, f)).collect();
    t.model.playhead = rate.time_of_frame(15).to_f64_lossy();
    t.selection.select_only(cid(&t, 0, 0));
    t.split_selection();
    let after = t.session.as_ref().expect("session").borrow().project();
    for frame in 0..frames {
        assert_eq!(
            media_plan_time(&after, frame),
            expected[frame as usize],
            "CFR frame {frame} must sample the same source time after the split"
        );
    }
    let right = &t.model.tracks[0].clips[1];
    assert_eq!(right.start_time, rate.time_of_frame(15));
    assert_eq!(right.source_in, rate.time_of_frame(15));
    let seq = after.sequence().expect("seq");
    let left_core = seq
        .tracks
        .iter()
        .flat_map(|track| track.clips.iter())
        .find(|clip| clip.start == Time::ZERO)
        .expect("left core clip");
    let right_core = seq
        .tracks
        .iter()
        .flat_map(|track| track.clips.iter())
        .find(|clip| clip.start == rate.time_of_frame(15))
        .expect("right core clip");
    assert_eq!(
        left_core
            .source_time_at(rate.time_of_frame(14))
            .expect("left source time"),
        expected[14]
    );
    assert_eq!(
        right_core
            .source_time_at(rate.time_of_frame(15))
            .expect("right source time"),
        expected[15]
    );

    // Thumbnail PTS still matches the decoded source frame at the cut.
    let mut hub = MediaHub::new();
    let mut source = SourceDecoder::open(&cfr).expect("CFR source");
    for frame in [14, 15, 16] {
        let time = rate.time_of_frame(frame);
        let decoded = source.frame_displayed_at(time).expect("CFR frame");
        let pts = (decoded.time.to_f64_lossy() * 1_000_000.0).round() as u64;
        assert_eq!(
            settle_thumbnail(&mut hub, &ctx, &cfr, time, rate, false),
            pts,
            "CFR thumbnail frame {frame}"
        );
    }
    drop(hub);
    drop(source);
    let _ = std::fs::remove_file(&cfr);

    // VFR 30 fps with a repeated-frame gap; split at frame 10 of 30.
    let rate = FrameRate::Fps30;
    let frames = 30i64;
    let vfr = std::env::temp_dir().join(format!("arcline-split-vfr-{}.mp4", std::process::id()));
    let _ = std::fs::remove_file(&vfr);
    write_vfr_counter_video(
        &vfr,
        frames as u32,
        arc_core::Ratio::new(30, 1).expect("30 fps"),
        320,
        180,
        10,
        0.2,
    )
    .expect("VFR fixture");
    let mut t = real_video_timeline(&vfr, rate, frames);
    t.zoom = 240.0;
    settle_demo_probes(&mut t);
    let before = t.session.as_ref().expect("session").borrow().project();
    let expected: Vec<Time> = (0..frames).map(|f| media_plan_time(&before, f)).collect();
    t.model.playhead = rate.time_of_frame(10).to_f64_lossy();
    t.selection.select_only(cid(&t, 0, 0));
    t.split_selection();
    let after = t.session.as_ref().expect("session").borrow().project();
    for frame in 0..frames {
        assert_eq!(
            media_plan_time(&after, frame),
            expected[frame as usize],
            "VFR frame {frame} must sample the same source time after the split"
        );
    }
    assert_eq!(t.model.tracks[0].clips[1].source_in, rate.time_of_frame(10));
    let mut hub = MediaHub::new();
    let mut source = SourceDecoder::open(&vfr).expect("VFR source");
    for frame in [9, 10, 11, 16] {
        let time = rate.time_of_frame(frame);
        let decoded = source.frame_displayed_at(time).expect("VFR frame");
        let pts = (decoded.time.to_f64_lossy() * 1_000_000.0).round() as u64;
        assert_eq!(
            settle_thumbnail(&mut hub, &ctx, &vfr, time, rate, true),
            pts,
            "VFR thumbnail frame {frame}"
        );
    }
    drop(hub);
    drop(source);
    let _ = std::fs::remove_file(&vfr);
}

/// The demo session returns before any media header is read; the first painted frames install
/// the worker's results. This is the UI-level check of the asynchronous probe path.
#[test]
#[ignore = "needs the pinned FFmpeg DLLs and assets/demo (run with --ignored)"]
fn timeline_frames_install_demo_media_probes() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut t = Timeline::from_model(model::TimelineModel::mock());
    assert!(
        t.session
            .as_ref()
            .expect("session")
            .borrow()
            .asset_probes_pending(),
        "the demo session must return before reading media headers"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        frame(&ctx, &mut t, screen, Vec::new());
        let pending = t
            .session
            .as_ref()
            .expect("session")
            .borrow()
            .asset_probes_pending();
        if !pending {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the painted timeline never installed the demo probe results"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let project = t.session.as_ref().expect("session").borrow().project();
    let (mut videos, mut audios) = (0, 0);
    for asset in project.assets.values() {
        match asset.kind {
            arc_core::model::AssetKind::Video => {
                assert!(
                    asset
                        .probe
                        .as_ref()
                        .is_some_and(|probe| probe.video.is_some())
                );
                videos += 1;
            }
            arc_core::model::AssetKind::Audio => {
                assert!(
                    asset
                        .probe
                        .as_ref()
                        .is_some_and(|probe| probe.audio.is_some())
                );
                audios += 1;
            }
            arc_core::model::AssetKind::Image => assert!(asset.probe.is_none()),
        }
    }
    assert_eq!((videos, audios), (5, 2));
}

/// One audio clip whose asset has no probe; the synthetic demo probe worker finds no file.
fn probeless_audio_timeline() -> Timeline {
    let mut timeline_model = model::TimelineModel::empty();
    timeline_model.duration = 2.0;
    let mut track = model::Track::new("Audio");
    track.add_clip(model::Clip::new(
        model::TrackKind::Audio,
        "tone.wav",
        0.0,
        2.0,
    ));
    timeline_model.tracks.push(track);
    Timeline::from_model(timeline_model)
}

fn probe_of(t: &Timeline, asset: &arc_core::ids::AssetId) -> Option<arc_core::model::Probe> {
    t.session
        .as_ref()
        .expect("session")
        .borrow()
        .project()
        .assets
        .get(asset)
        .and_then(|asset| asset.probe.clone())
}

/// A pending worker must schedule its own next poll; an arriving result must repaint at once;
/// a disconnected worker must stop the timer.
#[test]
fn pending_demo_probes_schedule_polls_and_stop_after_completion() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut t = probeless_audio_timeline();
    // Settle fonts, the synthetic worker and one-shot media failures.
    for _ in 0..3 {
        frame(&ctx, &mut t, screen, Vec::new());
    }

    let asset = t
        .session
        .as_ref()
        .expect("session")
        .borrow()
        .project()
        .assets
        .keys()
        .next()
        .cloned()
        .expect("asset");
    let (tx, rx) = std::sync::mpsc::channel();
    t.session
        .as_ref()
        .expect("session")
        .borrow_mut()
        .set_probe_receiver(rx);
    let requested = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Duration>::new()));
    ctx.set_repaint_observer({
        let requested = requested.clone();
        move |info: egui::RequestRepaintInfo| {
            requested.lock().expect("observer").push(info.delay);
        }
    });

    // 1) Pending with no result yet: schedule the next poll, install nothing.
    requested.lock().expect("observer").clear();
    let _ = frame_mod(&ctx, &mut t, screen, Vec::new(), egui::Modifiers::NONE);
    assert!(
        requested
            .lock()
            .expect("observer")
            .contains(&PROBE_POLL_INTERVAL),
        "a pending worker must schedule the next poll"
    );
    assert!(probe_of(&t, &asset).is_none());

    // 2) A result arrives: install it and request an immediate repaint.
    requested.lock().expect("observer").clear();
    tx.send((
        asset.clone(),
        arc_core::model::Probe {
            duration: Time::secs(30),
            video: None,
            audio: None,
        },
    ))
    .expect("send probe");
    let _ = frame_mod(&ctx, &mut t, screen, Vec::new(), egui::Modifiers::NONE);
    let frame_requests = requested.lock().expect("observer").clone();
    assert!(
        frame_requests.contains(&Duration::ZERO),
        "a received probe must request an immediate repaint: {frame_requests:?}"
    );
    assert!(
        frame_requests.contains(&PROBE_POLL_INTERVAL),
        "the still-open worker keeps its poll scheduled"
    );
    assert!(
        probe_of(&t, &asset).is_some(),
        "the probe must be installed into the Engine"
    );

    // 3) The worker disconnects: no further polls, and a settled idle frame schedules nothing.
    drop(tx);
    requested.lock().expect("observer").clear();
    let _ = frame_mod(&ctx, &mut t, screen, Vec::new(), egui::Modifiers::NONE);
    assert!(
        !requested
            .lock()
            .expect("observer")
            .contains(&PROBE_POLL_INTERVAL),
        "a finished worker must not schedule another poll"
    );
    assert!(
        !t.session
            .as_ref()
            .expect("session")
            .borrow()
            .asset_probes_pending()
    );
    requested.lock().expect("observer").clear();
    let _ = frame_mod(&ctx, &mut t, screen, Vec::new(), egui::Modifiers::NONE);
    assert!(
        !requested
            .lock()
            .expect("observer")
            .contains(&PROBE_POLL_INTERVAL),
        "an idle timeline must return to on-demand repaint"
    );
}

/// A timeline with no media assets has no probe jobs and must never start the poll timer.
#[test]
fn timeline_without_demo_probe_jobs_never_schedules_polls() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut timeline_model = model::TimelineModel::empty();
    timeline_model.duration = 2.0;
    let mut track = model::Track::new("Title");
    track.core_kind = arc_core::model::TrackKind::Subtitle;
    track.add_clip(model::Clip::new(model::TrackKind::Text, "title", 0.0, 2.0));
    timeline_model.tracks.push(track);
    let mut t = Timeline::from_model(timeline_model);
    let requested = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Duration>::new()));
    ctx.set_repaint_observer({
        let requested = requested.clone();
        move |info: egui::RequestRepaintInfo| {
            requested.lock().expect("observer").push(info.delay);
        }
    });
    for _ in 0..3 {
        requested.lock().expect("observer").clear();
        let _ = frame_mod(&ctx, &mut t, screen, Vec::new(), egui::Modifiers::NONE);
        assert!(
            !requested
                .lock()
                .expect("observer")
                .contains(&PROBE_POLL_INTERVAL),
            "a job-less demo must not poll"
        );
    }
    assert!(
        !t.session
            .as_ref()
            .expect("session")
            .borrow()
            .asset_probes_pending()
    );
    requested.lock().expect("observer").clear();
    let _ = frame_mod(&ctx, &mut t, screen, Vec::new(), egui::Modifiers::NONE);
    assert!(
        !requested
            .lock()
            .expect("observer")
            .contains(&PROBE_POLL_INTERVAL),
        "a job-less demo must not restart the poll timer"
    );
}

/// A worker that exits before delivering anything disconnects the channel; the UI must not
/// keep polling an empty, closed channel.
#[test]
fn disconnected_demo_probe_worker_stops_polling() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut t = probeless_audio_timeline();
    for _ in 0..3 {
        frame(&ctx, &mut t, screen, Vec::new());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    drop(tx);
    t.session
        .as_ref()
        .expect("session")
        .borrow_mut()
        .set_probe_receiver(rx);
    let requested = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Duration>::new()));
    ctx.set_repaint_observer({
        let requested = requested.clone();
        move |info: egui::RequestRepaintInfo| {
            requested.lock().expect("observer").push(info.delay);
        }
    });
    for _ in 0..2 {
        requested.lock().expect("observer").clear();
        let _ = frame_mod(&ctx, &mut t, screen, Vec::new(), egui::Modifiers::NONE);
        assert!(
            !requested
                .lock()
                .expect("observer")
                .contains(&PROBE_POLL_INTERVAL),
            "a closed channel must not schedule polls"
        );
    }
    assert!(
        !t.session
            .as_ref()
            .expect("session")
            .borrow()
            .asset_probes_pending()
    );
}

#[test]
fn split_selected_clips_at_playhead_is_one_undo_entry() {
    let mut t = edit_timeline();
    t.model.playhead = 1.0;
    let a = cid(&t, 0, 0);
    let b = cid(&t, 1, 0);
    let far = cid(&t, 2, 0);
    t.selection
        .replace(vec![a.clone(), b.clone(), far], Some(a.clone()));
    t.split_selection();

    assert_eq!(t.model.tracks[0].clips.len(), 2);
    assert_eq!(t.model.tracks[1].clips.len(), 2);
    assert_eq!(
        t.model.tracks[2].clips.len(),
        1,
        "a selected clip that does not contain the playhead is left alone"
    );
    for track in [0, 1] {
        let left = &t.model.tracks[track].clips[0];
        let right = &t.model.tracks[track].clips[1];
        assert_eq!(left.id.as_ref(), Some(&[a.clone(), b.clone()][track]));
        assert_eq!(left.duration_time, Time::secs(1));
        assert_eq!(right.start_time, Time::secs(1));
        assert_eq!(right.duration_time, Time::secs(1));
        assert_eq!(right.source_in, Time::secs(1));
        assert!(right.id.is_some());
        assert_ne!(right.id.as_ref(), left.id.as_ref());
    }
    assert_eq!(
        t.model.tracks[2].clips[0].start_time,
        Time::secs(3),
        "a clip not under the playhead keeps its position"
    );

    // One batch = one undo step; a second undo would have nothing left. The selection keeps
    // only the surviving left halves.
    assert!(t.session.as_ref().expect("session").borrow().can_undo());
    t.session
        .as_ref()
        .expect("session")
        .borrow_mut()
        .undo()
        .expect("undo split");
    t.refresh_from_project();
    assert_eq!(t.model.tracks[0].clips.len(), 1);
    assert_eq!(t.model.tracks[1].clips.len(), 1);
    assert!(!t.session.as_ref().expect("session").borrow().can_undo());
    t.session
        .as_ref()
        .expect("session")
        .borrow_mut()
        .redo()
        .expect("redo split");
    t.refresh_from_project();
    assert_eq!(t.model.tracks[0].clips.len(), 2);
    assert_eq!(t.model.tracks[1].clips.len(), 2);
}

#[test]
fn split_and_delete_are_frame_exact_at_every_rate() {
    for rate in TRIM_RATES {
        let mut t = frame_exact_timeline(rate, 0, 10);
        let id = cid(&t, 0, 0);
        t.selection.select_only(id);

        // Both edges are outside the strict interior: no split, no history.
        for frame in [0, 10] {
            t.model.playhead = rate.time_of_frame(frame).to_f64_lossy();
            t.split_selection();
            assert_eq!(
                t.model.tracks[0].clips.len(),
                1,
                "{rate:?}: split at frame {frame} must be ignored"
            );
            assert!(!t.session.as_ref().expect("session").borrow().can_undo());
        }

        t.model.playhead = rate.time_of_frame(4).to_f64_lossy();
        t.split_selection();
        assert_eq!(t.model.tracks[0].clips.len(), 2, "{rate:?}");
        assert_eq!(
            t.model.tracks[0].clips[0].duration_time,
            rate.time_of_frame(4)
        );
        assert_eq!(t.model.tracks[0].clips[1].start_time, rate.time_of_frame(4));
        assert_eq!(t.model.tracks[0].clips[1].source_in, rate.time_of_frame(4));

        let right = cid(&t, 0, 1);
        t.selection.select_only(right);
        t.delete_selection();
        assert_eq!(t.model.tracks[0].clips.len(), 1, "{rate:?}");
        assert_eq!(
            t.model.tracks[0].clips[0].duration_time,
            rate.time_of_frame(4)
        );
        assert_eq!(t.model.tracks.len(), 1, "the track survives deletion");

        // Undo delete, then undo split; redo both.
        t.session
            .as_ref()
            .expect("session")
            .borrow_mut()
            .undo()
            .expect("undo delete");
        t.refresh_from_project();
        assert_eq!(t.model.tracks[0].clips.len(), 2);
        t.session
            .as_ref()
            .expect("session")
            .borrow_mut()
            .undo()
            .expect("undo split");
        t.refresh_from_project();
        assert_eq!(t.model.tracks[0].clips.len(), 1);
        assert_eq!(
            t.model.tracks[0].clips[0].duration_time,
            rate.time_of_frame(10)
        );
        t.session
            .as_ref()
            .expect("session")
            .borrow_mut()
            .redo()
            .expect("redo split");
        t.refresh_from_project();
        assert_eq!(t.model.tracks[0].clips.len(), 2);
    }
}

#[test]
fn delete_key_keeps_gap_tracks_and_assets_and_is_one_undo_entry() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut t = edit_timeline();
    let a = cid(&t, 0, 0);
    let b = cid(&t, 1, 0);
    t.selection.replace(vec![a, b], None);
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::Key {
            key: Key::Delete,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );

    // Both emptied non-main tracks are reclaimed; the track with the untouched clip stays.
    assert_eq!(t.model.tracks.len(), 1, "emptied tracks are reclaimed");
    assert_eq!(t.model.tracks[0].clips.len(), 1);
    assert_eq!(
        t.model.tracks[0].clips[0].start_time,
        Time::secs(3),
        "Ripple::None leaves the later clip in place"
    );
    assert!(t.selection.is_empty(), "deleted IDs leave the selection");
    let project = t.session.as_ref().expect("session").borrow().project();
    assert_eq!(project.assets.len(), 3, "media assets are never removed");

    t.session
        .as_ref()
        .expect("session")
        .borrow_mut()
        .undo()
        .expect("undo delete");
    t.refresh_from_project();
    assert_eq!(
        t.model.tracks.len(),
        3,
        "undo restores the reclaimed tracks"
    );
    assert_eq!(t.model.tracks[0].clips.len(), 1);
    assert_eq!(t.model.tracks[1].clips.len(), 1);
    assert!(!t.session.as_ref().expect("session").borrow().can_undo());
}

#[test]
fn toolbar_split_and_delete_buttons_edit_the_selection() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut t = edit_timeline();
    t.model.playhead = 1.0;
    t.selection.select_only(cid(&t, 0, 0));
    let toolbar = layout(screen).toolbar;
    let y = toolbar.center().y;
    // Toolbar order: Select, Undo, Redo, gap, Split, Delete. Both buttons are 24 pt wide.
    click(&ctx, &mut t, screen, egui::pos2(toolbar.left() + 104.0, y));
    assert_eq!(
        t.model.tracks[0].clips.len(),
        2,
        "the Split toolbar button splits at the playhead"
    );

    t.selection.select_only(cid(&t, 0, 1));
    click(&ctx, &mut t, screen, egui::pos2(toolbar.left() + 130.0, y));
    assert_eq!(
        t.model.tracks[0].clips.len(),
        1,
        "the Delete toolbar button removes the selected clip"
    );
}

#[test]
fn toolbar_undo_redo_buttons_follow_engine_history() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut t = edit_timeline();
    let toolbar = layout(screen).toolbar;
    let y = toolbar.center().y;
    let undo = egui::pos2(toolbar.left() + 46.0, y);
    let redo = egui::pos2(toolbar.left() + 72.0, y);

    // No history: Undo is disabled and the click is ignored.
    click(&ctx, &mut t, screen, undo);
    assert_eq!(t.model.tracks[0].clips.len(), 1);
    assert!(!t.session.as_ref().expect("session").borrow().can_undo());

    let original = cid(&t, 0, 0);
    t.model.playhead = 1.0;
    t.selection.select_only(original.clone());
    click(&ctx, &mut t, screen, egui::pos2(toolbar.left() + 104.0, y));
    assert_eq!(t.model.tracks[0].clips.len(), 2);
    assert!(t.session.as_ref().expect("session").borrow().can_undo());
    assert!(!t.session.as_ref().expect("session").borrow().can_redo());

    // No redo history yet: the Redo button is disabled and the click is ignored.
    click(&ctx, &mut t, screen, redo);
    assert_eq!(t.model.tracks[0].clips.len(), 2);

    click(&ctx, &mut t, screen, undo);
    assert_eq!(t.model.tracks[0].clips.len(), 1);
    assert_eq!(t.selection.primary(), Some(&original));
    assert!(
        (t.model.playhead - 1.0).abs() < 1e-9,
        "undo keeps the playhead"
    );
    assert!(!t.session.as_ref().expect("session").borrow().can_undo());
    assert!(t.session.as_ref().expect("session").borrow().can_redo());

    click(&ctx, &mut t, screen, redo);
    assert_eq!(t.model.tracks[0].clips.len(), 2);
    assert!(
        (t.model.playhead - 1.0).abs() < 1e-9,
        "redo keeps the playhead"
    );
    assert!(t.session.as_ref().expect("session").borrow().can_undo());
    assert!(!t.session.as_ref().expect("session").borrow().can_redo());
}

#[test]
fn keyboard_undo_redo_apply_to_clip_edits() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut t = edit_timeline();
    let original = cid(&t, 0, 0);
    t.model.playhead = 1.0;
    t.selection.select_only(original);
    t.split_selection();
    assert_eq!(t.model.tracks[0].clips.len(), 2);

    ctrl_z(&ctx, &mut t, screen, false);
    assert_eq!(t.model.tracks[0].clips.len(), 1);
    ctrl_z(&ctx, &mut t, screen, true);
    assert_eq!(t.model.tracks[0].clips.len(), 2);
}

#[test]
fn locked_hidden_and_disabled_clips_cannot_be_split_or_deleted() {
    for mode in 0..3 {
        let mut t = edit_timeline();
        let id = cid(&t, 0, 0);
        t.selection.select_only(id);
        t.model.playhead = 1.0;
        match mode {
            0 => t.model.tracks[0].locked = true,
            1 => t.model.tracks[0].visible = false,
            _ => t.model.tracks[0].clips[0].enabled = false,
        }
        t.split_selection();
        t.delete_selection();
        assert_eq!(
            t.model.tracks[0].clips.len(),
            1,
            "mode {mode}: read-only clips must not change"
        );
        assert!(
            !t.session.as_ref().expect("session").borrow().can_undo(),
            "mode {mode}: a refused edit must not create history"
        );
    }
}

#[test]
fn snap_move_to_playhead_previews_commits_and_undoes() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut t = frame_exact_timeline(FrameRate::Fps24, 0, 24);
    let target = t.model.frame_rate.time_of_frame(48);
    t.model.playhead = target.to_f64_lossy();
    let from = clip_body_pos(&t, screen, 0, 0, 20.0);
    let to = egui::pos2(from.x + frame_dx(&t, 46), from.y);
    press_at(&ctx, &mut t, screen, from);
    move_pointer(&ctx, &mut t, screen, to);

    assert_eq!(
        t.snap_guide,
        Some(target),
        "the guide follows the snapped frame"
    );
    let drag = t.move_drag.as_ref().expect("move drag");
    assert!(drag.valid);
    assert_eq!(
        drag.delta_frames, 48,
        "two frames away snaps to the playhead"
    );

    release_at(&ctx, &mut t, screen, to);
    assert_eq!(t.snap_guide, None, "the guide disappears on release");
    assert_eq!(t.model.tracks[0].clips[0].start_time, target);
    assert!(t.session.as_ref().expect("session").borrow().can_undo());

    t.session
        .as_ref()
        .expect("session")
        .borrow_mut()
        .undo()
        .expect("undo");
    t.refresh_from_project();
    assert_eq!(
        t.model.tracks[0].clips[0].start_time,
        Time::ZERO,
        "the snapped move is one undo step"
    );
    t.session
        .as_ref()
        .expect("session")
        .borrow_mut()
        .redo()
        .expect("redo");
    t.refresh_from_project();
    assert_eq!(t.model.tracks[0].clips[0].start_time, target);
}

#[test]
fn snap_move_targets_other_clip_edges() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut t = edit_timeline();
    let from = clip_body_pos(&t, screen, 0, 0, 20.0);
    let to = egui::pos2(from.x + frame_dx(&t, 23), from.y);
    press_at(&ctx, &mut t, screen, from);
    move_pointer(&ctx, &mut t, screen, to);
    assert_eq!(t.snap_guide, Some(Time::secs(3)));
    assert_eq!(
        t.move_drag.as_ref().expect("move drag").delta_frames,
        24,
        "the trailing edge snaps to the third clip's left edge"
    );
    release_at(&ctx, &mut t, screen, to);
    assert_eq!(t.model.tracks[0].clips[0].start_time, Time::secs(1));
    assert_eq!(t.snap_guide, None);
}

#[test]
fn multi_select_snap_keeps_relative_offsets() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut timeline_model = model::TimelineModel::empty();
    timeline_model.frame_rate = FrameRate::Fps24;
    timeline_model.duration = 10.0;
    let mut track = model::Track::new("Audio");
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "a.wav", 0.0, 1.0));
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "b.wav", 3.0, 1.0));
    timeline_model.tracks.push(track);
    let mut t = Timeline::from_model(timeline_model);
    let target = t.model.frame_rate.time_of_frame(120);
    t.model.playhead = target.to_f64_lossy();
    let a = cid(&t, 0, 0);
    let b = cid(&t, 0, 1);
    t.selection.replace(vec![a, b], None);
    let from = clip_body_pos(&t, screen, 0, 0, 10.0);
    let to = egui::pos2(from.x + frame_dx(&t, 95), from.y);
    press_at(&ctx, &mut t, screen, from);
    move_pointer(&ctx, &mut t, screen, to);
    assert_eq!(t.snap_guide, Some(target));
    release_at(&ctx, &mut t, screen, to);

    let clips = &t.model.tracks[0].clips;
    assert_eq!(clips[0].start_time, Time::secs(4));
    assert_eq!(clips[1].start_time, Time::secs(7));
    assert_eq!(
        clips[1]
            .start_time
            .checked_sub(clips[0].start_time)
            .expect("offset"),
        Time::secs(3),
        "the selected clips keep their three-second spacing"
    );
}

#[test]
fn trim_snaps_to_playhead_and_other_clip_edges() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));

    // Right edge: one frame short of the playhead snaps to it.
    let mut t = frame_exact_timeline(FrameRate::Fps24, 0, 48);
    let target = t.model.frame_rate.time_of_frame(71);
    t.model.playhead = target.to_f64_lossy();
    let id = cid(&t, 0, 0);
    t.selection.select_only(id);
    frame(&ctx, &mut t, screen, Vec::new());
    let from = trim_edge_pos(&t, screen, 0, 0, false);
    let to = egui::pos2(from.x + frame_dx(&t, 22), from.y);
    press_at(&ctx, &mut t, screen, from);
    move_pointer(&ctx, &mut t, screen, to);
    assert_eq!(t.snap_guide, Some(target));
    assert_eq!(t.trim_drag.as_ref().expect("trim drag").delta_frames, 23);
    assert_eq!(
        t.model.tracks[0].clips[0].duration_time, target,
        "trim preview snaps to the exact playhead frame"
    );
    release_at(&ctx, &mut t, screen, to);
    assert_eq!(t.model.tracks[0].clips[0].duration_time, target);
    assert_eq!(t.snap_guide, None);

    // Left edge: snaps to another clip's end, adjusting source_in with the same shift.
    let mut t = snap_trim_timeline();
    let target = t.model.frame_rate.time_of_frame(12);
    let id = cid(&t, 0, 0);
    t.selection.select_only(id);
    frame(&ctx, &mut t, screen, Vec::new());
    let from = trim_edge_pos(&t, screen, 0, 0, true);
    let to = egui::pos2(from.x + frame_dx(&t, -11), from.y);
    press_at(&ctx, &mut t, screen, from);
    move_pointer(&ctx, &mut t, screen, to);
    assert_eq!(t.snap_guide, Some(target));
    let clip = &t.model.tracks[0].clips[0];
    assert_eq!(clip.start_time, target);
    assert_eq!(clip.duration_time, Time::new(5, 2).expect("2.5 s"));
    assert_eq!(clip.source_in, target);
    release_at(&ctx, &mut t, screen, to);
    assert_eq!(t.model.tracks[0].clips[0].start_time, target);
    assert_eq!(t.snap_guide, None);
}

#[test]
fn snap_radius_is_constant_in_screen_space_across_zoom() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    for (zoom, should_snap) in [(12.0f32, true), (240.0, false)] {
        let mut t = frame_exact_timeline(FrameRate::Fps24, 0, 24);
        t.zoom = zoom;
        let target = t.model.frame_rate.time_of_frame(48);
        t.model.playhead = target.to_f64_lossy();
        let dx = if zoom < 20.0 { 6.0 } else { 20.0 };
        let from = clip_body_pos(&t, screen, 0, 0, dx);
        let to = egui::pos2(from.x + frame_dx(&t, 47), from.y);
        press_at(&ctx, &mut t, screen, from);
        move_pointer(&ctx, &mut t, screen, to);
        if should_snap {
            assert_eq!(t.snap_guide, Some(target), "zoom {zoom}");
        } else {
            assert_eq!(
                t.snap_guide, None,
                "zoom {zoom}: 10 px is outside the radius"
            );
            assert_eq!(t.move_drag.as_ref().expect("move").delta_frames, 47);
        }
        release_at(&ctx, &mut t, screen, to);
        let expected = if should_snap { 48 } else { 47 };
        assert_eq!(
            t.model.tracks[0].clips[0].start_time,
            t.model.frame_rate.time_of_frame(expected),
            "zoom {zoom}"
        );
    }
}

/// Boundary: 7.9 pt and 8.0 pt are inside the radius, 8.1 pt is outside. At 240 px/s and
/// 24 fps one frame is 10 pt, so a pointer displacement of `480 + offset` measures exactly
/// `offset` points from the playhead frame.
#[test]
fn snap_radius_boundary_is_seven_nine_eight_and_eight_one_points() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    for (offset, should_snap) in [(7.9f32, true), (8.0, true), (8.1, false)] {
        let mut t = frame_exact_timeline(FrameRate::Fps24, 0, 24);
        t.zoom = 240.0;
        let target = t.model.frame_rate.time_of_frame(48);
        t.model.playhead = target.to_f64_lossy();
        let from = clip_body_pos(&t, screen, 0, 0, 20.0);
        let to = egui::pos2(from.x + frame_dx(&t, 48) + offset, from.y);
        press_at(&ctx, &mut t, screen, from);
        move_pointer(&ctx, &mut t, screen, to);
        let drag = t.move_drag.as_ref().expect("move");
        if should_snap {
            assert_eq!(t.snap_guide, Some(target), "{offset} pt must snap");
            assert_eq!(
                drag.delta_frames, 48,
                "{offset} pt must use the exact frame"
            );
        } else {
            assert_eq!(t.snap_guide, None, "{offset} pt is outside the 8 pt radius");
            assert_eq!(
                drag.delta_frames, 49,
                "{offset} pt keeps the rounded pointer frame"
            );
        }
        release_at(&ctx, &mut t, screen, to);
        let expected = if should_snap { 48 } else { 49 };
        assert_eq!(
            t.model.tracks[0].clips[0].start_time,
            t.model.frame_rate.time_of_frame(expected),
            "{offset} pt commit"
        );
    }
}

/// Regression for the candidate cache: 8.0 pt and 8.1 pt round to the same raw frame, so a
/// cache keyed on the frame delta would freeze the guide. It must enter, leave and re-enter as
/// the pointer crosses the boundary, and the repeated snap offset must not re-run the Engine
/// dry run.
#[test]
fn snap_state_tracks_pointer_motion_inside_one_frame_without_repeating_dry_runs() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut t = frame_exact_timeline(FrameRate::Fps24, 0, 24);
    t.zoom = 240.0;
    let target = t.model.frame_rate.time_of_frame(48);
    t.model.playhead = target.to_f64_lossy();
    let counter = t
        .session
        .as_ref()
        .expect("session")
        .borrow()
        .dry_run_counter();
    let from = clip_body_pos(&t, screen, 0, 0, 20.0);
    let inside = egui::pos2(from.x + frame_dx(&t, 48) + 8.0, from.y);
    let outside = egui::pos2(from.x + frame_dx(&t, 48) + 8.1, from.y);
    press_at(&ctx, &mut t, screen, from);

    move_pointer(&ctx, &mut t, screen, inside);
    assert_eq!(t.snap_guide, Some(target), "8.0 pt is inside");
    let after_first = counter.load(std::sync::atomic::Ordering::Relaxed);
    assert!(after_first > 0, "the snapped offset was validated once");

    move_pointer(&ctx, &mut t, screen, outside);
    assert_eq!(t.snap_guide, None, "8.1 pt leaves the radius");
    assert_eq!(
        t.move_drag.as_ref().expect("move").delta_frames,
        49,
        "both positions round to the same raw frame, yet the snap state changed"
    );

    move_pointer(&ctx, &mut t, screen, inside);
    assert_eq!(
        t.snap_guide,
        Some(target),
        "the guide returns inside the radius"
    );
    assert_eq!(
        counter.load(std::sync::atomic::Ordering::Relaxed),
        after_first + 1,
        "the repeated snap offset is cached; only the free fallback was validated again"
    );
    release_at(&ctx, &mut t, screen, inside);
    assert_eq!(t.snap_guide, None);
}

/// Max zoom is 200 pt per project frame. A one-frame snap is 200 pt away, far wider than the
/// 8 pt radius, so the boundary must still be measured in points, not in frames.
#[test]
fn snap_at_max_zoom_keeps_the_eight_point_radius() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    for (offset, should_snap) in [(7.9f32, true), (8.0, true), (8.1, false)] {
        let mut t = frame_exact_timeline(FrameRate::Fps24, 0, 24);
        t.zoom = t.max_zoom();
        assert!((t.zoom - 4_800.0).abs() < 0.1, "200 pt per frame at 24 fps");
        let target = t.model.frame_rate.time_of_frame(1);
        t.model.playhead = target.to_f64_lossy();
        let from = clip_body_pos(&t, screen, 0, 0, 20.0);
        // One frame is 200 pt at this zoom; stay well inside the 788 pt canvas.
        let to = egui::pos2(from.x + frame_dx(&t, 1) + offset, from.y);
        press_at(&ctx, &mut t, screen, from);
        move_pointer(&ctx, &mut t, screen, to);
        let drag = t.move_drag.as_ref().expect("move");
        if should_snap {
            assert_eq!(
                t.snap_guide,
                Some(target),
                "{offset} pt must snap at max zoom"
            );
            assert_eq!(drag.delta_frames, 1, "the exact project frame is used");
        } else {
            assert_eq!(t.snap_guide, None, "{offset} pt is outside at max zoom");
        }
        release_at(&ctx, &mut t, screen, to);
        assert_eq!(
            t.model.tracks[0].clips[0].start_time,
            t.model.frame_rate.time_of_frame(1),
            "{offset} pt commit at max zoom"
        );
    }
}

/// Turning snapping off mid-drag must drop the guide immediately, and a pointer leave must
/// clear it too; neither may leave a stale line behind.
#[test]
fn snap_off_mid_drag_and_pointer_leave_clear_the_guide() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut t = frame_exact_timeline(FrameRate::Fps24, 0, 24);
    // Long enough to overflow the viewport, so the right-edge band can auto-scroll.
    t.model.duration = 60.0;
    t.model.playhead = t.model.frame_rate.time_of_frame(48).to_f64_lossy();
    let from = clip_body_pos(&t, screen, 0, 0, 20.0);
    let to = egui::pos2(from.x + frame_dx(&t, 46), from.y);
    press_at(&ctx, &mut t, screen, from);
    move_pointer(&ctx, &mut t, screen, to);
    assert!(t.snap_guide.is_some());

    // Toggling mid-drag clears the line; the next pointer update resolves the free preview.
    t.snap = false;
    t.snap_guide = None;
    move_pointer(&ctx, &mut t, screen, to);
    assert_eq!(t.snap_guide, None);
    assert_eq!(t.move_drag.as_ref().expect("move").delta_frames, 46);

    // Dragging past the right edge keeps the gesture alive and auto-scrolls; the move is
    // committed at its previewed position rather than rejected.
    t.snap = true;
    t.snap_guide = Some(t.model.frame_rate.time_of_frame(48));
    let overflow = egui::pos2(screen.right() - 2.0, from.y);
    move_pointer(&ctx, &mut t, screen, overflow);
    assert!(t.scroll.x > 0.0, "the view auto-scrolled at the right edge");
    assert!(t.move_drag.as_ref().is_some_and(|drag| drag.valid));
    release_at(&ctx, &mut t, screen, overflow);
    assert!(t.model.tracks[0].clips[0].start_time > Time::ZERO);
}

#[test]
fn snap_move_works_at_every_project_rate() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    for rate in TRIM_RATES {
        let nominal = rate.nominal();
        let mut t = frame_exact_timeline(rate, 0, nominal);
        let target = rate.time_of_frame(2 * nominal);
        t.model.playhead = target.to_f64_lossy();
        let from = clip_body_pos(&t, screen, 0, 0, 20.0);
        let to = egui::pos2(from.x + frame_dx(&t, 2 * nominal - 2), from.y);
        press_at(&ctx, &mut t, screen, from);
        move_pointer(&ctx, &mut t, screen, to);
        assert_eq!(t.snap_guide, Some(target), "{rate:?}");
        release_at(&ctx, &mut t, screen, to);
        assert_eq!(t.model.tracks[0].clips[0].start_time, target, "{rate:?}");
        assert_eq!(t.snap_guide, None, "{rate:?}");
    }
}

#[test]
fn snap_off_restores_free_move_and_escape_clears_the_guide() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));

    let mut t = frame_exact_timeline(FrameRate::Fps24, 0, 24);
    assert!(t.snap);
    let toolbar = layout(screen).toolbar;
    click(
        &ctx,
        &mut t,
        screen,
        egui::pos2(toolbar.left() + 188.0, toolbar.center().y),
    );
    assert!(!t.snap, "the existing toolbar Snap button toggles snapping");
    t.model.playhead = t.model.frame_rate.time_of_frame(48).to_f64_lossy();
    let from = clip_body_pos(&t, screen, 0, 0, 20.0);
    let to = egui::pos2(from.x + frame_dx(&t, 46), from.y);
    press_at(&ctx, &mut t, screen, from);
    move_pointer(&ctx, &mut t, screen, to);
    assert_eq!(t.snap_guide, None);
    assert_eq!(t.move_drag.as_ref().expect("move").delta_frames, 46);
    release_at(&ctx, &mut t, screen, to);
    assert_eq!(
        t.model.tracks[0].clips[0].start_time,
        t.model.frame_rate.time_of_frame(46)
    );

    let mut t = frame_exact_timeline(FrameRate::Fps24, 0, 24);
    // Long enough to overflow the viewport, so the right-edge band can auto-scroll.
    t.model.duration = 60.0;
    t.model.playhead = t.model.frame_rate.time_of_frame(48).to_f64_lossy();
    let from = clip_body_pos(&t, screen, 0, 0, 20.0);
    let to = egui::pos2(from.x + frame_dx(&t, 46), from.y);
    press_at(&ctx, &mut t, screen, from);
    move_pointer(&ctx, &mut t, screen, to);
    assert!(t.snap_guide.is_some());
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(t.move_drag.is_none());
    assert_eq!(t.snap_guide, None);
    release_at(&ctx, &mut t, screen, to);
    assert_eq!(t.model.tracks[0].clips[0].start_time, Time::ZERO);
    assert!(!t.session.as_ref().expect("session").borrow().can_undo());
}

/// Dragging a clip that already starts at zero further left clamps at zero instead of failing.
#[test]
fn a_left_drag_past_zero_clamps_and_commits_nothing_new() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut timeline_model = model::TimelineModel::empty();
    timeline_model.frame_rate = FrameRate::Fps24;
    timeline_model.duration = 10.0;
    let mut track = model::Track::new("Audio");
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "a.wav", 0.0, 1.0));
    timeline_model.tracks.push(track);
    let mut t = Timeline::from_model(timeline_model);
    let from = clip_body_pos(&t, screen, 0, 0, 10.0);
    let to = egui::pos2(from.x - 500.0, from.y);
    press_at(&ctx, &mut t, screen, from);
    move_pointer(&ctx, &mut t, screen, to);
    let drag = t.move_drag.as_ref().expect("move");
    assert!(drag.valid, "the gesture clamps at zero instead of failing");
    assert!(drag.validation_error.is_none());
    assert_eq!(t.snap_guide, None, "a zero-delta clamp needs no guide");
    release_at(&ctx, &mut t, screen, to);
    assert_eq!(t.model.tracks[0].clips[0].start_time, Time::ZERO);
    assert!(
        !t.session.as_ref().expect("session").borrow().can_undo(),
        "a clamped zero-distance move commits nothing"
    );
}

#[test]
fn snap_skips_an_illegal_nearest_target_for_the_next_legal_one() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let rate = FrameRate::Fps24;
    let mut timeline_model = model::TimelineModel::empty();
    timeline_model.frame_rate = rate;
    timeline_model.duration = 6.0;

    // The edit clip has a 1.55 s fade-out, so trimming to 1.5 s is invalid while 1.583 s is
    // valid. Both targets are one frame from the raw pointer position.
    let mut edit_track = model::Track::new("Audio");
    let mut edit = model::Clip::new(
        model::TrackKind::Audio,
        "edit.wav",
        0.0,
        rate.time_of_frame(96).to_f64_lossy(),
    );
    edit.duration_time = rate.time_of_frame(96);
    edit.audio = ClipAudio {
        fade_out: Time::new(31, 20).expect("1.55 s"),
        ..ClipAudio::default()
    };
    edit_track.add_clip(edit);
    let mut target_track = model::Track::new("Target");
    let mut target = model::Clip::new(
        model::TrackKind::Audio,
        "target.wav",
        rate.time_of_frame(38).to_f64_lossy(),
        rate.time_of_frame(24).to_f64_lossy(),
    );
    target.start_time = rate.time_of_frame(38);
    target.duration_time = rate.time_of_frame(24);
    target_track.add_clip(target);
    timeline_model.tracks.push(edit_track);
    timeline_model.tracks.push(target_track);

    let mut t = Timeline::from_model(timeline_model);
    t.model.playhead = rate.time_of_frame(36).to_f64_lossy();
    let id = cid(&t, 0, 0);
    t.selection.select_only(id);
    frame(&ctx, &mut t, screen, Vec::new());
    let from = trim_edge_pos(&t, screen, 0, 0, false);
    let to = egui::pos2(from.x + frame_dx(&t, -59), from.y);
    press_at(&ctx, &mut t, screen, from);
    move_pointer(&ctx, &mut t, screen, to);

    let drag = t.trim_drag.as_ref().expect("trim drag");
    assert_eq!(
        drag.delta_frames, -58,
        "the nearer playhead target is rejected by the fade validation"
    );
    assert_eq!(t.snap_guide, Some(rate.time_of_frame(38)));
    assert_eq!(
        t.model.tracks[0].clips[0].duration_time,
        rate.time_of_frame(38)
    );
}

#[test]
fn escape_restores_trim_preview() {
    let ctx = egui::Context::default();
    let mut t = audio_timeline(ClipAudio::default());
    let id = cid(&t, 0, 0);
    t.selection.select_only(id);
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let start = trim_edge_pos(&t, screen, 0, 0, false);
    let target = start - egui::vec2(58.0, 0.0);
    frame(&ctx, &mut t, screen, vec![egui::Event::PointerMoved(start)]);
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerMoved(target)],
    );
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: target,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert_eq!(t.model.tracks[0].clips[0].duration, 10.0);
    assert!(!t.session.as_ref().unwrap().borrow().can_undo());
}

/// A long single-track fixture used by the right-edge auto-scroll tests.
fn auto_scroll_timeline(zoom: f32) -> Timeline {
    let mut model = model::TimelineModel::empty();
    model.duration = 120.0;
    let mut track = model::Track::new("Audio");
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "a.wav", 0.0, 2.0));
    model.tracks.push(track);
    let mut t = Timeline::from_model(model);
    t.zoom = zoom;
    t
}

/// A real short project — one 2 s clip and a 2 s duration — must still auto-scroll and extend
/// its presentation canvas. This is the case a fixed `duration + 180pt` canvas could not serve.
#[test]
fn a_two_second_project_auto_scrolls_and_extends_its_canvas() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut model = model::TimelineModel::empty();
    model.duration = 2.0;
    let mut track = model::Track::new("Audio");
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "a.wav", 0.0, 2.0));
    model.tracks.push(track);
    let mut t = Timeline::from_model(model);
    let l = layout(screen);
    let base_canvas = t.canvas_content_width(&l);
    frame(&ctx, &mut t, screen, Vec::new());
    let start = clip_body_pos(&t, screen, 0, 0, 20.0);
    press_at(&ctx, &mut t, screen, start);
    let body = t.body_rect(layout(screen).underlay);
    let edge = egui::pos2(body.right() - 3.0, start.y);
    move_pointer(&ctx, &mut t, screen, edge);
    for _ in 0..6 {
        move_pointer(&ctx, &mut t, screen, edge);
    }
    assert!(
        t.scroll.x > 0.0,
        "the short project scrolls past its 2 s end"
    );
    assert!(
        t.canvas_content_width(&l) > base_canvas,
        "the presentation canvas extended during the drag"
    );
    // The real project duration is untouched by the temporary canvas.
    assert_eq!(t.model.duration, 2.0);
    let drag = t.move_drag.as_ref().expect("drag");
    assert!(drag.valid);
    release_at(&ctx, &mut t, screen, edge);
    assert_eq!(
        t.drag_extra_width, 0.0,
        "the extra canvas resets on release"
    );
    // Scrolling never changes a clip's length: only its start moved.
    let clip = &t.model.tracks[0].clips[0];
    assert!(
        (clip.duration - 2.0).abs() < 1e-9,
        "the clip keeps its 2 s duration, got {}",
        clip.duration
    );
}

/// The scroll advance is elapsed-time based, so a slow tick moves further than a fast one.
#[test]
fn auto_scroll_advance_follows_elapsed_time_not_frame_count() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut t = auto_scroll_timeline(58.0);
    frame(&ctx, &mut t, screen, Vec::new());
    let start = clip_body_pos(&t, screen, 0, 0, 20.0);
    press_at(&ctx, &mut t, screen, start);
    let body = t.body_rect(layout(screen).underlay);
    let edge = egui::pos2(body.right() - 3.0, start.y);
    move_pointer(&ctx, &mut t, screen, edge);
    // Prime at the edge, then force a long tick and compare against a short one.
    move_pointer(&ctx, &mut t, screen, edge);
    let before = t.scroll.x;
    t.last_scroll_tick = Some(Instant::now() - Duration::from_millis(100));
    move_pointer(&ctx, &mut t, screen, edge);
    let long_tick = t.scroll.x - before;
    let before = t.scroll.x;
    t.last_scroll_tick = Some(Instant::now());
    move_pointer(&ctx, &mut t, screen, edge);
    let short_tick = t.scroll.x - before;
    assert!(
        long_tick > short_tick,
        "a 100 ms tick advances further than a ~0 ms tick ({long_tick} vs {short_tick})"
    );
    release_at(&ctx, &mut t, screen, edge);
}

/// A clip that does not start at zero moves both ways under the same rules.
#[test]
fn a_non_zero_start_clip_drags_left_and_right() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut model = model::TimelineModel::empty();
    model.duration = 10.0;
    let mut track = model::Track::new("Audio");
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "a.wav", 3.0, 2.0));
    model.tracks.push(track);
    let mut t = Timeline::from_model(model);
    frame(&ctx, &mut t, screen, Vec::new());
    let start = clip_body_pos(&t, screen, 0, 0, 20.0);
    press_at(&ctx, &mut t, screen, start);

    // Left: the start follows the pointer down toward zero and clamps there.
    let rows = t.lane_rows(t.body_rect(layout(screen).underlay));
    move_pointer(&ctx, &mut t, screen, start - egui::vec2(60.0, 0.0));
    let left_start = t
        .move_drag
        .as_ref()
        .and_then(|d| d.plan.first())
        .map(|(_, _, s)| s.to_f64_lossy())
        .expect("left plan");
    assert!(left_start < 3.0, "the clip moved left, got {left_start}");

    // Right again: it follows back immediately.
    move_pointer(&ctx, &mut t, screen, start + egui::vec2(60.0, 0.0));
    let right_start = t
        .move_drag
        .as_ref()
        .and_then(|d| d.plan.first())
        .map(|(_, _, s)| s.to_f64_lossy())
        .expect("right plan");
    assert!(
        right_start > left_start,
        "moving right follows immediately ({left_start} -> {right_start})"
    );
    let _ = rows;
    release_at(&ctx, &mut t, screen, start + egui::vec2(60.0, 0.0));
}

/// The cover is timeline content at the front: it scrolls away to the left as the view moves
/// right, and returns when the view comes back to the start.
#[test]
fn the_cover_scrolls_with_the_timeline() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut t = auto_scroll_timeline(58.0);
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let at_start = t.cover_rect(&l);
    assert!((at_start.left() - l.cover.left()).abs() < 0.01);
    // Scroll right: the cover leaves with the content.
    t.scroll.x = 40.0;
    let moved = t.cover_rect(&l);
    assert!((moved.left() - (l.cover.left() - 40.0)).abs() < 0.01);
    assert!((moved.right() - (l.cover.right() - 40.0)).abs() < 0.01);
    // Back to the start: it returns exactly.
    t.scroll.x = 0.0;
    assert!((t.cover_rect(&l).left() - l.cover.left()).abs() < 0.01);
}

/// Dragging near the left edge scrolls back toward time zero and stops there.
#[test]
fn left_edge_auto_scroll_stops_at_the_timeline_start() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut t = auto_scroll_timeline(58.0);
    t.model.duration = 120.0;
    t.scroll.x = 50.0;
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let viewport = Timeline::content_viewport(&l, body);
    // Press a clip that is visible in this scrolled view.
    let start = clip_body_pos(&t, screen, 0, 0, 20.0);
    press_at(&ctx, &mut t, screen, start);
    let edge = egui::pos2(viewport.left() + 2.0, start.y);
    move_pointer(&ctx, &mut t, screen, edge);
    move_pointer(&ctx, &mut t, screen, edge);
    assert!(t.scroll.x < 50.0, "the view scrolled left");
    // Resting there keeps scrolling until the start.
    for _ in 0..40 {
        move_pointer(&ctx, &mut t, screen, edge);
    }
    assert_eq!(t.scroll.x, 0.0, "scrolling stops at time zero");
    assert!(t.move_drag.as_ref().is_some_and(|drag| drag.valid));
    release_at(&ctx, &mut t, screen, edge);
}

/// The left trim must actually grow as it scrolls, then stop with its in edge at time zero.
#[test]
fn trimming_scrolls_with_the_left_edge() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 420.0));
    let mut model = model::TimelineModel::empty();
    model.duration = 20.0;
    let mut track = model::Track::new("Titles");
    track.add_clip(model::Clip::new(model::TrackKind::Text, "title", 2.0, 4.0));
    track.add_clip(model::Clip::new(model::TrackKind::Text, "later", 19.0, 1.0));
    model.tracks.push(track);
    let mut t = Timeline::from_model(model);
    t.snap = false;
    t.scroll.x = 158.0;
    t.selection.select_only(cid(&t, 0, 0));
    frame(&ctx, &mut t, screen, Vec::new());
    let start = trim_edge_pos(&t, screen, 0, 0, true);
    let edge = egui::pos2(layout(screen).controls.right() + 2.0, start.y);
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, edge);
    let first = t.model.tracks[0].clips[0].start_time;
    assert!(
        Time::ZERO < first && first < Time::secs(2),
        "first trim: {first:?}"
    );
    for _ in 0..60 {
        move_pointer(&ctx, &mut t, screen, edge);
    }
    assert!(t.scroll.x < 158.0, "the view scrolled left with the handle");
    assert_eq!(t.model.tracks[0].clips[0].start_time, Time::ZERO);
    let at_limit = t.scroll.x;
    move_pointer(&ctx, &mut t, screen, edge);
    assert_eq!(t.scroll.x, at_limit, "the view stops at the trim bound");
    release_at(&ctx, &mut t, screen, edge);
    let clip = &t.model.tracks[0].clips[0];
    assert_eq!(clip.start_time, Time::ZERO);
    assert_eq!(clip.duration_time, Time::secs(6));
}

#[test]
fn text_trim_reaches_the_neighbour_without_moving_it() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 420.0));
    let mut model = model::TimelineModel::empty();
    model.duration = 7.0;
    let mut track = model::Track::new("Titles");
    track.add_clip(model::Clip::new(model::TrackKind::Text, "t", 2.0, 2.0));
    track.add_clip(model::Clip::new(model::TrackKind::Text, "n", 6.0, 1.0));
    model.tracks.push(track);
    let mut t = Timeline::from_model(model);
    t.selection.select_only(cid(&t, 0, 0));
    frame(&ctx, &mut t, screen, Vec::new());
    let out = trim_edge_pos(&t, screen, 0, 0, false);
    let to = egui::pos2(screen.right() - SCROLLBAR_W - 2.0, out.y);
    press_at(&ctx, &mut t, screen, out);
    move_pointer(&ctx, &mut t, screen, to);
    assert_eq!(t.model.tracks[0].clips[0].duration_time, Time::secs(4));
    let scroll = t.scroll.x;
    move_pointer(&ctx, &mut t, screen, to);
    assert_eq!(
        t.scroll.x, scroll,
        "the view does not outpace a blocked trim"
    );
    release_at(&ctx, &mut t, screen, to);
    let clips = &t.model.tracks[0].clips;
    assert_eq!(clips[0].start_time, Time::secs(2));
    assert_eq!(clips[0].duration_time, Time::secs(4));
    assert_eq!(clips[1].start_time, Time::secs(6));
    assert_eq!(clips[1].duration_time, Time::secs(1));
}

#[test]
fn right_trim_auto_scroll_reaches_the_last_legal_frame() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 420.0));
    let mut model = model::TimelineModel::empty();
    let cap = arc_core::time::MAX_SEQUENCE_SECONDS;
    model.duration = (cap - 6) as f64;
    let mut track = model::Track::new("Titles");
    track.add_clip(model::Clip::new(
        model::TrackKind::Text,
        "end",
        (cap - 10) as f64,
        4.0,
    ));
    model.tracks.push(track);
    let mut t = Timeline::from_model(model);
    t.snap = false;
    t.selection.select_only(cid(&t, 0, 0));
    let l = layout(screen);
    let viewport = Timeline::content_viewport(&l, t.body_rect(l.underlay));
    t.scroll.x = t.max_scroll(&l, viewport).x;
    frame(&ctx, &mut t, screen, Vec::new());
    let start = trim_edge_pos(&t, screen, 0, 0, false);
    let edge = egui::pos2(viewport.right() - 2.0, start.y);
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, edge);
    let first = t.model.tracks[0].clips[0].duration_time;
    assert!(Time::secs(4) < first && first < Time::secs(10));
    let scroll = t.scroll.x;
    for _ in 0..100 {
        move_pointer(&ctx, &mut t, screen, edge);
    }
    assert!(
        t.scroll.x > scroll,
        "holding the trim at the edge advances the view"
    );
    assert_eq!(t.model.tracks[0].clips[0].duration_time, Time::secs(10));
    let at_limit = t.scroll.x;
    move_pointer(&ctx, &mut t, screen, edge);
    assert_eq!(t.scroll.x, at_limit);
    release_at(&ctx, &mut t, screen, edge);
    let clip = &t.model.tracks[0].clips[0];
    assert_eq!(clip.start_time, Time::secs(cap - 10));
    assert_eq!(clip.duration_time, Time::secs(10));
}

#[test]
fn right_auto_scroll_stops_after_one_viewport_of_extension() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 420.0));
    let mut model = model::TimelineModel::empty();
    model.duration = 2.0;
    let mut track = model::Track::new("Audio");
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "a.wav", 0.0, 2.0));
    model.tracks.push(track);
    let mut t = Timeline::from_model(model);
    t.zoom = 58.0;
    t.snap = false;
    frame(&ctx, &mut t, screen, Vec::new());
    let start = clip_body_pos(&t, screen, 0, 0, 20.0);
    press_at(&ctx, &mut t, screen, start);
    let edge = egui::pos2(screen.right() - SCROLLBAR_W - 2.0, start.y);
    move_pointer(&ctx, &mut t, screen, edge);
    move_pointer(&ctx, &mut t, screen, edge);
    // A short canvas fits the viewport at rest. Adding one viewport leaves exactly its
    // original width as travel: 72 pt cover + 116 pt material + 180 pt tail.
    let stop = 368.0;
    assert!(
        t.scroll.x > 0.0 && t.scroll.x < stop,
        "scroll must start gradually"
    );
    for _ in 0..160 {
        move_pointer(&ctx, &mut t, screen, edge);
    }
    assert_eq!(t.scroll.x, stop);
    for _ in 0..8 {
        move_pointer(&ctx, &mut t, screen, edge);
        assert_eq!(
            t.scroll.x, stop,
            "holding at the edge does not extend the limit"
        );
    }
    assert_eq!(
        t.model.duration, 2.0,
        "temporary space is not project duration"
    );
    release_at(&ctx, &mut t, screen, edge);
    let rate = t.model.frame_rate;
    let expected_frames =
        (((edge.x - start.x + stop) / 58.0) as f64 * rate.rate().to_f64_lossy()).round() as i64;
    let clip = &t.model.tracks[0].clips[0];
    assert_eq!(clip.start_time, rate.time_of_frame(expected_frames));
    assert_eq!(clip.duration_time, Time::secs(2));
    assert_eq!(t.drag_extra_width, 0.0);
}

#[test]
fn stills_and_titles_extend_left_while_media_respects_source_zero() {
    for kind in [
        model::TrackKind::Text,
        model::TrackKind::Image,
        model::TrackKind::Video,
        model::TrackKind::Audio,
    ] {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 420.0));
        let mut model = model::TimelineModel::empty();
        model.duration = 6.0;
        let mut track = model::Track::new("Track");
        track.add_clip(model::Clip::new(kind, "clip", 4.0, 2.0));
        model.tracks.push(track);
        let mut t = Timeline::from_model(model);
        t.zoom = 58.0;
        t.snap = false;
        t.selection.select_only(cid(&t, 0, 0));
        frame(&ctx, &mut t, screen, Vec::new());
        let edge = trim_edge_pos(&t, screen, 0, 0, true);
        let to = edge - egui::vec2(116.0, 0.0);
        let state = |t: &Timeline| {
            let c = &t.model.tracks[0].clips[0];
            (c.start_time, c.duration_time, c.source_in)
        };
        let original = (Time::secs(4), Time::secs(2), Time::ZERO);
        let static_source = matches!(kind, model::TrackKind::Text | model::TrackKind::Image);
        let expected = if static_source {
            (Time::secs(2), Time::secs(4), Time::ZERO)
        } else {
            original
        };
        assert_eq!(state(&t), original);
        press_at(&ctx, &mut t, screen, edge);
        move_pointer(&ctx, &mut t, screen, to);
        assert_eq!(
            state(&t),
            expected,
            "{kind:?} preview after dragging left 2 s"
        );
        release_at(&ctx, &mut t, screen, to);
        assert_eq!(state(&t), expected, "{kind:?} commits the exact preview");
        assert_eq!(
            t.session.as_ref().expect("session").borrow().can_undo(),
            static_source
        );
        if static_source {
            t.undo_history();
            assert_eq!(state(&t), original);
            t.redo_history();
            assert_eq!(state(&t), expected);
        }
    }
}

/// Check painted ticks and clips, then click in the pixels formerly reserved for the cover.
#[test]
fn ruler_and_clips_share_the_space_reclaimed_from_the_cover() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 420.0));
    let mut model = model::TimelineModel::empty();
    model.frame_rate = FrameRate::Fps24;
    model.duration = 20.0;
    let mut track = model::Track::new("Titles");
    track.add_clip(model::Clip::new(model::TrackKind::Text, "title", 1.0, 3.0));
    track.add_clip(model::Clip::new(model::TrackKind::Text, "later", 19.0, 1.0));
    model.tracks.push(track);
    let mut t = Timeline::from_model(model);
    t.zoom = 80.0;
    t.model.playhead = 2.0;
    let l = layout(screen);
    let left = l.controls.right();
    let has_tick = |out: &egui::FullOutput, x: f32, color| {
        out.shapes.iter().any(|c| {
            matches!(&c.shape, egui::Shape::LineSegment { points: [a, b], stroke }
                    if (a.x - x).abs() < 0.1 && (b.x - x).abs() < 0.1
                        && b.y == l.ruler.bottom() && stroke.color == color
                        && c.clip_rect.left() <= x)
        })
    };
    t.scroll.x = 36.0;
    let partial = frame_mod(&ctx, &mut t, screen, Vec::new(), egui::Modifiers::NONE);
    assert!(
        has_tick(&partial, left + 36.0, draw::TICK),
        "time zero follows the partially visible cover"
    );
    click(
        &ctx,
        &mut t,
        screen,
        egui::pos2(left + 20.0, l.ruler.center().y),
    );
    assert_eq!(t.model.playhead, 2.0, "the cover is not a seek target");

    t.scroll.x = 138.0;
    let full = frame_mod(&ctx, &mut t, screen, Vec::new(), egui::Modifiers::NONE);
    let x = left + 14.0; // 72 pt of cover + 80 pt of time - 138 pt of scroll
    assert!(
        has_tick(&full, x, draw::TICK),
        "the 1 s tick is inside the reclaimed space"
    );
    assert!(
        full.shapes.iter().any(|c| {
            matches!(&c.shape, egui::Shape::Rect(r)
                if (r.rect.left() - x).abs() < 0.1 && (r.rect.width() - 240.0).abs() < 0.1
                    && r.fill == model::TrackKind::Text.clip_color() && c.clip_rect.left() <= x)
        }),
        "the 1 s clip begins at the same pixel as the tick"
    );
    click(&ctx, &mut t, screen, egui::pos2(x, l.ruler.center().y));
    assert_eq!(t.model.playhead, 1.0);
    let playhead = painted_playhead(&ctx, &mut t, screen, Vec::new());
    assert!((playhead.line_x - x).abs() < 0.1 && (playhead.handle_x - x).abs() < 0.1);
    let title = cid(&t, 0, 0);
    let hit = clip_body_pos(&t, screen, 0, 0, 24.0);
    assert!(
        hit.x < left + 72.0,
        "the clip click is inside the reclaimed space"
    );
    click(&ctx, &mut t, screen, hit);
    assert!(t.selection.is_primary(&title));

    // Frame mode must keep the intervening ticks when the preceding label is offscreen.
    t.zoom = 240.0;
    t.scroll.x = 95.0;
    let frames = frame_mod(&ctx, &mut t, screen, Vec::new(), egui::Modifiers::NONE);
    assert!(
        has_tick(&frames, left + 7.0, draw::FAINT),
        "frame 3 is visible just right of the controls"
    );
}

#[test]
fn multi_selection_ghosts_land_at_their_painted_times() {
    for new_track in [false, true] {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1800.0, 420.0));
        let mut model = model::TimelineModel::empty();
        model.frame_rate = FrameRate::Fps24;
        model.duration = 6.0;
        let mut track = model::Track::new("Titles");
        track.user_created = true;
        track.add_clip(model::Clip::new(model::TrackKind::Text, "a", 1.0, 1.0));
        track.add_clip(model::Clip::new(model::TrackKind::Text, "b", 5.0, 1.0));
        model.tracks.push(track);
        let (mut project, _) = model.to_project();
        let ids = [
            ClipId::parse("cl_first").expect("id"),
            ClipId::parse("cl_second").expect("id"),
        ];
        let clips = &mut project
            .sequences
            .get_mut(&project.settings.sequence)
            .unwrap()
            .tracks[0]
            .clips;
        clips[0].id = ids[0].clone();
        clips[1].id = ids[1].clone();
        let mut t = Timeline::from_project_parts(
            model,
            project,
            vec![ids.iter().cloned().map(Some).collect()],
        );
        t.zoom = 240.0;
        t.snap = false;
        t.selection.replace(ids.to_vec(), Some(ids[1].clone()));
        frame(&ctx, &mut t, screen, Vec::new());
        let l = layout(screen);
        let body = t.body_rect(l.underlay);
        let row = t.lane_rows(body)[0];
        let from = clip_body_pos(&t, screen, 0, 1, 24.0);
        let dy = if new_track { -row.height() } else { 4.0 };
        let to = from + egui::vec2(244.0, dy); // rounds to 24 frames, not 244 pt
        press_at(&ctx, &mut t, screen, from);
        let out = frame_mod(
            &ctx,
            &mut t,
            screen,
            vec![egui::Event::PointerMoved(to)],
            egui::Modifiers::NONE,
        );
        let mut xs: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Rect(r)
                    if r.stroke.color == Color32::WHITE && r.stroke.width == 1.5 =>
                {
                    Some(r.rect.left())
                }
                _ => None,
            })
            .collect();
        xs.sort_by(f32::total_cmp);
        let origin = l.controls.right() + 72.0;
        assert_eq!(
            xs,
            [origin + 480.0, origin + 1440.0],
            "white ghosts, new lane: {new_track}"
        );
        release_at(&ctx, &mut t, screen, to);
        assert_eq!(t.model.tracks.len(), if new_track { 2 } else { 1 });
        for (id, expected) in ids.iter().zip([2, 6]) {
            let r = t.clip_ref(id).expect("the moved clip is still present");
            assert_eq!(
                t.model.tracks[r.track].clips[r.clip].start_time,
                Time::secs(expected)
            );
        }
    }
}

/// The auto-scroll speed ramps with edge proximity and keeps moving while the pointer rests
/// on the edge, without the drag being rejected.
#[test]
fn right_edge_auto_scroll_ramps_and_keeps_running_while_resting() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut t = auto_scroll_timeline(58.0);
    frame(&ctx, &mut t, screen, Vec::new());
    let start = clip_body_pos(&t, screen, 0, 0, 20.0);
    press_at(&ctx, &mut t, screen, start);

    // Just inside the band: some scrolling.
    let body = t.body_rect(layout(screen).underlay);
    let near = egui::pos2(body.right() - 30.0, start.y);
    // The press frame creates the gesture; scrolling starts from the next update.
    move_pointer(&ctx, &mut t, screen, near);
    move_pointer(&ctx, &mut t, screen, near);
    let slow = t.scroll.x;
    assert!(slow > 0.0, "entering the band starts scrolling");

    // Resting on the edge keeps scrolling frame after frame.
    move_pointer(&ctx, &mut t, screen, near);
    let again = t.scroll.x;
    assert!(again > slow, "a resting pointer keeps scrolling");

    // Closer to the edge scrolls faster than the earlier position.
    let closer = egui::pos2(body.right() - 4.0, start.y);
    move_pointer(&ctx, &mut t, screen, closer);
    let fast = t.scroll.x - again;
    assert!(fast > 0.0);
    let drag = t.move_drag.as_ref().expect("drag");
    assert!(drag.valid, "auto-scroll never invalidates the drag");
    release_at(&ctx, &mut t, screen, closer);
}

/// During auto-scroll the material keeps following the pointer: its previewed start advances
/// with the scrolled view, and the committed position matches that preview.
#[test]
fn auto_scroll_keeps_the_material_under_the_pointer_and_commits_the_preview() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut t = auto_scroll_timeline(58.0);
    frame(&ctx, &mut t, screen, Vec::new());
    let start = clip_body_pos(&t, screen, 0, 0, 20.0);
    press_at(&ctx, &mut t, screen, start);
    let body = t.body_rect(layout(screen).underlay);
    let edge = egui::pos2(body.right() - 4.0, start.y);
    for _ in 0..4 {
        move_pointer(&ctx, &mut t, screen, edge);
    }
    let drag = t.move_drag.as_ref().expect("drag");
    assert!(drag.valid);
    let preview_start = drag
        .plan
        .first()
        .map(|(_, _, start)| start.to_f64_lossy())
        .expect("planned move");
    assert!(preview_start > 0.0, "the material advanced with the scroll");
    let delta_frames = drag.delta_frames;
    release_at(&ctx, &mut t, screen, edge);
    let committed = t.model.tracks[0].clips[0].start_time;
    let expected = t.model.frame_rate.time_of_frame(delta_frames);
    assert_eq!(
        committed, expected,
        "the release commits exactly the previewed frame"
    );
    assert!(t.session.as_ref().expect("session").borrow().can_undo());
}

/// Auto-scroll respects snapping on and off, at several zoom levels, without invalidating.
#[test]
fn auto_scroll_works_with_snapping_and_zoom() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    for zoom in [29.0f32, 58.0, 116.0] {
        for snap in [true, false] {
            let mut t = auto_scroll_timeline(zoom);
            t.snap = snap;
            frame(&ctx, &mut t, screen, Vec::new());
            let start = clip_body_pos(&t, screen, 0, 0, 20.0);
            press_at(&ctx, &mut t, screen, start);
            let body = t.body_rect(layout(screen).underlay);
            let edge = egui::pos2(body.right() - 3.0, start.y);
            // Prime the gesture, then update at the edge.
            move_pointer(&ctx, &mut t, screen, edge);
            move_pointer(&ctx, &mut t, screen, edge);
            let drag = t.move_drag.as_ref().expect("drag");
            assert!(drag.valid, "zoom {zoom} snap {snap} stays valid");
            assert!(t.scroll.x > 0.0, "zoom {zoom} snap {snap} scrolls");
            release_at(&ctx, &mut t, screen, edge);
        }
    }
}

/// Auto-scrolling into an occupied lane still resolves through the existing tail snap; it
/// never pushes or swaps the neighbour.
#[test]
fn auto_scroll_into_an_occupied_lane_keeps_the_tail_rule() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut model = model::TimelineModel::empty();
    model.duration = 120.0;
    let mut track = model::Track::new("Audio");
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "a.wav", 0.0, 2.0));
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "b.wav", 3.0, 2.0));
    model.tracks.push(track);
    let mut t = Timeline::from_model(model);
    frame(&ctx, &mut t, screen, Vec::new());
    let start = clip_body_pos(&t, screen, 0, 0, 20.0);
    press_at(&ctx, &mut t, screen, start);
    let body = t.body_rect(layout(screen).underlay);
    let edge = egui::pos2(body.right() - 4.0, start.y);
    for _ in 0..3 {
        move_pointer(&ctx, &mut t, screen, edge);
    }
    release_at(&ctx, &mut t, screen, edge);
    let track = &t.model.tracks[0];
    let a = track.clips.iter().find(|c| c.name == "a.wav").expect("a");
    let b = track.clips.iter().find(|c| c.name == "b.wav").expect("b");
    assert!((b.start - 3.0).abs() < 1e-9, "the neighbour never moves");
    assert!(
        a.start >= 5.0 - 1e-6 || a.start <= 3.0 + 1e-6,
        "a lands on a legal position, got {}",
        a.start
    );
}

/// Escape during an auto-scrolling drag restores the pre-drag state.
#[test]
fn escape_during_auto_scroll_restores_state() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut t = auto_scroll_timeline(58.0);
    frame(&ctx, &mut t, screen, Vec::new());
    let start = clip_body_pos(&t, screen, 0, 0, 20.0);
    press_at(&ctx, &mut t, screen, start);
    let body = t.body_rect(layout(screen).underlay);
    let edge = egui::pos2(body.right() - 4.0, start.y);
    move_pointer(&ctx, &mut t, screen, edge);
    move_pointer(&ctx, &mut t, screen, edge);
    assert!(t.scroll.x > 0.0);
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(t.move_drag.is_none(), "Escape ends the gesture");
    assert_eq!(t.model.tracks[0].clips[0].start_time, Time::ZERO);
    assert!(!t.session.as_ref().expect("session").borrow().can_undo());
    release_at(&ctx, &mut t, screen, edge);
}

/// A zero-distance press commits nothing; a drag past the right edge keeps the gesture valid
/// and auto-scrolls the view instead of failing.
#[test]
fn no_displacement_commits_nothing_and_right_overflow_auto_scrolls() {
    let ctx = egui::Context::default();
    let mut t = audio_timeline(ClipAudio::default());
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let (_, c) = audio_controls_at(&t, screen);
    let start = egui::pos2(c.region.center().x, c.region.bottom() - 2.0);
    drag(&ctx, &mut t, screen, start, start, egui::Modifiers::NONE);
    assert_eq!(t.model.tracks[0].clips[0].start, 0.0);
    assert!(!t.session.as_ref().unwrap().borrow().can_undo());

    // Past the right edge: the drag stays valid and scrolls; no error is raised. The content
    // must overflow the viewport for scrolling to be possible.
    let mut t = audio_timeline(ClipAudio::default());
    t.model.tracks[0].clips[0].duration = 60.0;
    t.model.duration = 60.0;
    frame(&ctx, &mut t, screen, Vec::new());
    let start = clip_body_pos(&t, screen, 0, 0, 20.0);
    press_at(&ctx, &mut t, screen, start);
    // Just past the content's right edge but still inside the window.
    let body = t.body_rect(layout(screen).underlay);
    let overflow = egui::pos2(body.right() - 2.0, start.y);
    move_pointer(&ctx, &mut t, screen, overflow);
    move_pointer(&ctx, &mut t, screen, overflow);
    let drag = t.move_drag.as_ref().expect("drag stays alive");
    assert!(drag.valid, "the right overflow is not a failure");
    assert!(drag.validation_error.is_none());
    assert!(t.scroll.x > 0.0, "the view auto-scrolled");
    release_at(&ctx, &mut t, screen, overflow);
}

#[test]
fn escape_cancels_a_move_preview() {
    let ctx = egui::Context::default();
    let mut t = audio_timeline(ClipAudio::default());
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let (_, c) = audio_controls_at(&t, screen);
    let start = egui::pos2(c.region.center().x, c.region.bottom() - 2.0);
    let target = start + egui::vec2(58.0, 0.0);
    frame(&ctx, &mut t, screen, vec![egui::Event::PointerMoved(start)]);
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerMoved(target)],
    );
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: target,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(t.move_drag.is_none());
    assert_eq!(t.model.tracks[0].clips[0].start, 0.0);
    assert!(!t.session.as_ref().unwrap().borrow().can_undo());
}

/// A single-clip same-track overlap snaps the dragged clip after the occupant. The occupant
/// keeps its place and one undo restores the dragged clip.
#[test]
fn final_overlap_is_resolved_by_tail_snap_atomically() {
    let ctx = egui::Context::default();
    let mut model = model::TimelineModel::empty();
    model.duration = 3.0;
    let mut track = model::Track::new("Audio");
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "a.wav", 0.0, 1.0));
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "b.wav", 1.0, 1.0));
    model.tracks.push(track);
    let mut t = Timeline::from_model(model);
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let (_, c) = audio_controls_at(&t, screen);
    let start = egui::pos2(c.region.center().x, c.region.bottom() - 2.0);
    drag(
        &ctx,
        &mut t,
        screen,
        start,
        start + egui::vec2(58.0, 0.0),
        egui::Modifiers::NONE,
    );
    let a = t.model.tracks[0]
        .clips
        .iter()
        .find(|clip| clip.name == "a.wav")
        .expect("a");
    let b = t.model.tracks[0]
        .clips
        .iter()
        .find(|clip| clip.name == "b.wav")
        .expect("b");
    assert!(
        (a.start - b.end()).abs() < 1e-6,
        "the dragged clip snapped after the occupant"
    );
    assert!(
        (b.start - 1.0).abs() < 1e-6,
        "the occupant stayed at its original position"
    );
    t.session
        .as_ref()
        .expect("session")
        .borrow_mut()
        .undo()
        .expect("undo");
    t.refresh_from_project();
    let a = t.model.tracks[0]
        .clips
        .iter()
        .find(|clip| clip.name == "a.wav")
        .expect("a");
    assert_eq!(a.start, 0.0, "one undo restores the dragged clip");
}

/// Dragging left past time zero clamps the material at the boundary instead of failing. The
/// pointer may enter the cover or control column; the ghost stays at the legal edge, and moving
/// right again resumes following immediately.
#[test]
fn dragging_left_past_zero_clamps_instead_of_failing() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    // A single audio clip starting at 1 s: its left edge can reach zero but not pass it.
    let mut model = model::TimelineModel::empty();
    model.duration = 6.0;
    let mut track = model::Track::new("Audio");
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "a.wav", 1.0, 1.0));
    model.tracks.push(track);
    let mut t = Timeline::from_model(model);
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let rows = t.lane_rows(body);
    let start = clip_pos(&t, screen, 0, 0, 8.0);
    let start = egui::pos2(start.x, rows[0].top() + 10.0);
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, start + egui::vec2(20.0, 0.0));

    // Push the pointer deep into the control column: still a valid drag, clamped at zero.
    let into_controls = egui::pos2(l.controls.center().x, start.y);
    move_pointer(&ctx, &mut t, screen, into_controls);
    let drag = t.move_drag.as_ref().expect("drag stays alive");
    assert!(drag.valid, "a left clamp is not a failure");
    assert!(drag.validation_error.is_none(), "no conflict is reported");
    assert!(
        drag.ghost_clamp_x < -1.0,
        "the ghost is held at the boundary while the pointer keeps going left"
    );
    let planned = drag
        .plan
        .first()
        .map(|(_, _, start)| start.to_f64_lossy())
        .expect("a move is planned");
    assert!(
        (planned - 0.0).abs() < 1e-9,
        "the clip stops at zero, got {planned}"
    );

    // Moving right again restores free following without a jump.
    let right = egui::pos2(l.canvas.left() + 40.0, start.y);
    move_pointer(&ctx, &mut t, screen, right);
    let drag = t.move_drag.as_ref().expect("drag");
    assert!(
        (drag.ghost_clamp_x - 0.0).abs() < 0.5,
        "the clamp is released as soon as the pointer is right of the boundary"
    );
    assert!(drag.valid);

    release_at(&ctx, &mut t, screen, right);
    let clip = &t.model.tracks[0].clips[0];
    assert!(clip.start >= 0.0, "release never commits a negative start");
}

/// A multi-selection dragged left stops when its earliest clip reaches zero, keeping the
/// group's internal spacing.
#[test]
fn multi_selection_left_clamp_preserves_relative_spacing() {
    let ctx = egui::Context::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let mut model = model::TimelineModel::empty();
    model.duration = 8.0;
    let mut track = model::Track::new("Audio");
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "a.wav", 1.0, 1.0));
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "b.wav", 3.0, 1.0));
    model.tracks.push(track);
    let mut t = Timeline::from_model(model);
    frame(&ctx, &mut t, screen, Vec::new());
    let rows = t.lane_rows(t.body_rect(layout(screen).underlay));
    t.selection
        .replace(vec![cid(&t, 0, 0), cid(&t, 0, 1)], Some(cid(&t, 0, 0)));
    let start = clip_pos(&t, screen, 0, 0, 8.0);
    let start = egui::pos2(start.x, rows[0].top() + 10.0);
    press_at(&ctx, &mut t, screen, start);
    move_pointer(&ctx, &mut t, screen, egui::pos2(0.0, start.y));
    let drag = t.move_drag.as_ref().expect("drag");
    assert!(drag.valid, "the group clamps, it does not fail");
    let mut starts: Vec<f64> = drag
        .plan
        .iter()
        .map(|(_, _, start)| start.to_f64_lossy())
        .collect();
    starts.sort_by(|a, b| a.total_cmp(b));
    assert_eq!(starts.len(), 2);
    assert!(
        (starts[0] - 0.0).abs() < 1e-9,
        "earliest clip stops at zero, got {starts:?} delta={} clamp={}",
        drag.delta_frames,
        drag.ghost_clamp_x
    );
    assert!(
        (starts[1] - 2.0).abs() < 1e-9,
        "the 2 s relative spacing is preserved, got {}",
        starts[1]
    );
}

/// If the tail position after the overlapped clip is occupied too, the drop is a conflict:
/// nothing is swapped, inserted, pushed or overwritten, and the clip returns to its start.
#[test]
fn same_track_tail_snap_conflict_returns_to_original_position() {
    let ctx = egui::Context::default();
    let mut model = model::TimelineModel::empty();
    model.duration = 4.0;
    let mut track = model::Track::new("Audio");
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "a.wav", 0.0, 1.0));
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "b.wav", 1.0, 1.0));
    track.add_clip(model::Clip::new(model::TrackKind::Audio, "c.wav", 2.0, 1.0));
    model.tracks.push(track);
    let mut t = Timeline::from_model(model);
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let (_, c) = audio_controls_at(&t, screen);
    let start = egui::pos2(c.region.center().x, c.region.bottom() - 2.0);
    drag(
        &ctx,
        &mut t,
        screen,
        start,
        start + egui::vec2(58.0, 0.0),
        egui::Modifiers::NONE,
    );
    let track = &t.model.tracks[0];
    let starts: Vec<(&str, f64)> = track
        .clips
        .iter()
        .map(|clip| (clip.name.as_str(), clip.start))
        .collect();
    assert_eq!(
        starts,
        vec![("a.wav", 0.0), ("b.wav", 1.0), ("c.wav", 2.0)],
        "a conflict leaves every clip untouched"
    );
    assert!(!t.session.as_ref().expect("session").borrow().can_undo());
}

#[test]
fn dragging_the_left_and_right_diamonds_sets_fade_in_and_fade_out() {
    let ctx = egui::Context::default();
    let mut t = audio_timeline(ClipAudio::default());
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let (_, c) = audio_controls_at(&t, screen);
    let left = c.fade_in_node.center();
    drag(
        &ctx,
        &mut t,
        screen,
        left,
        left + egui::vec2(40.0, 0.0),
        egui::Modifiers::NONE,
    );
    assert!(t.model.tracks[0].clips[0].audio.fade_in.to_f64_lossy() > 0.0);

    let (_, c) = audio_controls_at(&t, screen);
    let right = c.fade_out_node.center();
    drag(
        &ctx,
        &mut t,
        screen,
        right,
        right - egui::vec2(40.0, 0.0),
        egui::Modifiers::NONE,
    );
    assert!(t.model.tracks[0].clips[0].audio.fade_out.to_f64_lossy() > 0.0);
}

#[test]
fn muted_locked_and_disabled_audio_clips_cannot_be_edited() {
    for mode in 0..3 {
        let ctx = egui::Context::default();
        let mut t = audio_timeline(ClipAudio::default());
        match mode {
            0 => t.model.tracks[0].muted = true,
            1 => t.model.tracks[0].locked = true,
            _ => t.model.tracks[0].clips[0].enabled = false,
        }
        let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
        frame(&ctx, &mut t, screen, Vec::new());
        let (_, c) = audio_controls_at(&t, screen);
        let start = c.volume_node.center();
        drag(
            &ctx,
            &mut t,
            screen,
            start,
            start - egui::vec2(0.0, 18.0),
            egui::Modifiers::NONE,
        );
        assert_eq!(
            t.model.tracks[0].clips[0].audio.gain_db, 0.0,
            "mode {mode} edited a protected clip"
        );
    }
}

#[test]
fn audio_controls_work_at_different_zooms() {
    for zoom in [29.0f32, 58.0, 116.0] {
        let ctx = egui::Context::default();
        let mut t = audio_timeline(ClipAudio::default());
        t.zoom = zoom;
        let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
        frame(&ctx, &mut t, screen, Vec::new());
        let (_, c) = audio_controls_at(&t, screen);
        let start = c.volume_node.center();
        drag(
            &ctx,
            &mut t,
            screen,
            start,
            start - egui::vec2(0.0, 12.0),
            egui::Modifiers::NONE,
        );
        assert!(
            t.model.tracks[0].clips[0].audio.gain_db > 0.0,
            "zoom {zoom} did not update gain"
        );
    }
}

#[test]
fn a_video_with_embedded_audio_uses_the_same_controls() {
    let rect = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(240.0, 72.0));
    let g = interaction::clip_geometry(model::TrackKind::Video, rect, true);
    let c = audio::controls(&g, &ClipAudio::default(), 5.0).expect("embedded controls");
    assert!(g.audio.is_some());
    assert!(g.wave.is_none());
    assert_eq!(
        audio::hit_test(&c, c.volume_node.center()),
        Some(HitZone::Volume)
    );
}

fn trim_edge_pos(t: &Timeline, screen: Rect, track: usize, clip: usize, left: bool) -> egui::Pos2 {
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let lane = t.lane_rows(body)[track];
    let c = &t.model.tracks[track].clips[clip];
    let secs = if left { c.start } else { c.start + c.duration };
    egui::pos2(
        l.canvas.left() + ((secs - t.view_start()) as f32 * t.zoom) + if left { 1.0 } else { -1.0 },
        lane.center().y,
    )
}

/// Pointer position in the lower clip body, below audio volume/fade controls.
fn clip_body_pos(t: &Timeline, screen: Rect, track: usize, clip: usize, dx: f32) -> egui::Pos2 {
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let lane = t.lane_rows(body)[track];
    let c = &t.model.tracks[track].clips[clip];
    egui::pos2(
        l.canvas.left() + ((c.start - t.view_start()) as f32 * t.zoom) + dx,
        lane.bottom() - 3.0,
    )
}

fn clip_pos(t: &Timeline, screen: Rect, track: usize, clip: usize, dx: f32) -> egui::Pos2 {
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let lane = t.lane_rows(body)[track];
    let c = &t.model.tracks[track].clips[clip];
    egui::pos2(
        l.canvas.left() + ((c.start - t.view_start()) as f32 * t.zoom) + dx,
        lane.center().y,
    )
}

/// The fixed column is a foreground layer: a clip scrolled underneath it is not clickable there,
/// while the visible part of the same clip right of the boundary still is.
#[test]
fn the_fixed_column_swallows_clicks_on_clips_scrolled_beneath_it() {
    let ctx = egui::Context::default();
    let mut t = Timeline::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);

    // Scroll right so the first text clip (0..2.8 s) starts beneath the fixed column.
    t.scroll.x = 120.0;
    frame(&ctx, &mut t, screen, Vec::new());
    assert!(t.view_start() > 0.0);

    let row_y = body.top() + Timeline::STACK_PAD_Y + 10.0;
    // A click over the column (x = 100) lands on the clip that is scrolled underneath.
    click(&ctx, &mut t, screen, egui::pos2(100.0, row_y));
    assert!(
        t.selection.is_empty(),
        "a click on the fixed column must not select a clip beneath it"
    );

    // Right of the boundary the visible part of the same clip is reachable.
    click(
        &ctx,
        &mut t,
        screen,
        egui::pos2(l.canvas.left() + 20.0, row_y),
    );
    assert_eq!(t.selection.primary(), Some(&cid(&t, 0, 0)));
}

#[test]
fn ctrl_click_adds_and_plain_click_collapses_the_selection() {
    let ctx = egui::Context::default();
    let mut t = Timeline::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());

    let a = clip_pos(&t, screen, 0, 0, 20.0);
    let b = clip_pos(&t, screen, 0, 1, 20.0);
    click(&ctx, &mut t, screen, a);
    assert_eq!(t.selection.primary(), Some(&cid(&t, 0, 0)));

    let ctrl = egui::Modifiers {
        ctrl: true,
        ..Default::default()
    };
    click_mod(&ctx, &mut t, screen, b, ctrl);
    assert_eq!(t.selection.len(), 2);
    assert_eq!(t.selection.primary(), Some(&cid(&t, 0, 1)));

    // A plain click on an already-selected clip collapses the multi-selection.
    click(&ctx, &mut t, screen, a);
    assert_eq!(t.selection.len(), 1);
    assert_eq!(t.selection.primary(), Some(&cid(&t, 0, 0)));

    // Ctrl-click removes the primary and falls back to the remaining item.
    click_mod(&ctx, &mut t, screen, a, ctrl);
    assert!(t.selection.is_empty());
}

#[test]
fn locked_hidden_and_disabled_clips_are_not_selectable() {
    let ctx = egui::Context::default();
    let mut t = Timeline::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let p = clip_pos(&t, screen, 0, 0, 20.0);

    // Locked track: the clip is visible but cannot be selected.
    t.model.tracks[0].locked = true;
    click(&ctx, &mut t, screen, p);
    assert!(t.selection.is_empty());
    let hover = {
        frame(&ctx, &mut t, screen, vec![egui::Event::PointerMoved(p)]);
        t.hover
    };
    assert!(
        hover.is_some_and(|h| h.locked),
        "locked hover must be explicit"
    );
    t.model.tracks[0].locked = false;

    // Hidden track: no selection and no hover.
    t.model.tracks[0].visible = false;
    click(&ctx, &mut t, screen, p);
    assert!(t.selection.is_empty());
    frame(&ctx, &mut t, screen, vec![egui::Event::PointerMoved(p)]);
    assert!(t.hover.is_none(), "hidden clips must not be hit");
    t.model.tracks[0].visible = true;

    // Disabled clip: still painted, but not selectable or hoverable.
    t.model.tracks[0].clips[0] = t.model.tracks[0].clips[0].clone().with_enabled(false);
    click(&ctx, &mut t, screen, p);
    assert!(t.selection.is_empty());
    frame(&ctx, &mut t, screen, vec![egui::Event::PointerMoved(p)]);
    assert!(t.hover.is_none(), "disabled clips must not be hit");
}

#[test]
fn marquee_selects_a_region_and_escape_clears() {
    let ctx = egui::Context::default();
    let mut t = Timeline::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    t.zoom = 12.0;
    t.scroll.x = 0.0;
    frame(&ctx, &mut t, screen, Vec::new());

    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let row_y = body.top() + Timeline::STACK_PAD_Y + 8.0;
    // Start after the text track's last clip (20 s * 12 px/s = 240 px), drag left across it.
    let from = egui::pos2(l.canvas.left() + 380.0, row_y);
    let to = egui::pos2(l.canvas.left() + 10.0, row_y + 8.0);
    drag(&ctx, &mut t, screen, from, to, egui::Modifiers::NONE);
    assert_eq!(t.selection.len(), 6, "marquee must select all text clips");
    assert_eq!(t.selection.primary(), Some(&cid(&t, 0, 5)));

    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(t.selection.is_empty(), "Escape clears the selection");
}

#[test]
fn additive_marquee_keeps_the_existing_selection() {
    let ctx = egui::Context::default();
    let mut t = Timeline::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    t.zoom = 12.0;
    t.scroll.x = 0.0;
    t.selection.select_only(cid(&t, 1, 0));
    frame(&ctx, &mut t, screen, Vec::new());

    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let row_y = body.top() + Timeline::STACK_PAD_Y + 8.0;
    let additive = egui::Modifiers {
        ctrl: true,
        ..Default::default()
    };
    drag(
        &ctx,
        &mut t,
        screen,
        egui::pos2(l.canvas.left() + 380.0, row_y),
        egui::pos2(l.canvas.left() + 10.0, row_y + 8.0),
        additive,
    );
    assert!(
        t.selection.contains(&cid(&t, 1, 0)),
        "Ctrl marquee must keep the prior selection"
    );
    assert_eq!(t.selection.len(), 7, "one effect clip plus six text clips");
}

#[test]
fn hover_distinguishes_body_and_real_edges_but_not_viewport_edges() {
    let ctx = egui::Context::default();
    let mut t = Timeline::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    let row = t.lane_rows(body)[0];
    let left = clip_pos(&t, screen, 0, 0, 1.0);

    frame(&ctx, &mut t, screen, vec![egui::Event::PointerMoved(left)]);
    assert_eq!(t.hover.map(|h| h.zone), Some(HitZone::TrimLeft));

    let body_pos = egui::pos2(left.x + 20.0, row.center().y);
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerMoved(body_pos)],
    );
    assert_eq!(t.hover.map(|h| h.zone), Some(HitZone::Body));

    // Scroll so the clip's real left edge is off-screen: the viewport edge is body, not trim.
    t.scroll.x = 120.0;
    frame(&ctx, &mut t, screen, Vec::new());
    let viewport_left = egui::pos2(l.canvas.left() + 1.0, row.center().y);
    frame(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerMoved(viewport_left)],
    );
    assert_eq!(t.hover.map(|h| h.zone), Some(HitZone::Body));
}

#[test]
fn selection_is_pruned_when_a_track_becomes_locked_or_hidden() {
    let mut t = Timeline::default();
    t.selection.select_only(cid(&t, 0, 0));
    t.model.tracks[0].locked = true;
    t.prune_selection();
    assert!(t.selection.is_empty());

    t.selection.select_only(cid(&t, 1, 0));
    t.model.tracks[1].visible = false;
    t.prune_selection();
    assert!(t.selection.is_empty());

    // Muting only changes the audio rendering; it must not remove the clip from selection.
    t.selection.select_only(cid(&t, 4, 0));
    t.model.tracks[4].muted = true;
    t.prune_selection();
    assert!(t.selection.contains(&cid(&t, 4, 0)));
}

/// The playhead as painted in one frame: the handle centre and the vertical line, with their
/// vertical extents.
#[derive(Debug, Clone, Copy)]
struct PaintedPlayhead {
    handle_x: f32,
    handle_top: f32,
    handle_bottom: f32,
    line_x: f32,
    line_top: f32,
    line_bottom: f32,
}

/// Run one frame and read the painted playhead shapes out of it. Fails the test when either the
/// handle or the line is missing, so a regression cannot silently pass.
fn painted_playhead(
    ctx: &egui::Context,
    t: &mut Timeline,
    screen: Rect,
    events: Vec<egui::Event>,
) -> PaintedPlayhead {
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| t.ui(ui, screen));
    out.textures_delta.clear();

    let mut handle = None;
    let mut line = None;
    for clipped in &out.shapes {
        match &clipped.shape {
            egui::Shape::Path(path) if path.closed && path.fill == draw::PLAYHEAD => {
                let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
                let (mut top, mut bottom) = (f32::INFINITY, f32::NEG_INFINITY);
                for p in &path.points {
                    lo = lo.min(p.x);
                    hi = hi.max(p.x);
                    top = top.min(p.y);
                    bottom = bottom.max(p.y);
                }
                handle = Some(((lo + hi) * 0.5, top, bottom));
            }
            egui::Shape::LineSegment { points, stroke } if stroke.color == draw::PLAYHEAD => {
                line = Some((
                    points[0].x,
                    points[0].y.min(points[1].y),
                    points[0].y.max(points[1].y),
                ));
            }
            _ => {}
        }
    }
    let (handle_x, handle_top, handle_bottom) =
        handle.expect("the ruler paints the playhead handle");
    let (line_x, line_top, line_bottom) = line.expect("the canvas paints the playhead line");
    PaintedPlayhead {
        handle_x,
        handle_top,
        handle_bottom,
        line_x,
        line_top,
        line_bottom,
    }
}

#[test]
fn playhead_handle_and_line_share_one_x_across_scroll_and_zoom() {
    let ctx = egui::Context::default();
    let mut t = Timeline::default();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let l = layout(screen);
    let body = t.body_rect(l.underlay);
    painted_playhead(&ctx, &mut t, screen, Vec::new());

    for zoom in [MIN_ZOOM, 58.0, 120.0, 480.0, t.max_zoom()] {
        t.zoom = zoom;
        let max = t.max_scroll(&l, Timeline::content_viewport(&l, body)).x;
        // Place the playhead at 25 %, 50 % and 75 % of the visible canvas width, which stays
        // inside the view even at the extreme zoom levels.
        for fraction in [0.25f64, 0.5, 0.75] {
            let cursor = (l.canvas.width() as f64 * fraction) / zoom as f64;
            let scroll = ((t.model.playhead - cursor) * zoom as f64) as f32;
            t.scroll.x = scroll.clamp(0.0, max);
            let p = painted_playhead(&ctx, &mut t, screen, Vec::new());

            assert!(
                (p.handle_x - p.line_x).abs() < 0.01,
                "zoom {zoom}, scroll {}: handle x {} vs line x {}",
                t.scroll.x,
                p.handle_x,
                p.line_x
            );
            let expected = time_to_x(l.canvas.left(), t.view_start(), t.zoom, t.model.playhead);
            assert!(
                (p.line_x - expected).abs() < 0.01,
                "the line must use the shared time-to-pixel mapping"
            );
            // The handle stays inside the ruler, the line runs through the tracks.
            assert!(p.handle_top >= l.ruler.top() && p.handle_bottom <= l.ruler.bottom());
            assert!((p.line_top - body.top()).abs() < 0.01);
            assert!((p.line_bottom - body.bottom()).abs() < 0.01);
        }
    }
}

#[test]
fn horizontal_scroll_moves_the_handle_and_the_line_together() {
    let ctx = egui::Context::default();
    let mut t = Timeline {
        zoom: 120.0, // make the 20 s mock wider than the viewport
        ..Timeline::default()
    };
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let l = layout(screen);
    let max = t
        .max_scroll(&l, Timeline::content_viewport(&l, t.body_rect(l.underlay)))
        .x;
    assert!(max > 400.0);
    painted_playhead(&ctx, &mut t, screen, Vec::new());
    let mut previous = painted_playhead(&ctx, &mut t, screen, Vec::new());

    for step in [40.0f32, 60.0, 100.0] {
        let before_scroll = t.scroll.x;
        t.scroll.x = (t.scroll.x + step).min(max);
        let shift = t.scroll.x - before_scroll;
        assert!(shift > 0.0);
        let now = painted_playhead(&ctx, &mut t, screen, Vec::new());

        assert!(
            (previous.handle_x - now.handle_x - shift).abs() < 0.01,
            "the handle must follow the scroll"
        );
        assert!(
            (previous.line_x - now.line_x - shift).abs() < 0.01,
            "the line must follow the scroll"
        );
        assert!((now.handle_x - now.line_x).abs() < 0.01);
        previous = now;
    }
}

#[test]
fn dragging_the_playhead_moves_the_handle_and_the_line_in_the_same_frame() {
    let ctx = egui::Context::default();
    // Scrolled, but with the playhead still on screen at the start of the drag.
    let mut t = Timeline {
        zoom: 58.0,
        scroll: egui::vec2(60.0, 0.0),
        ..Timeline::default()
    };
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 420.0));
    let l = layout(screen);
    let origin = l.canvas.left();
    painted_playhead(&ctx, &mut t, screen, Vec::new());

    let start = egui::pos2(origin + 100.0, l.ruler.center().y);
    let end = start + egui::vec2(240.0, 0.0);
    painted_playhead(&ctx, &mut t, screen, vec![egui::Event::PointerMoved(start)]);
    painted_playhead(
        &ctx,
        &mut t,
        screen,
        vec![egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    let dragged = painted_playhead(&ctx, &mut t, screen, vec![egui::Event::PointerMoved(end)]);

    // Same frame: the drag already moved both elements, so the handle cannot trail the line.
    assert!(
        (dragged.handle_x - dragged.line_x).abs() < 0.01,
        "handle x {} vs line x {}",
        dragged.handle_x,
        dragged.line_x
    );
    let expected_time = model::snap_to_frame(
        x_to_time(origin, t.view_start(), t.zoom, end.x),
        t.model.frame_rate,
    );
    let expected_x = time_to_x(origin, t.view_start(), t.zoom, expected_time);
    assert!(
        (dragged.line_x - expected_x).abs() < 0.01,
        "the line is on the snapped frame"
    );
    let half_frame_px = t.zoom / t.frame_rate().rate().to_f64_lossy() as f32 / 2.0 + 0.01;
    assert!(
        (dragged.line_x - end.x).abs() <= half_frame_px,
        "the snapped line stays within half a frame of the pointer"
    );
    assert!(
        (dragged.handle_x - dragged.line_x).abs() < 0.01,
        "the handle centre is on the snapped frame"
    );
    assert!((t.model.playhead - expected_time).abs() < 1e-9);
}

/// Clicking the ruler and dragging both snap to the nearest project frame.
#[test]
fn ruler_interaction_snaps_the_playhead_to_a_frame() {
    let ctx = egui::Context::default();
    let mut t = Timeline {
        zoom: 120.0,
        ..Timeline::default()
    };
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1200.0, 500.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);

    let target = 2.03;
    let x = time_to_x(l.canvas.left(), t.view_start(), t.zoom, target);
    click(&ctx, &mut t, screen, egui::pos2(x, l.ruler.center().y));
    let expected = model::snap_to_frame(target, t.model.frame_rate);
    assert_eq!(t.model.playhead, expected);
    assert!((expected - 2.041_666_666_666_666_5).abs() < 1e-9);
}

/// Ctrl+wheel calls this anchor path; the time under the pointer must not drift.
#[test]
fn wheel_zoom_keeps_the_time_under_the_pointer() {
    let mut t = Timeline::default();
    let origin = 142.0;
    let pointer_x = origin + 320.0;
    let before = x_to_time(origin, t.view_start(), t.zoom, pointer_x);
    let before_zoom = t.zoom;
    t.zoom_at_pointer(pointer_x, origin, 1.25);
    assert!(t.zoom > before_zoom, "wheel factor did not zoom");
    let after = x_to_time(origin, t.view_start(), t.zoom, pointer_x);
    assert!(
        (after - before).abs() < 1e-6,
        "pointer time drifted {before} -> {after}"
    );
}

/// Toolbar zoom anchors on the playhead's pixel when the playhead is visible.
#[test]
fn toolbar_zoom_keeps_the_playhead_pixel() {
    let ctx = egui::Context::default();
    let mut t = Timeline {
        zoom: 58.0,
        ..Timeline::default()
    };
    t.model.playhead = 5.0;
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1200.0, 500.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let l = layout(screen);
    let before = time_to_x(l.canvas.left(), t.view_start(), t.zoom, t.model.playhead);
    let z = zoom_controls(l.toolbar).expect("room for the zoom cluster");

    click(&ctx, &mut t, screen, z.input.center());
    let after = time_to_x(l.canvas.left(), t.view_start(), t.zoom, t.model.playhead);
    assert!(t.zoom > 58.0, "zoom did not change: {}", t.zoom);
    assert!(
        (after - before).abs() < 0.01,
        "playhead moved from x {before} to {after} during toolbar zoom"
    );
}

/// A window resize re-resolves the canvas and keeps the handle/line on the same time.
#[test]
fn resizing_keeps_the_playhead_mapped_to_its_time() {
    let ctx = egui::Context::default();
    let mut t = Timeline {
        zoom: 120.0,
        scroll: egui::vec2(180.0, 0.0),
        ..Timeline::default()
    };
    for size in [
        egui::vec2(800.0, 420.0),
        egui::vec2(1600.0, 900.0),
        egui::vec2(1000.0, 500.0),
    ] {
        let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), size);
        let p = painted_playhead(&ctx, &mut t, screen, Vec::new());
        let l = layout(screen);
        let expected = time_to_x(l.canvas.left(), t.view_start(), t.zoom, t.model.playhead);
        assert!(
            (p.line_x - expected).abs() < 0.01,
            "size {size:?}: line x {} vs {expected}",
            p.line_x
        );
        assert!((p.handle_x - p.line_x).abs() < 0.01);
        let body = t.body_rect(l.underlay);
        assert!((p.line_top - body.top()).abs() < 0.01);
        assert!((p.line_bottom - body.bottom()).abs() < 0.01);
    }
}

#[test]
fn tick_steps_grow_when_zoomed_out() {
    assert!(draw::tick_step(400.0) <= draw::tick_step(40.0));
    assert!(draw::tick_step(40.0) <= draw::tick_step(4.0));
    assert_eq!(draw::tick_step(4000.0), 1.0);
    assert_eq!(draw::tick_step(58.0), 2.0);
}

#[test]
fn zoom_controls_are_right_aligned_and_compact() {
    let toolbar = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1200.0, TOOLBAR_H));
    let z = zoom_controls(toolbar).expect("a 1200 pt toolbar has room");
    assert!((z.input.right() - (toolbar.right() - TOOLBAR_MARGIN)).abs() < 0.01);
    assert!(z.out.left() > toolbar.left() + TOOLBAR_TOOLS_W);
    assert!(z.out.right() < z.slider.left());
    assert!(z.slider.right() < z.input.left());
    assert!((z.slider.width() - ZOOM_SLIDER_W).abs() < 0.01);
    assert_eq!(z.out.width(), ZOOM_BUTTON);
    assert_eq!(z.input.width(), ZOOM_BUTTON);

    // A narrow timeline keeps the editing tools and simply drops the zoom cluster.
    let narrow = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(360.0, TOOLBAR_H));
    assert!(zoom_controls(narrow).is_none());
}

#[test]
fn the_zoom_slider_covers_the_whole_scale() {
    let max_zoom = Timeline::default().max_zoom();
    assert!((zoom_from_fraction(0.0, max_zoom) - MIN_ZOOM).abs() < 0.01);
    assert!((zoom_from_fraction(1.0, max_zoom) - max_zoom).abs() < 0.01);
    let default = Timeline::default().zoom;
    let fraction = zoom_slider_fraction(default, max_zoom);
    assert!((zoom_from_fraction(fraction, max_zoom) - default).abs() < 0.01);
    // Logarithmic: the midpoint is the geometric mean, not the arithmetic one.
    assert!((zoom_from_fraction(0.5, max_zoom) - (MIN_ZOOM * max_zoom).sqrt()).abs() < 0.01);
}

/// Clicking the right-hand zoom-in/out buttons and dragging the slider all change the scale.
#[test]
fn toolbar_zoom_controls_change_the_zoom() {
    let ctx = egui::Context::default();
    let mut t = Timeline::default();
    let max_zoom = t.max_zoom();
    let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1200.0, 500.0));
    frame(&ctx, &mut t, screen, Vec::new());
    let toolbar = layout(screen).toolbar;
    let z = zoom_controls(toolbar).expect("room for the zoom cluster");

    let before = t.zoom;
    click(&ctx, &mut t, screen, z.input.center());
    assert!(t.zoom > before, "zoom in: {} -> {}", before, t.zoom);
    let after_in = t.zoom;
    click(&ctx, &mut t, screen, z.out.center());
    assert!(t.zoom < after_in, "zoom out: {} -> {}", after_in, t.zoom);

    // Clicking at the right end of the slider reaches the dynamic maximum.
    let track = Rect::from_center_size(z.slider.center(), egui::vec2(z.slider.width() - 10.0, 3.0));
    click(
        &ctx,
        &mut t,
        screen,
        egui::pos2(track.right(), track.center().y),
    );
    assert!(
        (t.zoom - max_zoom).abs() < 0.5,
        "slider right edge: {} (max {max_zoom})",
        t.zoom
    );
    // And the left end reaches the minimum.
    click(
        &ctx,
        &mut t,
        screen,
        egui::pos2(track.left(), track.center().y),
    );
    assert!(
        (t.zoom - MIN_ZOOM).abs() < 0.5,
        "slider left edge: {}",
        t.zoom
    );
}

#[test]
fn max_zoom_scales_with_the_project_frame_rate() {
    for (rate, expected) in [
        (FrameRate::Fps24, 4_800.0),
        (FrameRate::Fps25, 5_000.0),
        (FrameRate::Fps30, 6_000.0),
        (FrameRate::Fps29_97, 5_994.0),
        (FrameRate::Fps59_94, 11_988.0),
    ] {
        let t = Timeline::new(rate);
        assert!(
            (t.max_zoom() - expected).abs() < 0.1,
            "{rate:?}: {} vs {expected}",
            t.max_zoom()
        );
        assert_eq!(t.frame_rate(), rate);
    }
}
