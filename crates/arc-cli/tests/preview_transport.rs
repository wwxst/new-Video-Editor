//! C3 transport tests: play/pause/seek/step over the scheduler, the composited-frame cache and the
//! settle upgrade, all with a stub source (no GPU, no window).

use arc_cli::preview::{PreviewError, PreviewFrame, PreviewQuality};
use arc_cli::preview_scheduler::{
    Clock, PreviewPolicy, PreviewScheduler, PreviewSource, SystemClock,
};
use arc_cli::preview_transport::PreviewTransport;
use arc_core::time::Ratio;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct StubState {
    renders: Vec<(i64, PreviewQuality)>,
    /// Snapshots installed through the transport, by project name.
    projects: Vec<String>,
}

/// A test gate that can hold the worker inside `frame()` so a test observes the in-flight
/// (pending) state deterministically instead of racing an instant render. Open by default.
#[derive(Default)]
struct Gate {
    blocked: Mutex<bool>,
    cv: Condvar,
}

impl Gate {
    /// Make the next (and current) `frame()` call wait.
    fn block(&self) {
        *self.blocked.lock().expect("gate") = true;
    }
    /// Let a waiting `frame()` proceed.
    fn release(&self) {
        *self.blocked.lock().expect("gate") = false;
        self.cv.notify_all();
    }
    fn wait_open(&self) {
        let mut blocked = self.blocked.lock().expect("gate");
        while *blocked {
            blocked = self.cv.wait(blocked).expect("gate");
        }
    }
}

struct Stub {
    state: Arc<Mutex<StubState>>,
    /// Optional gate the worker waits on before recording a render.
    gate: Option<Arc<Gate>>,
}

impl PreviewSource for Stub {
    fn set_project(&mut self, project: arc_core::model::Project) {
        self.state
            .lock()
            .expect("stub")
            .projects
            .push(project.meta.name.clone());
    }

    fn frame(&mut self, frame: i64, quality: PreviewQuality) -> Result<PreviewFrame, PreviewError> {
        if let Some(gate) = &self.gate {
            gate.wait_open();
        }
        self.state
            .lock()
            .expect("stub")
            .renders
            .push((frame, quality));
        Ok(PreviewFrame {
            frame,
            width: 2,
            height: 2,
            rgba: vec![0; 2 * 2 * 4],
            warnings: Vec::new(),
            canvas: (2, 2),
            source_sizes: Vec::new(),
        })
    }
}

type Renders = Arc<Mutex<StubState>>;

fn transport(policy: PreviewPolicy) -> (PreviewTransport, Renders) {
    let renders: Renders = Arc::new(Mutex::new(StubState::default()));
    let stub = Stub {
        state: renders.clone(),
        gate: None,
    };
    let scheduler =
        PreviewScheduler::with_clock(stub, policy, Arc::new(SystemClock) as Arc<dyn Clock>);
    let rate = Ratio::new(30, 1).expect("rate");
    (PreviewTransport::new(scheduler, 100, rate), renders)
}

/// Like [`transport`], but the worker waits on the returned gate before each render so a test can
/// hold a frame in flight and observe the pending state without racing the worker.
fn gated_transport(policy: PreviewPolicy) -> (PreviewTransport, Renders, Arc<Gate>) {
    let renders: Renders = Arc::new(Mutex::new(StubState::default()));
    let gate = Arc::new(Gate::default());
    let stub = Stub {
        state: renders.clone(),
        gate: Some(gate.clone()),
    };
    let scheduler =
        PreviewScheduler::with_clock(stub, policy, Arc::new(SystemClock) as Arc<dyn Clock>);
    let rate = Ratio::new(30, 1).expect("rate");
    (PreviewTransport::new(scheduler, 100, rate), renders, gate)
}

fn renders(state: &Renders) -> Vec<(i64, PreviewQuality)> {
    state.lock().expect("stub").renders.clone()
}

/// Poll the transport until a new frame is displayed or the deadline passes.
fn settle(transport: &mut PreviewTransport) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if transport.poll() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

/// Pause the scheduler-induced ambiguity: every request is a full-quality jump (scrub window 0).
fn no_scrub() -> PreviewPolicy {
    PreviewPolicy {
        scrub_window: Duration::ZERO,
        settle: Duration::from_millis(60),
    }
}

#[test]
fn the_first_frame_is_requested_and_displayed() {
    let (mut t, st) = transport(no_scrub());
    assert_eq!(t.playhead(), 0);
    assert!(settle(&mut t), "frame 0 must arrive");
    let frame = t.frame().expect("displayed frame");
    assert_eq!(frame.frame, 0);
    assert_eq!(renders(&st), vec![(0, PreviewQuality::Full)]);
    assert!(t.serial() > 0);
}

#[test]
fn seeking_requests_the_target_and_displays_it() {
    let (mut t, st) = transport(no_scrub());
    assert!(settle(&mut t));
    t.seek(10);
    assert_eq!(t.playhead(), 10);
    assert!(settle(&mut t));
    assert_eq!(t.frame().expect("frame").frame, 10);
    assert!(renders(&st).iter().any(|(f, _)| *f == 10));
}

#[test]
fn playing_advances_by_elapsed_time() {
    let (mut t, st) = transport(no_scrub());
    assert!(settle(&mut t));
    t.play();
    // 30 fps: 100 ms is exactly three frames.
    assert!(t.advance(Duration::from_millis(100)));
    assert_eq!(t.playhead(), 3);
    assert!(settle(&mut t));
    assert_eq!(t.frame().expect("frame").frame, 3);
    assert!(renders(&st).iter().any(|(f, _)| *f == 3));
}

#[test]
fn pause_stops_the_playhead() {
    let (mut t, _st) = transport(no_scrub());
    assert!(settle(&mut t));
    t.play();
    t.pause();
    assert!(!t.advance(Duration::from_secs(1)));
    assert_eq!(t.playhead(), 0);
    assert!(!t.is_playing());
}

#[test]
fn seeking_clamps_to_the_sequence() {
    let (mut t, _st) = transport(no_scrub());
    assert_eq!(t.seek(-5), 0);
    assert_eq!(t.seek(10_000), 99);
}

#[test]
fn playing_from_the_last_frame_restarts_at_zero() {
    let (mut t, _st) = transport(no_scrub());
    t.seek(99);
    assert!(settle(&mut t));
    t.play();
    assert_eq!(t.playhead(), 0, "play from the end restarts");
    assert!(t.is_playing());
}

/// Re-visiting a frame that was composed at full quality is served from the cache: the viewer
/// updates instantly and the pipeline is not asked again.
#[test]
fn revisiting_a_cached_frame_does_not_recompose() {
    let (mut t, st) = transport(no_scrub());
    assert!(settle(&mut t)); // frame 0
    t.seek(2);
    assert!(settle(&mut t)); // frame 2, full quality -> cached
    t.seek(3);
    assert!(settle(&mut t)); // frame 3, full quality -> cached
    let before = renders(&st).len();
    t.seek(2);
    assert_eq!(t.frame().expect("cached frame").frame, 2, "instant display");
    assert_eq!(
        renders(&st).len(),
        before,
        "no new render for a cached frame"
    );
    assert_eq!(t.cache_hits(), 1);
    assert!(!t.poll(), "nothing new from the scheduler");
}

/// While the playhead keeps moving the scheduler composes half quality; once it settles the full
/// frame of the same position arrives and replaces it in the viewer.
#[test]
fn settle_upgrade_replaces_the_scrub_frame() {
    let (mut t, st) = transport(PreviewPolicy {
        scrub_window: Duration::from_millis(300),
        settle: Duration::from_millis(60),
    });
    assert!(settle(&mut t)); // frame 0 from idle -> full
    t.seek(1); // within the window -> scrub (half)
    assert!(settle(&mut t));
    assert_eq!(t.displayed_quality(), Some(PreviewQuality::Half));
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut upgraded = false;
    while Instant::now() < deadline {
        if t.poll()
            && let Some(frame) = t.frame()
            && frame.frame == 1
            && t.displayed_quality() == Some(PreviewQuality::Full)
        {
            upgraded = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(upgraded, "the settle upgrade must reach the viewer");
    assert!(
        renders(&st)
            .iter()
            .any(|(f, q)| *f == 1 && *q == PreviewQuality::Half),
        "the scrub frame was rendered at half quality"
    );
}

/// An edit invalidates the composited-frame cache: the next request re-composes the frame even
/// though its index is cached, so the viewer cannot keep showing a stale document.
#[test]
fn invalidate_forces_a_fresh_composition_of_the_current_frame() {
    let (mut t, st) = transport(no_scrub());
    assert!(settle(&mut t));
    let before = renders(&st).len();
    t.seek(5);
    assert!(settle(&mut t));
    let after_seek = renders(&st).len();
    // Going back to 5 hits the cache: it is displayed synchronously, with no new render.
    t.seek(6);
    assert!(settle(&mut t));
    t.seek(5);
    assert_eq!(
        t.frame().expect("frame").frame,
        5,
        "cache hit displays at once"
    );
    assert_eq!(
        renders(&st).len(),
        after_seek + 1,
        "frame 5 came from the cache"
    );

    t.invalidate();
    assert!(settle(&mut t));
    assert!(
        renders(&st).len() > before + 2,
        "invalidation must re-compose, renders: {:?}",
        renders(&st)
    );
    assert_eq!(t.frame().expect("frame").frame, 5);
}

/// A pending request is visible to the viewer, so a paused seek can keep repainting until its
/// frame lands instead of waiting for a timer.
///
/// The worker is held at the gate so the seek's frame is genuinely in flight when we assert
/// `is_pending()`: with the instant stub, the worker could otherwise deliver the frame before this
/// thread checked, which made the test fail intermittently on fast machines.
#[test]
fn a_pending_frame_is_reported_until_it_arrives() {
    let (mut t, _st, gate) = gated_transport(no_scrub());
    assert!(settle(&mut t), "frame 0 arrives");
    assert!(!t.is_pending(), "nothing in flight after the first frame");

    // Hold the worker, then request a frame and confirm it is reported pending while the worker
    // sits inside `frame()`.
    gate.block();
    t.seek(20);
    assert!(t.is_pending(), "the seek has not been delivered yet");
    assert!(!t.poll(), "the gated frame cannot have arrived");

    // Release the worker and wait for the frame to land.
    gate.release();
    assert!(settle(&mut t), "the seek frame arrives once released");
    assert_eq!(t.frame().expect("frame").frame, 20);
    assert!(!t.is_pending(), "nothing in flight after the frame lands");
}

/// The "full" preference bypasses the scrub window: no half-quality frame is ever requested.
#[test]
fn forcing_full_quality_never_requests_half_frames() {
    let state: Renders = Arc::new(Mutex::new(StubState::default()));
    let scheduler = PreviewScheduler::with_clock(
        Stub {
            state: state.clone(),
            gate: None,
        },
        // A long scrub window would make every quick request half quality.
        PreviewPolicy {
            scrub_window: Duration::from_secs(10),
            settle: Duration::from_millis(60),
        },
        Arc::new(SystemClock) as Arc<dyn Clock>,
    );
    let rate = Ratio::new(30, 1).expect("rate");
    let mut t = PreviewTransport::new(scheduler, 100, rate);
    t.set_adaptive_quality(false);
    for f in [1, 2, 3, 4] {
        t.seek(f);
        let _ = settle(&mut t);
    }
    assert!(
        renders(&state)
            .iter()
            .all(|(_, q)| *q == PreviewQuality::Full),
        "renders: {:?}",
        renders(&state)
    );
}

/// Playback is not scrubbing: its requests arrive one frame period apart, which is inside the
/// default scrub window, so the adaptive policy must not compose the whole playback at half
/// quality. A seek keeps the scrub behaviour (that is what the window is for).
#[test]
fn playback_composes_full_quality_but_scrubbing_stays_half() {
    let (mut t, st) = transport(PreviewPolicy::default());
    assert!(settle(&mut t), "frame 0 arrives");
    t.play();
    for _ in 0..4 {
        // One project frame at 30 fps; well inside the 250 ms scrub window.
        assert!(t.advance(Duration::from_millis(34)));
        let _ = settle(&mut t);
    }
    let played: Vec<(i64, PreviewQuality)> =
        renders(&st).into_iter().filter(|(f, _)| *f > 0).collect();
    assert!(!played.is_empty(), "playback requested frames");
    assert!(
        played.iter().all(|(_, q)| *q == PreviewQuality::Full),
        "playback must compose at full quality: {played:?}"
    );
    t.pause();
    // A seek right after the last playback frame is still inside the scrub window.
    t.seek(20);
    let _ = settle(&mut t);
    assert!(
        renders(&st)
            .iter()
            .any(|(f, q)| *f == 20 && *q == PreviewQuality::Half),
        "a seek inside the scrub window keeps the half-quality policy: {:?}",
        renders(&st)
    );
}

/// A new document snapshot reaches the composing worker and forces a fresh frame: this is the
/// path an edit takes, and skipping it would leave the preview composing the old document.
#[test]
fn set_project_pushes_the_snapshot_and_recomposes() {
    let (mut t, st) = transport(no_scrub());
    assert!(settle(&mut t));
    let mut project = arc_core::model::Project::new(
        "edited-project",
        arc_core::time::FrameRate::Fps30,
        arc_core::model::Resolution { w: 320, h: 180 },
    );
    project.meta.name = "edited-project".into();
    t.set_project(project);
    assert!(settle(&mut t));
    let names = st.lock().expect("stub").projects.clone();
    assert!(
        names.iter().any(|n| n == "edited-project"),
        "the worker received the new snapshot: {names:?}"
    );
}
