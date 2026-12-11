//! Preview request scheduler (docs/specs/phase-c-plan.md C2).
//!
//! The viewer posts playhead positions from the UI thread; one worker thread owns the
//! [`PreviewEngine`] and composes frames. The scheduler is **latest-wins**: only the newest pending
//! request is kept (O(1) slots, so a fast producer cannot grow a queue), a result whose generation
//! was superseded is dropped instead of delivered, and while the playhead keeps moving frames are
//! composed at half quality. When the playhead settles for [`PreviewPolicy::settle`], the last
//! position is re-rendered at full quality.
//!
//! The scrub window is measured with an injectable [`Clock`], so the quality policy is testable
//! without sleeping. The settle debounce uses real time, like any UI debounce; tests use a short
//! settle and bounded waits.

use crate::preview::{PreviewEngine, PreviewError, PreviewFrame, PreviewQuality};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// A live transform for one clip, applied during composition but never written to the document.
pub type TransformOverride = (arc_core::ids::ClipId, arc_core::model::Transform);

/// Source of composed frames. Implemented by [`PreviewEngine`]; tests provide a stub.
pub trait PreviewSource: Send + 'static {
    fn frame(&mut self, frame: i64, quality: PreviewQuality) -> Result<PreviewFrame, PreviewError>;
    /// Replace the document snapshot the source composes from. The default is a no-op so stub
    /// sources ignore document updates.
    fn set_project(&mut self, _project: arc_core::model::Project) {}
    /// Set or clear the editing gesture's live transform.
    fn set_transform_override(&mut self, _over: Option<TransformOverride>) {}
}

impl PreviewSource for PreviewEngine {
    fn frame(&mut self, frame: i64, quality: PreviewQuality) -> Result<PreviewFrame, PreviewError> {
        self.set_quality(quality);
        PreviewEngine::frame(self, frame)
    }

    fn set_project(&mut self, project: arc_core::model::Project) {
        PreviewEngine::set_project(self, project);
    }

    fn set_transform_override(&mut self, over: Option<TransformOverride>) {
        PreviewEngine::set_transform_override(self, over);
    }
}

/// Time source for the scrub-window decision (tests inject a manual clock).
pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
}

/// Wall clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// Scheduling policy (docs/03 §3: half resolution while scrubbing, full quality when settled).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewPolicy {
    /// Two requests closer together than this are treated as scrubbing.
    pub scrub_window: Duration,
    /// Quiescence after the last frame before the full-quality upgrade.
    pub settle: Duration,
}

impl Default for PreviewPolicy {
    fn default() -> Self {
        PreviewPolicy {
            scrub_window: Duration::from_millis(250),
            settle: Duration::from_millis(150),
        }
    }
}

/// One delivered frame (or the error that stopped it).
#[derive(Debug, Clone)]
pub struct PreviewResult {
    pub frame: i64,
    pub quality: PreviewQuality,
    pub generation: u64,
    /// True for the settle-time full-quality re-render of the last delivered frame.
    pub upgraded: bool,
    pub result: Result<PreviewFrame, PreviewError>,
}

#[derive(Debug, Clone, Copy)]
struct Request {
    frame: i64,
    quality: PreviewQuality,
    generation: u64,
    upgraded: bool,
}

struct SharedState {
    pending: Option<Request>,
    result: Option<PreviewResult>,
    generation: u64,
    shutdown: bool,
    /// Highest generation whose result the viewer has taken. Latest-wins means delivering
    /// generation `G` retires every request posted at or before `G`, including ones the worker
    /// superseded and never composed. Busy is `generation > delivered_generation`; this cannot
    /// leak the way a per-request counter does when requests are coalesced.
    delivered_generation: u64,
    /// A document snapshot waiting to be installed in the worker's source. Latest wins.
    pending_project: Option<arc_core::model::Project>,
    /// The live edit gesture's transform override, applied to the next composition.
    transform_override: Option<TransformOverride>,
    /// A settle-time full-quality upgrade is scheduled but not yet composed. It posts no new
    /// generation, so [`PreviewScheduler::is_busy`] must account for it or the viewer would stop
    /// polling between a half-quality scrub frame and its upgrade.
    settle_pending: bool,
}

struct Shared {
    state: Mutex<SharedState>,
    cv: Condvar,
    worker_done: AtomicBool,
}

impl Shared {
    fn finish(&self) {
        self.worker_done.store(true, Ordering::SeqCst);
        self.cv.notify_all();
    }
}

/// Latest-wins preview scheduler: one worker thread, bounded O(1) pending/result slots.
pub struct PreviewScheduler {
    shared: Arc<Shared>,
    policy: PreviewPolicy,
    clock: Arc<dyn Clock>,
    last_request_at: Option<Instant>,
    worker: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for PreviewScheduler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewScheduler")
            .field("policy", &self.policy)
            .field("worker_done", &self.worker_done())
            .finish()
    }
}

impl PreviewScheduler {
    /// Scheduler over a real [`PreviewEngine`] with the system clock.
    pub fn new(engine: PreviewEngine, policy: PreviewPolicy) -> PreviewScheduler {
        PreviewScheduler::with_clock(engine, policy, Arc::new(SystemClock))
    }

    /// Scheduler over any [`PreviewSource`] and clock (tests, or a future GPU pipeline).
    pub fn with_clock<S: PreviewSource>(
        source: S,
        policy: PreviewPolicy,
        clock: Arc<dyn Clock>,
    ) -> PreviewScheduler {
        let shared = Arc::new(Shared {
            state: Mutex::new(SharedState {
                pending: None,
                result: None,
                generation: 0,
                shutdown: false,
                delivered_generation: 0,
                pending_project: None,
                transform_override: None,
                settle_pending: false,
            }),
            cv: Condvar::new(),
            worker_done: AtomicBool::new(false),
        });
        let worker_shared = shared.clone();
        let worker = std::thread::spawn(move || {
            worker(source, policy, worker_shared);
        });
        PreviewScheduler {
            shared,
            policy,
            clock,
            last_request_at: None,
            worker: Some(worker),
        }
    }

    pub fn policy(&self) -> PreviewPolicy {
        self.policy
    }

    /// Post a playhead position. Non-blocking; replaces any pending request (latest wins).
    /// Returns the generation of this request.
    pub fn request(&mut self, frame: i64) -> u64 {
        let now = self.clock.now();
        let scrubbing = self
            .last_request_at
            .is_some_and(|t| now.saturating_duration_since(t) < self.policy.scrub_window);
        self.last_request_at = Some(now);
        let quality = if scrubbing {
            PreviewQuality::Half
        } else {
            PreviewQuality::Full
        };
        self.post(frame, quality)
    }

    /// Post a request at full quality regardless of the scrub window (the viewer's "full preview"
    /// preference). The scrub clock is still updated so a following adaptive request is coherent.
    pub fn request_full(&mut self, frame: i64) -> u64 {
        self.last_request_at = Some(self.clock.now());
        self.post(frame, PreviewQuality::Full)
    }

    fn post(&mut self, frame: i64, quality: PreviewQuality) -> u64 {
        let mut st = self.shared.state.lock().expect("preview state");
        st.generation += 1;
        let generation = st.generation;
        st.pending = Some(Request {
            frame,
            quality,
            generation,
            upgraded: false,
        });
        self.shared.cv.notify_all();
        generation
    }

    /// True while a posted request has not been delivered. The viewer keeps a short repaint timer
    /// while this holds and stops it the moment it clears, so an idle paused player does not
    /// repaint. A superseded request is retired by the delivery of a later generation.
    pub fn is_busy(&self) -> bool {
        let st = self.shared.state.lock().expect("preview state");
        !st.shutdown && (st.generation > st.delivered_generation || st.settle_pending)
    }

    /// Drop the pending request and any in-flight result; the worker stays alive.
    pub fn cancel(&mut self) {
        let mut st = self.shared.state.lock().expect("preview state");
        st.pending = None;
        st.result = None;
        // A new generation supersedes the in-flight composition (whose result is therefore
        // dropped). It becomes the delivered generation too, so `is_busy` clears at once; the
        // next real request gets a higher generation and becomes busy again.
        st.generation += 1;
        st.delivered_generation = st.generation;
        st.settle_pending = false;
        self.last_request_at = None;
        self.shared.cv.notify_all();
    }

    /// Take the newest result, if the worker produced one.
    pub fn take_result(&self) -> Option<PreviewResult> {
        let mut st = self.shared.state.lock().expect("preview state");
        let result = st.result.take();
        if let Some(r) = &result {
            st.delivered_generation = st.delivered_generation.max(r.generation);
        }
        result
    }

    /// Install a new document snapshot in the worker. Latest wins; in-flight compositions of the
    /// old snapshot are invalidated by the generation bump.
    pub fn set_project(&mut self, project: arc_core::model::Project) {
        let mut st = self.shared.state.lock().expect("preview state");
        st.pending_project = Some(project);
        st.generation += 1;
        st.result = None;
        st.settle_pending = false;
        self.shared.cv.notify_all();
    }

    /// Set or clear the editing gesture's live transform. The override is applied to the next
    /// composition and is never part of the document or an export.
    pub fn set_transform_override(&mut self, over: Option<TransformOverride>) {
        let mut st = self.shared.state.lock().expect("preview state");
        st.transform_override = over;
        st.generation += 1;
        st.result = None;
        st.settle_pending = false;
        self.shared.cv.notify_all();
    }

    /// Wait up to `timeout` for a result; returns `None` on timeout or shutdown.
    pub fn next_result(&self, timeout: Duration) -> Option<PreviewResult> {
        let deadline = Instant::now() + timeout;
        let mut st = self.shared.state.lock().expect("preview state");
        loop {
            if let Some(result) = st.result.take() {
                st.delivered_generation = st.delivered_generation.max(result.generation);
                return Some(result);
            }
            if st.shutdown {
                return None;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let (guard, _) = self
                .shared
                .cv
                .wait_timeout(st, remaining)
                .expect("preview state");
            st = guard;
        }
    }

    /// True once the worker thread has exited.
    pub fn worker_done(&self) -> bool {
        self.shared.worker_done.load(Ordering::SeqCst)
    }

    /// Stop the worker and wait for it to exit (bounded by one in-flight frame).
    pub fn shutdown(&mut self) {
        {
            let mut st = self.shared.state.lock().expect("preview state");
            st.shutdown = true;
            st.pending = None;
            self.shared.cv.notify_all();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for PreviewScheduler {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker<S: PreviewSource>(mut source: S, policy: PreviewPolicy, shared: Arc<Shared>) {
    // The last delivered half-quality frame, candidate for the settle-time upgrade.
    let mut last_half: Option<(i64, u64)> = None;
    let mut settle_deadline: Option<Instant> = None;
    loop {
        let request = {
            let mut st = shared.state.lock().expect("preview state");
            loop {
                if st.shutdown {
                    shared.finish();
                    return;
                }
                if let Some(request) = st.pending.take() {
                    settle_deadline = None;
                    // A newer request supersedes any scheduled upgrade.
                    st.settle_pending = false;
                    break request;
                }
                let timeout = settle_deadline
                    .map(|d| d.saturating_duration_since(Instant::now()))
                    .unwrap_or(Duration::from_secs(3600));
                let (guard, timed) = shared.cv.wait_timeout(st, timeout).expect("preview state");
                st = guard;
                if !timed.timed_out() {
                    continue;
                }
                if st.shutdown {
                    shared.finish();
                    return;
                }
                if st.pending.is_some() {
                    continue;
                }
                if settle_deadline.is_some_and(|d| Instant::now() >= d) {
                    settle_deadline = None;
                    if let Some((frame, generation)) = last_half.take()
                        && generation == st.generation
                    {
                        st.settle_pending = false;
                        break Request {
                            frame,
                            quality: PreviewQuality::Full,
                            generation,
                            upgraded: true,
                        };
                    }
                }
            }
        };

        // Apply a document update and the live transform override *before* composing this frame.
        // They are pulled here (single writer, one worker) so the UI never blocks on the engine.
        {
            let mut st = shared.state.lock().expect("preview state");
            if let Some(project) = st.pending_project.take() {
                source.set_project(project);
            }
            let over = st.transform_override.clone();
            source.set_transform_override(over);
        }
        let composed = source.frame(request.frame, request.quality);
        let mut st = shared.state.lock().expect("preview state");
        // A newer request (or a cancel) bumps the generation; the slow result is dropped.
        if st.shutdown || request.generation != st.generation {
            // The dropped work is retired: let `is_busy` reflect only requests that can still be
            // delivered. A newer pending request keeps it busy via `generation > delivered`.
            if request.generation > st.delivered_generation {
                st.delivered_generation = request.generation;
                st.settle_pending = false;
            }
            continue;
        }
        match request.quality {
            PreviewQuality::Half => {
                last_half = Some((request.frame, request.generation));
                settle_deadline = Some(Instant::now() + policy.settle);
                st.settle_pending = true;
            }
            PreviewQuality::Full => {
                last_half = None;
                settle_deadline = None;
                st.settle_pending = false;
            }
        }
        st.result = Some(PreviewResult {
            frame: request.frame,
            quality: request.quality,
            generation: request.generation,
            upgraded: request.upgraded,
            result: composed,
        });
        // Delivering this generation retires it and every earlier request, superseded or not.
        st.delivered_generation = st.delivered_generation.max(request.generation);
        shared.cv.notify_all();
    }
}
