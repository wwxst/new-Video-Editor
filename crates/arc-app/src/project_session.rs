//! A live Project snapshot plus the single-writer Engine used by the timeline.
//!
//! The timeline never owns the persistent audio values: it reads them back from this session after
//! every accepted command and after every undo/redo.

use arc_core::engine::{ApplyRequest, Committed};
use arc_core::ids::{AssetId, ClipId, TrackId};
use arc_core::model::{AssetKind, AudioInfo, ClipAudio, Probe, Project, VideoInfo};
use arc_core::store::{ProjectStore, RecoveryReport};
use arc_core::time::Ratio;
use arc_core::{Command, Engine, Source, TimeInput};
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};

#[derive(Debug)]
pub enum SessionError {
    /// Engine rejected the command; the project is unchanged.
    Command(String),
    /// The journal write failed. The batch was rolled back and the session is read-only until a
    /// copy is saved (docs/08 §4.3).
    Journal(String),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::Command(message) | SessionError::Journal(message) => f.write_str(message),
        }
    }
}

#[derive(Debug)]
pub struct ProjectSession {
    path: Option<PathBuf>,
    media_root: PathBuf,
    engine: Engine,
    /// Journal + session lock for a project opened from disk. `None` for the in-memory demo,
    /// which has no file to protect.
    store: Option<ProjectStore>,
    /// What recovery did on open (empty for a new in-memory session or a clean open).
    recovery: RecoveryReport,
    dirty: bool,
    /// Set when the journal is unusable: edits are refused until the project is copied elsewhere
    /// (docs/08 §4.3 read-only degraded mode). Holds the user-facing reason.
    sealed: Option<String>,
    /// The last container checkpoint failure. The edit itself is journaled, so this is only a
    /// warning the Inspector shows next to the retry button.
    checkpoint_error: Option<String>,
    /// Results of the demo media probe worker; `None` once it has finished.
    probe_rx: Option<mpsc::Receiver<(AssetId, Probe)>>,
    /// Signals the demo probe worker to stop reading headers when the session is dropped.
    probe_cancel: Option<Arc<AtomicBool>>,
    /// Test-only counter of Engine `dry_run` applies, so the timeline tests can prove that one
    /// pointer position does not validate the same frame offset twice.
    #[cfg(test)]
    dry_run_calls: Arc<AtomicUsize>,
}

/// One non-blocking drain of the demo media probe worker.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProbePoll {
    /// Probes installed into the Engine by this drain.
    pub applied: usize,
    /// True while the worker is still running and may deliver more results.
    pub pending: bool,
}

impl Drop for ProjectSession {
    fn drop(&mut self) {
        // The UI is closing: let a running worker stop before opening the next media header.
        if let Some(cancel) = &self.probe_cancel {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl ProjectSession {
    /// Test hook: the shared counter of Engine dry-run applies for this session.
    #[cfg(test)]
    pub fn dry_run_counter(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.dry_run_calls)
    }

    /// Open a project from disk with crash recovery and the documented session lock.
    ///
    /// The lock (docs/06 §2, docs/08 §4.1) is taken before any read, so two editors cannot open
    /// the same project. A sidecar left by a crashed session is replayed by the same recovery code
    /// the CLI uses, so reopening the GUI never resurrects an older container over newer edits and
    /// never silently discards them.
    pub fn open(path: &Path) -> Result<ProjectSession, String> {
        let (engine, store, recovery) = arc_core::runtime::EngineHost::open_session(
            path,
            arc_render::builtin::catalog(),
            arc_core::journal::Durability::Default,
        )
        .map_err(|e| format!("open {}: {e}", path.display()))?;
        Ok(ProjectSession {
            path: Some(path.to_path_buf()),
            media_root: path.parent().unwrap_or(Path::new(".")).to_path_buf(),
            engine,
            store: Some(store),
            recovery,
            dirty: false,
            sealed: None,
            checkpoint_error: None,
            probe_rx: None,
            probe_cancel: None,
            #[cfg(test)]
            dry_run_calls: Arc::new(AtomicUsize::new(0)),
        })
    }

    /// In-memory demo session: real Project + Engine, no file until the user opens one.
    ///
    /// The engine is created and validated first; only then does a worker thread read the real
    /// media headers. Starting the worker later means an invalid project cannot leave a probe
    /// thread reading media with no `ProjectSession` alive to cancel it. The worker's results are
    /// installed by [`ProjectSession::poll_asset_probes`] without a revision, history entry or
    /// dirty flag.
    pub fn demo(project: Project, media_root: &Path) -> Result<ProjectSession, String> {
        let engine = Engine::new(project, 0, arc_render::builtin::catalog())
            .map_err(|e| format!("engine: {e}"))?;
        let project = engine.snapshot();
        let (probe_rx, probe_cancel) = spawn_demo_probe_worker(project.as_ref(), media_root);
        Ok(ProjectSession {
            path: None,
            media_root: media_root.to_path_buf(),
            engine,
            store: None,
            recovery: RecoveryReport {
                recovered: false,
                base: "demo".into(),
                base_revision: 0,
                replayed: 0,
                discarded_records: false,
                tail_error: None,
            },
            dirty: false,
            sealed: None,
            checkpoint_error: None,
            probe_rx: Some(probe_rx),
            probe_cancel: Some(probe_cancel),
            #[cfg(test)]
            dry_run_calls: Arc::new(AtomicUsize::new(0)),
        })
    }

    /// Apply media-header probes produced by the demo worker. Never blocks; returns the number of
    /// assets whose probe was installed and whether the worker is still pending.
    pub fn poll_asset_probes(&mut self) -> ProbePoll {
        let Some(rx) = self.probe_rx.take() else {
            return ProbePoll::default();
        };
        let mut applied = 0;
        let mut finished = false;
        loop {
            match rx.try_recv() {
                Ok((asset, probe)) => {
                    // A probe is derived metadata; the Engine validates it first and installs it
                    // without touching the revision or undo stacks. A probe that would make an
                    // existing clip illegal is discarded and the asset stays "duration unknown".
                    if let Ok(true) = self.engine.install_asset_probes([(asset, probe)]) {
                        applied += 1;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    finished = true;
                    break;
                }
            }
        }
        if !finished {
            self.probe_rx = Some(rx);
        }
        ProbePoll {
            applied,
            pending: !finished,
        }
    }

    /// True while the demo media probe worker has not finished delivering its results.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn asset_probes_pending(&self) -> bool {
        self.probe_rx.is_some()
    }

    /// Replace the demo probe worker with a controlled channel (tests only).
    #[cfg(test)]
    pub(crate) fn set_probe_receiver(&mut self, rx: mpsc::Receiver<(AssetId, Probe)>) {
        self.probe_rx = Some(rx);
    }

    pub fn project(&self) -> Arc<Project> {
        self.engine.snapshot()
    }

    pub fn media_root(&self) -> &Path {
        &self.media_root
    }

    /// Project path, for Save As / recovery actions.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Recover from a failed journal by writing a full copy beside the project and reopening it.
    ///
    /// Returns the new path so the UI can tell the user where their work now lives. The original
    /// container and its damaged sidecar are left untouched for support.
    pub fn recover_copy(&mut self) -> Result<PathBuf, String> {
        let old = self
            .path()
            .ok_or_else(|| "a demo session has no journal to recover".to_string())?
            .to_path_buf();
        let stem = old
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "project".into());
        let mut target = old.clone();
        target.set_file_name(format!("{stem}.recovered.arcline"));
        let mut n = 1u32;
        while target.exists() {
            target.set_file_name(format!("{stem}.recovered-{n}.arcline"));
            n += 1;
        }
        self.save_as(&target)?;
        Ok(target)
    }

    pub fn can_undo(&self) -> bool {
        self.engine.can_undo()
    }

    /// Current document revision, for tests and diagnostics.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn revision(&self) -> u64 {
        self.engine.revision()
    }

    pub fn can_redo(&self) -> bool {
        self.engine.can_redo()
    }

    /// True when a journal write failed and every edit would be refused (docs/08 §4.3).
    #[cfg(test)]
    pub fn is_sealed(&self) -> bool {
        self.sealed.is_some()
    }

    fn sealed_error(&self) -> Option<SessionError> {
        self.sealed.clone().map(SessionError::Journal)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn audio(&self, clip: &ClipId) -> Option<ClipAudio> {
        let p = self.project();
        p.sequence()
            .and_then(|seq| {
                seq.tracks
                    .iter()
                    .find_map(|t| t.clips.iter().find(|c| &c.id == clip))
            })
            .map(|c| c.audio)
    }

    /// Commit a transform gesture as one undo entry: position, scale and rotation together.
    ///
    /// The player's canvas calls this once on pointer release, never per motion event, so a drag
    /// is one history step and one save.
    pub fn apply_transform(
        &mut self,
        clip: ClipId,
        transform: arc_core::model::Transform,
    ) -> Result<Committed, SessionError> {
        if let Some(error) = self.sealed_error() {
            return Err(error);
        }
        let committed = self
            .engine
            .apply(ApplyRequest {
                commands: vec![Command::SetTransform {
                    clip,
                    position: Some(transform.position),
                    scale: Some(transform.scale),
                    rotation_deg: Some(transform.rotation_deg),
                    anchor: Some(transform.anchor),
                    opacity: Some(transform.opacity),
                }],
                source: Some(Source::Human),
                ..Default::default()
            })
            .map_err(|e| SessionError::Command(format!("transform: {e}")))?;
        self.commit(committed)
    }

    /// Change the sequence canvas size (the project ratio) as one undo entry.
    pub fn set_resolution(
        &mut self,
        resolution: arc_core::model::Resolution,
    ) -> Result<Committed, SessionError> {
        if let Some(error) = self.sealed_error() {
            return Err(error);
        }
        let committed = self
            .engine
            .apply(ApplyRequest {
                commands: vec![Command::SequenceSetResolution { resolution }],
                source: Some(Source::Human),
                ..Default::default()
            })
            .map_err(|e| SessionError::Command(format!("resolution: {e}")))?;
        self.commit(committed)
    }

    /// One command batch for a complete audio gesture. The Engine turns this into exactly one
    /// undo entry, even though gain and both fades may change together.
    pub fn apply_audio(
        &mut self,
        clip: ClipId,
        audio: ClipAudio,
    ) -> Result<Committed, SessionError> {
        if let Some(error) = self.sealed_error() {
            return Err(error);
        }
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
        self.commit(committed)
    }

    /// One atomic batch for a single or multi-selection move.
    /// Engine-backed dry run for the drag preview. No history, revision or save is touched.
    pub fn check_moves(
        &mut self,
        moves: Vec<(ClipId, TrackId, arc_core::Time)>,
    ) -> Result<(), String> {
        #[cfg(test)]
        self.dry_run_calls.fetch_add(1, Ordering::Relaxed);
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
        if let Some(error) = self.sealed_error() {
            return Err(error);
        }
        let commands = moves
            .into_iter()
            .map(|(clip, track, start)| Command::MoveClip {
                clip,
                track: Some(track),
                start: TimeInput::Exact(start),
            })
            .collect();
        let commands = self.with_reclaims(commands, &[]);
        let committed = self
            .engine
            .apply(ApplyRequest {
                commands,
                source: Some(Source::Human),
                ..Default::default()
            })
            .map_err(|e| SessionError::Command(format!("move: {e}")))?;
        self.commit(committed)
    }

    /// Append a `TrackRemove` for every track that will be empty after this batch and is safe to
    /// reclaim. A track is kept when it is the main video, was explicitly created by the user, is
    /// locked, or is an Effect/Sticker presentation lane (those are not core tracks at all). The
    /// tracks that will *receive* a clip (`targets`) are never reclaimed. This runs in the same
    /// atomic batch as the edits, so undo/redo restore the exact tracks; it is not a UI-level hide.
    fn with_reclaims(&self, mut commands: Vec<Command>, targets: &[TrackId]) -> Vec<Command> {
        let project = self.engine.snapshot();
        let Some(sequence) = project.sequence() else {
            return commands;
        };
        // Clip -> current track, so a command can be attributed to its source.
        let mut clip_track: std::collections::HashMap<ClipId, TrackId> =
            std::collections::HashMap::new();
        for track in sequence.tracks.iter() {
            for clip in track.clips.iter() {
                clip_track.insert(clip.id.clone(), track.id.clone());
            }
        }
        // Per-track net change in clip count after the batch. A same-track move keeps the count; a
        // cross-track move subtracts from the source and adds to the target; a remove subtracts.
        let mut delta: std::collections::HashMap<TrackId, i64> = std::collections::HashMap::new();
        for command in &commands {
            match command {
                Command::MoveClip { clip, track, .. } => {
                    let source = clip_track.get(clip);
                    if source == track.as_ref() {
                        continue;
                    }
                    if let Some(source) = source {
                        *delta.entry(source.clone()).or_default() -= 1;
                    }
                    if let Some(target) = track {
                        *delta.entry(target.clone()).or_default() += 1;
                    }
                }
                Command::RemoveClip { clip, .. } => {
                    if let Some(source) = clip_track.get(clip) {
                        *delta.entry(source.clone()).or_default() -= 1;
                    }
                }
                _ => {}
            }
        }
        for track in sequence.tracks.iter() {
            // Main, user-created and locked lanes are kept; `TrackRemove` would also reject a
            // locked lane and fail the whole batch, so never append one for it.
            if track.main || track.user_created || track.locked {
                continue;
            }
            // A track that receives clips is never reclaimed.
            if targets.iter().any(|target| target == &track.id) {
                continue;
            }
            let change = delta.get(&track.id).copied().unwrap_or(0);
            let remaining = track.clips.len() as i64 + change;
            if remaining <= 0 && change < 0 {
                commands.push(Command::TrackRemove {
                    track: track.id.clone(),
                });
            }
        }
        commands
    }

    /// Create a new lane and move clips into it as one atomic batch: one undo entry, one revision
    /// and one save. The new `TrackId` is generated up front so the move commands can target it in
    /// the same batch; the Engine validates the whole batch and rejects it as a unit on any error.
    pub fn insert_track_and_move(
        &mut self,
        kind: arc_core::model::TrackKind,
        index: usize,
        moves: Vec<(ClipId, arc_core::Time)>,
        forward: bool,
    ) -> Result<Committed, SessionError> {
        if let Some(error) = self.sealed_error() {
            return Err(error);
        }
        let track = TrackId::generate();
        let mut commands = vec![Command::TrackAdd {
            id: Some(track.clone()),
            kind,
            name: None,
            index: Some(index),
            // A lane created by dropping a clip into a gap is not a user-created empty lane; it
            // is reclaimed if the clip later leaves.
            user_created: false,
        }];
        let mut moves = moves;
        // Rightward moves apply from the rightmost clip; leftward from the leftmost.
        moves.sort_by(|a, b| {
            a.1.to_f64_lossy()
                .partial_cmp(&b.1.to_f64_lossy())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        if forward {
            moves.reverse();
        }
        commands.extend(moves.into_iter().map(|(clip, start)| Command::MoveClip {
            clip,
            track: Some(track.clone()),
            start: TimeInput::Exact(start),
        }));
        // Reclaim any source lane the move empties; never the lane just created.
        let commands = self.with_reclaims(commands, std::slice::from_ref(&track));
        self.commit_commands(commands, "insert track")
    }

    /// One atomic batch split at `at`; the Engine generates the new `ClipId`/`EffectId`s.
    pub fn split_clips(
        &mut self,
        clips: Vec<ClipId>,
        at: arc_core::Time,
    ) -> Result<Committed, SessionError> {
        if let Some(error) = self.sealed_error() {
            return Err(error);
        }
        let commands = clips
            .into_iter()
            .map(|clip| Command::SplitClip {
                clip,
                at: TimeInput::Exact(at),
                new_id: None,
                new_effect_ids: None,
            })
            .collect();
        self.commit_commands(commands, "split")
    }

    /// One atomic batch delete with `Ripple::None`: later clips keep their positions.
    pub fn remove_clips(&mut self, clips: Vec<ClipId>) -> Result<Committed, SessionError> {
        if let Some(error) = self.sealed_error() {
            return Err(error);
        }
        let commands = clips
            .into_iter()
            .map(|clip| Command::RemoveClip {
                clip,
                ripple: arc_core::Ripple::None,
            })
            .collect();
        // Reclaim lanes left empty by the deletion (main, user-created and presentation lanes stay).
        let commands = self.with_reclaims(commands, &[]);
        self.commit_commands(commands, "delete")
    }

    /// Apply one command batch, confirm it and save. A rejected batch leaves the Engine untouched.
    fn commit_commands(
        &mut self,
        commands: Vec<Command>,
        what: &str,
    ) -> Result<Committed, SessionError> {
        if let Some(error) = self.sealed_error() {
            return Err(error);
        }
        let committed = self
            .engine
            .apply(ApplyRequest {
                commands,
                source: Some(Source::Human),
                ..Default::default()
            })
            .map_err(|e| SessionError::Command(format!("{what}: {e}")))?;
        self.commit(committed)
    }

    pub fn check_trim(
        &mut self,
        clip: ClipId,
        edge: arc_core::Edge,
        to: arc_core::Time,
    ) -> Result<(), String> {
        #[cfg(test)]
        self.dry_run_calls.fetch_add(1, Ordering::Relaxed);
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
        if let Some(error) = self.sealed_error() {
            return Err(error);
        }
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
        self.commit(committed)
    }

    pub fn undo(&mut self) -> Result<Committed, SessionError> {
        if let Some(error) = self.sealed_error() {
            return Err(error);
        }
        let committed = self
            .engine
            .undo(Source::Human)
            .map_err(|e| SessionError::Command(format!("undo: {e}")))?;
        self.commit(committed)
    }

    pub fn redo(&mut self) -> Result<Committed, SessionError> {
        if let Some(error) = self.sealed_error() {
            return Err(error);
        }
        let committed = self
            .engine
            .redo(Source::Human)
            .map_err(|e| SessionError::Command(format!("redo: {e}")))?;
        self.commit(committed)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// What recovery did when this session opened (for the UI to surface, docs/08 §4.6).
    pub fn recovery(&self) -> &RecoveryReport {
        &self.recovery
    }

    /// Shared tail of every accepted edit: journal it (the commit point), acknowledge the
    /// revision, then save the container as a checkpoint.
    ///
    /// The order matters. `Engine::confirm` releases every pending revision up to and including
    /// `revision`, so confirming *before* the append acknowledged a revision whose record never
    /// reached the disk — and a later successful append then confirmed it too. docs/08 §4.3: the
    /// journal write is the commit point and nothing is acknowledged before it. If the append
    /// fails the batch is rolled back (not acknowledged) and the session becomes read-only, so the
    /// next revision cannot silently supersede the missing record.
    fn commit(&mut self, committed: Committed) -> Result<Committed, SessionError> {
        let revision = committed.result.revision;
        if let Some(store) = self.store.as_mut()
            && let Err(error) = store.record(&committed.entry)
        {
            return Err(self.roll_back(error));
        }
        self.engine.confirm(revision);
        self.sealed = None;
        self.dirty = true;
        // A checkpoint failure leaves the record journaled: the edit survives a crash and the
        // Inspector offers a retry. It is reported, never silently dropped.
        if let Err(error) = self.save() {
            self.checkpoint_error = Some(error);
        }
        Ok(committed)
    }

    /// Journal write failure (docs/08 §4.3): roll back every unacknowledged revision and refuse
    /// further edits until the project is saved to a new location.
    fn roll_back(&mut self, cause: arc_core::store::StoreError) -> SessionError {
        let revisions = self.engine.rollback_unconfirmed();
        self.dirty = self.dirty || !revisions.is_empty();
        let message = format!(
            "the project journal cannot be written ({cause}); the session is read-only — \
             save a copy with Save As to continue"
        );
        self.sealed = Some(message.clone());
        SessionError::Journal(message)
    }

    /// Why the session is read-only, if a journal write has failed.
    pub fn sealed(&self) -> Option<&str> {
        self.sealed.as_deref()
    }

    /// The last checkpoint (container) failure, which does not block editing because the edit is
    /// already in the journal.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn checkpoint_error(&self) -> Option<&str> {
        self.checkpoint_error.as_deref()
    }

    /// Rebuild the session on a new container, keeping the current in-memory project.
    ///
    /// This is the documented recovery from a failed journal (docs/08 §4.3 step 3): the old sidecar
    /// can no longer be trusted, so a full container is written to a fresh path and a new, empty
    /// sidecar journal is opened there. The old session is closed only after the new store opened
    /// successfully; a failure at any step leaves the caller able to retry.
    pub fn save_as(&mut self, target: &Path) -> Result<(), String> {
        if target == self.path.as_deref().unwrap_or_else(|| Path::new("")) {
            return Err("Save As must use a different path".into());
        }
        let project = self.project();
        let revision = self.engine.revision();
        let (engine, store, recovery) = arc_core::runtime::EngineHost::create_session(
            target,
            (*project).clone(),
            revision,
            arc_render::builtin::catalog(),
            arc_core::journal::Durability::Default,
            false,
        )
        .map_err(|e| format!("save as {}: {e}", target.display()))?;
        // The new store owns the new lock. Drop the old one to release its lock without running
        // clean-close cleanup: for a failed journal the damaged sidecar is evidence and must stay.
        if let Some(old) = self.store.take() {
            drop(old);
        }
        self.path = Some(target.to_path_buf());
        self.media_root = target.parent().unwrap_or(Path::new(".")).to_path_buf();
        self.engine = engine;
        self.store = Some(store);
        self.recovery = recovery;
        self.dirty = false;
        self.sealed = None;
        self.checkpoint_error = None;
        Ok(())
    }

    pub fn save(&mut self) -> Result<(), String> {
        let Some(path) = &self.path else {
            self.dirty = false;
            return Ok(());
        };
        let project = self.project();
        let revision = self.engine.revision();
        let result = match self.store.as_mut() {
            Some(store) => store.save(&project, revision).map_err(|e| e.to_string()),
            None => {
                arc_core::store::save_container(path, &project, revision).map_err(|e| e.to_string())
            }
        };
        match result {
            Ok(()) => {
                self.dirty = false;
                self.checkpoint_error = None;
                Ok(())
            }
            Err(e) => {
                self.dirty = true;
                Err(format!("save {}: {e}", path.display()))
            }
        }
    }

    /// Release the session lock and remove the sidecar if the latest revision is saved. Callers
    /// that hold a `ProjectSession` should prefer this to just dropping it so a clean close leaves
    /// no stale sidecar behind.
    pub fn close(&mut self) {
        if let Some(store) = self.store.take() {
            store.close(self.engine.revision());
        }
    }
}

/// One media header to read for the demo project.
struct ProbeJob {
    asset: AssetId,
    path: PathBuf,
    kind: AssetKind,
}

/// Read real media headers for the demo project on a worker thread.
///
/// The Engine bounds a clip's source range against `asset.probe.duration`; a missing probe means an
/// unknown duration, and outward trims are refused rather than treating the media as infinite.
/// Reading a header opens a decoder, which must not happen on the UI thread that builds the demo
/// session, so the worker reports `(AssetId, Probe)` results through a channel. Synthetic names
/// (and offline media) produce no result and stay unknown on purpose; stills are exempt.
fn spawn_demo_probe_worker(
    project: &Project,
    media_root: &Path,
) -> (mpsc::Receiver<(AssetId, Probe)>, Arc<AtomicBool>) {
    let jobs: Vec<ProbeJob> = project
        .assets
        .iter()
        .filter(|(_, asset)| asset.probe.is_none() && asset.kind != AssetKind::Image)
        .map(|(asset, media)| ProbeJob {
            asset: asset.clone(),
            path: resolve_media_path(media_root, &media.path),
            kind: media.kind,
        })
        .collect();
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    if jobs.is_empty() {
        // Nothing to probe (synthetic or fully cached demo): an already disconnected receiver keeps
        // `poll_asset_probes` a single cheap call.
        drop(tx);
        return (rx, cancel);
    }
    let worker_cancel = cancel.clone();
    // A thread may fail to spawn; its closure (and the sender) is then dropped, so the receiver
    // disconnects and `poll_asset_probes` sees an empty finished worker instead of blocking.
    let _ = std::thread::Builder::new()
        .name("arcline-demo-probe".into())
        .spawn(move || run_probe_jobs(jobs, &worker_cancel, tx));
    (rx, cancel)
}

/// Read headers until the job list ends, the session goes away or the worker is cancelled.
///
/// A missing file, an unopenable decoder and a rejected probe all simply produce no result; the
/// channel then disconnects and the UI stops polling. Nothing here can leave the UI pending.
fn run_probe_jobs(jobs: Vec<ProbeJob>, cancel: &AtomicBool, tx: mpsc::Sender<(AssetId, Probe)>) {
    for job in jobs {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        if !job.path.is_file() {
            continue;
        }
        let Some(probe) = probe_media_header(&job.path, job.kind) else {
            continue;
        };
        if tx.send((job.asset, probe)).is_err() {
            // The session is gone; nobody is waiting for the remaining headers.
            return;
        }
    }
}

/// Read one asset's real duration and stream metadata. No frame is decoded.
fn probe_media_header(path: &Path, kind: AssetKind) -> Option<Probe> {
    match kind {
        AssetKind::Video => arc_media::VideoDecoder::open(path)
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
        AssetKind::Audio => arc_media::AudioDecoder::open(path, 48_000)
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
        // A path unique per call: parallel test threads share the process, and a coarse clock can
        // hand two of them the same nanosecond (see `arc_media::fixtures::unique_temp_path`).
        let path = arc_media::fixtures::unique_temp_path("p3b1", "arcline");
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
            user_created: false,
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
            user_created: false,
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
    fn demo_session_reads_media_headers_on_a_worker_without_history() {
        let model = crate::timeline::model::TimelineModel::mock();
        let (project, _) = model.to_project();
        let mut session = ProjectSession::demo(project, Path::new(".")).expect("demo session");
        let revision = session.engine.revision();
        assert!(
            session.asset_probes_pending(),
            "the demo must not read media headers on the constructing thread"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while session.asset_probes_pending() {
            session.poll_asset_probes();
            assert!(
                std::time::Instant::now() < deadline,
                "the demo probe worker did not finish"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(
            session.engine.revision(),
            revision,
            "probes are cached metadata, not a revision"
        );
        assert!(
            !session.can_undo(),
            "installing a probe must not create an undo entry"
        );
        assert!(
            !session.dirty(),
            "installing a probe must not mark the demo dirty"
        );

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
    fn failed_probe_install_finishes_without_keeping_the_session_pending() {
        let mut timeline_model = crate::timeline::model::TimelineModel::empty();
        timeline_model.duration = 2.0;
        let mut track = crate::timeline::model::Track::new("Audio");
        track.add_clip(crate::timeline::model::Clip::new(
            crate::timeline::model::TrackKind::Audio,
            "tone.wav",
            0.0,
            2.0,
        ));
        timeline_model.tracks.push(track);
        let (project, _) = timeline_model.to_project();
        let mut session = ProjectSession::demo(project, Path::new(".")).expect("demo session");
        let asset = session
            .project()
            .assets
            .keys()
            .next()
            .cloned()
            .expect("asset");
        let (tx, rx) = std::sync::mpsc::channel();
        session.set_probe_receiver(rx);
        let revision = session.engine.revision();

        // A one-second probe cannot cover the two-second clip, so the install is rejected.
        tx.send((
            asset.clone(),
            Probe {
                duration: Time::new(1, 1).expect("1s"),
                video: None,
                audio: None,
            },
        ))
        .expect("send probe");
        let poll = session.poll_asset_probes();
        assert_eq!(poll.applied, 0);
        assert!(poll.pending, "the sender is still open");
        assert!(
            session
                .project()
                .assets
                .get(&asset)
                .and_then(|asset| asset.probe.as_ref())
                .is_none(),
            "a rejected probe must not be installed"
        );

        drop(tx);
        let poll = session.poll_asset_probes();
        assert_eq!(poll.applied, 0);
        assert!(
            !poll.pending,
            "a failed install followed by disconnect must not stay pending"
        );
        assert_eq!(
            session.engine.revision(),
            revision,
            "probe polls must not change the revision"
        );
        assert!(
            !session.can_undo(),
            "probe polls must not create history entries"
        );
        assert!(
            !session.dirty(),
            "probe polls must not mark the session dirty"
        );
    }

    #[test]
    fn cancelled_probe_worker_stops_before_reading_media() {
        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = std::sync::atomic::AtomicBool::new(true);
        let jobs = vec![ProbeJob {
            asset: AssetId::generate(),
            path: crate::timeline::model::demo_media("city_street.mp4"),
            kind: AssetKind::Video,
        }];
        run_probe_jobs(jobs, &cancel, tx);
        assert!(
            matches!(
                rx.try_recv(),
                Err(std::sync::mpsc::TryRecvError::Disconnected)
            ),
            "a cancelled worker must exit without decoding"
        );
    }

    #[test]
    fn unreadable_demo_media_finishes_without_results() {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let missing =
            std::env::temp_dir().join(format!("arcline-probe-missing-{}.mp4", std::process::id()));
        let _ = std::fs::remove_file(&missing);
        let (tx, rx) = std::sync::mpsc::channel();
        run_probe_jobs(
            vec![ProbeJob {
                asset: AssetId::generate(),
                path: missing,
                kind: AssetKind::Video,
            }],
            &cancel,
            tx,
        );
        assert!(
            matches!(
                rx.try_recv(),
                Err(std::sync::mpsc::TryRecvError::Disconnected)
            ),
            "a missing file must not leave the worker alive"
        );

        let invalid =
            std::env::temp_dir().join(format!("arcline-probe-invalid-{}.mp4", std::process::id()));
        std::fs::write(&invalid, b"not media").expect("write invalid media");
        let (tx, rx) = std::sync::mpsc::channel();
        run_probe_jobs(
            vec![ProbeJob {
                asset: AssetId::generate(),
                path: invalid.clone(),
                kind: AssetKind::Video,
            }],
            &cancel,
            tx,
        );
        assert!(
            matches!(
                rx.try_recv(),
                Err(std::sync::mpsc::TryRecvError::Disconnected)
            ),
            "an unopenable decoder must not leave the worker alive"
        );
        let _ = std::fs::remove_file(invalid);
    }

    #[test]
    fn demo_rejects_an_invalid_project_before_probing_media() {
        let model = crate::timeline::model::TimelineModel::mock();
        let (mut project, _) = model.to_project();
        let video_asset = project
            .assets
            .iter()
            .find(|(_, asset)| asset.kind == AssetKind::Video)
            .map(|(id, _)| id.clone())
            .expect("video asset");
        if let Some(asset) = project.assets.get_mut(&video_asset) {
            // Shorter than the demo clip: Engine validation must reject the project.
            asset.probe = Some(Probe {
                duration: Time::new(1, 1).expect("1s"),
                video: None,
                audio: None,
            });
        }
        let error = ProjectSession::demo(project, Path::new("."))
            .expect_err("an invalid project must not create a session");
        assert!(error.contains("source range"), "{error}");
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
        let mapped =
            crate::timeline::model::TimelineModel::from_project(&project, reopened.media_root());
        let mapped_clip = mapped
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .find(|c| c.id == Some(clip_id.clone()))
            .expect("clip maps back");
        assert_eq!(mapped_clip.audio, edit);
        assert!(mapped.tracks.iter().any(|track| track.main));
        let _ = std::fs::remove_file(path);
    }

    /// Creating a lane and moving a clip into it is one atomic batch: one undo entry, one revision,
    /// and it survives save/reopen. The new lane is inserted at the requested core index.
    #[test]
    fn insert_track_and_move_is_one_undo_entry_and_survives_reopen() {
        let (path, clip_id) = fixture();
        let mut s = ProjectSession::open(&path).expect("open");
        let tracks_before = s
            .project()
            .sequence()
            .map(|seq| seq.tracks.len())
            .unwrap_or(0);
        let revision_before = s.engine.revision();
        s.insert_track_and_move(
            CoreTrackKind::Audio,
            tracks_before,
            vec![(clip_id.clone(), Time::new(1, 1).unwrap())],
            true,
        )
        .expect("insert");
        // The new audio lane is created and the emptied source audio lane is reclaimed in the same
        // batch, so the count is unchanged; the clip is in the new lane, in a single revision.
        assert_eq!(
            s.project().sequence().map(|seq| seq.tracks.len()),
            Some(tracks_before),
            "one lane added, the emptied source reclaimed"
        );
        assert_eq!(s.engine.revision(), revision_before + 1);
        let last_track = s
            .project()
            .sequence()
            .and_then(|seq| seq.tracks.last().cloned())
            .expect("new lane");
        assert_eq!(last_track.kind, CoreTrackKind::Audio);
        assert!(last_track.clips.iter().any(|clip| clip.id == clip_id));

        // A single undo restores the source lane and removes the new one.
        s.undo().expect("undo");
        assert_eq!(
            s.project().sequence().map(|seq| seq.tracks.len()),
            Some(tracks_before)
        );
        assert!(
            s.project()
                .sequence()
                .and_then(|seq| seq
                    .tracks
                    .iter()
                    .flat_map(|t| t.clips.iter())
                    .find(|c| c.id == clip_id))
                .is_some(),
            "the clip is back after undo"
        );
        s.redo().expect("redo");
        drop(s);
        let reopened = ProjectSession::open(&path).expect("reopen");
        assert_eq!(
            reopened.project().sequence().map(|seq| seq.tracks.len()),
            Some(tracks_before)
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn move_survives_save_reopen_and_undo_redo() {
        let (path, clip_id) = fixture();
        let mut s = ProjectSession::open(&path).expect("open");
        let track_id = s
            .project()
            .sequence()
            .and_then(|seq| {
                seq.tracks
                    .iter()
                    .find(|track| track.kind == CoreTrackKind::Audio)
            })
            .map(|track| track.id.clone())
            .expect("audio track");
        s.apply_moves(vec![(clip_id.clone(), track_id, Time::new(1, 1).unwrap())])
            .expect("move");
        assert_eq!(
            s.project()
                .sequence()
                .and_then(|seq| seq
                    .tracks
                    .iter()
                    .flat_map(|t| t.clips.iter())
                    .find(|c| c.id == clip_id))
                .map(|c| c.start),
            Some(Time::new(1, 1).unwrap())
        );
        s.undo().expect("undo move");
        assert_eq!(
            s.project()
                .sequence()
                .and_then(|seq| seq
                    .tracks
                    .iter()
                    .flat_map(|t| t.clips.iter())
                    .find(|c| c.id == clip_id))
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
                .and_then(|seq| seq
                    .tracks
                    .iter()
                    .flat_map(|t| t.clips.iter())
                    .find(|c| c.id == clip_id))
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
                .and_then(|seq| {
                    seq.tracks
                        .iter()
                        .flat_map(|t| t.clips.iter())
                        .find(|c| c.id == clip_id)
                })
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
    fn split_and_delete_survive_save_reopen_and_undo_redo() {
        let (path, clip_id) = fixture();
        let mut s = ProjectSession::open(&path).expect("open");
        let clips = |s: &ProjectSession| -> Vec<(ClipId, Time, Time, Time)> {
            s.project()
                .sequence()
                .map(|seq| {
                    seq.tracks
                        .iter()
                        .flat_map(|track| track.clips.iter())
                        .map(|c| (c.id.clone(), c.start, c.duration, c.source_in))
                        .collect()
                })
                .unwrap_or_default()
        };

        s.split_clips(vec![clip_id.clone()], Time::secs(2))
            .expect("split");
        let total_after_split = clips(&s).len();
        assert_eq!(
            total_after_split, 3,
            "fixture has two clips, split adds one"
        );
        let split = clips(&s);
        let left = split
            .iter()
            .find(|(id, ..)| id == &clip_id)
            .expect("left part");
        assert_eq!(left.2, Time::secs(2));
        let right = split
            .iter()
            .find(|(id, start, ..)| id != &clip_id && *start == Time::secs(2))
            .expect("right part")
            .clone();
        assert_eq!(right.1, Time::secs(2));
        assert_eq!(right.2, Time::secs(2));
        assert_eq!(
            right.3,
            Time::secs(2),
            "source_in advances by the left duration"
        );

        s.undo().expect("undo split");
        assert_eq!(clips(&s).len(), 2);
        s.redo().expect("redo split");
        assert_eq!(clips(&s).len(), 3);

        let assets = s.project().assets.len();
        s.remove_clips(vec![right.0.clone()]).expect("delete");
        assert_eq!(clips(&s).len(), 2);
        assert_eq!(
            s.project().assets.len(),
            assets,
            "deleting a clip never deletes its media asset"
        );
        s.undo().expect("undo delete");
        assert_eq!(clips(&s).len(), 3);
        s.redo().expect("redo delete");
        assert_eq!(clips(&s).len(), 2);

        drop(s);
        let reopened = ProjectSession::open(&path).expect("reopen");
        assert_eq!(clips(&reopened).len(), 2);
        assert!(clips(&reopened).iter().any(|(id, ..)| id == &clip_id));
        assert_eq!(reopened.project().assets.len(), assets);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn undo_and_redo_are_persisted_to_the_container() {
        let (path, clip_id) = fixture();
        let total = |s: &ProjectSession| -> usize {
            s.project()
                .sequence()
                .map(|seq| seq.tracks.iter().map(|track| track.clips.len()).sum())
                .unwrap_or_default()
        };

        // Undo is saved immediately.
        let mut s = ProjectSession::open(&path).expect("open");
        s.split_clips(vec![clip_id], Time::secs(2)).expect("split");
        assert_eq!(total(&s), 3);
        s.undo().expect("undo");
        assert_eq!(total(&s), 2);
        drop(s);
        let s = ProjectSession::open(&path).expect("reopen after undo");
        assert_eq!(total(&s), 2, "undo must be persisted");
        drop(s);

        // Redo is saved immediately too.
        let mut s = ProjectSession::open(&path).expect("reopen before redo");
        let audio_clip = s
            .project()
            .sequence()
            .and_then(|seq| {
                seq.tracks
                    .iter()
                    .find(|track| track.kind == CoreTrackKind::Audio)
            })
            .and_then(|track| track.clips.iter().next())
            .map(|clip| clip.id.clone())
            .expect("audio clip");
        s.split_clips(vec![audio_clip], Time::secs(2))
            .expect("split again");
        s.undo().expect("undo again");
        s.redo().expect("redo");
        assert_eq!(total(&s), 3);
        drop(s);
        let reopened = ProjectSession::open(&path).expect("reopen after redo");
        assert_eq!(total(&reopened), 3, "redo must be persisted");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn trim_dry_run_rejects_source_and_fade_violations() {
        let (path, clip_id) = fixture();
        let mut s = ProjectSession::open(&path).expect("open");
        assert!(
            s.check_trim(
                clip_id.clone(),
                arc_core::Edge::Out,
                Time::new(5, 1).unwrap()
            )
            .is_err()
        );
        assert_eq!(
            s.project()
                .sequence()
                .and_then(|seq| seq
                    .tracks
                    .iter()
                    .flat_map(|t| t.clips.iter())
                    .find(|c| c.id == clip_id))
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
        assert!(
            s.check_trim(
                clip_id.clone(),
                arc_core::Edge::Out,
                Time::new(2, 1).unwrap()
            )
            .is_err()
        );
        let _ = std::fs::remove_file(path);
    }

    /// A canvas drag commits one transform on release: one revision, one undo entry, and the new
    /// value survives a reopen. Undo restores the stored transform exactly.
    #[test]
    fn a_transform_commit_is_one_undo_entry_and_persists() {
        let (path, clip_id) = fixture();
        let mut s = ProjectSession::open(&path).expect("open");
        let revision = s.engine.revision();
        let mut t = arc_core::model::Transform::default();
        t.position.x = 0.25;
        t.scale.x = 1.5;
        t.rotation_deg = 10.0;
        s.apply_transform(clip_id.clone(), t).expect("transform");
        assert_eq!(
            s.engine.revision(),
            revision + 1,
            "one gesture is one revision"
        );
        let stored = s
            .project()
            .sequence()
            .and_then(|seq| {
                seq.tracks
                    .iter()
                    .flat_map(|tr| tr.clips.iter())
                    .find(|c| c.id == clip_id)
            })
            .map(|c| c.transform)
            .expect("clip");
        assert_eq!(stored, t);
        drop(s);

        let reopened = ProjectSession::open(&path).expect("reopen");
        let after_reopen = reopened
            .project()
            .sequence()
            .and_then(|seq| {
                seq.tracks
                    .iter()
                    .flat_map(|tr| tr.clips.iter())
                    .find(|c| c.id == clip_id)
            })
            .map(|c| c.transform)
            .expect("clip");
        assert_eq!(after_reopen, t, "the transform was saved");
        // The session holds the project lock, so a second open must wait for this one to close.
        drop(reopened);
        // Undo inside the same session restores the stored transform.
        let mut live = ProjectSession::open(&path).expect("reopen in-session");
        let mut u = arc_core::model::Transform::default();
        u.position.x = 0.4;
        live.apply_transform(clip_id.clone(), u)
            .expect("second transform");
        live.undo().expect("undo in session");
        let undone = live
            .project()
            .sequence()
            .and_then(|seq| {
                seq.tracks
                    .iter()
                    .flat_map(|tr| tr.clips.iter())
                    .find(|c| c.id == clip_id)
            })
            .map(|c| c.transform)
            .expect("clip");
        assert_eq!(undone, t, "undo restores the previous transform");
        // NOTE: undo history is in-memory; reopening a project keeps the saved state but starts a
        // fresh history. This test no longer asserts undo across a reopen.
        let _ = std::fs::remove_file(path);
    }

    /// docs/08 §4.3: a failed journal append must **not** acknowledge the batch. Before the fix
    /// `commit` confirmed the revision first, so the GUI acknowledged an edit whose record never
    /// reached the disk and a later successful append silently confirmed it too. The failure now
    /// rolls back the speculative revision and seals the session read-only.
    #[test]
    fn a_failed_journal_append_rolls_back_and_seals_the_session() {
        let (path, clip_id) = fixture();
        let journal = arc_core::store::ProjectPaths::new(&path)
            .sidecar
            .join("journal-0.bin");
        // Arm before the open: the injector is bound to the journal file the store opens. The
        // guard disarms on drop, so a failing assertion cannot leak the fault into another test.
        let _fault = arc_core::journal::FaultGuard::arm(&journal);
        let mut s = ProjectSession::open(&path).expect("open");
        let before = s.engine.revision();
        let project_before = s.project().canonical_hash();

        let error = s
            .apply_transform(clip_id.clone(), {
                let mut t = arc_core::model::Transform::default();
                t.position.x = 0.3;
                t
            })
            .expect_err("a failing journal must refuse the edit");

        assert!(
            matches!(error, SessionError::Journal(_)),
            "a journal failure is not a checkpoint failure: {error:?}"
        );
        assert_eq!(
            s.engine.revision(),
            before,
            "the unjournaled revision was rolled back, not acknowledged"
        );
        assert_eq!(
            s.project().canonical_hash(),
            project_before,
            "the rolled-back edit is not in the live document"
        );
        assert_eq!(
            s.engine.confirmed_revision(),
            before,
            "nothing past the last journaled revision is acknowledged"
        );
        assert!(s.is_sealed(), "the session became read-only");
        let again = s
            .apply_audio(clip_id.clone(), ClipAudio::default())
            .expect_err("a sealed session refuses every further edit");
        assert!(
            matches!(again, SessionError::Journal(_)) && again.to_string().contains("read-only"),
            "{again:?}"
        );
        let recovered = s.recover_copy().expect("recovery copy");
        assert!(recovered.exists(), "the recovery container was written");
        assert!(
            s.path() == Some(recovered.as_path()),
            "the session switched to the repaired project"
        );
        assert!(!s.is_sealed(), "editing is available again");
        let repaired = s
            .apply_transform(clip_id.clone(), {
                let mut t = arc_core::model::Transform::default();
                t.position.x = 0.77;
                t
            })
            .expect("the repaired session accepts edits");
        assert_eq!(s.engine.confirmed_revision(), repaired.result.revision);
        // Close the repaired session before reopening: the session lock is held for the session's
        // whole lifetime, including after Save As.
        s.close();
        let reopened = ProjectSession::open(&recovered).expect("reopen repaired project");
        let saved = reopened
            .project()
            .sequence()
            .and_then(|seq| {
                seq.tracks
                    .iter()
                    .flat_map(|tr| tr.clips.iter())
                    .find(|c| c.id == clip_id)
            })
            .map(|c| c.transform.position.x)
            .expect("clip");
        assert_eq!(saved, 0.77, "the recovered edit lives on disk");
        drop(reopened);
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(recovered);
    }

    /// A checkpoint (container) failure must not look like a failed edit: the record is already in
    /// the journal, so the edit survives a crash and the failure is reported as a warning with a
    /// retry. Before the fix a failed save returned `Err`, which the callers treated as "the edit
    /// was refused" even though it had been applied and journaled.
    #[test]
    fn a_failed_checkpoint_keeps_the_journaled_edit_and_reports_it() {
        let (path, clip_id) = fixture();
        let mut s = ProjectSession::open(&path).expect("open");
        let revision = s.engine.revision();
        let moved = path.with_extension("held");
        std::fs::rename(&path, &moved).expect("move container aside");
        std::fs::create_dir(&path).expect("block the container path with a directory");

        let mut t = arc_core::model::Transform::default();
        t.position.x = 0.31;
        s.apply_transform(clip_id.clone(), t)
            .expect("the edit is accepted: it is journaled");
        assert_eq!(s.engine.revision(), revision + 1);
        assert!(s.dirty(), "a failed checkpoint keeps the session dirty");
        assert!(
            s.checkpoint_error().is_some_and(|e| e.contains("save")),
            "{:?}",
            s.checkpoint_error()
        );
        assert!(
            !s.is_sealed(),
            "a checkpoint failure does not seal the session"
        );

        // The record is in the journal: a crash before the retry still recovers the edit.
        let sidecar = arc_core::store::ProjectPaths::new(&path).sidecar;
        let journal =
            std::fs::read(sidecar.join(format!("journal-{revision}.bin"))).expect("journal bytes");
        assert!(!journal.is_empty(), "the acknowledged edit is on disk");
        drop(s);

        std::fs::remove_dir(&path).expect("unblock the container path");
        std::fs::rename(&moved, &path).expect("restore the container");
        let recovered = ProjectSession::open(&path).expect("reopen");
        let stored = recovered
            .project()
            .sequence()
            .and_then(|seq| {
                seq.tracks
                    .iter()
                    .flat_map(|tr| tr.clips.iter())
                    .find(|c| c.id == clip_id)
            })
            .map(|c| c.transform)
            .expect("clip");
        assert_eq!(stored.position.x, 0.31, "the journaled edit survived");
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

    /// The GUI session holds the documented `session.lock`: a second open of the same project is
    /// refused while the first is alive, and allowed again once it is closed.
    #[test]
    fn a_second_open_is_refused_while_the_project_is_locked() {
        let (path, _) = fixture();
        let first = ProjectSession::open(&path).expect("first open");
        let error = ProjectSession::open(&path).expect_err("second open must be refused");
        assert!(error.contains("another process"), "{error}");
        drop(first);
        // Once the holder is gone the lock is free again.
        let reopened = ProjectSession::open(&path).expect("reopen after release");
        drop(reopened);
        let _ = std::fs::remove_file(path);
    }

    /// A clean close that saved every revision removes the sidecar (docs/08 §4.5).
    #[test]
    fn clean_close_keeps_only_the_lock_file() {
        let (path, clip_id) = fixture();
        let sidecar = arc_core::store::ProjectPaths::new(&path).sidecar;
        let mut s = ProjectSession::open(&path).expect("open");
        s.apply_transform(clip_id.clone(), {
            let mut t = arc_core::model::Transform::default();
            t.position.x = 0.2;
            t
        })
        .expect("edit"); // commits and saves
        s.close();
        let names: Vec<String> = std::fs::read_dir(&sidecar)
            .expect("sidecar")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["session.lock".to_string()]);
        let _ = std::fs::remove_file(path);
    }

    /// Crash recovery for the GUI: a sidecar whose snapshot is newer than the container (the
    /// container was not written before the process died) is replayed on reopen, so an edit made
    /// after the last container write is not lost. The old GUI path loaded only the container and
    /// silently discarded everything newer.
    #[test]
    fn reopening_prefers_the_newer_sidecar_snapshot_over_the_container() {
        let (path, clip_id) = fixture();
        let base_bytes = std::fs::read(&path).expect("base container");
        let mut s = ProjectSession::open(&path).expect("open");
        let mut t = arc_core::model::Transform::default();
        t.position.x = 0.42;
        s.apply_transform(clip_id.clone(), t).expect("edit");
        let revision_after = s.engine.revision();
        drop(s); // no close: leave the sidecar, as a crash would

        // Roll the container back to the pre-edit state, as if it had not been rewritten.
        std::fs::write(&path, &base_bytes).expect("restore old container");

        let recovered = ProjectSession::open(&path).expect("recover");
        assert_eq!(
            recovered.engine.revision(),
            revision_after,
            "the newer sidecar snapshot must win over the stale container"
        );
        assert!(recovered.recovery().recovered, "recovery was reported");
        let stored = recovered
            .project()
            .sequence()
            .and_then(|seq| {
                seq.tracks
                    .iter()
                    .flat_map(|tr| tr.clips.iter())
                    .find(|c| c.id == clip_id)
            })
            .map(|c| c.transform)
            .expect("clip");
        assert_eq!(stored.position.x, 0.42, "the edit survived the crash");
        let _ = std::fs::remove_file(path);
    }
}
