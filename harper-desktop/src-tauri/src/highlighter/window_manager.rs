use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::monitor::MonitorHandle;
#[cfg(target_os = "macos")]
use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
use winit::window::WindowId;

use super::AddToDictionary;
use super::DisableRule;
use super::Error;
use super::IgnoreLint;
use super::OpenSettings;
use super::RefreshConfig;
use super::render_state::{
    HitTarget, RenderState, rect_bounds, rewrite_strip::Strip, strip_place::StripPlace,
};
use super::window::Window;
use super::{CancelChecks, SendChecks};
use super::{MatchingAiLint, PlanFixAll};
use super::{StripClicked, StripContentAt};
use crate::os_broker::{LintText, OsBroker};
use crate::rect::ActionableLint;

const OS_POLL_INTERVAL: Duration = Duration::from_millis(16);
/// How often an editor is read while nothing happens. Only a change that the app makes by itself
/// is seen later because of this.
#[cfg(any(target_os = "macos", test))]
const IDLE_READ_INTERVAL: Duration = Duration::from_millis(100);
/// How long editors are still read at every poll after the user did something or a read found a
/// change: scrolling, animations and the local check go on for a moment.
#[cfg(any(target_os = "macos", test))]
const ACTIVE_TIME: Duration = Duration::from_secs(1);
const CONFIG_POLL_INTERVAL: Duration = Duration::from_secs(1);
const STRIP_KEPT_AFTER_FAILURE: Duration = Duration::from_millis(150);
const OVERLAY_RESUME_CHECK_INTERVAL: Duration = Duration::from_millis(500);

// Keep the event loop responsive while the pointer rests on a popup (harperSwift
// 24ac5b1d). Only defer AX text reads. A periodic refresh catches background edits.
#[cfg(any(target_os = "macos", test))]
fn defer_popup_read(hit: HitTarget, since_key: f64, since_read: Duration) -> bool {
    hit == HitTarget::Popup && since_key >= 0.5 && since_read < Duration::from_millis(500)
}

#[cfg(any(target_os = "macos", test))]
fn defer_idle_read(since_input: f64, since_change: Duration, since_read: Duration) -> bool {
    since_input >= ACTIVE_TIME.as_secs_f64()
        && since_change >= ACTIVE_TIME
        && since_read < IDLE_READ_INTERVAL
}

#[cfg(target_os = "macos")]
const KEY_DOWN: u32 = core_graphics::event::CGEventType::KeyDown as u32;
/// `kCGAnyInputEventType`: keys, pointer moves, clicks, scrolling and gestures.
#[cfg(target_os = "macos")]
const ANY_INPUT: u32 = u32::MAX;

#[cfg(target_os = "macos")]
fn seconds_since(event: u32) -> f64 {
    use core_graphics::event_source::CGEventSourceStateID;
    unsafe extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state: CGEventSourceStateID, event: u32) -> f64;
    }
    unsafe {
        CGEventSourceSecondsSinceLastEventType(CGEventSourceStateID::CombinedSessionState, event)
    }
}

enum Wake {
    #[cfg(target_os = "macos")]
    Settings,
    #[cfg(target_os = "macos")]
    InputSource,
}

/// Owns the winit event loop and the overlay windows created for each monitor.
///
/// `WindowManager` is intentionally separate from `Highlighter` because winit event-loop ownership
/// is a process-level concern. It also keeps monitor enumeration, native window lifecycle, and event
/// dispatch out of the public highlighter API.
pub struct WindowManager {
    event_loop: EventLoop<Wake>,
    rects: Vec<ActionableLint>,
    os_broker: Box<dyn OsBroker>,
    lint_text: LintText,
    plan_fix_all: PlanFixAll,
    matching_ai_lint: MatchingAiLint,
    send_checks: SendChecks,
    cancel_checks: CancelChecks,
    ignore_lint: IgnoreLint,
    add_to_dictionary: AddToDictionary,
    disable_rule: DisableRule,
    refresh_config: RefreshConfig,
    open_settings: OpenSettings,
    strip_content: StripContentAt,
    strip_clicked: StripClicked,
}

pub struct WindowManagerCallbacks {
    pub lint_text: LintText,
    /// Plans "Fix all" for the text of the open popup.
    pub plan_fix_all: PlanFixAll,
    /// Finds the AI lint that makes the same change as a local lint of the text.
    pub matching_ai_lint: MatchingAiLint,
    /// Sends the background checks prepared by earlier reads.
    pub send_checks: SendChecks,
    /// Stops background checks because no editor can be linted now.
    pub cancel_checks: CancelChecks,
    pub ignore_lint: IgnoreLint,
    pub add_to_dictionary: AddToDictionary,
    pub disable_rule: DisableRule,
    pub refresh_config: RefreshConfig,
    pub open_settings: OpenSettings,
    /// What the strip shows for the text cursor of the latest read. `None` stops its request.
    pub strip_content: StripContentAt,
    /// Handles a click on the strip in an app.
    pub strip_clicked: StripClicked,
}

impl WindowManager {
    /// Creates the event loop before windows exist because winit requires window creation to happen
    /// from inside that loop's lifecycle callbacks.
    pub fn new(
        os_broker: Box<dyn OsBroker>,
        callbacks: WindowManagerCallbacks,
    ) -> Result<Self, Error> {
        let mut event_loop_builder = EventLoop::<Wake>::with_user_event();

        #[cfg(target_os = "macos")]
        event_loop_builder
            .with_activation_policy(ActivationPolicy::Accessory)
            .with_default_menu(false);

        Ok(Self {
            event_loop: event_loop_builder.build()?,
            rects: Vec::new(),
            os_broker,
            lint_text: callbacks.lint_text,
            plan_fix_all: callbacks.plan_fix_all,
            matching_ai_lint: callbacks.matching_ai_lint,
            send_checks: callbacks.send_checks,
            cancel_checks: callbacks.cancel_checks,
            ignore_lint: callbacks.ignore_lint,
            add_to_dictionary: callbacks.add_to_dictionary,
            disable_rule: callbacks.disable_rule,
            refresh_config: callbacks.refresh_config,
            open_settings: callbacks.open_settings,
            strip_content: callbacks.strip_content,
            strip_clicked: callbacks.strip_clicked,
        })
    }

    /// Seeds externally supplied lint rectangles before the event loop takes ownership of rendering.
    pub fn set_rects(&mut self, rects: Vec<ActionableLint>) {
        self.rects = rects;
    }

    /// Transfers ownership into winit's application handler because `run_app` owns the process-level
    /// event loop until the overlay exits.
    pub fn run_window_for_each_monitor(self) -> Result<(), Error> {
        #[cfg(target_os = "macos")]
        let _settings_observer = {
            let proxy = self.event_loop.create_proxy();
            crate::mac_broker::notifications::observe_settings(move || {
                let _ = proxy.send_event(Wake::Settings);
            })
        };
        #[cfg(target_os = "macos")]
        let _source_observer = {
            let proxy = self.event_loop.create_proxy();
            crate::mac_broker::notifications::observe_selected_source(move || {
                let _ = proxy.send_event(Wake::InputSource);
            })
        };
        let mut app = WindowManagerApp::new(
            self.rects,
            self.os_broker,
            WindowManagerCallbacks {
                lint_text: self.lint_text,
                plan_fix_all: self.plan_fix_all,
                matching_ai_lint: self.matching_ai_lint,
                send_checks: self.send_checks,
                cancel_checks: self.cancel_checks,
                ignore_lint: self.ignore_lint,
                add_to_dictionary: self.add_to_dictionary,
                disable_rule: self.disable_rule,
                refresh_config: self.refresh_config,
                open_settings: self.open_settings,
                strip_content: self.strip_content,
                strip_clicked: self.strip_clicked,
            },
        );

        // Polling and repaint deadlines wake the loop; unchanged overlays need no presentation.
        self.event_loop.set_control_flow(ControlFlow::Wait);
        let result = self.event_loop.run_app(&mut app);

        if let Some(error) = app.error {
            return Err(error);
        }

        result.map_err(Error::from)
    }
}

/// Pending egui repaint deadlines, independent of accessibility polling and native input redraws.
/// Each deadline is consumed once; a rendered frame replaces it with its new repaint request.
#[derive(Default)]
struct RepaintSchedule {
    deadlines: HashMap<WindowId, Instant>,
}

impl RepaintSchedule {
    /// Keeps the earliest request for a window. `Duration::MAX` means no repaint is requested.
    fn request(&mut self, window: WindowId, now: Instant, delay: Duration) {
        if delay == Duration::MAX {
            return;
        }
        if let Some(deadline) = now.checked_add(delay) {
            self.deadlines
                .entry(window)
                .and_modify(|pending| *pending = (*pending).min(deadline))
                .or_insert(deadline);
        }
    }

    fn cancel(&mut self, window: WindowId) {
        self.deadlines.remove(&window);
    }

    /// Consumes an expired deadline so requesting a redraw does not itself keep waking the loop.
    fn take_due(&mut self, window: WindowId, now: Instant) -> bool {
        if self
            .deadlines
            .get(&window)
            .is_some_and(|deadline| *deadline <= now)
        {
            self.cancel(window);
            true
        } else {
            false
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.deadlines.values().copied().min()
    }
}

/// Where a monitor is, its size, and its scale factor.
type MonitorFrame = (PhysicalPosition<i32>, PhysicalSize<u32>, f64);

/// Empty when the monitors cannot be listed: winit panics when one goes away at that moment.
fn monitors(event_loop: &ActiveEventLoop) -> Vec<(MonitorHandle, MonitorFrame)> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        event_loop
            .available_monitors()
            .map(|monitor| {
                let frame = (monitor.position(), monitor.size(), monitor.scale_factor());
                (monitor, frame)
            })
            .collect()
    }))
    .unwrap_or_default()
}

/// Whether the overlay windows no longer fit the monitors. While displays sleep, there can be none.
fn needs_new_windows(covered: &[MonitorFrame], current: &[MonitorFrame]) -> bool {
    !current.is_empty()
        && (covered.len() != current.len() || current.iter().any(|frame| !covered.contains(frame)))
}

struct WindowManagerApp {
    windows: Vec<Window>,
    /// The monitors that `windows` cover. Empty until all windows are there.
    monitors: Vec<MonitorFrame>,
    render_state: RenderState,
    os_broker: Box<dyn OsBroker>,
    lint_text: LintText,
    send_checks: SendChecks,
    cancel_checks: CancelChecks,
    strip_content: StripContentAt,
    /// When the text cursor was found last.
    strip_read: Instant,
    last_config_poll: Instant,
    next_os_poll: Instant,
    #[cfg(target_os = "macos")]
    last_ax_read: Option<Instant>,
    /// When a read last found something new to draw.
    #[cfg(target_os = "macos")]
    last_change: Instant,
    repaints: RepaintSchedule,
    refresh_config: RefreshConfig,
    hovered_lint: Option<usize>,
    cursor_hittest_enabled: bool,
    occluded_windows: HashSet<WindowId>,
    overlays_paused: bool,
    overlays_hidden: bool,
    error: Option<Error>,
}

impl WindowManagerApp {
    /// Builds the mutable application state consumed by winit callbacks after `WindowManager` gives
    /// up direct control of the event loop.
    fn new(
        rects: Vec<ActionableLint>,
        os_broker: Box<dyn OsBroker>,
        callbacks: WindowManagerCallbacks,
    ) -> Self {
        Self {
            windows: Vec::new(),
            monitors: Vec::new(),
            render_state: RenderState::new(
                rects,
                callbacks.ignore_lint,
                callbacks.add_to_dictionary,
                callbacks.disable_rule,
                callbacks.open_settings,
                callbacks.plan_fix_all,
                callbacks.matching_ai_lint,
                callbacks.strip_clicked,
            ),
            os_broker,
            lint_text: callbacks.lint_text,
            send_checks: callbacks.send_checks,
            cancel_checks: callbacks.cancel_checks,
            strip_content: callbacks.strip_content,
            strip_read: Instant::now(),
            last_config_poll: Instant::now(),
            next_os_poll: Instant::now(),
            #[cfg(target_os = "macos")]
            last_ax_read: None,
            #[cfg(target_os = "macos")]
            last_change: Instant::now(),
            repaints: RepaintSchedule::default(),
            refresh_config: callbacks.refresh_config,
            hovered_lint: None,
            cursor_hittest_enabled: false,
            occluded_windows: HashSet::new(),
            overlays_paused: false,
            overlays_hidden: false,
            error: None,
        }
    }

    /// Refreshes lint geometry from the OS broker inside the event loop so repaint requests happen on
    /// the same thread that owns the overlay windows.
    fn read_rect_updates(&mut self) {
        #[cfg(target_os = "macos")]
        {
            if let Some(last) = self.last_ax_read
                && defer_idle_read(
                    seconds_since(ANY_INPUT),
                    self.last_change.elapsed(),
                    last.elapsed(),
                )
            {
                return;
            }
            // The strip must follow the window, so it needs every read.
            if self.render_state.popup_layout().is_some()
                && !self.render_state.has_strip()
                && let Some(last) = self.last_ax_read
                && let Some(cursor) = self.os_broker.cursor_position()
                && defer_popup_read(
                    self.render_state.hit_target_at_pos(cursor),
                    seconds_since(KEY_DOWN),
                    last.elapsed(),
                )
            {
                return;
            }
            self.last_ax_read = Some(Instant::now());
        }

        let mut linted = false;
        let boxes = self.os_broker.get_boxes(&mut |app_id, text| {
            linted = true;
            (self.lint_text)(app_id, text)
        });
        // A failed read (`None`) is transient, so background checks may continue.
        if boxes.is_some() && !linted {
            (self.cancel_checks)();
        }

        let strip_changed = self.update_strip(boxes.is_some() && !linted);
        let changed = match boxes {
            Some(lints) => self.render_state.set_lints(lints),
            #[cfg(target_os = "macos")]
            None => {
                self.hovered_lint = None;
                self.render_state.read_failed(Instant::now())
            }
            #[cfg(not(target_os = "macos"))]
            None => false,
        };
        if changed || strip_changed {
            #[cfg(target_os = "macos")]
            {
                self.last_change = Instant::now();
            }
            self.request_redraws();
        }
    }

    /// Shows the strip for the text cursor of the read that just ended. Its place is used only
    /// until the next read. While an editor is there but its cursor could not be read, the strip
    /// stays for a moment, like the marks, so that one failure does not repeat a paid request.
    fn update_strip(&mut self, no_editor: bool) -> bool {
        let cursor = self.os_broker.take_text_cursor();
        if cursor.is_none() && !no_editor && self.strip_read.elapsed() < STRIP_KEPT_AFTER_FAILURE {
            return false;
        }
        self.strip_read = Instant::now();
        let writer = self.os_broker.take_sentence_writer();
        let screens: Vec<_> = self.windows.iter().map(Window::screen_rect).collect();
        let found = cursor
            .map(|cursor| {
                let place = StripPlace {
                    window: rect_bounds(&cursor.window),
                    line: rect_bounds(&cursor.line),
                };
                (cursor, place)
            })
            .filter(|(_, place)| self.render_state.has_room_for_strip(place, &screens));
        let content = (self.strip_content)(found.as_ref().map(|(cursor, _)| cursor));
        let strip = found.zip(content).map(|((cursor, place), content)| Strip {
            app_id: cursor.app_id,
            place,
            content,
        });
        self.render_state.set_strip(strip, writer)
    }

    /// Reads the editor at the next chance, also while nothing happens.
    fn read_soon(&mut self) {
        self.next_os_poll = Instant::now();
        #[cfg(target_os = "macos")]
        {
            self.last_ax_read = None;
        }
    }

    fn request_redraws(&self) {
        for window in &self.windows {
            if self.can_render_window(window.id()) {
                window.request_redraw();
            }
        }
    }

    /// Whether to suspend overlay OS reads and rendering because no overlay can be seen.
    /// Configuration synchronization remains active. An empty window list alone does not imply
    /// occlusion: windows may not have been created yet.
    fn should_pause_overlays(&self) -> bool {
        self.overlays_hidden
            || all_displays_asleep()
            || (!self.windows.is_empty()
                && self
                    .windows
                    .iter()
                    .all(|window| self.occluded_windows.contains(&window.id())))
    }

    /// Checks redraw eligibility using the pause state last refreshed in `about_to_wait` and the
    /// latest window occlusion events. Apply this both when requesting and consuming redraws:
    /// an already-queued redraw must not render an unavailable overlay.
    fn can_render_window(&self, window_id: WindowId) -> bool {
        !self.overlays_hidden
            && !self.overlays_paused
            && !self.occluded_windows.contains(&window_id)
    }

    fn update_overlay_visibility(&mut self) -> Result<(), Error> {
        let hidden = self.os_broker.should_hide_overlay();
        if hidden == self.overlays_hidden {
            return Ok(());
        }
        self.overlays_hidden = hidden;
        self.read_soon();
        if hidden {
            self.repaints.deadlines.clear();
            // No editor is read while the overlay is hidden.
            (self.cancel_checks)();
        }

        // Empty geometry also closes the popup. Do not resurrect an old selection or stale
        // highlights if the first accessibility read after restoring visibility fails.
        self.render_state.set_lints(Vec::new());
        self.render_state.set_strip(None, None);
        self.hovered_lint = None;
        for window in &self.windows {
            // Restore visibility even if orderOut previously marked the window occluded. Waiting
            // for an unoccluded event before showing it would leave it permanently hidden.
            window.set_visible(!hidden);
            window.set_cursor_hittest(false)?;
        }
        self.cursor_hittest_enabled = false;
        // Draws a warning about a write that hiding the overlay cancelled.
        self.request_redraws();
        Ok(())
    }

    /// Covers each monitor with a window, in place of the windows that exist.
    fn create_windows(
        &mut self,
        event_loop: &ActiveEventLoop,
        monitors: Vec<(MonitorHandle, MonitorFrame)>,
    ) -> Result<(), Error> {
        self.monitors.clear();
        self.windows.clear();
        self.occluded_windows.clear();
        self.repaints.deadlines.clear();
        let frames = monitors.iter().map(|(_, frame)| *frame).collect();
        for (monitor, _) in monitors {
            let window = Window::new(event_loop, monitor, !self.overlays_hidden);
            self.windows.push(pollster::block_on(window)?);
        }
        self.monitors = frames;
        Ok(())
    }

    /// winit does not tell when a monitor is connected, removed or changed.
    fn follow_monitors(&mut self, event_loop: &ActiveEventLoop) {
        let monitors = monitors(event_loop);
        let current: Vec<_> = monitors.iter().map(|(_, frame)| *frame).collect();
        if !needs_new_windows(&self.monitors, &current) {
            return;
        }
        // Their places belong to the old monitors.
        self.render_state.set_lints(Vec::new());
        self.render_state.set_strip(None, None);
        self.hovered_lint = None;
        self.cursor_hittest_enabled = false;
        self.read_soon();
        // A monitor can go away while its window is created, so try again at the next poll.
        if let Err(error) = self.create_windows(event_loop, monitors) {
            eprintln!("Unable to cover the monitors: {error}");
        }
    }

    fn refresh_config(&mut self) {
        if (self.refresh_config)() {
            self.render_state.set_lints(Vec::new());
            self.render_state.set_strip(None, None);
            self.hovered_lint = None;
            self.read_soon();
            self.request_redraws();
        }
    }

    /// Toggles native click-through behavior based on the cursor's current interactive Harper target,
    /// keeping editor clicks from being swallowed when the pointer is outside highlights and popups.
    fn update_cursor_hittest(&mut self, event_loop: &ActiveEventLoop) {
        let Some(cursor_pos) = self.os_broker.cursor_position() else {
            return;
        };

        let hit_target = self.render_state.hit_target_at_pos(cursor_pos);

        self.hovered_lint = match hit_target {
            HitTarget::Lint(index) => Some(index),
            HitTarget::Popup | HitTarget::None => None,
        };

        let should_enable_hittest = !matches!(hit_target, HitTarget::None);

        if self.cursor_hittest_enabled == should_enable_hittest {
            return;
        }

        for window in &self.windows {
            if let Err(error) = window.set_cursor_hittest(should_enable_hittest) {
                self.error = Some(error);
                event_loop.exit();
                return;
            }
        }

        self.cursor_hittest_enabled = should_enable_hittest;
    }

    /// Opens or replaces the popup only when the actual click target is a lint, leaving popup clicks
    /// for egui controls such as the close button.
    fn select_hit_lint(&mut self) {
        let Some(cursor_pos) = self.os_broker.cursor_position() else {
            return;
        };

        let HitTarget::Lint(index) = self.render_state.hit_target_at_pos(cursor_pos) else {
            return;
        };

        self.render_state.set_highlighted_lint(Some(index));
        self.request_redraws();
    }
}

impl ApplicationHandler<Wake> for WindowManagerApp {
    #[cfg(target_os = "macos")]
    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: Wake) {
        if matches!(event, Wake::Settings) {
            self.refresh_config();
            self.last_config_poll = Instant::now();
        }
        self.read_soon();
        if let Err(error) = self.update_overlay_visibility() {
            self.error = Some(error);
            event_loop.exit();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        if now.duration_since(self.last_config_poll) >= CONFIG_POLL_INTERVAL {
            self.follow_monitors(event_loop);
            self.refresh_config();
            self.last_config_poll = Instant::now();
        }

        if let Err(error) = self.update_overlay_visibility() {
            self.error = Some(error);
            event_loop.exit();
            return;
        }
        // The input source was checked again just above. A text waits for longer than a switch takes
        // to be reported before it is prepared, so a switch before the text was read is known here.
        if !self.overlays_hidden {
            (self.send_checks)();
        }

        #[cfg(target_os = "macos")]
        {
            use crate::mac_broker::{next_write, poll_write};
            use crate::write_back::pending::WriteFailure;
            let result = poll_write(!self.overlays_hidden);
            if let Err(error) = &result {
                eprintln!("Unable to apply suggestion: {error}");
            }
            if result.is_err() || next_write().is_none() {
                let outcome = result.map_err(|error| WriteFailure::of(&*error));
                if self.render_state.write_ended(outcome, Instant::now()) {
                    self.request_redraws();
                }
            }
        }

        if Instant::now() >= self.next_os_poll {
            // Rendering while displays sleep can rapidly accumulate Metal drawables (#3874).
            // Pause OS reads and repaint deadlines, but keep configuration synchronization alive.
            let was_paused = self.overlays_paused;
            self.overlays_paused = self.should_pause_overlays();
            let interval = if self.overlays_paused {
                self.repaints.deadlines.clear();
                OVERLAY_RESUME_CHECK_INTERVAL
            } else {
                #[cfg(target_os = "macos")]
                let writing = crate::mac_broker::next_write().is_some();
                #[cfg(not(target_os = "macos"))]
                let writing = false;
                if !writing {
                    self.read_rect_updates();
                }
                self.update_cursor_hittest(event_loop);
                if was_paused {
                    self.request_redraws();
                }
                OS_POLL_INTERVAL
            };
            // Schedule after the work finishes: slow accessibility reads must not create a busy loop.
            self.next_os_poll = Instant::now() + interval;
        }

        let now = Instant::now();
        for window in &self.windows {
            if self.can_render_window(window.id()) && self.repaints.take_due(window.id(), now) {
                window.request_redraw();
            }
        }

        let mut wake_at = self
            .next_os_poll
            .min(self.last_config_poll + CONFIG_POLL_INTERVAL);
        #[cfg(target_os = "macos")]
        if let Some(next) = crate::mac_broker::next_write() {
            wake_at = wake_at.min(next);
        }
        if let Some(repaint_at) = self.repaints.next_deadline() {
            wake_at = wake_at.min(repaint_at);
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(wake_at));
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if !self.windows.is_empty() {
            return;
        }

        // Check before creating windows so overlays start hidden when the OS requires it.
        if let Err(error) = self.update_overlay_visibility() {
            self.error = Some(error);
            event_loop.exit();
            return;
        }

        if let Err(error) = self.create_windows(event_loop, monitors(event_loop)) {
            self.error = Some(error);
            event_loop.exit();
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if matches!(
            &event,
            WindowEvent::Resized(_)
                | WindowEvent::Moved(_)
                | WindowEvent::ScaleFactorChanged { .. }
        ) {
            // Old screen-space bounds must not intercept input before the new owner frame.
            self.render_state.invalidate_bounds();
            self.request_redraws();
        }

        if let WindowEvent::Occluded(occluded) = &event {
            if *occluded {
                self.occluded_windows.insert(window_id);
                self.repaints.cancel(window_id);
            } else {
                self.occluded_windows.remove(&window_id);
                self.repaints
                    .request(window_id, Instant::now(), Duration::ZERO);
            }
            self.next_os_poll = Instant::now();
        }

        // A redraw or click may already be queued ahead of the source-change notification.
        if matches!(
            event,
            WindowEvent::RedrawRequested | WindowEvent::MouseInput { .. }
        ) && let Err(error) = self.update_overlay_visibility()
        {
            self.error = Some(error);
            event_loop.exit();
            return;
        }

        // Ignore queued redraws while paused: no GPU work or new animation deadlines should
        // be created for an overlay that cannot be presented (#3874).
        if matches!(&event, WindowEvent::RedrawRequested) && !self.can_render_window(window_id) {
            return;
        }

        let should_select_hit_lint = matches!(
            &event,
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            }
        );
        let should_render = matches!(&event, WindowEvent::RedrawRequested);
        let screen_rects = if should_render {
            self.windows.iter().map(Window::screen_rect).collect()
        } else {
            Vec::new()
        };

        if let Some((index, window)) = self
            .windows
            .iter_mut()
            .enumerate()
            .find(|(_, window)| window.id() == window_id)
        {
            if !self.overlays_hidden
                || matches!(
                    &event,
                    WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. }
                )
            {
                window.handle_event(&event);
            }

            if should_render {
                self.repaints.cancel(window_id);
                let repaint_delay = window.render(&mut self.render_state, &screen_rects, index);
                self.repaints
                    .request(window_id, Instant::now(), repaint_delay);
            }
        }

        if should_select_hit_lint && !self.overlays_hidden && !self.overlays_paused {
            self.select_hit_lint();
        }

        if matches!(&event, WindowEvent::CloseRequested) {
            event_loop.exit();
        }
    }
}

/// Whether macOS reports no awake, drawable displays. Sleeping displays may disappear from the
/// active list, so an empty list also pauses rendering. On query failure, leave rendering enabled
/// rather than indefinitely hiding highlights.
#[cfg(target_os = "macos")]
fn all_displays_asleep() -> bool {
    use core_graphics::display::CGDisplay;

    CGDisplay::active_displays()
        .map(|displays| {
            displays
                .into_iter()
                .all(|id| CGDisplay::new(id).is_asleep())
        })
        .unwrap_or(false)
}

#[cfg(not(target_os = "macos"))]
fn all_displays_asleep() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debug_broker::DebugBroker;
    use crate::fix_all::FixAllList;
    use crate::highlighter::StripContent;
    use crate::os_broker::{
        AccessibilityPermissionStatus, AppSearchResult, LintCallback, TextCursor,
    };
    use crate::rect::Rect;
    use std::{cell::Cell, cell::RefCell, rc::Rc};

    #[test]
    fn only_idle_popup_hover_defers_text_reads() {
        assert!(defer_popup_read(HitTarget::Popup, 0.5, OS_POLL_INTERVAL));
        assert!(!defer_popup_read(HitTarget::Popup, 0.49, OS_POLL_INTERVAL));
        for hit in [HitTarget::None, HitTarget::Lint(0)] {
            assert!(!defer_popup_read(hit, 1.0, OS_POLL_INTERVAL));
        }
        assert!(!defer_popup_read(
            HitTarget::Popup,
            1.0,
            Duration::from_millis(500)
        ));
    }

    #[test]
    fn a_new_changed_or_removed_monitor_needs_new_windows() {
        let frame = |x, (width, height), scale| {
            (
                PhysicalPosition::new(x, 0),
                PhysicalSize::new(width, height),
                scale,
            )
        };
        let built_in = frame(0, (3024, 1964), 2.0);
        let external = frame(3024, (3840, 2160), 2.0);
        assert!(!needs_new_windows(&[built_in], &[built_in]));
        assert!(needs_new_windows(&[built_in], &[built_in, external]));
        assert!(needs_new_windows(&[built_in, external], &[built_in]));
        assert!(needs_new_windows(&[], &[built_in]));
        for changed in [
            frame(-3840, (3840, 2160), 2.0),
            frame(3024, (2560, 1440), 2.0),
            // The same pixels, but other coordinates.
            frame(3024, (3840, 2160), 1.0),
        ] {
            assert!(needs_new_windows(
                &[built_in, external],
                &[built_in, changed]
            ));
        }
        // The order does not matter.
        assert!(!needs_new_windows(
            &[built_in, external],
            &[external, built_in]
        ));
        // All displays sleep.
        assert!(!needs_new_windows(&[built_in], &[]));
    }

    #[test]
    fn popup_hover_leaves_immediate_repaints_due() {
        let mut schedule = RepaintSchedule::default();
        let now = Instant::now();
        let window = WindowId::from(1);
        schedule.request(window, now, Duration::ZERO);
        assert!(defer_popup_read(HitTarget::Popup, 1.0, OS_POLL_INTERVAL));
        assert!(schedule.take_due(window, now));
    }

    #[test]
    fn only_an_idle_editor_is_read_less_often() {
        let (read, long) = (OS_POLL_INTERVAL, Duration::from_secs(60));
        assert!(defer_idle_read(60.0, long, read));
        assert!(!defer_idle_read(60.0, long, IDLE_READ_INTERVAL));
        // Typing, scrolling or dragging a window.
        assert!(!defer_idle_read(0.0, long, read));
        // The end of a scroll or an animation, which sends no input.
        assert!(!defer_idle_read(60.0, Duration::ZERO, read));
        assert!(!defer_idle_read(0.9, long, read));
    }

    #[test]
    fn idle_schedule_has_no_deadline() {
        let mut schedule = RepaintSchedule::default();
        let now = Instant::now();
        let window = WindowId::from(1);
        schedule.request(window, now, Duration::MAX);
        assert_eq!(schedule.next_deadline(), None);
        assert!(!schedule.take_due(window, now));
    }

    #[test]
    fn deadline_is_consumed_once_when_due() {
        let mut schedule = RepaintSchedule::default();
        let now = Instant::now();
        let window = WindowId::from(1);
        let deadline = now + OS_POLL_INTERVAL;
        schedule.request(window, now, OS_POLL_INTERVAL);
        assert_eq!(schedule.next_deadline(), Some(deadline));
        assert!(!schedule.take_due(window, now));
        assert!(schedule.take_due(window, deadline));
        assert!(!schedule.take_due(window, deadline));
        assert_eq!(schedule.next_deadline(), None);
    }

    #[test]
    fn immediate_repaint_does_not_persist() {
        let mut schedule = RepaintSchedule::default();
        let now = Instant::now();
        let window = WindowId::from(1);
        schedule.request(window, now, Duration::ZERO);
        assert!(schedule.take_due(window, now));
        assert_eq!(schedule.next_deadline(), None);
    }

    #[test]
    fn earliest_request_wins_without_losing_other_windows() {
        let mut schedule = RepaintSchedule::default();
        let now = Instant::now();
        let first = WindowId::from(1);
        let second = WindowId::from(2);
        schedule.request(first, now, Duration::from_millis(30));
        schedule.request(first, now, Duration::from_millis(10));
        schedule.request(first, now, Duration::from_millis(50));
        schedule.request(first, now, Duration::MAX);
        schedule.request(second, now, Duration::from_millis(20));
        assert_eq!(
            schedule.next_deadline(),
            Some(now + Duration::from_millis(10))
        );
        assert!(schedule.take_due(first, now + Duration::from_millis(10)));
        assert!(!schedule.take_due(second, now + Duration::from_millis(10)));
        assert_eq!(
            schedule.next_deadline(),
            Some(now + Duration::from_millis(20))
        );
    }

    #[test]
    fn input_redraw_can_replace_an_old_animation_deadline() {
        let mut schedule = RepaintSchedule::default();
        let now = Instant::now();
        let window = WindowId::from(1);
        schedule.request(window, now, OS_POLL_INTERVAL);
        // An input-triggered frame was rendered before its scheduled deadline and is now idle.
        schedule.cancel(window);
        schedule.request(window, now, Duration::MAX);
        assert_eq!(schedule.next_deadline(), None);
    }

    #[test]
    fn occlusion_cancels_only_that_windows_repaint() {
        let mut schedule = RepaintSchedule::default();
        let now = Instant::now();
        let hidden = WindowId::from(1);
        let visible = WindowId::from(2);
        schedule.request(hidden, now, Duration::ZERO);
        schedule.request(visible, now, OS_POLL_INTERVAL);
        schedule.cancel(hidden);
        assert!(!schedule.take_due(hidden, now));
        assert_eq!(schedule.next_deadline(), Some(now + OS_POLL_INTERVAL));
        assert!(schedule.take_due(visible, now + OS_POLL_INTERVAL));
    }

    /// The error of `DebugBroker` in an editor, with the pointer on it.
    #[derive(Clone, Default)]
    struct FakeBroker {
        hidden: Rc<Cell<bool>>,
        read_fails: Rc<Cell<bool>>,
        text_cursor: Rc<RefCell<Option<TextCursor>>>,
    }

    impl OsBroker for FakeBroker {
        fn get_boxes(&mut self, lint_text: &mut LintCallback<'_>) -> Option<Vec<ActionableLint>> {
            if self.read_fails.get() {
                return None;
            }
            lint_text("com.example.editor", "Some text");
            DebugBroker.get_boxes(lint_text)
        }

        fn take_text_cursor(&mut self) -> Option<TextCursor> {
            self.text_cursor.borrow().clone()
        }

        fn cursor_position(&self) -> Option<egui::Pos2> {
            DebugBroker.cursor_position()
        }

        fn should_hide_overlay(&mut self) -> bool {
            self.hidden.get()
        }

        fn accessibility_permission_status(&self) -> AccessibilityPermissionStatus {
            DebugBroker.accessibility_permission_status()
        }

        fn request_accessibility_permission(&self) -> AccessibilityPermissionStatus {
            DebugBroker.request_accessibility_permission()
        }

        fn installed_application_bundle_ids(&self) -> Result<Vec<String>, String> {
            DebugBroker.installed_application_bundle_ids()
        }

        fn application_icon_png(&self, id: &str) -> Result<Vec<u8>, String> {
            DebugBroker.application_icon_png(id)
        }

        fn launch_app_bundle(&self, id: &str) -> Result<(), String> {
            DebugBroker.launch_app_bundle(id)
        }

        fn search_apps(&self, query: &str) -> Result<Vec<AppSearchResult>, String> {
            DebugBroker.search_apps(query)
        }
    }

    fn app(broker: &FakeBroker, calls: &Rc<RefCell<Vec<&'static str>>>) -> WindowManagerApp {
        let (read, cancelled) = (calls.clone(), calls.clone());
        WindowManagerApp::new(
            Vec::new(),
            Box::new(broker.clone()),
            WindowManagerCallbacks {
                lint_text: Box::new(move |_, _| {
                    read.borrow_mut().push("read");
                    Default::default()
                }),
                plan_fix_all: Box::new(|_, _| FixAllList::default()),
                matching_ai_lint: Box::new(|_, _| None),
                send_checks: Box::new(|| {}),
                cancel_checks: Box::new(move || cancelled.borrow_mut().push("cancel")),
                ignore_lint: Box::new(|_, _| {}),
                add_to_dictionary: Box::new(|_| {}),
                disable_rule: Box::new(|_| {}),
                refresh_config: Box::new(|| false),
                open_settings: Box::new(|| {}),
                strip_content: Box::new(|cursor| cursor.map(|_| StripContent::Folded)),
                strip_clicked: Box::new(|_, _| {}),
            },
        )
    }

    #[test]
    fn switching_to_an_unchecked_input_source_clears_marks_and_popup() {
        let broker = FakeBroker::default();
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut app = app(&broker, &calls);
        let mark = DebugBroker.cursor_position().unwrap();

        app.read_rect_updates();
        app.select_hit_lint();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1512.0, 982.0));
        let _ = super::super::fonts::context().run_ui(egui::RawInput::default(), |ui| {
            app.render_state.render(ui, &[screen], 0)
        });
        let cards = app.render_state.popup_layout().expect("the popup is open");

        broker.hidden.set(true);
        app.update_overlay_visibility().unwrap();
        app.update_overlay_visibility().unwrap();
        assert!(app.should_pause_overlays());
        assert!(!app.can_render_window(WindowId::from(1)));
        for pos in [mark, cards.list.center(), cards.flyout.center()] {
            assert_eq!(app.render_state.hit_target_at_pos(pos), HitTarget::None);
        }
        assert_eq!(*calls.borrow(), ["read", "cancel"]);

        // Switching back must not bring back old marks when the first read fails.
        broker.hidden.set(false);
        broker.read_fails.set(true);
        app.update_overlay_visibility().unwrap();
        app.read_rect_updates();
        assert_eq!(app.render_state.hit_target_at_pos(mark), HitTarget::None);
    }

    #[test]
    fn the_strip_follows_each_read_and_disappears_with_the_editor() {
        let broker = FakeBroker::default();
        let mut app = app(&broker, &Rc::default());
        let context = super::super::fonts::context();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1512.0, 982.0));
        // Whether a click in the lower right corner of the window would reach the strip.
        let in_corner = |app: &mut WindowManagerApp, window: Rect| {
            app.read_rect_updates();
            let _ = context.run_ui(egui::RawInput::default(), |ui| {
                app.render_state.render(ui, &[screen], 0)
            });
            // The next read finds the same, and nothing is drawn before the hit test.
            app.read_rect_updates();
            let corner = rect_bounds(&window).max - egui::Vec2::splat(20.0);
            app.render_state.hit_target_at_pos(corner) == HitTarget::Popup
        };
        let put = |window| {
            broker.text_cursor.replace(Some(TextCursor {
                app_id: "com.example.editor".to_owned(),
                text: "Some text".to_owned(),
                offset: 9,
                line: Rect::new(320.0, 330.0, 8.0, 18.0),
                window,
            }));
        };
        let first = Rect::new(300.0, 200.0, 700.0, 500.0);
        let wider = Rect::new(300.0, 200.0, 1000.0, 600.0);
        put(first);
        assert!(in_corner(&mut app, first));
        put(wider);
        assert!(in_corner(&mut app, wider));
        assert!(!in_corner(&mut app, first));

        // Without room for the open strip, nothing may be asked for.
        put(Rect::new(300.0, 300.0, 700.0, 150.0));
        app.read_rect_updates();
        assert!(!app.render_state.set_strip(None, None), "it has no room");
        put(wider);
        assert!(in_corner(&mut app, wider));

        // One failed read keeps it, a lasting failure does not.
        broker.text_cursor.replace(None);
        assert!(in_corner(&mut app, wider));
        app.strip_read -= STRIP_KEPT_AFTER_FAILURE;
        assert!(!in_corner(&mut app, wider));

        put(wider);
        assert!(in_corner(&mut app, wider));
        broker.hidden.set(true);
        app.update_overlay_visibility().unwrap();
        assert!(
            !app.render_state.set_strip(None, None),
            "it is already gone"
        );
    }
}
