//! Playback state for the player: the one clock the preview, the timeline playhead and the
//! transport bar all read.
//!
//! There is exactly one playback position in the application. The player advances it while
//! playing and writes it back to the timeline; the timeline's ruler writes it back here; a seek
//! from either side lands in the same place. This module owns *time*, not the document: the
//! project snapshot comes from the timeline's session, and the frames come from the preview
//! transport (scheduler + composited-frame cache).

use arc_cli::preview::{PreviewEngine, PreviewQuality};
use arc_cli::preview_scheduler::TransformOverride;
use arc_cli::preview_scheduler::{PreviewPolicy, PreviewScheduler};
use arc_cli::preview_transport::PreviewTransport;
use arc_core::model::Project;
use arc_core::time::Ratio;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Preview quality preference shown in the player menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualityPreference {
    /// Half resolution while scrubbing, full when settled (the scheduler's default policy).
    Auto,
    /// Always full resolution.
    Full,
}

impl QualityPreference {
    pub fn label(self) -> &'static str {
        match self {
            QualityPreference::Auto => "自动（拖动时半分辨率）",
            QualityPreference::Full => "完整分辨率",
        }
    }
}

/// Frame rate and duration of the open sequence, in exact rationals.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimelineInfo {
    pub rate: Ratio,
    pub total_frames: i64,
    /// Canvas size in project pixels.
    pub canvas: (u32, u32),
}

impl TimelineInfo {
    pub fn from_project(project: &Project) -> TimelineInfo {
        let seq = project.sequence();
        let rate = seq.map(|s| s.frame_rate().rate()).unwrap_or(Ratio::ONE);
        let canvas = seq
            .map(|s| (s.resolution.w, s.resolution.h))
            .unwrap_or((1920, 1080));
        TimelineInfo {
            rate,
            total_frames: arc_render::plan::frame_count(project).max(1),
            canvas,
        }
    }
}

/// The preview pipeline, rebuilt whenever the document or its identity changes.
struct Pipeline {
    transport: PreviewTransport,
    info: TimelineInfo,
    /// The project snapshot the pipeline was built from; a new snapshot means an edit.
    project: Arc<Project>,
    /// The media root the pipeline decodes from (an "open another project" switch changes it).
    media_root: PathBuf,
}

/// Playback state shared by the player UI and the timeline.
pub struct Playback {
    pipeline: Option<Pipeline>,
    /// Current position in seconds. The single source of truth for time.
    position: f64,
    playing: bool,
    last_tick: Instant,
    quality: QualityPreference,
    /// Why the preview could not start (GPU/decoder), shown in the canvas.
    error: Option<String>,
}

impl std::fmt::Debug for Playback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Playback")
            .field("position", &self.position)
            .field("playing", &self.playing)
            .field("attached", &self.pipeline.is_some())
            .field("error", &self.error)
            .finish()
    }
}

impl Default for Playback {
    fn default() -> Self {
        Playback {
            pipeline: None,
            position: 0.0,
            playing: false,
            last_tick: Instant::now(),
            quality: QualityPreference::Auto,
            error: None,
        }
    }
}

impl Playback {
    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn position(&self) -> f64 {
        self.position
    }

    pub fn set_quality(&mut self, quality: QualityPreference) {
        if self.quality == quality {
            return;
        }
        self.quality = quality;
        if let Some(p) = self.pipeline.as_mut() {
            p.transport
                .set_adaptive_quality(quality == QualityPreference::Auto);
        }
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn info(&self) -> Option<TimelineInfo> {
        self.pipeline.as_ref().map(|p| p.info)
    }

    pub fn frame_rate(&self) -> Option<Ratio> {
        self.info().map(|i| i.rate)
    }

    pub fn total_frames(&self) -> i64 {
        self.info().map(|i| i.total_frames).unwrap_or(1)
    }

    /// Frame rate as a project `FrameRate`, for frame↔time conversion.
    pub fn project_frame_rate(&self) -> Option<arc_core::time::FrameRate> {
        self.info()
            .and_then(|i| arc_core::time::FrameRate::from_ratio(i.rate).ok())
    }

    /// Attach or refresh the pipeline for the given document.
    ///
    /// Rebuilds when the project identity or media root changes (a different project), and
    /// invalidates the frame cache when only the snapshot changed (an edit). A rebuild keeps the
    /// playhead so switching projects does not jump the transport.
    pub fn sync(&mut self, project: Arc<Project>, media_root: PathBuf) {
        let info = TimelineInfo::from_project(&project);
        match self.pipeline.as_mut() {
            Some(p) if p.media_root == media_root && Arc::ptr_eq(&p.project, &project) => {
                // Same document: nothing to do.
            }
            Some(p) if p.media_root == media_root => {
                // A new snapshot of the same project: the timeline changed. Push the snapshot into
                // the worker (not just invalidate, which would re-compose the *old* document) and
                // re-compose the current frame.
                p.info = info;
                p.project = project.clone();
                p.transport.set_project((*project).clone());
                self.error = None;
            }
            _ => self.rebuild(project, media_root, info),
        }
        // A position past the end (a shorter project) is clamped, not left dangling.
        let duration = self.duration();
        self.position = self.position.clamp(0.0, duration);
    }

    fn rebuild(&mut self, project: Arc<Project>, media_root: PathBuf, info: TimelineInfo) {
        self.pipeline = None;
        self.error = None;
        let engine = match PreviewEngine::new(
            (*project).clone(),
            media_root.clone(),
            PreviewQuality::Full,
        ) {
            Ok(engine) => engine,
            Err(e) => {
                self.error = Some(format!("预览不可用：{e}"));
                return;
            }
        };
        let scheduler = PreviewScheduler::new(engine, PreviewPolicy::default());
        let mut transport = PreviewTransport::new(scheduler, info.total_frames, info.rate);
        transport.set_adaptive_quality(self.quality == QualityPreference::Auto);
        self.pipeline = Some(Pipeline {
            transport,
            info,
            project,
            media_root,
        });
        let frame = self.frame_index(info);
        if let Some(p) = self.pipeline.as_mut() {
            p.transport.seek(frame);
        }
    }

    /// Content duration in seconds (from the frame count at the project rate).
    pub fn duration(&self) -> f64 {
        match self.info() {
            Some(info) if info.rate.to_f64_lossy() > 0.0 => {
                (info.total_frames.saturating_sub(1)) as f64 / info.rate.to_f64_lossy()
            }
            _ => 0.0,
        }
    }

    /// Project frame index for the current position.
    ///
    /// Uses exact rational maths (`FrameRate::frame_at`) for fractional rates like 29.97/59.94, so
    /// the mapping from position back to a frame agrees with `seek_exact_frame` instead of drifting
    /// by a fraction of a frame from float rounding.
    pub fn frame_index(&self, info: TimelineInfo) -> i64 {
        let Some(rate) = arc_core::time::FrameRate::from_ratio(info.rate).ok() else {
            return 0;
        };
        let micros = (self.position.max(0.0) * 1_000_000.0).round() as i64;
        let t = arc_core::Time::new(micros, 1_000_000).unwrap_or(arc_core::Time::ZERO);
        rate.frame_at(t, arc_core::Round::Nearest)
            .unwrap_or(0)
            .clamp(0, info.total_frames - 1)
    }

    /// The current project frame index (0 when no pipeline).
    pub fn current_frame(&self) -> i64 {
        self.info().map(|i| self.frame_index(i)).unwrap_or(0)
    }

    /// Move to `seconds`, snapped to the project frame grid. Returns the snapped position.
    pub fn seek_seconds(&mut self, seconds: f64) -> f64 {
        let snapped = match self.project_frame_rate() {
            Some(rate) => {
                let micros = (seconds.max(0.0) * 1_000_000.0).round() as i64;
                let t = arc_core::Time::new(micros, 1_000_000).unwrap_or(arc_core::Time::ZERO);
                let frame = rate.frame_at(t, arc_core::Round::Nearest).unwrap_or(0);
                rate.time_of_frame(frame).to_f64_lossy()
            }
            None => seconds.max(0.0),
        };
        self.position = snapped.clamp(0.0, self.duration());
        self.seek_transport();
        self.position
    }

    /// Seek to the exact frame boundary of `frame`, avoiding float drift for large indices.
    pub fn seek_exact_frame(&mut self, frame: i64) -> f64 {
        if let Some(rate) = self.project_frame_rate() {
            let frame = frame.clamp(0, self.total_frames() - 1);
            self.position = rate
                .time_of_frame(frame)
                .to_f64_lossy()
                .min(self.duration());
            self.seek_transport();
        }
        self.position
    }

    fn seek_transport(&mut self) {
        let position = self.position;
        if let Some(p) = self.pipeline.as_mut() {
            let fps = p.info.rate.to_f64_lossy();
            let frame = if fps > 0.0 {
                ((position.max(0.0) * fps).round() as i64).clamp(0, p.info.total_frames - 1)
            } else {
                0
            };
            p.transport.seek(frame);
        }
    }

    pub fn play(&mut self) {
        if self.position >= self.duration() - 1e-9 {
            self.seek_exact_frame(0);
        }
        self.playing = true;
        self.last_tick = Instant::now();
        if let Some(p) = self.pipeline.as_mut() {
            p.transport.play();
        }
    }

    pub fn pause(&mut self) {
        self.playing = false;
        if let Some(p) = self.pipeline.as_mut() {
            p.transport.pause();
        }
    }

    pub fn toggle(&mut self) {
        if self.playing {
            self.pause();
        } else {
            self.play();
        }
    }

    /// Step by whole frames (pauses playback, like every NLE's arrow keys).
    pub fn step(&mut self, frames: i64) -> f64 {
        self.pause();
        let target = self.current_frame().saturating_add(frames);
        self.seek_exact_frame(target)
    }

    /// Advance the clock. Returns true while a repaint is needed (playing or a frame pending).
    ///
    /// Wall-clock elapsed time is used, not a frame counter, so playback keeps real time even
    /// when composition is slower than the frame rate; frames are skipped rather than queued.
    pub fn tick(&mut self) -> bool {
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(self.last_tick);
        self.last_tick = now;
        let Some(p) = self.pipeline.as_mut() else {
            return false;
        };
        p.transport.poll();
        if self.playing {
            if p.transport.advance(elapsed) {
                self.position = frame_to_seconds(p.transport.playhead(), p.info);
            }
            // The transport stops itself at the end.
            if !p.transport.is_playing() {
                self.playing = false;
                self.position = self.position.min(self.duration());
            }
            return true;
        }
        p.transport.is_pending()
    }

    /// The newest composed frame, if any.
    pub fn frame(&self) -> Option<&arc_cli::preview::PreviewFrame> {
        self.pipeline.as_ref().and_then(|p| p.transport.frame())
    }

    /// Native decoded size of an asset in the displayed frame. This is authoritative for stills,
    /// whose document `probe` carries no video info.
    pub fn source_size(&self, asset: &arc_core::ids::AssetId) -> Option<(u32, u32)> {
        self.frame()?
            .source_sizes
            .iter()
            .find(|(a, _)| a == asset)
            .map(|(_, size)| *size)
    }

    /// Bumped whenever the displayed frame changes; the viewer re-uploads its texture on change.
    pub fn serial(&self) -> u64 {
        self.pipeline
            .as_ref()
            .map(|p| p.transport.serial())
            .unwrap_or(0)
    }

    /// Quality of the displayed frame.
    pub fn displayed_quality(&self) -> Option<PreviewQuality> {
        self.pipeline
            .as_ref()
            .and_then(|p| p.transport.displayed_quality())
    }

    /// Show a live canvas gesture in the preview. `None` clears it (on release or cancel). This
    /// never touches the document: it only makes the compositor draw the dragged content.
    pub fn set_transform_override(&mut self, over: Option<TransformOverride>) {
        if let Some(p) = self.pipeline.as_mut() {
            p.transport.set_transform_override(over);
        }
    }

    /// Request a repaint cadence while playing: the next frame is due within one frame period.
    pub fn repaint_after(&self) -> Option<Duration> {
        if self.playing {
            let fps = self
                .frame_rate()
                .map(|r| r.to_f64_lossy())
                .unwrap_or(30.0)
                .max(1.0);
            return Some(Duration::from_secs_f64(1.0 / fps).mul_f32(0.5));
        }
        if self
            .pipeline
            .as_ref()
            .is_some_and(|p| p.transport.is_pending())
        {
            return Some(Duration::from_millis(8));
        }
        None
    }
}

fn frame_to_seconds(frame: i64, info: TimelineInfo) -> f64 {
    let fps = info.rate.to_f64_lossy();
    if fps <= 0.0 { 0.0 } else { frame as f64 / fps }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arc_core::model::{Project, Resolution};
    use arc_core::time::FrameRate;

    fn info() -> TimelineInfo {
        TimelineInfo {
            rate: Ratio::new(30, 1).expect("rate"),
            total_frames: 300,
            canvas: (1920, 1080),
        }
    }

    #[test]
    fn frame_and_seconds_agree_at_the_project_rate() {
        assert!((frame_to_seconds(45, info()) - 1.5).abs() < 1e-9);
        assert!((frame_to_seconds(0, info())).abs() < 1e-9);
    }

    #[test]
    fn timeline_info_reads_the_project_canvas_and_frame_count() {
        let mut p = Project::new("t", FrameRate::Fps24, Resolution { w: 1080, h: 1920 });
        let seq_id = p.settings.sequence.clone();
        let seq = p.sequences.get_mut(&seq_id).expect("seq");
        let track = arc_core::model::Track {
            id: arc_core::ids::TrackId::generate(),
            kind: arc_core::model::TrackKind::Video,
            name: "V1".into(),
            enabled: true,
            locked: false,
            opacity: 1.0,
            main: true,
            user_created: false,
            gain_db: 0.0,
            muted: false,
            clips: Default::default(),
            transitions: Default::default(),
        };
        seq.tracks.push_back(track);
        let info = TimelineInfo::from_project(&p);
        assert_eq!(info.canvas, (1080, 1920));
        assert_eq!(
            info.total_frames, 1,
            "an empty sequence still has one frame"
        );
    }

    #[test]
    fn seek_clamps_to_the_sequence() {
        // Without a pipeline the rate is unknown, so seeking only clamps the raw position.
        let mut p = Playback::default();
        assert_eq!(p.seek_seconds(10.0), 0.0, "no pipeline → zero duration");
        assert!(!p.tick());
    }

    #[test]
    fn stepping_without_a_pipeline_is_harmless() {
        let mut p = Playback::default();
        assert_eq!(p.step(1), 0.0);
        assert!(!p.is_playing());
    }

    /// Paused with no pipeline there is nothing to repaint: the player must ask for no timer, so
    /// the app loop can sleep instead of burning frames (the idle-repaint requirement).
    #[test]
    fn an_idle_paused_player_requests_no_repaint() {
        let p = Playback::default();
        assert!(!p.is_playing());
        assert!(p.repaint_after().is_none());
    }

    /// A fractional project rate (29.97) must map position→frame and frame→position with the exact
    /// rational rate, not a float rounding that drifts by a fraction of a frame. Ported from the
    /// preview branch's fractional-rate regression now that the viewer lives in the player.
    #[test]
    fn fractional_frame_rate_position_maps_exactly() {
        let rate = FrameRate::Fps29_97;
        let info = TimelineInfo {
            rate: rate.rate(),
            total_frames: 300,
            canvas: (1920, 1080),
        };
        let p = Playback {
            position: 1001.0 / 1000.0, // exactly 30 frames at 29.97
            ..Playback::default()
        };
        assert_eq!(p.frame_index(info), 30);
        // Frame 100 lands exactly on its boundary (100 * 1001/30000 s), no float drift either way.
        let at_100 = rate.time_of_frame(100).to_f64_lossy();
        let p = Playback {
            position: at_100,
            ..Playback::default()
        };
        assert_eq!(p.frame_index(info), 100);
    }
}
