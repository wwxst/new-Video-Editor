//! Viewer and transport panel, backed by the same live ProjectSession as the timeline.
//!
//! The preview worker owns a snapshot of the document. Whenever the Engine revision changes (an
//! edit, undo or redo), the worker is rebuilt from the new snapshot. The session itself is never
//! reopened from disk here.

use crate::project_session::ProjectSession;
use arc_cli::preview::{PreviewEngine, PreviewQuality};
use arc_cli::preview_scheduler::{PreviewPolicy, PreviewScheduler};
use arc_cli::preview_transport::PreviewTransport;
use arc_core::model::Project;
use arc_core::time::{FrameRate, Ratio, Round, Time};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

/// Fit a frame into the available area, keeping its aspect ratio and never upscaling.
pub fn fit_size(frame: egui::Vec2, available: egui::Vec2) -> egui::Vec2 {
    if frame.x <= 0.0 || frame.y <= 0.0 {
        return egui::Vec2::ZERO;
    }
    let fit = (available.x / frame.x).min(available.y / frame.y);
    let scale = fit.clamp(0.0, 1.0);
    frame * scale
}

/// m:ss.ff-style label for a frame index at fps.
pub fn timecode(frame: i64, fps: f64) -> String {
    if fps <= 0.0 {
        return frame.to_string();
    }
    let total = frame.max(0) as f64 / fps;
    let minutes = (total / 60.0).floor() as i64;
    let seconds = total - minutes as f64 * 60.0;
    format!("{minutes}:{seconds:05.2}")
}

pub struct Editor {
    session: Rc<RefCell<ProjectSession>>,
    observed_revision: Option<u64>,
    media_root: PathBuf,
    project: Option<Project>,
    rate: Ratio,
    frame_rate: FrameRate,
    /// Sequence resolution: the viewer keeps one fitted rect while half-quality frames arrive.
    frame_size: egui::Vec2,
    total_frames: i64,
    /// The UI-side frame position is retained while a revision rebuilds the preview worker.
    playhead: i64,
    transport: Option<PreviewTransport>,
    texture: Option<egui::TextureHandle>,
    texture_serial: u64,
    error: Option<String>,
    last_tick: Instant,
    name: String,
}

impl std::fmt::Debug for Editor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Editor")
            .field("name", &self.name)
            .field("observed_revision", &self.observed_revision)
            .field("total_frames", &self.total_frames)
            .field("playhead", &self.playhead)
            .field("attached", &self.transport.is_some())
            .field("error", &self.error)
            .finish()
    }
}

impl Editor {
    /// Attach to the timeline's live session; no second project load or Engine is created.
    pub fn from_session(session: Rc<RefCell<ProjectSession>>) -> Editor {
        let mut editor = Editor {
            session,
            observed_revision: None,
            media_root: PathBuf::from("."),
            project: None,
            rate: Ratio::ONE,
            frame_rate: FrameRate::Fps24,
            frame_size: egui::vec2(1920.0, 1080.0),
            total_frames: 1,
            playhead: 0,
            transport: None,
            texture: None,
            texture_serial: 0,
            error: None,
            last_tick: Instant::now(),
            name: "Untitled".into(),
        };
        editor.refresh_from_session();
        editor
    }

    /// Pull one immutable snapshot from the shared session when its Engine revision changes.
    /// Dropping the old transport shuts down its preview worker before a new one is attached.
    fn refresh_from_session(&mut self) {
        let (revision, project, media_root) = {
            let session = self.session.borrow();
            let revision = session.revision();
            if self.observed_revision == Some(revision) {
                return;
            }
            (
                revision,
                session.project(),
                session.media_root().to_path_buf(),
            )
        };

        self.observed_revision = Some(revision);
        self.media_root = media_root;
        self.transport = None;
        self.texture = None;
        self.texture_serial = 0;
        self.last_tick = Instant::now();

        let Some(sequence) = project.sequence() else {
            self.project = None;
            self.total_frames = 1;
            self.playhead = 0;
            self.error = Some("project has no sequence".into());
            return;
        };

        self.frame_rate = sequence.frame_rate();
        self.rate = self.frame_rate.rate();
        self.frame_size = egui::vec2(
            sequence.resolution.w as f32,
            sequence.resolution.h as f32,
        );
        self.total_frames = arc_render::plan::frame_count(project.as_ref()).max(1);
        self.playhead = self.playhead.clamp(0, self.total_frames - 1);
        self.name = project.meta.name.clone();
        self.project = Some(project.as_ref().clone());
        self.error = None;
    }

    /// Set the preview worker's frame from a timeline time in seconds.
    /// The conversion uses the sequence's exact rational frame rate.
    pub(crate) fn sync_playhead_seconds(&mut self, seconds: f64) {
        self.refresh_from_session();
        let fps = self.rate.to_f64_lossy();
        if !seconds.is_finite() || fps <= 0.0 {
            return;
        }
        let micros = (seconds.max(0.0) * 1_000_000.0).round() as i64;
        let time = Time::new(micros, 1_000_000).unwrap_or(Time::ZERO);
        let frame = self
            .frame_rate
            .frame_at(time, Round::Nearest)
            .unwrap_or(0)
            .clamp(0, self.total_frames - 1);
        self.playhead = frame;
        if let Some(transport) = self.transport.as_mut()
            && transport.playhead() != frame
        {
            transport.seek(frame);
        }
    }

    /// Current viewer position in sequence seconds.
    pub(crate) fn playhead_seconds(&self) -> f64 {
        self.frame_rate
            .time_of_frame(self.playhead)
            .to_f64_lossy()
    }

    /// Create the preview pipeline on first use (needs a GPU adapter).
    fn attach(&mut self) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let engine = match PreviewEngine::new(
            project,
            self.media_root.clone(),
            PreviewQuality::Full,
        ) {
            Ok(engine) => engine,
            Err(e) => {
                self.error = Some(format!("preview unavailable: {e}"));
                return;
            }
        };
        let scheduler = PreviewScheduler::new(engine, PreviewPolicy::default());
        let mut transport = PreviewTransport::new(scheduler, self.total_frames, self.rate);
        if self.playhead > 0 {
            transport.seek(self.playhead);
        }
        self.transport = Some(transport);
    }

    /// Draw the viewer and transport bar. Called once per redraw from the app loop.
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        self.refresh_from_session();
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(self.last_tick);
        self.last_tick = now;

        if self.transport.is_none() && self.error.is_none() {
            self.attach();
        }
        if let Some(error) = &self.error {
            ui.centered_and_justified(|ui| {
                ui.colored_label(egui::Color32::LIGHT_RED, error);
            });
            return;
        }
        let Some(transport) = self.transport.as_mut() else {
            return;
        };

        transport.advance(elapsed);
        transport.poll();
        if transport.is_playing() {
            ui.ctx().request_repaint();
        }

        // Upload the newest composed frame when the viewer serial moved.
        if transport.serial() != self.texture_serial
            && let Some(frame) = transport.frame()
        {
            let image = egui::ColorImage::from_rgba_unmultiplied(
                [frame.width as usize, frame.height as usize],
                &frame.rgba,
            );
            self.texture = Some(ui.ctx().load_texture(
                "preview-frame",
                image,
                egui::TextureOptions::LINEAR,
            ));
            self.texture_serial = transport.serial();
        }

        let fps = self.rate.to_f64_lossy();
        let available = ui.available_size();
        let bar_height = 34.0;
        let viewer_size = egui::vec2(available.x, (available.y - bar_height).max(40.0));
        let texture = self.texture.clone();
        let frame_size = self.frame_size;
        ui.allocate_ui(viewer_size, |ui| match &texture {
            Some(texture) => {
                let size = fit_size(frame_size, ui.available_size());
                ui.centered_and_justified(|ui| {
                    ui.image(egui::load::SizedTexture::new(texture.id(), size));
                });
            }
            None => {
                ui.centered_and_justified(|ui| {
                    ui.label("composing the first frame…");
                });
            }
        });

        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(&self.name).strong());
            if ui
                .button(if transport.is_playing() { "Pause" } else { "Play" })
                .clicked()
            {
                transport.toggle();
            }
            if ui.button("|<").clicked() {
                transport.seek(0);
            }
            if ui.button("<").clicked() {
                transport.step(-1);
            }
            if ui.button(">").clicked() {
                transport.step(1);
            }
            let mut frame = transport.playhead();
            let slider = ui.add(
                egui::Slider::new(&mut frame, 0..=(transport.total_frames() - 1).max(0))
                    .show_value(false),
            );
            if slider.changed() {
                transport.seek(frame);
            }
            let playing = if transport.is_playing() { "playing" } else { "paused" };
            ui.label(format!(
                "{}  {:>5} / {}  {}",
                timecode(transport.playhead(), fps),
                transport.playhead(),
                transport.total_frames(),
                playing
            ));
            if ui.button("Full").clicked() {
                transport.seek(transport.playhead());
            }
        });
        self.playhead = transport.playhead();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_size_keeps_the_aspect_ratio_and_never_upscales() {
        let frame = egui::vec2(1920.0, 1080.0);
        let fits = fit_size(frame, egui::vec2(960.0, 1080.0));
        assert!((fits.x - 960.0).abs() < 0.01);
        assert!((fits.y - 540.0).abs() < 0.01);
        assert_eq!(fit_size(frame, egui::vec2(4000.0, 3000.0)), frame);
        assert_eq!(fit_size(egui::Vec2::ZERO, egui::vec2(100.0, 100.0)), egui::Vec2::ZERO);
    }

    #[test]
    fn timecode_formats_minutes_and_seconds() {
        assert_eq!(timecode(0, 30.0), "0:00.00");
        assert_eq!(timecode(45, 30.0), "0:01.50");
        assert_eq!(timecode(1800, 30.0), "1:00.00");
        assert_eq!(timecode(10, 0.0), "10");
    }

    #[test]
    fn shared_playhead_uses_the_sequence_frame_rate() {
        let timeline = crate::timeline::Timeline::from_model(
            crate::timeline::model::TimelineModel::mock(),
        );
        let session = timeline.session_handle().expect("timeline session");
        let mut editor = Editor::from_session(session);
        editor.sync_playhead_seconds(2.03);
        assert!((editor.playhead_seconds() - 49.0 / 24.0).abs() < 1e-9);
    }

    #[test]
    fn shared_playhead_keeps_fractional_frame_rates_exact() {
        let mut model = crate::timeline::model::TimelineModel::mock();
        model.frame_rate = FrameRate::Fps29_97;
        let timeline = crate::timeline::Timeline::from_model(model);
        let session = timeline.session_handle().expect("timeline session");
        let mut editor = Editor::from_session(session);
        editor.sync_playhead_seconds(1.0);
        assert!((editor.playhead_seconds() - 1001.0 / 1000.0).abs() < 1e-9);
    }
}