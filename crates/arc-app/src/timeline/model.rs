//! Timeline mock model: track types, clips and the rules that derive a track's type from its
//! content. No engine types are involved; real integration replaces this module's data source.

use arc_core::ids::{AssetId, ClipId, TrackId};
use arc_core::model::{
    Asset, AssetKind, AssetStatus, Clip as CoreClip, ClipAudio, Project, Title, Track as CoreTrack,
    TrackKind as CoreTrackKind,
};
use arc_core::time::{FrameRate, Round, Time};
use egui::Color32;
use std::path::Path;

/// The six content types a track can hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrackKind {
    Text,
    Effect,
    Sticker,
    Video,
    Image,
    Audio,
}

impl TrackKind {
    #[cfg_attr(not(test), allow(dead_code))]
    pub const ALL: [TrackKind; 6] = [
        TrackKind::Text,
        TrackKind::Effect,
        TrackKind::Sticker,
        TrackKind::Video,
        TrackKind::Image,
        TrackKind::Audio,
    ];

    /// Human readable name, used in tooltips.
    pub fn label(self) -> &'static str {
        match self {
            TrackKind::Text => "Text",
            TrackKind::Effect => "Effect",
            TrackKind::Sticker => "Sticker",
            TrackKind::Video => "Video",
            TrackKind::Image => "Image",
            TrackKind::Audio => "Audio",
        }
    }

    /// Fixed lane height in logical points for this content type. It never changes: all tracks of
    /// one type share it, zoom does not scale it, and the UI offers no way to edit it.
    pub const fn lane_height(self) -> f32 {
        match self {
            TrackKind::Text | TrackKind::Effect | TrackKind::Sticker => 24.0,
            TrackKind::Video | TrackKind::Image => 76.0,
            TrackKind::Audio => 50.0,
        }
    }

    /// Clip height: the lane height minus the 2 pt padding at the top and bottom.
    pub fn clip_height(self) -> f32 {
        self.lane_height() - 4.0
    }

    /// Visual tracks can be hidden; audio-only tracks cannot.
    pub fn is_visual(self) -> bool {
        self != TrackKind::Audio
    }

    /// Tracks that carry audio and therefore expose a mute toggle.
    pub fn has_audio(self) -> bool {
        matches!(self, TrackKind::Video | TrackKind::Audio)
    }

    /// Clip background colour.
    pub fn clip_color(self) -> Color32 {
        match self {
            TrackKind::Text => Color32::from_rgb(0x8a, 0x45, 0x3c),
            TrackKind::Effect => Color32::from_rgb(0x6d, 0x5a, 0x30),
            TrackKind::Sticker => Color32::from_rgb(0x5c, 0x4a, 0x6e),
            TrackKind::Video => Color32::from_rgb(0x06, 0x4f, 0x58),
            TrackKind::Image => Color32::from_rgb(0x10, 0x4a, 0x4f),
            TrackKind::Audio => Color32::from_rgb(0x10, 0x36, 0x57),
        }
    }
}

/// One clip on a lane.
#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    pub id: Option<ClipId>,
    pub kind: TrackKind,
    /// The clip's actual content: the text body of a title, the effect name, the sticker name, or
    /// the media file name for video/image/audio clips.
    pub name: String,
    /// Start on the timeline, in seconds.
    pub start: f64,
    /// Duration, in seconds (screen cache; exact value is `duration_time`).
    pub duration: f64,
    pub start_time: Time,
    pub duration_time: Time,
    pub source_in: Time,
    pub speed: arc_core::Ratio,
    /// Real source file for video, image and audio clips (the mock project uses `assets/demo`).
    pub source: Option<std::path::PathBuf>,
    /// Clip-level disabled state, distinct from a hidden track. A disabled clip stays visible but
    /// is dimmed and cannot be selected or edited.
    pub enabled: bool,
    /// The same audio parameter struct used by the engine, mixer and exporter.
    pub audio: ClipAudio,
}

impl Clip {
    pub fn new(kind: TrackKind, name: &str, start: f64, duration: f64) -> Clip {
        Clip {
            id: None,
            kind,
            name: name.to_string(),
            start,
            duration,
            start_time: Time::new((start * 1_000_000.0).round() as i64, 1_000_000)
                .unwrap_or(Time::ZERO),
            duration_time: Time::new((duration * 1_000_000.0).round() as i64, 1_000_000)
                .unwrap_or(Time::ZERO),
            source_in: Time::ZERO,
            speed: arc_core::Ratio::ONE,
            source: None,
            enabled: true,
            audio: ClipAudio::default(),
        }
    }

    /// Attach the real media file this clip visualises.
    pub fn with_source(mut self, path: impl Into<std::path::PathBuf>) -> Clip {
        self.source = Some(path.into());
        self
    }

    /// Disable this clip without hiding its track. Used by the 3A visual tests and by the future
    /// inspector toggle; it never changes the clip's timing.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn with_enabled(mut self, enabled: bool) -> Clip {
        self.enabled = enabled;
        self
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn with_audio(mut self, audio: ClipAudio) -> Clip {
        self.audio = audio;
        self
    }

    /// File name of the source, for clip labels.
    pub fn source_name(&self) -> Option<String> {
        self.source
            .as_deref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn end(&self) -> f64 {
        self.start + self.duration
    }
}

/// Stable view-layer names for the Phase 4 data foundation.
#[allow(dead_code)]
pub type TimelineView = TimelineModel;
#[allow(dead_code)]
pub type TrackView = Track;
#[allow(dead_code)]
pub type ClipView = Clip;

/// Directory of the demo media checked into the repository, used by the mock timeline. This is
/// presentation data for the Phase 1 visualisation; imported projects will resolve real asset paths.
pub fn demo_media(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/demo")
        .join(name)
}

/// Lane height, in points, of a track that holds no clips yet. The first clip gives the track its
/// content type and with it the fixed height for that type.
pub const UNTYPED_LANE_H: f32 = 24.0;

/// Height, in points, of the blank operation band above and below the lane stack: exactly one
/// standard video/image lane. It is derived from [`TrackKind::lane_height`], so changing a lane
/// height keeps the band in step. The band is canvas, not a track.
pub const STACK_PAD_Y: f32 = TrackKind::Video.lane_height();

/// A lane. Its type is not stored: it is derived from the clips it holds, so an empty track is
/// untyped and removing every clip re-opens it for another kind.
///
/// The lane height is not editable state: it is derived from the content type (see [`Track::height`]),
/// so all tracks of one type always share the same height and nothing can resize an individual lane.
#[derive(Debug, Clone)]
pub struct Track {
    pub id: Option<TrackId>,
    /// Core track kind, retained for empty lanes where no clip can infer it.
    pub core_kind: CoreTrackKind,
    pub name: String,
    pub clips: Vec<Clip>,
    pub locked: bool,
    pub visible: bool,
    pub muted: bool,
    pub main: bool,
    /// The core track was explicitly created by the user; kept even when it becomes empty.
    pub user_created: bool,
}

impl Track {
    pub fn new(name: &str) -> Track {
        Track {
            id: None,
            core_kind: CoreTrackKind::Video,
            name: name.to_string(),
            clips: Vec::new(),
            locked: false,
            visible: true,
            muted: false,
            main: false,
            user_created: false,
        }
    }

    /// The lane's content type, used for its height, controls, hit testing and painting.
    ///
    /// Video and Image are one visual-media lane type: a lane holding a mix of both reports
    /// [`TrackKind::Video`], while each clip keeps its own [`TrackKind`] for its thumbnail/decoding.
    /// An empty lane is untyped (compact); its core kind still decides what it accepts.
    pub fn kind(&self) -> Option<TrackKind> {
        self.clips.first().map(|c| match c.kind {
            TrackKind::Image => TrackKind::Video,
            kind => kind,
        })
    }

    /// Fixed lane height in logical points for this track: [`TrackKind::lane_height`] once the track
    /// has content type, and [`UNTYPED_LANE_H`] while it is empty. It is a pure function of the
    /// content type, so zoom, scroll and DPI scaling cannot change it.
    pub fn height(&self) -> f32 {
        self.kind().map_or(UNTYPED_LANE_H, TrackKind::lane_height)
    }

    /// Whether the lane can host a clip of `kind`. Video and Image share one visual-media lane and
    /// may be mixed; audio and subtitles keep their own lane type.
    pub fn can_accept(&self, kind: TrackKind) -> bool {
        let lane = |k: TrackKind| {
            if k == TrackKind::Image {
                TrackKind::Video
            } else {
                k
            }
        };
        let wanted = lane(kind);
        self.clips.iter().all(|c| lane(c.kind) == wanted)
    }

    /// Compatibility for a persisted move: an empty lane still has a core kind, so an empty audio
    /// track must not accept a video clip merely because it has no UI-visible content yet.
    pub fn can_accept_persisted(&self, kind: TrackKind) -> bool {
        if !self.can_accept(kind) {
            return false;
        }
        match kind {
            TrackKind::Video | TrackKind::Image => self.core_kind == CoreTrackKind::Video,
            TrackKind::Audio => self.core_kind == CoreTrackKind::Audio,
            TrackKind::Text => self.core_kind == CoreTrackKind::Subtitle,
            TrackKind::Effect | TrackKind::Sticker => false,
        }
    }

    /// Add a clip when the content type is compatible; returns false when it must be rejected.
    pub fn add_clip(&mut self, clip: Clip) -> bool {
        if !self.can_accept(clip.kind) {
            return false;
        }
        self.clips.push(clip);
        true
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn remove_clip(&mut self, index: usize) -> Option<Clip> {
        if index >= self.clips.len() {
            return None;
        }
        Some(self.clips.remove(index))
    }
}

/// A mock timeline: enough tracks to show every content type, the ordering rule (visual content
/// above the main video, audio below) and scrolling in both directions.
#[derive(Debug, Clone)]
pub struct TimelineModel {
    pub tracks: Vec<Track>,
    pub playhead: f64,
    pub duration: f64,
    /// Exact sequence rate from the project configuration.
    pub frame_rate: FrameRate,
}

impl TimelineModel {
    /// Sample project used by the app until the engine feed is wired.
    ///
    /// The media is real, licenced footage, photographs and audio (`assets/demo/README.md`):
    /// people in a city street and a market, ocean cliffs, a passing train and seagulls behind a
    /// ferry, a landscape and a portrait photograph, piano music and a human voice reading. The
    /// text track carries Chinese titles and subtitles; all six track kinds are present, with
    /// visual tracks above the main video and audio tracks below it.
    pub fn mock() -> TimelineModel {
        if std::env::var_os("ARCLINE_TIMELINE_EMPTY").is_some() {
            return TimelineModel::empty();
        }
        let mut tracks = Vec::new();

        let mut text = Track::new("Text / subtitles");
        text.add_clip(Clip::new(TrackKind::Text, "开场 · 山海之间", 0.0, 2.5));
        text.add_clip(Clip::new(
            TrackKind::Text,
            "字幕 · 海浪拍打冰岛海岸",
            2.5,
            4.5,
        ));
        text.add_clip(Clip::new(
            TrackKind::Text,
            "字幕 · 城市街角的人流",
            7.0,
            3.0,
        ));
        text.add_clip(Clip::new(
            TrackKind::Text,
            "字幕 · 集市里的烟火气",
            10.0,
            3.0,
        ));
        text.add_clip(Clip::new(TrackKind::Text, "字幕 · 海鸥追随渡轮", 13.0, 4.0));
        text.add_clip(Clip::new(TrackKind::Text, "片尾 · 谢谢观看", 17.5, 2.5));
        tracks.push(text);

        let mut effect = Track::new("Effects");
        effect.add_clip(Clip::new(TrackKind::Effect, "调色 · 暖阳", 0.5, 5.0));
        effect.add_clip(Clip::new(TrackKind::Effect, "虚化 · 柔光", 7.5, 3.5));
        effect.add_clip(Clip::new(TrackKind::Effect, "锐化 · 细节", 13.0, 3.5));
        tracks.push(effect);

        let mut sticker = Track::new("Stickers");
        sticker.add_clip(Clip::new(TrackKind::Sticker, "海浪贴纸", 2.0, 2.5));
        sticker.add_clip(Clip::new(TrackKind::Sticker, "集市贴纸", 9.0, 3.0));
        sticker.add_clip(Clip::new(TrackKind::Sticker, "飞鸟贴纸", 14.0, 2.5));
        tracks.push(sticker);

        let mut image = Track::new("Images");
        image.add_clip(
            Clip::new(TrackKind::Image, "mountain_lake.png", 7.5, 3.5)
                .with_source(demo_media("mountain_lake.png")),
        );
        image.add_clip(
            Clip::new(TrackKind::Image, "studio_portrait.png", 14.0, 3.5)
                .with_source(demo_media("studio_portrait.png")),
        );
        tracks.push(image);

        let mut supporting = Track::new("B-roll");
        supporting.add_clip(
            Clip::new(TrackKind::Video, "ocean_cliffs.mp4", 2.0, 5.0)
                .with_source(demo_media("ocean_cliffs.mp4")),
        );
        supporting.add_clip(
            Clip::new(TrackKind::Video, "seagulls.mp4", 12.5, 4.5)
                .with_source(demo_media("seagulls.mp4")),
        );
        tracks.push(supporting);

        let mut main = Track::new("Main video");
        main.add_clip(
            Clip::new(TrackKind::Video, "city_street.mp4", 0.0, 5.0)
                .with_source(demo_media("city_street.mp4")),
        );
        main.add_clip(
            Clip::new(TrackKind::Video, "train_station.mp4", 5.0, 4.0)
                .with_source(demo_media("train_station.mp4")),
        );
        main.add_clip(
            Clip::new(TrackKind::Video, "market_crowd.mp4", 9.0, 4.0)
                .with_source(demo_media("market_crowd.mp4")),
        );
        main.main = true;
        tracks.push(main);

        let mut music = Track::new("Music");
        music.add_clip(
            Clip::new(TrackKind::Audio, "piano_theme.wav", 0.0, 20.0)
                .with_source(demo_media("piano_theme.wav")),
        );
        tracks.push(music);

        let mut narration = Track::new("Narration");
        narration.add_clip(
            Clip::new(TrackKind::Audio, "narration.wav", 1.0, 18.0)
                .with_source(demo_media("narration.wav")),
        );
        tracks.push(narration);

        TimelineModel {
            tracks,
            playhead: 2.0,
            duration: 20.0,
            frame_rate: FrameRate::Fps24,
        }
    }

    /// Build the presentation lanes from the live project.
    /// needs for commands; nothing in this model is written back except through the Engine.
    ///
    /// Core tracks are stored bottom→top (`docs/02 §1`); the view lists lanes top→bottom, so the
    /// conversion iterates the active sequence in reverse.
    pub fn from_project(project: &Project, media_root: &Path) -> TimelineModel {
        let Some(sequence) = project.sequence() else {
            return TimelineModel::empty();
        };
        let mut tracks = Vec::new();
        let mut duration = 0.0f64;
        for source in sequence.tracks.iter().rev() {
            let kind = match source.kind {
                CoreTrackKind::Audio => TrackKind::Audio,
                CoreTrackKind::Subtitle => TrackKind::Text,
                CoreTrackKind::Video => {
                    let all_images = source.clips.iter().all(|clip| {
                        clip.asset
                            .as_ref()
                            .and_then(|id| project.assets.get(id))
                            .is_some_and(|asset| asset.kind == AssetKind::Image)
                    });
                    if all_images {
                        TrackKind::Image
                    } else {
                        TrackKind::Video
                    }
                }
            };
            let mut track = Track::new(&source.name);
            track.id = Some(source.id.clone());
            track.core_kind = source.kind;
            track.main = source.main;
            track.locked = source.locked;
            track.visible = source.enabled;
            track.muted = source.muted;
            track.user_created = source.user_created;
            for clip in &source.clips {
                let asset = clip.asset.as_ref().and_then(|id| project.assets.get(id));
                let name = clip
                    .title
                    .as_ref()
                    .map(|title| title.text.clone())
                    .or_else(|| {
                        asset.and_then(|a| {
                            Path::new(&a.path)
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                        })
                    })
                    .or_else(|| clip.label.clone())
                    .unwrap_or_else(|| "clip".into());
                // Each clip keeps its own kind so a mixed visual lane round-trips: an image asset
                // stays an image clip even on a lane whose first clip is a video.
                let clip_kind = match asset.map(|a| a.kind) {
                    Some(AssetKind::Image) => TrackKind::Image,
                    Some(AssetKind::Audio) => TrackKind::Audio,
                    _ => kind,
                };
                let mut ui = Clip::new(
                    clip_kind,
                    &name,
                    clip.start.to_f64_lossy(),
                    clip.duration.to_f64_lossy(),
                )
                .with_audio(clip.audio)
                .with_enabled(clip.enabled);
                ui.id = Some(clip.id.clone());
                ui.start_time = clip.start;
                ui.duration_time = clip.duration;
                ui.source_in = clip.source_in;
                ui.speed = clip.speed;
                if let Some(asset) = asset {
                    let path = Path::new(&asset.path);
                    ui.source = Some(if path.is_absolute() {
                        path.to_path_buf()
                    } else {
                        media_root.join(path)
                    });
                }
                duration = duration.max(clip.start.to_f64_lossy() + clip.duration.to_f64_lossy());
                track.add_clip(ui);
            }
            tracks.push(track);
        }
        TimelineModel {
            tracks,
            playhead: 0.0,
            duration,
            frame_rate: sequence.frame_rate(),
        }
    }

    /// Convert the demo presentation model into a real Project for the in-memory demo session.
    /// The returned IDs are parallel to `tracks`/`clips`; unsupported content becomes a title clip.
    ///
    /// The view lists lanes top→bottom, but `docs/02 §1/§3.2` order `sequence.tracks` bottom→top
    /// with z-order by index (higher composites on top). The core tracks are therefore pushed in
    /// reverse: the top lane of the timeline becomes the last (highest) core track, so what the
    /// user sees on top also composites on top. Getting this backwards made the main video cover
    /// the image and B-roll lanes above it (T5).
    pub fn to_project(&self) -> (Project, Vec<Vec<Option<ClipId>>>) {
        let mut project = Project::new(
            "Arcline Demo",
            self.frame_rate,
            arc_core::model::Resolution { w: 1920, h: 1080 },
        );
        let seq_id = project.settings.sequence.clone();
        let sequence = project.sequences.get_mut(&seq_id).expect("sequence");
        let mut assets: std::collections::HashMap<String, AssetId> = Default::default();
        let mut ids: Vec<Vec<Option<ClipId>>> = vec![Vec::new(); self.tracks.len()];
        let mut core_tracks: Vec<CoreTrack> = Vec::with_capacity(self.tracks.len());
        for (view_index, track) in self.tracks.iter().enumerate() {
            if matches!(track.kind(), Some(TrackKind::Effect | TrackKind::Sticker)) {
                // These are presentation-only lanes until the project model has a real
                // effect/sticker track representation.
                continue;
            }
            let core_kind = match track.kind() {
                Some(TrackKind::Audio) => CoreTrackKind::Audio,
                Some(TrackKind::Video) => CoreTrackKind::Video,
                Some(TrackKind::Text) => CoreTrackKind::Subtitle,
                Some(TrackKind::Image | TrackKind::Effect | TrackKind::Sticker) => {
                    unreachable!()
                }
                None => track.core_kind,
            };
            let mut core_track = CoreTrack {
                id: track.id.clone().unwrap_or_else(TrackId::generate),
                kind: core_kind,
                name: track.name.clone(),
                enabled: track.visible,
                locked: track.locked,
                opacity: 1.0,
                main: track.main,
                user_created: track.user_created,
                gain_db: 0.0,
                muted: track.muted,
                clips: Default::default(),
                transitions: Default::default(),
            };
            let mut track_ids = Vec::with_capacity(track.clips.len());
            for clip in &track.clips {
                let id = ClipId::generate();
                // The asset kind follows the clip, not the lane: a visual lane may mix video and
                // stills, so each clip carries its own asset kind.
                let asset_kind = match clip.kind {
                    TrackKind::Audio => Some(AssetKind::Audio),
                    TrackKind::Image => Some(AssetKind::Image),
                    TrackKind::Video => Some(AssetKind::Video),
                    TrackKind::Text | TrackKind::Effect | TrackKind::Sticker => None,
                };
                let (asset, title) = if let Some(source) = &clip.source {
                    let key = source.to_string_lossy().into_owned();
                    let aid = assets.entry(key.clone()).or_insert_with(|| {
                        let aid = AssetId::generate();
                        project.assets.insert(
                            aid.clone(),
                            Asset {
                                id: aid.clone(),
                                kind: asset_kind.unwrap_or(AssetKind::Video),
                                path: key,
                                status: AssetStatus::Ok,
                                probe: None,
                                content_hash: None,
                            },
                        );
                        aid
                    });
                    (Some(aid.clone()), None)
                } else if let Some(kind) = asset_kind {
                    let key = clip.name.clone();
                    let aid = assets.entry(key.clone()).or_insert_with(|| {
                        let aid = AssetId::generate();
                        project.assets.insert(
                            aid.clone(),
                            Asset {
                                id: aid.clone(),
                                kind,
                                path: key,
                                status: AssetStatus::Ok,
                                probe: None,
                                content_hash: None,
                            },
                        );
                        aid
                    });
                    (Some(aid.clone()), None)
                } else {
                    (
                        None,
                        Some(Title {
                            text: clip.name.clone(),
                            style: "lower_third".into(),
                        }),
                    )
                };
                core_track.clips.push_back(CoreClip {
                    id: id.clone(),
                    asset,
                    title,
                    start: clip.start_time,
                    duration: clip.duration_time,
                    source_in: clip.source_in,
                    speed: clip.speed,
                    transform: Default::default(),
                    effects: Default::default(),
                    audio: clip.audio,
                    label: Some(clip.name.clone()),
                    enabled: clip.enabled,
                });
                track_ids.push(Some(id));
            }
            ids[view_index] = track_ids;
            core_tracks.push(core_track);
        }
        // Push bottom→top: the view's last core lane is the bottom of the stack.
        for core_track in core_tracks.into_iter().rev() {
            sequence.tracks.push_back(core_track);
        }
        (project, ids)
    }

    /// No clips at all: the timeline keeps its chrome and shows the drop prompt.
    pub fn empty() -> TimelineModel {
        TimelineModel {
            tracks: Vec::new(),
            playhead: 0.0,
            duration: 0.0,
            frame_rate: FrameRate::Fps24,
        }
    }

    /// Give presentation-only mock clips stable IDs for selection and future commands.
    pub fn ensure_ids(&mut self) {
        for track in &mut self.tracks {
            if track.id.is_none() {
                track.id = Some(TrackId::generate());
            }
            for clip in &mut track.clips {
                if clip.id.is_none() {
                    clip.id = Some(ClipId::generate());
                }
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.iter().all(|t| t.clips.is_empty())
    }

    /// Sum of lane heights plus the gaps, in points.
    pub fn content_height(&self) -> f32 {
        let heights: f32 = self.tracks.iter().map(Track::height).sum();
        heights + LANE_GAP * self.tracks.len().saturating_sub(1) as f32
    }

    pub fn content_width(&self, px_per_sec: f32) -> f32 {
        self.duration as f32 * px_per_sec
    }
}

/// Vertical gap between adjacent lanes.
pub const LANE_GAP: f32 = 2.0;

/// Highest horizontal zoom: pixels per project frame. The zoom ceiling is
/// `frame_rate * MAX_FRAME_PX`, so 24 fps reaches 4800 px/s, 30 fps 6000 px/s and 59.94 fps
/// 11988 px/s instead of a fixed magic number.
pub const MAX_FRAME_PX: f32 = 200.0;

/// Snap a time to the nearest project frame boundary using the exact rational rate.
///
/// The frame index is computed first, then converted back through [`FrameRate::time_of_frame`];
/// 29.97/59.94 are never rounded to 30/60.
pub fn snap_to_frame(seconds: f64, frame_rate: FrameRate) -> f64 {
    let micros = (seconds.max(0.0) * 1_000_000.0).round() as i64;
    let time = Time::new(micros, 1_000_000).unwrap_or(Time::ZERO);
    let frame = frame_rate.frame_at(time, Round::Nearest).unwrap_or(0);
    frame_rate.time_of_frame(frame).to_f64_lossy()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_roundtrip_keeps_exact_time_source_speed_and_empty_tracks() {
        let mut model = TimelineModel::mock();
        let empty_track = {
            let mut t = Track::new("Empty audio");
            t.core_kind = CoreTrackKind::Audio;
            t
        };
        model.tracks.push(empty_track);
        let clip = model
            .tracks
            .iter_mut()
            .flat_map(|t| t.clips.iter_mut())
            .find(|c| c.name.contains("city_street"))
            .expect("city clip");
        clip.start_time = Time::new(1, 3).unwrap();
        clip.duration_time = Time::new(2, 7).unwrap();
        clip.source_in = Time::new(1, 5).unwrap();
        clip.speed = arc_core::Ratio::new(2, 1).unwrap();

        let (project, _) = model.to_project();
        let sequence = project.sequence().expect("sequence");
        assert!(sequence.tracks.iter().any(|t| t.main));
        assert!(sequence.tracks.iter().any(|t| t.clips.is_empty()));
        let core_clip = sequence
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .find(|c| c.label.as_deref() == Some("city_street.mp4"))
            .expect("core clip");
        assert_eq!(core_clip.start, Time::new(1, 3).unwrap());
        assert_eq!(core_clip.duration, Time::new(2, 7).unwrap());
        assert_eq!(core_clip.source_in, Time::new(1, 5).unwrap());
        assert_eq!(core_clip.speed, arc_core::Ratio::new(2, 1).unwrap());

        let view = TimelineModel::from_project(&project, Path::new("."));
        assert!(view.tracks.iter().any(|t| t.name == "Empty audio"));
        assert!(view.tracks.iter().any(|t| t.main));
        assert!(
            view.tracks
                .iter()
                .flat_map(|t| t.clips.iter())
                .any(|c| c.source_in == Time::new(1, 5).unwrap()
                    && c.speed == arc_core::Ratio::new(2, 1).unwrap())
        );
    }

    /// A visual-media lane holding both a video and an image clip round-trips with the correct
    /// asset kinds (image stays an image) and reads back as one visual lane.
    #[test]
    fn mixed_video_and_image_lane_roundtrips_asset_kinds() {
        let mut model = TimelineModel::empty();
        model.duration = 6.0;
        let mut lane = Track::new("V");
        lane.main = true;
        lane.add_clip(
            Clip::new(TrackKind::Video, "v.mp4", 0.0, 2.0).with_source(Path::new("v.mp4")),
        );
        lane.add_clip(
            Clip::new(TrackKind::Image, "i.png", 3.0, 2.0).with_source(Path::new("i.png")),
        );
        model.tracks.push(lane);

        let (project, _) = model.to_project();
        let kinds: Vec<AssetKind> = project.assets.values().map(|a| a.kind).collect();
        assert!(
            kinds.contains(&AssetKind::Video),
            "the video asset stays video"
        );
        assert!(
            kinds.contains(&AssetKind::Image),
            "the image asset stays image"
        );

        let view = TimelineModel::from_project(&project, Path::new("."));
        assert_eq!(view.tracks.len(), 1);
        assert_eq!(
            view.tracks[0].kind(),
            Some(TrackKind::Video),
            "the mixed lane reads back as one visual lane"
        );
        let clip_kinds: Vec<TrackKind> = view.tracks[0].clips.iter().map(|c| c.kind).collect();
        assert!(clip_kinds.contains(&TrackKind::Video));
        assert!(
            clip_kinds.contains(&TrackKind::Image),
            "the image clip stays an image"
        );
    }

    #[test]
    fn exact_frame_times_survive_every_project_rate() {
        for rate in [
            FrameRate::Fps24,
            FrameRate::Fps25,
            FrameRate::Fps30,
            FrameRate::Fps29_97,
            FrameRate::Fps59_94,
        ] {
            let mut model = TimelineModel::empty();
            model.frame_rate = rate;
            let mut track = Track::new("Video");
            let mut clip = Clip::new(TrackKind::Video, "clip", 0.0, 1.0);
            clip.start_time = rate.time_of_frame(7);
            clip.duration_time = rate.time_of_frame(5);
            clip.source_in = rate.time_of_frame(3);
            clip.speed = arc_core::Ratio::new(3, 2).unwrap();
            track.add_clip(clip);
            model.tracks.push(track);
            let (project, _) = model.to_project();
            let view = TimelineModel::from_project(&project, Path::new("."));
            let clip = &view.tracks[0].clips[0];
            assert_eq!(clip.start_time, rate.time_of_frame(7));
            assert_eq!(clip.duration_time, rate.time_of_frame(5));
            assert_eq!(clip.source_in, rate.time_of_frame(3));
            assert_eq!(clip.speed, arc_core::Ratio::new(3, 2).unwrap());
        }
    }

    #[test]
    fn default_heights_match_the_specification() {
        assert_eq!(TrackKind::Text.lane_height(), 24.0);
        assert_eq!(TrackKind::Effect.lane_height(), 24.0);
        assert_eq!(TrackKind::Sticker.lane_height(), 24.0);
        assert_eq!(TrackKind::Video.lane_height(), 76.0);
        assert_eq!(TrackKind::Image.lane_height(), 76.0);
        assert_eq!(TrackKind::Audio.lane_height(), 50.0);
        for kind in TrackKind::ALL {
            assert_eq!(kind.clip_height(), kind.lane_height() - 4.0);
        }
    }

    #[test]
    fn lane_height_follows_the_content_type_and_is_not_editable_state() {
        let mut track = Track::new("T");
        assert_eq!(track.height(), UNTYPED_LANE_H, "an empty lane is compact");
        assert!(track.add_clip(Clip::new(TrackKind::Text, "t", 0.0, 1.0)));
        assert_eq!(track.height(), TrackKind::Text.lane_height());
        assert!(track.add_clip(Clip::new(TrackKind::Text, "t2", 1.0, 1.0)));
        assert_eq!(
            track.height(),
            TrackKind::Text.lane_height(),
            "more clips never change the fixed height"
        );
        track.remove_clip(0);
        track.remove_clip(0);
        assert_eq!(track.height(), UNTYPED_LANE_H, "empty again, compact again");
    }

    #[test]
    fn tracks_of_the_same_type_share_one_height() {
        let model = TimelineModel::mock();
        // Image is not a lane type of its own; image clips live on a visual-media (Video) lane.
        for kind in [
            TrackKind::Text,
            TrackKind::Effect,
            TrackKind::Sticker,
            TrackKind::Video,
            TrackKind::Audio,
        ] {
            let heights: Vec<f32> = model
                .tracks
                .iter()
                .filter(|t| t.kind() == Some(kind))
                .map(Track::height)
                .collect();
            assert!(!heights.is_empty(), "{kind:?} has no mock track");
            for height in heights {
                assert_eq!(height, kind.lane_height(), "{kind:?} lane height");
            }
        }
    }

    #[test]
    fn a_track_type_comes_from_its_content() {
        let mut track = Track::new("T");
        assert_eq!(track.kind(), None);
        assert!(track.can_accept(TrackKind::Audio));
        assert!(track.add_clip(Clip::new(TrackKind::Video, "a", 0.0, 1.0)));
        assert_eq!(track.clips[0].end(), 1.0, "clip end = start + duration");
        assert_eq!(track.kind(), Some(TrackKind::Video));
        assert!(track.can_accept(TrackKind::Video));
        assert!(!track.can_accept(TrackKind::Audio));
        assert!(!track.add_clip(Clip::new(TrackKind::Audio, "b", 1.0, 1.0)));
        assert_eq!(track.clips.len(), 1, "the incompatible clip is rejected");
        track.remove_clip(0);
        assert_eq!(track.kind(), None, "removing every clip makes it untyped");
        assert!(track.can_accept(TrackKind::Audio));
    }

    #[test]
    fn mock_clips_carry_real_content_and_sources() {
        let model = TimelineModel::mock();
        let clips: Vec<&Clip> = model.tracks.iter().flat_map(|t| t.clips.iter()).collect();

        let text: Vec<&str> = clips
            .iter()
            .filter(|c| c.kind == TrackKind::Text)
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(
            text,
            [
                "开场 · 山海之间",
                "字幕 · 海浪拍打冰岛海岸",
                "字幕 · 城市街角的人流",
                "字幕 · 集市里的烟火气",
                "字幕 · 海鸥追随渡轮",
                "片尾 · 谢谢观看",
            ]
        );
        assert!(
            text.iter()
                .all(|name| name.chars().any(|c| c as u32 >= 0x4E00)),
            "the text track must contain Chinese characters"
        );

        let effects: Vec<&str> = clips
            .iter()
            .filter(|c| c.kind == TrackKind::Effect)
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(effects, ["调色 · 暖阳", "虚化 · 柔光", "锐化 · 细节"]);

        let stickers: Vec<&str> = clips
            .iter()
            .filter(|c| c.kind == TrackKind::Sticker)
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(stickers, ["海浪贴纸", "集市贴纸", "飞鸟贴纸"]);

        let demo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/demo");
        for clip in &clips {
            match clip.kind {
                TrackKind::Video | TrackKind::Image | TrackKind::Audio => {
                    let source = clip
                        .source
                        .as_ref()
                        .expect("media clips have a real source");
                    assert!(
                        source.starts_with(&demo),
                        "{} is not demo media",
                        source.display()
                    );
                    assert!(source.is_file(), "{} is missing", source.display());
                    assert_eq!(
                        clip.source_name().as_deref(),
                        source.file_name().and_then(|n| n.to_str())
                    );
                }
                _ => assert!(
                    clip.source.is_none(),
                    "text, effect and sticker clips carry no media source"
                ),
            }
        }
    }

    #[test]
    fn mock_has_real_video_photos_music_and_narration() {
        let model = TimelineModel::mock();
        let clips: Vec<&Clip> = model.tracks.iter().flat_map(|t| t.clips.iter()).collect();
        let videos: Vec<String> = clips
            .iter()
            .filter(|c| c.kind == TrackKind::Video)
            .filter_map(|c| c.source_name())
            .collect();
        assert_eq!(
            videos,
            [
                "ocean_cliffs.mp4",
                "seagulls.mp4",
                "city_street.mp4",
                "train_station.mp4",
                "market_crowd.mp4",
            ],
            "three to five real video clips across the main and supporting tracks"
        );

        let images: Vec<String> = clips
            .iter()
            .filter(|c| c.kind == TrackKind::Image)
            .filter_map(|c| c.source_name())
            .collect();
        assert_eq!(images, ["mountain_lake.png", "studio_portrait.png"]);

        let audio: Vec<String> = clips
            .iter()
            .filter(|c| c.kind == TrackKind::Audio)
            .filter_map(|c| c.source_name())
            .collect();
        assert_eq!(audio, ["piano_theme.wav", "narration.wav"]);
    }

    #[test]
    fn mock_has_every_lane_type_ordered_above_and_below_the_main_video() {
        let model = TimelineModel::mock();
        let kinds: Vec<TrackKind> = model.tracks.iter().filter_map(|t| t.kind()).collect();
        // Video and Image are one visual-media lane type, so the mock's image lane reports Video.
        for kind in [
            TrackKind::Text,
            TrackKind::Effect,
            TrackKind::Sticker,
            TrackKind::Video,
            TrackKind::Audio,
        ] {
            assert!(kinds.contains(&kind), "{kind:?} missing");
        }
        // The image clips still exist as image clips inside a visual-media lane.
        assert!(
            model
                .tracks
                .iter()
                .flat_map(|t| t.clips.iter())
                .any(|c| c.kind == TrackKind::Image),
            "the mock keeps real image clips"
        );
        let main = model
            .tracks
            .iter()
            .position(|t| t.name == "Main video")
            .expect("main video");
        assert!(
            model.tracks[..main]
                .iter()
                .all(|t| t.kind() != Some(TrackKind::Audio))
        );
        assert!(
            model.tracks[main + 1..]
                .iter()
                .all(|t| t.kind() == Some(TrackKind::Audio))
        );
        // 24 + 24 + 24 + 76 + 76 + 76 + 50 + 50 = 400, plus 7 gaps of 2.
        assert_eq!(model.content_height(), 414.0);
    }

    #[test]
    fn playhead_snapping_uses_the_real_project_rate() {
        assert_eq!(snap_to_frame(1.0, FrameRate::Fps24), 1.0);
        assert!((snap_to_frame(2.03, FrameRate::Fps24) - 49.0 / 24.0).abs() < 1e-9);
        // 29.97 is not rounded to 30: frame 30 is exactly at 30 / (30000/1001) s.
        assert!((snap_to_frame(1.0, FrameRate::Fps29_97) - 30.0 * 1001.0 / 30_000.0).abs() < 1e-9);
        assert!((snap_to_frame(1.0, FrameRate::Fps59_94) - 60.0 * 1001.0 / 60_000.0).abs() < 1e-9);
        assert_eq!(
            snap_to_frame(0.5, FrameRate::Fps30),
            FrameRate::Fps30.time_of_frame(15).to_f64_lossy()
        );
    }

    /// T5 regression: the view lists lanes top→bottom, but `sequence.tracks` must be bottom→top
    /// (docs/02 §1/§3.2). Converting the mock to a project and planning a frame must therefore
    /// composite the Images and B-roll lanes *above* the main video, not below it. Before the fix
    /// the main video was pushed first and drew last, covering the stills.
    #[test]
    fn mock_converts_to_bottom_to_top_core_order_so_upper_lanes_composite_on_top() {
        let model = TimelineModel::mock();
        let (project, _) = model.to_project();
        let frame = arc_render::plan::plan_frame(&project, 204); // 8.5 s at 24 fps
        let order: Vec<String> = frame.iter().map(|layer| format!("{:?}", layer.track)).collect();

        let seq = project.sequence().expect("sequence");
        let index_of = |name: &str| {
            seq.tracks
                .iter()
                .position(|t| t.name == name)
                .unwrap_or_else(|| panic!("track {name} missing"))
        };
        // Core order: main video at the bottom, B-roll then Images above it.
        assert!(
            index_of("Main video") < index_of("B-roll"),
            "B-roll must sit above the main video in core order"
        );
        assert!(
            index_of("B-roll") < index_of("Images"),
            "Images must sit above B-roll in core order"
        );

        // The planner keeps core order (bottom→top) and draws later layers on top, so the main
        // video's layer must come before the image layer for the same frame.
        let main_pos = frame
            .iter()
            .position(|l| l.track == seq.tracks[index_of("Main video")].id)
            .expect("main layer");
        let image_pos = frame
            .iter()
            .position(|l| l.track == seq.tracks[index_of("Images")].id)
            .expect("image layer");
        assert!(
            main_pos < image_pos,
            "the image lane must be drawn after (above) the main video: {order:?}"
        );
    }
}
