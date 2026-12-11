//! Host loop on `egui-winit` + `egui-wgpu` (docs/13 §2.1, ADR-0007 amendment).
//!
//! One loop for both modes: a top-level window, or a child window of a host-supplied `HWND`.
//! If embedding fails or the parent disappears, the app pops out into a top-level window in the
//! same process, so the session survives (docs/13 §2.5).

use crate::embed::{self, AppMsg, HostMsg};
use crate::poc::Workload;
use crate::shell::Shell;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::window::{Window, WindowId};

#[derive(Debug)]
pub enum UserEvent {
    Host(HostMsg),
}

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Host window to embed into (`--embed-parent`).
    pub parent: Option<isize>,
    /// Embed channel over stdin/stdout (`--embed-channel stdio`).
    pub embed_stdio: bool,
    /// PoC: report stats and exit after this many seconds (`--poc-seconds`).
    pub poc_seconds: Option<f64>,
    /// Editor mode: open this project and show the viewer/transport (`--project`).
    pub project: Option<std::path::PathBuf>,
}

/// Longest `poc.hang` request honoured by a PoC session.
const POC_HANG_MAX_MS: u64 = 5_000;

/// PoC-only messages are accepted only in a `--poc-seconds` session (audit F-31).
fn poc_enabled(poc_seconds: Option<f64>) -> bool {
    poc_seconds.is_some()
}

struct Gfx {
    window: Arc<Window>,
    state: egui_winit::State,
    painter: egui_wgpu::winit::Painter,
    ctx: egui::Context,
}

/// What the loop should do once a frame has been presented.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NextFrame {
    /// Ask winit for a redraw immediately: something is animating or the player is running.
    Now,
    /// Sleep until this instant, then redraw (the player's bounded poll while a frame is in flight).
    At(Instant),
    /// Nothing to draw. Block until the next window or host event.
    Idle,
}

/// Translate egui's repaint request into a scheduling decision.
///
/// `repaint_delay` is [`Duration::ZERO`] for "now", a bounded delay while the player waits on a
/// worker, and [`Duration::MAX`] when no frame is needed at all. `Instant + Duration::MAX`
/// overflows, so the delay is added with [`Instant::checked_add`] and an unrepresentable deadline
/// degrades to [`NextFrame::Idle`] rather than panicking.
fn next_frame(always_redraw: bool, delay: Duration, now: Instant) -> NextFrame {
    if always_redraw || delay.is_zero() {
        NextFrame::Now
    } else {
        now.checked_add(delay).map_or(NextFrame::Idle, NextFrame::At)
    }
}

pub struct App {
    opts: Options,
    gfx: Option<Gfx>,
    workload: Workload,
    /// Four-panel editor shell (media / preview / inspector / timeline).
    shell: Shell,
    /// Why `--project` could not be opened. Shown once in a modal so a refused (locked), missing or
    /// corrupt project is never mistaken for a successfully opened demo.
    open_error: Option<String>,
    /// Parent currently in use; cleared by pop-out.
    parent: Option<isize>,
    started: Instant,
    popped_out: Option<String>,
    exit_requested: bool,
    /// When egui asked for the next frame (`request_repaint_after`). The loop sleeps until then
    /// instead of redrawing continuously: the preview player must not burn a frame when it is
    /// paused with nothing in flight.
    next_repaint: Option<Instant>,
    /// PoC sessions animate a workload; they keep the old continuous-redraw behaviour.
    always_redraw: bool,
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App")
            .field("parent", &self.parent)
            .field("popped_out", &self.popped_out)
            .finish()
    }
}

impl App {
    pub fn new(opts: Options) -> App {
        // A `--project` that cannot be opened must never look like a successful open of the demo:
        // the demo timeline is what the shell falls back to, and the reason is shown in a modal and
        // on stderr. Failing silently here used to drop a locked or corrupt project on the floor.
        let opened = opts
            .project
            .as_deref()
            .map(|path| Shell::open_project(path));
        let (shell, open_error) = match opened {
            None => (Shell::default(), None),
            Some(Ok(shell)) => (shell, None),
            Some(Err(error)) => {
                eprintln!("arcline: {error}");
                (Shell::default(), Some(error))
            }
        };
        // Read the PoC flags before `opts` is moved into the struct.
        let always_redraw = opts.poc_seconds.is_some() || opts.parent.is_some() || opts.embed_stdio;
        App {
            parent: opts.parent,
            opts,
            gfx: None,
            workload: Workload::new(),
            shell,
            open_error,
            started: Instant::now(),
            popped_out: None,
            exit_requested: false,
            next_repaint: None,
            always_redraw,
        }
    }

    fn create_window(&mut self, el: &ActiveEventLoop) -> Result<(), String> {
        let title = match (&self.opts.project, &self.open_error) {
            (Some(p), None) => p
                .file_stem()
                .map(|s| format!("Arcline — {}", s.to_string_lossy()))
                .unwrap_or_else(|| "Arcline".to_string()),
            (Some(p), Some(_)) => format!(
                "Arcline — could not open {}",
                p.file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default()
            ),
            (None, _) => "Arcline".to_string(),
        };
        let mut attrs = Window::default_attributes()
            .with_title(title)
            .with_inner_size(PhysicalSize::new(1280u32, 720u32));
        if let Some(hwnd) = self.parent {
            let handle =
                embed::parent_handle(hwnd).ok_or("embedding is not supported on this platform")?;
            if !embed::is_window(hwnd) {
                return Err(format!("parent window {hwnd:#x} does not exist"));
            }
            attrs = attrs
                .with_decorations(false)
                .with_position(PhysicalPosition::new(0, 0));
            // SAFETY: the handle was checked with IsWindow above; winit only uses it as the
            // parent for CreateWindowEx. If the parent later dies, the watchdog pops out.
            #[allow(unsafe_code)]
            {
                attrs = unsafe { attrs.with_parent_window(Some(handle)) };
            }
        }
        let window = Arc::new(el.create_window(attrs).map_err(|e| e.to_string())?);
        let ctx = egui::Context::default();
        install_cjk_font(&ctx);
        let mut painter = pollster::block_on(egui_wgpu::winit::Painter::new(
            ctx.clone(),
            egui_wgpu::WgpuConfiguration::default(),
            false,
            egui_wgpu::RendererOptions::default(),
        ));
        pollster::block_on(painter.set_window(egui::ViewportId::ROOT, Some(window.clone())))
            .map_err(|e| e.to_string())?;
        let state = egui_winit::State::new(
            ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            painter.max_texture_side(),
        );
        self.workload = Workload::new();
        let hwnd = embed::hwnd_of(&window);
        self.gfx = Some(Gfx {
            window,
            state,
            painter,
            ctx,
        });
        if self.opts.embed_stdio {
            embed::send(&AppMsg::Ready {
                hwnd,
                pid: std::process::id(),
            });
        }
        Ok(())
    }

    /// Leave the host and continue in a top-level window (docs/13 §2.5).
    fn pop_out(&mut self, el: &ActiveEventLoop, reason: &str) {
        if self.parent.is_none() {
            return;
        }
        eprintln!("arcline: leaving embedded mode: {reason}");
        self.parent = None;
        self.popped_out = Some(reason.to_string());
        if let Some(mut g) = self.gfx.take() {
            g.painter.destroy();
        }
        if let Err(e) = self.create_window(el) {
            eprintln!("arcline: could not open a top-level window: {e}");
            el.exit();
        }
    }

    fn render(&mut self) {
        let embedded = self.parent.is_some();
        let Some(g) = self.gfx.as_mut() else { return };
        let input = g.state.take_egui_input(&g.window);
        let size = g.window.inner_size();
        let live = format!(
            "{} · {}×{} · {:.0} s",
            if embedded {
                "embedded"
            } else if self.popped_out.is_some() {
                "popped out"
            } else {
                "top-level"
            },
            size.width,
            size.height,
            self.started.elapsed().as_secs_f32()
        );
        let mut out = if self.always_redraw {
            let workload = &mut self.workload;
            g.ctx.run_ui(input, |ui| {
                workload.ui(ui, "Arcline - embedding PoC", &live)
            })
        } else {
            let shell = &mut self.shell;
            g.ctx.run_ui(input, |ui| {
                shell.ui(ui);
                if let Some(error) = self.open_error.as_deref() {
                    let dismiss = Shell::open_failure_modal(ui.ctx(), error);
                    if dismiss {
                        self.open_error = None;
                    }
                }
            })
        };
        g.state
            .handle_platform_output(&g.window, out.platform_output);
        let clipped = g.ctx.tessellate(out.shapes, out.pixels_per_point);
        g.painter.paint_and_update_textures(
            egui::ViewportId::ROOT,
            out.pixels_per_point,
            [0.08, 0.08, 0.09, 1.0],
            &clipped,
            &mut out.textures_delta,
            Vec::new(),
            &g.window,
        );
        self.workload.tick();
        // Honour egui's repaint request instead of redrawing unconditionally. Redrawing every frame
        // keeps a redraw permanently queued, so `ControlFlow::Wait` in `about_to_wait` never takes
        // effect and an idle window burns a whole core (and its fan).
        let delay = out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(Duration::MAX, |v| v.repaint_delay);
        match next_frame(self.always_redraw, delay, Instant::now()) {
            NextFrame::Now => {
                g.window.request_redraw();
                self.next_repaint = None;
            }
            NextFrame::At(at) => self.next_repaint = Some(at),
            NextFrame::Idle => self.next_repaint = None,
        }
    }

    fn stats(&self) -> crate::poc::FrameStats {
        let size = self
            .gfx
            .as_ref()
            .map(|g| g.window.inner_size())
            .unwrap_or_default();
        self.workload
            .stats(self.parent.is_some(), (size.width, size.height))
    }

    fn on_host(&mut self, el: &ActiveEventLoop, m: HostMsg) {
        match m {
            HostMsg::Attach { bounds, .. } | HostMsg::Resize { bounds, .. } => {
                if let Some(g) = &self.gfx {
                    let [x, y, w, h] = bounds;
                    g.window.set_outer_position(PhysicalPosition::new(x, y));
                    let _ = g
                        .window
                        .request_inner_size(PhysicalSize::new(w.max(1) as u32, h.max(1) as u32));
                }
            }
            HostMsg::Visibility { visible } => {
                if let Some(g) = &self.gfx {
                    g.window.set_visible(visible);
                }
            }
            HostMsg::Focus { grant } => {
                if grant {
                    if let Some(g) = &self.gfx {
                        g.window.focus_window();
                    }
                }
            }
            HostMsg::Ping { seq } => embed::send(&AppMsg::Pong { seq }),
            HostMsg::Detach { reason } => {
                if self.opts.embed_stdio
                    && reason == "channel closed"
                    && self.opts.poc_seconds.is_some()
                {
                    self.exit_requested = true;
                    el.exit();
                } else {
                    self.pop_out(el, &reason);
                }
            }
            // PoC messages are hung-watchdog test seams: a product binary must not let the host
            // block its UI thread on request, so they only work with --poc-seconds (audit F-31).
            HostMsg::PocHang { ms } => {
                if poc_enabled(self.opts.poc_seconds) {
                    std::thread::sleep(Duration::from_millis(ms.min(POC_HANG_MAX_MS)));
                } else {
                    eprintln!("arcline: ignoring poc.hang (not a PoC session; use --poc-seconds)");
                }
            }
            HostMsg::PocStats => {
                if poc_enabled(self.opts.poc_seconds) {
                    embed::send(&AppMsg::Stats(self.stats()));
                } else {
                    eprintln!("arcline: ignoring poc.stats (not a PoC session; use --poc-seconds)");
                }
            }
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gfx.is_some() {
            return;
        }
        el.set_control_flow(ControlFlow::Wait);
        if let Err(e) = self.create_window(el) {
            if self.parent.is_some() {
                // embedding failed: fall back to a top-level window (L3 behaviour)
                eprintln!("arcline: embedding failed ({e}); opening a top-level window");
                self.parent = None;
                self.popped_out = Some(e);
                if let Err(e2) = self.create_window(el) {
                    eprintln!("arcline: {e2}");
                    el.exit();
                }
            } else {
                eprintln!("arcline: {e}");
                el.exit();
            }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(g) = self.gfx.as_mut() else { return };
        let response = g.state.on_window_event(&g.window, &event);
        match event {
            WindowEvent::CloseRequested => {
                if let Err(error) = self.shell.save() {
                    eprintln!("arcline: save failed, close cancelled: {error}");
                    return;
                }
                self.exit_requested = true;
                el.exit();
            }
            WindowEvent::Resized(size) => {
                if let (Some(w), Some(h)) =
                    (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
                {
                    g.painter.on_window_resized(egui::ViewportId::ROOT, w, h);
                }
            }
            WindowEvent::RedrawRequested => self.render(),
            _ => {
                if response.repaint {
                    g.window.request_redraw();
                }
            }
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Host(m) => self.on_host(el, m),
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        // Paused with nothing to show: sleep until an event or the player's next bounded poll.
        match self.next_repaint {
            Some(at) if at <= Instant::now() => {
                self.next_repaint = None;
                if let Some(g) = &self.gfx {
                    g.window.request_redraw();
                }
                el.set_control_flow(ControlFlow::Wait);
            }
            Some(at) => el.set_control_flow(ControlFlow::WaitUntil(at)),
            None => el.set_control_flow(ControlFlow::Wait),
        }
        if let Some(p) = self.parent {
            if !embed::is_window(p) {
                self.pop_out(el, "parent window disappeared");
            }
        }
        if let Some(secs) = self.opts.poc_seconds {
            if self.started.elapsed().as_secs_f64() >= secs && !self.exit_requested {
                if self.opts.embed_stdio {
                    embed::send(&AppMsg::Stats(self.stats()));
                } else {
                    println!(
                        "{}",
                        serde_json::to_string(&self.stats()).unwrap_or_default()
                    );
                }
                self.exit_requested = true;
                el.exit();
            }
        }
    }

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        // Release the project session lock and drop the sidecar if everything was saved, so a clean
        // close does not leave a stale autosave for the next open to replay.
        self.shell.close_project();
        if let Some(mut g) = self.gfx.take() {
            g.painter.destroy();
        }
    }
}

/// Add a CJK fallback to egui's bundled Latin fonts.
///
/// The sample project's title and subtitle clips are Chinese, and egui's default font set has no
/// CJK glyphs. The bundled subset only carries the sample's characters (plus common punctuation),
/// so Latin text still comes from egui's own fonts and Chinese falls back to Noto Sans SC.
fn install_cjk_font(ctx: &egui::Context) {
    const CJK_FONT: &[u8] = include_bytes!("../../../assets/fonts/NotoSansSC-Arcline.ttf");

    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "arcline-cjk".to_owned(),
        Arc::new(egui::FontData::from_static(CJK_FONT)),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .push("arcline-cjk".to_owned());
    }
    ctx.set_fonts(fonts);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// F-31: PoC embed messages must be gated on a PoC session.
    #[test]
    fn poc_messages_are_gated_on_a_poc_session() {
        assert!(!poc_enabled(None));
        assert!(poc_enabled(Some(2.0)));
        assert_eq!(POC_HANG_MAX_MS, 5_000);
    }

    /// An idle project window must not schedule a frame: this is the difference between a sleeping
    /// loop and one that pins a core at 100%.
    #[test]
    fn an_idle_window_schedules_no_frame() {
        let now = Instant::now();
        assert_eq!(next_frame(false, Duration::MAX, now), NextFrame::Idle);
    }

    /// A zero delay (playback, an active interaction) must redraw without sleeping.
    #[test]
    fn a_zero_delay_redraws_immediately() {
        let now = Instant::now();
        assert_eq!(next_frame(false, Duration::ZERO, now), NextFrame::Now);
    }

    /// The player's bounded poll becomes a sleep, not a spin.
    #[test]
    fn a_bounded_delay_becomes_a_deadline() {
        let now = Instant::now();
        let delay = Duration::from_millis(33);
        assert_eq!(next_frame(false, delay, now), NextFrame::At(now + delay));
    }

    /// PoC sessions animate a workload and keep the continuous-redraw behaviour.
    #[test]
    fn always_redraw_ignores_the_delay() {
        let now = Instant::now();
        assert_eq!(next_frame(true, Duration::MAX, now), NextFrame::Now);
    }
}
