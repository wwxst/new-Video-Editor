//! A live Project snapshot plus the single-writer Engine used by the timeline.
//!
//! The timeline never owns the persistent audio values: it reads them back from this session after
//! every accepted command and after every undo/redo.

use arc_core::engine::{ApplyRequest, Committed};
use arc_core::ids::{ClipId, TrackId};
use arc_core::model::{AssetKind, AudioInfo, ClipAudio, Probe, Project, VideoInfo};
use arc_core::time::Ratio;
use arc_core::{Command, Engine, Source, TimeInput};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug)]
pub enum SessionError {
    /// Engine rejected the command; the project is unchanged.
    Command(String),
    /// Engine accepted the command, but the container write failed; dirty remains set.
    Save(String),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::Command(message) | SessionError::Save(message) => f.write_str(message),
        }
    }
}

#[derive(Debug)]
pub struct ProjectSession {
    path: Option<PathBuf>,
    media_root: PathBuf,
    engine: Engine,
    dirty: bool,
}

impl ProjectSession {
    pub fn open(path: &Path) -> Result<ProjectSession, String> {
        let (project, manifest) = arc_core::store::load_container(path)
            .map_err(|e| format!("open {}: {e}", path.display()))?;
        let engine = Engine::new(project, manifest.revision, arc_render::builtin::catalog())
            .map_err(|e| format!("engine: {e}"))?;
        Ok(ProjectSession {
            path: Some(path.to_path_buf()),
            media_root: path.parent().unwrap_or(Path::new(".")).to_path_buf(),
            engine,
            dirty: false,
        })
    }

    /// In-memory demo session: real Project + Engine, no file until the user opens one.
    pub fn demo(mut project: Project, media_root: &Path) -> Result<ProjectSession, String> {
        fill_demo_probes(&mut project, media_root);
        let engine = Engine::new(project, 0, arc_render::builtin::catalog())
            .map_err(|e| format!("engine: {e}"))?;
        Ok(ProjectSession {
            path: None,
            media_root: media_root.to_path_buf(),
            engine,
            dirty: false,
        })
    }

    pub fn project(&self) -> Arc<Project> {
        self.engine.snapshot()
    }

    pub fn media_root(&self) -> &Path {
        &self.media_root
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn can_undo(&self) -> bool {
        self.engine.can_undo()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn audio(&self, clip: &ClipId) -> Option<ClipAudio> {
        let p = self.project();
        p.sequence()
            .and_then(|seq| seq.tracks.iter().find_map(|t| t.clips.iter().find(|c| &c.id == clip)))
            .map(|c| c.audio)
    }

    /// One command batch for a complete audio gesture. The Engine turns this into exactly one
    /// undo entry, even though gain and both fades may change together.
    pub fn apply_audio(
        &mut self,
        clip: ClipId,
        audio: ClipAudio,
    ) -> Result<Committed, SessionError> {
        let commands = vec![
            Command::AudioSetGain {
                clip: clip.clone(),
                gain_db: audio.gain_db,
            },
            Command::AudioSetFades {
                clip,
                fade_in: Some(TimeInput::Exact(audio.fade_in)),
                fade_out: Some(TimeInput::Exact(audio.fade_out)),
            },
        ];
        let committed = self
            .engine
            .apply(ApplyRequest {
                commands,
                source: Some(Source::Human),
                ..Default::default()
            })
            .map_err(|e| SessionError::Command(format!("audio edit: {e}")))?;
        self.engine.confirm(committed.result.revision);
        self.dirty = true;
        self.save().map_err(SessionError::Save)?;
        Ok(committed)
    }

    /// One atomic batch for a single or multi-selection move.
    /// Engine-backed dry run for the drag preview. No history, revision or save is touched.
    pub fn check_moves(
        &mut self,
        moves: Vec<(ClipId, TrackId, arc_core::Time)>,
    ) -> Result<(), String> {
        let commands = moves
            .into_iter()
            .map(|(clip, track, start)| Command::MoveClip {
                clip,
                track: Some(track),
                start: TimeInput::Exact(start),
            })
            .collect();
        self.engine
            .apply(ApplyRequest {
                commands,
                dry_run: true,
                source: Some(Source::Human),
                ..Default::default()
            })
            .map(|_| ())
            .map_err(|e| format!("move preview: {e}"))
    }

    pub fn apply_moves(
        &mut self,
        moves: Vec<(ClipId, TrackId, arc_core::Time)>,
    ) -> Result<Committed, SessionError> {
        let commands = moves
            .into_iter()
            .map(|(clip, track, start)| Command::MoveClip {
                clip,
                track: Some(track),
                start: TimeInput::Exact(start),
            })
            .collect();
        let committed = self
            .engine
            .apply(ApplyRequest {
                commands,
                source: Some(Source::Human),
                ..Default::default()
            })
            .map_err(|e| SessionError::Command(format!("move: {e}")))?;
        self.engine.confirm(committed.result.revision);
        self.dirty = true;
        self.save().map_err(SessionError::Save)?;
        Ok(committed)
    }

    pub fn check_trim(
        &mut self,
        clip: ClipId,
        edge: arc_core::Edge,
        to: arc_core::Time,
    ) -> Result<(), String> {
        self.engine
            .apply(ApplyRequest {
                commands: vec![Command::TrimClip {
                    clip,
                    edge,
                    to: TimeInput::Exact(to),
                    ripple: arc_core::Ripple::None,
                }],
                dry_run: true,
                source: Some(Source::Human),
                ..Default::default()
            })
            .map(|_| ())
            .map_err(|e| format!("trim preview: {e}"))
    }

    pub fn trim_clip(
        &mut self,
        clip: ClipId,
        edge: arc_core::Edge,
        to: arc_core::Time,
    ) -> Result<Committed, SessionError> {
        let committed = self
            .engine
            .apply(ApplyRequest {
                commands: vec![Command::TrimClip {
                    clip,
                    edge,
                    to: TimeInput::Exact(to),
                    ripple: arc_core::Ripple::None,
                }],
                source: Some(Source::Human),
                ..Default::default()
            })
            .map_err(|e| SessionError::Command(format!("trim: {e}")))?;
        self.engine.confirm(committed.result.revision);
        self.dirty = true;
        self.save().map_err(SessionError::Save)?;
        Ok(committed)
    }

    pub fn undo(&mut self) -> Result<Committed, SessionError> {
        let committed = self
            .engine
            .undo(Source::Human)
            .map_err(|e| SessionError::Command(format!("undo: {e}")))?;
        self.engine.confirm(committed.result.revision);
        self.dirty = true;
        self.save().map_err(SessionError::Save)?;
        Ok(committed)
    }

    pub fn redo(&mut self) -> Result<Committed, SessionError> {
        let committed = self
            .engine
            .redo(Source::Human)
            .map_err(|e| SessionError::Command(format!("redo: {e}")))?;
        self.engine.confirm(committed.result.revision);
        self.dirty = true;
        self.save().map_err(SessionError::Save)?;
        Ok(committed)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    pub fn save(&mut self) -> Result<(), String> {
        let Some(path) = &self.path else {
            self.dirty = false;
            return Ok(());
        };
        match arc_core::store::save_container(path, &self.project(), self.engine.revision()) {
            Ok(()) => {
                self.dirty = false;
                Ok(())
            }
            Err(e) => {
                self.dirty = true;
                Err(format!("save {}: {e}", path.display()))
            }
        }
    }
}

/// Demo projects have no container to cache `asset.probe` in, so read the real media headers once.
///
/// The Engine bounds a clip's source range against `asset.probe.duration`; a missing probe means an
/// unknown duration, and outward trims are refused rather than treating the media as infinite.
/// Reading the header keeps the demo's clips on real media facts (the same files the timeline
/// decodes); synthetic names with no file stay unknown on purpose.
fn fill_demo_probes(project: &mut Project, media_root: &Path) {
    let ids: Vec<_> = project.assets.iter().map(|(id, _)| id.clone()).collect();
    for id in ids {
        let Some(asset) = project.assets.get(&id) else {
            continue;
        };
        // Stills have no source duration and their clips are exempt from the source bound.
        if asset.probe.is_some() || asset.kind == AssetKind::Image {
            continue;
        }
        let path = resolve_media_path(media_root, &asset.path);
        if !path.is_file() {
            continue;
        }
        let probe = match asset.kind {
            AssetKind::Video => arc_media::VideoDecoder::open(&path)
                .ok()
                .and_then(|decoder| {
                    let info = decoder.info();
                    info.duration.map(|duration| Probe {
                        duration,
                        video: Some(VideoInfo {
                            width: info.width,
                            height: info.height,
                            frame_rate: info.frame_rate.unwrap_or(Ratio::ONE),
                            vfr: info.vfr,
                            codec: info.codec.clone(),
                            pix_fmt: info.format.clone(),
                            rotation: 0,
                        }),
                        audio: None,
                    })
                }),
            AssetKind::Audio => arc_media::AudioDecoder::open(&path, 48_000)
                .ok()
                .and_then(|decoder| {
                    let info = decoder.info();
                    info.duration.map(|duration| Probe {
                        duration,
                        video: None,
                        audio: Some(AudioInfo {
                            sample_rate: info.sample_rate.max(1),
                            channels: info.channels.max(1),
                            codec: info.codec.clone(),
                        }),
                    })
                }),
            AssetKind::Image => None,
        };
        if let Some(probe) = probe {
            if let Some(asset) = project.assets.get_mut(&id) {
                asset.probe = Some(probe);
            }
        }
    }
}

fn resolve_media_path(root: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arc_core::ids::{AssetId, TrackId};
    use arc_core::model::{
        Asset, AssetKind, AssetStatus, Clip, Resolution, Track, TrackKind as CoreTrackKind,
    };
    use arc_core::time::{FrameRate, Time};
    use std::path::PathBuf;

    fn fixture() -> (PathBuf, ClipId) {
        let path = std::env::temp_dir().join(format!(
            "arcline-p3b1-{}-{}.arcline",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut p = Project::new(
            "phase3b1",
            FrameRate::Fps30,
            Resolution { w: 1920, h: 1080 },
        );
        let asset_id = AssetId::generate();
        p.assets.insert(
            asset_id.clone(),
            Asset {
                id: asset_id.clone(),
                kind: AssetKind::Audio,
                path: "tone.wav".into(),
                status: AssetStatus::Ok,
                probe: Some(arc_core::model::Probe {
                    duration: Time::new(4, 1).unwrap(),
                    video: None,
                    audio: None,
                }),
                content_hash: None,
            },
        );
        let seq_id = p.settings.sequence.clone();
        let seq = p.sequences.get_mut(&seq_id).unwrap();
        let mut track = Track {
            id: TrackId::generate(),
            kind: CoreTrackKind::Audio,
            name: "Audio".into(),
            enabled: true,
            locked: false,
            opacity: 1.0,
            main: false,
            gain_db: 0.0,
            muted: false,
            clips: Default::default(),
            transitions: Default::default(),
        };
        let clip_id = ClipId::generate();
        track.clips.push_back(Clip {
            id: clip_id.clone(),
            asset: Some(asset_id),
            title: None,
            start: Time::ZERO,
            duration: Time::new(4, 1).unwrap(),
            source_in: Time::ZERO,
            speed: arc_core::Ratio::ONE,
            transform: Default::default(),
            effects: Default::default(),
            audio: ClipAudio::default(),
            label: None,
            enabled: true,
        });
        seq.tracks.push_back(track);

        let video_asset = AssetId::generate();
        p.assets.insert(
            video_asset.clone(),
            Asset {
                id: video_asset.clone(),
                kind: AssetKind::Video,
                path: "video.mp4".into(),
                status: AssetStatus::Ok,
                probe: None,
                content_hash: None,
            },
        );
        let mut video = Track {
            id: TrackId::generate(),
            kind: CoreTrackKind::Video,
            name: "Main".into(),
            enabled: true,
            locked: false,
            opacity: 1.0,
            main: true,
            gain_db: 0.0,
            muted: false,
            clips: Default::default(),
            transitions: Default::default(),
        };
        video.clips.push_back(Clip {
            id: ClipId::generate(),
            asset: Some(video_asset),
            title: None,
            start: Time::ZERO,
            duration: Time::new(4, 1).unwrap(),
            source_in: Time::ZERO,
            speed: arc_core::Ratio::ONE,
            transform: Default::default(),
            effects: Default::default(),
            audio: ClipAudio::default(),
            label: None,
            enabled: true,
        });
        seq.tracks.push_back(video);
        arc_core::store::save_container(&path, &p, 0).expect("save fixture");
        (path, clip_id)
    }

    #[test]
    fn demo_session_reads_real_media_durations_into_probes() {
        let model = crate::timeline::model::TimelineModel::mock();
        let (project, _) = model.to_project();
        let session = ProjectSession::demo(project, Path::new(".")).expect("demo session");
        let p = session.project();
        let (mut videos, mut audios) = (0, 0);
        for (id, asset) in p.assets.iter() {
            match asset.kind {
                AssetKind::Image => assert!(
                    asset.probe.is_none(),
                    "still {id} has no source duration to bound"
                ),
                AssetKind::Video => {
                    let probe = asset
                        .probe
                        .as_ref()
                        .unwrap_or_else(|| panic!("video {id} must carry a real probe"));
                    assert!(probe.duration > arc_core::Time::ZERO);
                    assert!(probe.video.is_some());
                    videos += 1;
                }
                AssetKind::Audio => {
                    let probe = asset
                        .probe
                        .as_ref()
                        .unwrap_or_else(|| panic!("audio {id} must carry a real probe"));
                    assert!(probe.duration > arc_core::Time::ZERO);
                    assert!(probe.audio.is_some());
                    audios += 1;
                }
            }
        }
        assert_eq!(
            (videos, audios),
            (5, 2),
            "the demo has five videos and two recordings"
        );
        // The shipped demo clips already fit inside the real media duration.
        let seq = p.sequence().expect("sequence");
        for clip in seq.tracks.iter().flat_map(|track| track.clips.iter()) {
            let Some(probe) = clip
                .asset
                .as_ref()
                .and_then(|id| p.assets.get(id))
                .and_then(|asset| asset.probe.as_ref())
            else {
                continue;
            };
            assert!(
                clip.source_out().expect("source out") <= probe.duration,
                "demo clip {} exceeds the probed media duration",
                clip.id
            );
        }
    }

    #[test]
    fn audio_edit_is_one_engine_history_entry_and_survives_reopen() {
        let (path, clip_id) = fixture();
        let mut s = ProjectSession::open(&path).expect("open");
        let edit = ClipAudio {
            gain_db: -6.0,
            fade_in: Time::new(1, 2).unwrap(),
            fade_out: Time::new(3, 4).unwrap(),
            ..ClipAudio::default()
        };
        s.apply_audio(clip_id.clone(), edit).expect("apply");
        assert_eq!(s.audio(&clip_id), Some(edit));
        assert!(!s.dirty(), "successful save clears dirty");
        assert!(s.can_undo());
        s.undo().expect("undo");
        assert_eq!(s.audio(&clip_id), Some(ClipAudio::default()));
        assert!(!s.can_undo());
        s.redo().expect("redo");
        assert_eq!(s.audio(&clip_id), Some(edit));

        drop(s);
        let reopened = ProjectSession::open(&path).expect("reopen");
        assert_eq!(reopened.audio(&clip_id), Some(edit));
        let project = reopened.project();
        let mapped = crate::timeline::model::TimelineModel::from_project(
            &project,
            reopened.media_root(),
        );
        assert_eq!(mapped.tracks[0].clips[0].id, Some(clip_id));
        assert_eq!(mapped.tracks[0].clips[0].audio, edit);
        assert!(mapped.tracks.iter().any(|track| track.main));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn move_survives_save_reopen_and_undo_redo() {
        let (path, clip_id) = fixture();
        let mut s = ProjectSession::open(&path).expect("open");
        let track_id = s
            .project()
            .sequence()
            .and_then(|seq| seq.tracks.iter().find(|track| track.kind == CoreTrackKind::Audio))
            .map(|track| track.id.clone())
            .expect("audio track");
        s.apply_moves(vec![(
            clip_id.clone(),
            track_id,
            Time::new(1, 1).unwrap(),
        )])
        .expect("move");
        assert_eq!(
            s.project()
                .sequence()
                .and_then(|seq| seq.tracks.iter().flat_map(|t| t.clips.iter()).find(|c| c.id == clip_id))
                .map(|c| c.start),
            Some(Time::new(1, 1).unwrap())
        );
        s.undo().expect("undo move");
        assert_eq!(
            s.project()
                .sequence()
                .and_then(|seq| seq.tracks.iter().flat_map(|t| t.clips.iter()).find(|c| c.id == clip_id))
                .map(|c| c.start),
            Some(Time::ZERO)
        );
        s.redo().expect("redo move");
        drop(s);
        let reopened = ProjectSession::open(&path).expect("reopen");
        assert_eq!(
            reopened
                .project()
                .sequence()
                .and_then(|seq| seq.tracks.iter().flat_map(|t| t.clips.iter()).find(|c| c.id == clip_id))
                .map(|c| c.start),
            Some(Time::new(1, 1).unwrap())
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn trim_survives_save_reopen_and_undo_redo() {
        let (path, clip_id) = fixture();
        let mut s = ProjectSession::open(&path).expect("open");
        s.trim_clip(
            clip_id.clone(),
            arc_core::Edge::Out,
            Time::new(3, 1).unwrap(),
        )
        .expect("trim");
        let duration = |s: &ProjectSession| {
            s.project()
                .sequence()
                .and_then(|seq| seq.tracks.iter().flat_map(|t| t.clips.iter()).find(|c| c.id == clip_id))
                .map(|c| c.duration)
        };
        assert_eq!(duration(&s), Some(Time::new(3, 1).unwrap()));
        s.undo().expect("undo trim");
        assert_eq!(duration(&s), Some(Time::new(4, 1).unwrap()));
        s.redo().expect("redo trim");
        drop(s);
        let reopened = ProjectSession::open(&path).expect("reopen");
        assert_eq!(duration(&reopened), Some(Time::new(3, 1).unwrap()));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn trim_dry_run_rejects_source_and_fade_violations() {
        let (path, clip_id) = fixture();
        let mut s = ProjectSession::open(&path).expect("open");
        assert!(s
            .check_trim(
                clip_id.clone(),
                arc_core::Edge::Out,
                Time::new(5, 1).unwrap()
            )
            .is_err());
        assert_eq!(
            s.project()
                .sequence()
                .and_then(|seq| seq.tracks.iter().flat_map(|t| t.clips.iter()).find(|c| c.id == clip_id))
                .map(|c| c.duration),
            Some(Time::new(4, 1).unwrap())
        );
        s.apply_audio(
            clip_id.clone(),
            ClipAudio {
                fade_in: Time::new(3, 1).unwrap(),
                fade_out: Time::new(1, 1).unwrap(),
                ..ClipAudio::default()
            },
        )
        .expect("fades");
        assert!(s
            .check_trim(
                clip_id.clone(),
                arc_core::Edge::Out,
                Time::new(2, 1).unwrap()
            )
            .is_err());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn failed_save_leaves_dirty_set() {
        let (path, _) = fixture();
        let mut s = ProjectSession::open(&path).expect("open");
        std::fs::remove_file(&path).expect("remove fixture");
        std::fs::create_dir(&path).expect("replace with directory");
        let error = s.save().expect_err("save into a directory must fail");
        assert!(error.contains("save"), "{error}");
        assert!(s.dirty(), "failed save must retain dirty");
        std::fs::remove_dir(&path).expect("remove directory");
        assert!(s.save().is_ok(), "retry after restoring the path");
        assert!(!s.dirty());
    }
}
