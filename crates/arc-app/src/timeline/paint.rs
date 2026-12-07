//! Painting helpers for timeline clip labels, thumbnails and waveforms.

use super::*;

/// Header rect a clip label may occupy, clipped to the visible content area.
///
/// The intersection with `content` is what keeps the label at the leftmost visible part of a
/// horizontally scrolled clip and off the fixed control column. Text/effect/sticker clips use the
/// whole clip; media clips use their dedicated header strip.
pub(super) fn clip_label_rect(kind: model::TrackKind, clip_rect: Rect, content: Rect) -> Rect {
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
pub(super) fn clip_label(clip: &model::Clip, frame_rate: FrameRate) -> String {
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
pub(super) fn paint_clip_content(
    media: Option<&mut MediaHub>,
    painter: &egui::Painter,
    body: Rect,
    clip_rect: Rect,
    clip: &model::Clip,
    zoom: f32,
    frame_rate: FrameRate,
    muted: bool,
) {
    if !matches!(
        clip.kind,
        model::TrackKind::Video | model::TrackKind::Image | model::TrackKind::Audio
    ) {
        return;
    }
    let visible = clip_rect.intersect(body);
    if visible.width() < 2.0 || visible.height() < 4.0 {
        return;
    }
    let Some(media) = media else {
        draw::draw_missing(painter, visible, "media unavailable");
        return;
    };
    let Some(source) = clip.source.as_deref() else {
        draw::draw_missing(painter, visible, "media unavailable");
        return;
    };
    if media.failure(source).is_some() {
        draw::draw_missing(painter, visible, "media unavailable");
        return;
    }
    match clip.kind {
        model::TrackKind::Video => {
            let has_audio = media.has_audio(source);
            let header_h = draw::VIDEO_HEADER_H;
            let thumb_h = if has_audio {
                draw::VIDEO_THUMB_H
            } else {
                (clip_rect.height() - header_h).max(1.0)
            };
            let thumb_rect = Rect::from_min_size(
                egui::pos2(clip_rect.left(), clip_rect.top() + header_h),
                Vec2::new(clip_rect.width(), thumb_h),
            );
            paint_video(
                media,
                painter,
                body,
                clip_rect,
                thumb_rect,
                source,
                zoom,
                frame_rate,
                clip.source_in,
                clip.speed,
                clip.duration_time,
            );
            if has_audio {
                let audio_rect = Rect::from_min_size(
                    egui::pos2(clip_rect.left(), thumb_rect.bottom()),
                    Vec2::new(clip_rect.width(), draw::VIDEO_AUDIO_H),
                );
                paint_video_audio(
                    media,
                    painter,
                    body,
                    clip_rect,
                    audio_rect,
                    source,
                    zoom,
                    &clip.audio,
                    clip.duration,
                    muted,
                    clip.source_in,
                    clip.speed,
                );
            }
        }
        model::TrackKind::Image => {
            let image_rect = Rect::from_min_size(
                egui::pos2(clip_rect.left(), clip_rect.top() + draw::IMAGE_HEADER_H),
                Vec2::new(
                    clip_rect.width(),
                    (clip_rect.height() - draw::IMAGE_HEADER_H).max(1.0),
                ),
            );
            paint_image(media, painter, body, clip_rect, image_rect, source);
        }
        model::TrackKind::Audio => {
            let wave_rect = Rect::from_min_size(
                egui::pos2(clip_rect.left(), clip_rect.top() + draw::AUDIO_HEADER_H),
                Vec2::new(clip_rect.width(), draw::AUDIO_WAVE_H),
            );
            paint_audio(
                media,
                painter,
                body,
                clip_rect,
                wave_rect,
                source,
                zoom,
                &clip.audio,
                clip.duration,
                muted,
                clip.source_in,
                clip.speed,
            );
        }
        _ => {}
    }
}

/// Real decoded frames, tiled continuously across the thumbnail region. Each tile is one source
/// timestamp; the tile width is a ladder-quantised source-time step, so thumbnails stay cached while
/// the timeline scrolls. `uv_fill` centre-crops each frame into its tile, so nothing is distorted.
#[allow(clippy::too_many_arguments)]
fn paint_video(
    media: &mut MediaHub,
    painter: &egui::Painter,
    body: Rect,
    clip_rect: Rect,
    thumb_rect: Rect,
    source: &Path,
    zoom: f32,
    frame_rate: FrameRate,
    source_in: Time,
    speed: arc_core::Ratio,
    duration: Time,
) {
    let zoom = zoom.max(1.0);
    let visible = thumb_rect.intersect(body);
    if visible.width() < 2.0 || visible.height() < 2.0 {
        return;
    }
    let painter = painter.with_clip_rect(visible);
    let tile_w = (thumb_rect.height() * 16.0 / 9.0).max(24.0);
    let (source_rate, vfr) = media.video_sampling(source, frame_rate);
    // Tiles step by PROJECT frames, not source frames. A 24 fps source in a 30 fps project shows
    // the same source frame on the project frames where no new source frame exists; the media cache
    // keys CFR frames by source index, so repeats share one texture and no fake frame is decoded.
    let project_fps = frame_rate.rate().to_f64_lossy();
    let step_frames = media::thumbnail_step_frames(zoom, tile_w, project_fps);
    let step = media::thumbnail_step_seconds(step_frames, project_fps);
    // The last tile can start a hair past the media end (a frame-quantised clip can be one frame
    // longer than the container duration). Clamp the *sample* to the real source duration so that
    // tile shows the final frame instead of a failed decode / black hole. This never invents a
    // frame and never changes clip timing.
    let media_duration = media.media_duration(source);
    let view_start = ((body.left() - clip_rect.left()) / zoom) as f64;
    let view_end = ((body.right() - clip_rect.left()) / zoom) as f64;
    let clip_dur = (clip_rect.width() / zoom) as f64;
    let tiles = media::visible_tiles(0.0, clip_dur, step, view_start, view_end);
    let tile_px = (step as f32 * zoom).max(1.0);
    // The clip's length in project frames bounds the final, partial tile's sample so it never
    // reaches past the clip's effective range.
    let clip_frames = frame_rate
        .frame_at(duration, arc_core::Round::Nearest)
        .ok()
        .filter(|frames| *frames > 0)
        .map(|frames| frames as u64);
    for index in tiles {
        let rect = Rect::from_min_size(
            egui::pos2(clip_rect.left() + index as f32 * tile_px, thumb_rect.top()),
            Vec2::new(tile_px, thumb_rect.height()),
        );
        if !rect.intersects(visible) {
            continue;
        }
        // Sample time inside the project-frame span this tile represents. The last tile of a clip
        // is narrower than a step, so its sample is taken from the clip's effective interval.
        let local = match clip_frames {
            Some(clip_frames) => media::thumbnail_sample_time_within(
                frame_rate,
                index as u64,
                step_frames,
                clip_frames,
            ),
            None => media::thumbnail_sample_time(frame_rate, index as u64, step_frames),
        };
        let time = source_in
            .checked_add(local.checked_mul(speed).unwrap_or(Time::ZERO))
            .unwrap_or(Time::ZERO);
        let time = media::clamp_sample_to_media(time, media_duration);
        if let Some(visual) = media.video_frame_at(source, time, source_rate, vfr) {
            let uv = draw::uv_fill(visual.aspect, rect);
            painter.image(visual.texture.id(), rect, uv, Color32::WHITE);
        }
    }
}

/// Embedded audio of a video, drawn in the reserved bottom strip with the same decoded envelope and
/// bottom-anchored bar style as the audio tracks.
fn paint_video_audio(
    media: &mut MediaHub,
    painter: &egui::Painter,
    body: Rect,
    clip_rect: Rect,
    audio_rect: Rect,
    source: &Path,
    zoom: f32,
    audio: &ClipAudio,
    duration: f64,
    muted: bool,
    source_in: Time,
    speed: arc_core::Ratio,
) {
    let Some(wave) = media.waveform(source) else {
        return;
    };
    let visible = audio_rect.intersect(body);
    if visible.width() < 3.0 || visible.height() < 4.0 {
        return;
    }
    let rect = Rect::from_min_max(
        egui::pos2(visible.left() + 2.0, visible.top() + 1.0),
        egui::pos2(
            (visible.right() - 2.0).max(visible.left() + 3.0),
            (visible.bottom() - 1.0).max(visible.top() + 2.0),
        ),
    );
    draw::draw_waveform_bars(
        painter,
        rect,
        clip_rect.left(),
        zoom.max(1.0),
        &wave,
        if muted {
            Color32::from_rgba_unmultiplied(
                draw::WAVE_EMBEDDED.r(),
                draw::WAVE_EMBEDDED.g(),
                draw::WAVE_EMBEDDED.b(),
                105,
            )
        } else {
            draw::WAVE_EMBEDDED
        },
        audio,
        duration,
        source_in.to_f64_lossy(),
        speed.to_f64_lossy(),
    );
}

/// The decoded still image, repeated across the image region. Every repeat keeps the image's
/// proportions via `uv_fill` (centre crop), so the row has no empty areas and no distortion.
fn paint_image(
    media: &mut MediaHub,
    painter: &egui::Painter,
    body: Rect,
    clip_rect: Rect,
    image_rect: Rect,
    source: &Path,
) {
    let Some(still) = media.still(source) else {
        return;
    };
    let visible = image_rect.intersect(body);
    if visible.width() < 2.0 || visible.height() < 2.0 {
        return;
    }
    let painter = painter.with_clip_rect(visible);
    let tile_w = 72.0f32.max(image_rect.height() * 1.2);
    let mut x = clip_rect.left();
    while x < clip_rect.right() {
        let rect = Rect::from_min_size(
            egui::pos2(x, image_rect.top()),
            Vec2::new(tile_w, image_rect.height()),
        );
        if rect.intersects(visible) {
            let uv = draw::uv_fill(still.aspect, rect);
            painter.image(still.texture.id(), rect, uv, Color32::WHITE);
        }
        x += tile_w;
    }
}

/// The decoded waveform envelope for an audio clip, bottom-anchored bars in the 30 pt wave region.
fn paint_audio(
    media: &mut MediaHub,
    painter: &egui::Painter,
    body: Rect,
    clip_rect: Rect,
    wave_rect: Rect,
    source: &Path,
    zoom: f32,
    audio: &ClipAudio,
    duration: f64,
    muted: bool,
    source_in: Time,
    speed: arc_core::Ratio,
) {
    let Some(wave) = media.waveform(source) else {
        return;
    };
    let visible = wave_rect.intersect(body);
    if visible.width() < 3.0 || visible.height() < 4.0 {
        return;
    }
    let rect = Rect::from_min_max(
        egui::pos2(visible.left() + 2.0, visible.top() + 1.0),
        egui::pos2(
            (visible.right() - 2.0).max(visible.left() + 3.0),
            (visible.bottom() - 1.0).max(visible.top() + 2.0),
        ),
    );
    draw::draw_waveform_bars(
        painter,
        rect,
        clip_rect.left(),
        zoom.max(1.0),
        &wave,
        if muted {
            Color32::from_rgba_unmultiplied(
                draw::WAVE_BLUE.r(),
                draw::WAVE_BLUE.g(),
                draw::WAVE_BLUE.b(),
                95,
            )
        } else {
            draw::WAVE_BLUE
        },
        audio,
        duration,
        source_in.to_f64_lossy(),
        speed.to_f64_lossy(),
    );
}


