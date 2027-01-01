mod accessibility_activation;
mod accessibility_text;
mod app_catalog;
mod app_icons;
mod core_foundation_utilities;
mod estimated_bounds;
mod focused_target;
mod focused_window_pid;
pub mod input_source;
pub mod notifications;
mod screenshot;
mod text_handler;
pub use text_handler::{next_write, poll_write};
mod window_stability;

use accessibility::TreeWalker;
use accessibility::ui_element::AXUIElement;
use accessibility_sys::{
    AXIsProcessTrusted, AXIsProcessTrustedWithOptions, kAXFocusedUIElementAttribute,
    kAXTrustedCheckOptionPrompt,
};
use accessibility_sys::{error_string, pid_t};
use core_foundation::base::TCFType;
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::CFString;
use core_graphics::event::CGEvent;
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use objc2_app_kit::NSRunningApplication;
use send_wrapper::SendWrapper;
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;
use std::{collections::HashMap, sync::Mutex, time::Instant};

use crate::os_broker::{
    AccessibilityPermissionStatus, AppSearchResult, LintCallback, OsBroker, SentenceWriter,
    TextCursor,
};
use crate::read_gate::ReadGate;
use crate::rect::ActionableLint;

use self::accessibility_activation::{
    ACCESSIBILITY_ACTIVATION_RETRY_INTERVAL, AccessibilityActivationState,
    AccessibilityActivationStatus, AccessibilityActivationVerification,
    accessibility_activation_verification_retry_interval,
    is_unsupported_accessibility_activation_error, release_accessibility_activation,
    set_enhanced_user_interface_preserving_previous, verify_accessibility_activation,
};
use self::accessibility_text::RectCollector;
use self::core_foundation_utilities::ax_element_attribute;
use self::focused_target::FocusedTarget;
use self::screenshot::ScreenshotPoll;
use self::text_handler::TextHandler;
use self::window_stability::{
    WINDOW_MOVEMENT_SETTLE_DURATION, WindowMovementState, frontmost_window_frame_for_pid,
    settled_window_state, window_frame_changed,
};

/// Must match `identifier` in `tauri.conf.json`.
const BUNDLE_ID: &str = "com.klaragraff.harper";

type WantsCursor = Rc<dyn Fn(&str) -> bool>;

/// macOS implementation of the OS data the highlighter needs.
///
/// `MacBroker` owns focus memory because clicking the overlay can make the highlighter process the
/// focused application. Remembering the last non-highlighter PID and exact UI element lets
/// accessibility reads continue targeting the field the user was reviewing.
pub struct MacBroker {
    /// Tauri requires a Send broker; retained AX handles must stay on their capturing thread.
    /// The wrapper enforces that restriction for access and drop. Only the highlighter populates it.
    last_focused: Option<SendWrapper<FocusedTarget>>,
    last_editor: Option<SendWrapper<AXUIElement>>,
    focus_changed: Option<SendWrapper<Box<dyn Fn()>>>,
    is_integration_enabled: Box<dyn FnMut(&str) -> bool + Send + Sync>,
    application_icon_cache: Mutex<HashMap<String, Vec<u8>>>,
    text_handler: std::sync::Arc<text_handler::RoutingTextHandler>,
    window_movement: Option<WindowMovementState>,
    accessibility_activation: Option<AccessibilityActivationState>,
    screenshot_poll: ScreenshotPoll,
    input_policy: Option<SendWrapper<Rc<dyn Fn() -> bool>>>,
    wants_cursor: Option<SendWrapper<WantsCursor>>,
    text_cursor: Option<TextCursor>,
    sentence_writer: Option<SendWrapper<SentenceWriter>>,
}

impl MacBroker {
    /// Creates a broker with an app policy that may register newly encountered bundle IDs.
    /// The policy is called before reading the app's text and may change as settings are refreshed.
    pub fn new(is_integration_enabled: impl FnMut(&str) -> bool + Send + Sync + 'static) -> Self {
        Self {
            last_focused: None,
            last_editor: None,
            focus_changed: None,
            input_policy: None,
            wants_cursor: None,
            text_cursor: None,
            sentence_writer: None,
            is_integration_enabled: Box::new(is_integration_enabled),
            application_icon_cache: Mutex::new(HashMap::new()),
            text_handler: Default::default(),
            window_movement: None,
            accessibility_activation: None,
            screenshot_poll: ScreenshotPoll::new(Instant::now()),
        }
    }

    /// The highlighter runs this callback on the same thread as its config snapshot and TIS.
    pub fn with_input_policy(mut self, policy: impl Fn() -> bool + 'static) -> Self {
        self.input_policy = Some(SendWrapper::new(Rc::new(policy)));
        self
    }

    /// Decides for which apps the text cursor is looked up too.
    pub fn with_text_cursor(mut self, wanted: impl Fn(&str) -> bool + 'static) -> Self {
        self.wants_cursor = Some(SendWrapper::new(Rc::new(wanted)));
        self
    }

    pub fn with_focus_change(mut self, invalidate: impl Fn() + 'static) -> Self {
        self.focus_changed = Some(SendWrapper::new(Box::new(invalidate)));
        self
    }

    /// Refreshes the exact target during external focus and preserves it during overlay focus.
    ///
    /// The element lookup runs on every external-focus read, even within the same application.
    /// A failed lookup clears the remembered element; it must not silently retain a different field.
    fn resolve_target(
        &mut self,
        focused_pid: pid_t,
        read_element: impl FnOnce(pid_t) -> Option<AXUIElement>,
    ) -> Option<FocusedTarget> {
        if focused_pid != std::process::id() as pid_t {
            let next = FocusedTarget {
                pid: focused_pid,
                element: read_element(focused_pid),
            };
            if self.last_focused.as_deref() != Some(&next) {
                self.last_editor = None;
                self.last_focused = Some(SendWrapper::new(next));
                if let Some(invalidate) = &self.focus_changed {
                    invalidate();
                }
                // Close even an identical popup before publishing another field's actions.
                return None;
            }
        }

        self.last_focused.as_deref().cloned()
    }

    /// The bundle ID of the process, if its app may be read.
    ///
    /// Asks anew for every read: macOS can give the number of an app that quit to another app.
    fn enabled_app(
        &mut self,
        pid: pid_t,
        identify: impl FnOnce(pid_t) -> Option<String>,
    ) -> Option<String> {
        identify(pid).filter(|bundle_id| (self.is_integration_enabled)(bundle_id))
    }

    /// Check if the frontmost window for a given process is currently moving.
    fn window_is_moving(&mut self, pid: pid_t) -> bool {
        let Some(frame) = frontmost_window_frame_for_pid(pid) else {
            self.window_movement = None;
            return true;
        };

        let now = Instant::now();
        let Some(state) = &mut self.window_movement else {
            self.window_movement = Some(settled_window_state(pid, frame, now));
            return false;
        };

        if state.pid != pid {
            *state = settled_window_state(pid, frame, now);
            return false;
        }

        if window_frame_changed(state.frame, frame) {
            state.frame = frame;
            state.last_changed_at = now;
            return true;
        }

        now.duration_since(state.last_changed_at) < WINDOW_MOVEMENT_SETTLE_DURATION
    }

    /// Clears activation state and restores any saved AX attribute value.
    fn reset_accessibility_activation(&mut self) {
        if let Some(state) = self.accessibility_activation.take() {
            release_accessibility_activation(&state);
        }
    }

    /// Activates the focused app and waits until text range bounds are usable.
    fn ensure_accessibility_activation(
        &mut self,
        pid: pid_t,
        bundle_id: &str,
        app: &AXUIElement,
        focused: Option<&AXUIElement>,
        gate: &ReadGate<'_>,
    ) -> bool {
        let needs_new_activation = match &self.accessibility_activation {
            Some(state) => state.pid != pid || state.bundle_id != bundle_id,
            None => true,
        };

        if needs_new_activation {
            self.reset_accessibility_activation();
            return self.request_enhanced_user_interface(pid, bundle_id, app);
        }

        let Some(status) = self
            .accessibility_activation
            .as_ref()
            .map(|state| state.status)
        else {
            return self.request_enhanced_user_interface(pid, bundle_id, app);
        };

        let now = Instant::now();
        match status {
            AccessibilityActivationStatus::Ready => true,
            AccessibilityActivationStatus::Pending {
                ready_at,
                verification_attempts,
            } => {
                if now < ready_at {
                    return false;
                }

                let verification = focused.map_or(
                    AccessibilityActivationVerification::NoSupportedTextElement,
                    |focused| verify_accessibility_activation(focused, gate),
                );
                if !gate.is_open() {
                    // An interrupted probe says nothing about the app, so it is not counted.
                    return false;
                }

                if verification == AccessibilityActivationVerification::FoundTextRangeBounds {
                    eprintln!(
                        "Accessibility activation verified for {bundle_id} pid {pid}: {verification:?}"
                    );
                    if let Some(state) = &mut self.accessibility_activation {
                        state.status = AccessibilityActivationStatus::Ready;
                    }
                    return true;
                }

                let next_verification_attempts = verification_attempts.saturating_add(1);
                let retry_interval = accessibility_activation_verification_retry_interval(
                    next_verification_attempts,
                );

                eprintln!(
                    "Accessibility activation for {bundle_id} pid {pid} is not ready for text metrics yet: {verification:?}; retrying verification in {} ms",
                    retry_interval.as_millis()
                );
                if let Some(state) = &mut self.accessibility_activation {
                    state.status = AccessibilityActivationStatus::Pending {
                        ready_at: instant_after(now, retry_interval),
                        verification_attempts: next_verification_attempts,
                    };
                }

                false
            }
            AccessibilityActivationStatus::RetryLater => {
                let Some(last_attempted_at) = self
                    .accessibility_activation
                    .as_ref()
                    .map(|state| state.last_attempted_at)
                else {
                    return self.request_enhanced_user_interface(pid, bundle_id, app);
                };

                if now.duration_since(last_attempted_at) < ACCESSIBILITY_ACTIVATION_RETRY_INTERVAL {
                    return false;
                }

                self.reset_accessibility_activation();
                self.request_enhanced_user_interface(pid, bundle_id, app)
            }
        }
    }

    /// Requests `AXEnhancedUserInterface`, preserving the previous value if readable.
    fn request_enhanced_user_interface(
        &mut self,
        pid: pid_t,
        bundle_id: &str,
        app: &AXUIElement,
    ) -> bool {
        let now = Instant::now();
        let settle_duration = accessibility_activation::CHROMIUM_ACCESSIBILITY_SETTLE_DURATION;

        match set_enhanced_user_interface_preserving_previous(app, true) {
            Ok(enhanced_user_interface_restore_value) => {
                eprintln!(
                    "Requested AXEnhancedUserInterface for {bundle_id} pid {pid}; waiting for Chromium debounce"
                );
                self.accessibility_activation = Some(AccessibilityActivationState {
                    pid,
                    bundle_id: bundle_id.to_string(),
                    status: AccessibilityActivationStatus::Pending {
                        ready_at: instant_after(now, settle_duration),
                        verification_attempts: 0,
                    },
                    last_attempted_at: now,
                    enhanced_user_interface_restore_value,
                });
                false
            }
            Err(error) if is_unsupported_accessibility_activation_error(error) => {
                eprintln!(
                    "AXEnhancedUserInterface unsupported for {bundle_id} pid {pid}: {}; proceeding to verification",
                    error_string(error)
                );
                self.accessibility_activation = Some(AccessibilityActivationState {
                    pid,
                    bundle_id: bundle_id.to_string(),
                    status: AccessibilityActivationStatus::Pending {
                        ready_at: now,
                        verification_attempts: 0,
                    },
                    last_attempted_at: now,
                    enhanced_user_interface_restore_value: None,
                });
                false
            }
            Err(error) => {
                eprintln!(
                    "Unable to request AXEnhancedUserInterface for {bundle_id} pid {pid}: {}",
                    error_string(error)
                );
                self.accessibility_activation = Some(AccessibilityActivationState {
                    pid,
                    bundle_id: bundle_id.to_string(),
                    status: AccessibilityActivationStatus::RetryLater,
                    last_attempted_at: now,
                    enhanced_user_interface_restore_value: None,
                });
                false
            }
        }
    }
}

impl Drop for MacBroker {
    fn drop(&mut self) {
        self.reset_accessibility_activation();
    }
}

impl OsBroker for MacBroker {
    fn is_harper_desktop(app_id: &str) -> bool {
        app_id == BUNDLE_ID
    }

    fn input_source_allows_checking(&self) -> bool {
        self.input_policy
            .as_ref()
            .is_some_and(|policy| policy.valid() && policy())
    }

    fn should_hide_overlay(&mut self) -> bool {
        !self.input_source_allows_checking() || self.screenshot_poll.is_running()
    }

    fn get_boxes(&mut self, lint_text: &mut LintCallback<'_>) -> Option<Vec<ActionableLint>> {
        self.text_cursor = None;
        self.sentence_writer = None;
        let input_policy = self
            .input_policy
            .as_ref()
            .filter(|policy| policy.valid())
            .map(|policy| Rc::clone(policy));
        let checking_allowed = || input_policy.as_ref().is_some_and(|policy| policy());
        let gate = ReadGate::new(&checking_allowed, &text_handler::shortcut_key_count);
        if !gate.is_open() {
            return Some(Vec::new());
        }
        let focused_pid = match focused_window_pid::focused_window_pid() {
            Ok(pid) => pid,
            Err(err) => {
                self.window_movement = None;
                self.reset_accessibility_activation();
                eprintln!("Unable to identify focused window: {err}");
                return Some(Vec::new());
            }
        };
        let Some(target) = self.resolve_target(focused_pid, |pid| {
            ax_element_attribute(&AXUIElement::application(pid), kAXFocusedUIElementAttribute).ok()
        }) else {
            return Some(Vec::new());
        };
        let pid = target.pid;

        let Some(bundle_identifier) = self.enabled_app(pid, bundle_identifier_for_pid) else {
            self.window_movement = None;
            self.reset_accessibility_activation();
            return Some(Vec::new());
        };

        // Hide highlights while window is moving to avoid "sliding" behavior.
        if self.window_is_moving(pid) {
            return Some(Vec::new());
        }

        let el = AXUIElement::application(pid);
        if !self.ensure_accessibility_activation(
            pid,
            &bundle_identifier,
            &el,
            target.element.as_ref(),
            &gate,
        ) {
            return Some(Vec::new());
        }

        let Some(focused) = target.element else {
            return Some(Vec::new());
        };

        let wants_cursor = self
            .wants_cursor
            .as_ref()
            .filter(|wanted| wanted.valid())
            .map(|wanted| Rc::clone(wanted));
        let wants_cursor =
            |app_id: &str| wants_cursor.as_ref().is_some_and(|wanted| wanted(app_id));
        let mut changed_editor = |element: &AXUIElement| {
            if self.last_editor.as_deref() == Some(element) {
                return false;
            }
            let changed = self
                .last_editor
                .replace(SendWrapper::new(element.clone()))
                .is_some();
            if changed && let Some(invalidate) = &self.focus_changed {
                invalidate();
            }
            changed
        };
        let collector = RectCollector::new(
            &focused,
            lint_text,
            pid,
            bundle_identifier.as_str().into(),
            self.text_handler.clone(),
            &mut changed_editor,
            &gate,
            &wants_cursor,
        );

        TreeWalker::new().walk(&focused, &collector);

        // The window must not have changed since the read began.
        if let Some(cursor) = collector.take_cursor()
            && let Some(window) = &self.window_movement
            && frontmost_window_frame_for_pid(pid)
                .is_some_and(|frame| !window_frame_changed(window.frame, frame))
        {
            let (target, handler) = (cursor.target, self.text_handler.clone());
            let snapshot = cursor.text.clone();
            self.sentence_writer = Some(SendWrapper::new(Box::new(move |edit| {
                text_handler::schedule_write(target, move |target| {
                    handler.write_sentence(target, &snapshot, edit)
                })
            })));
            self.text_cursor = Some(TextCursor {
                app_id: bundle_identifier,
                text: cursor.text,
                offset: cursor.offset,
                line: cursor.line,
                window: window.frame,
            });
        }
        collector.unwrap_rects()
    }

    fn take_text_cursor(&mut self) -> Option<TextCursor> {
        self.text_cursor.take()
    }

    fn take_sentence_writer(&mut self) -> Option<SentenceWriter> {
        self.sentence_writer.take().map(SendWrapper::take)
    }

    fn cursor_position(&self) -> Option<egui::Pos2> {
        let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState).ok()?;
        let event = CGEvent::new(source).ok()?;
        let location = event.location();

        Some(egui::pos2(location.x as f32, location.y as f32))
    }

    fn accessibility_permission_status(&self) -> AccessibilityPermissionStatus {
        if unsafe { AXIsProcessTrusted() } {
            AccessibilityPermissionStatus::Granted
        } else {
            AccessibilityPermissionStatus::NotGranted
        }
    }

    fn request_accessibility_permission(&self) -> AccessibilityPermissionStatus {
        let prompt_key = unsafe { CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt) };
        let prompt_value = CFBoolean::true_value();
        let options: CFDictionary<CFString, CFBoolean> =
            CFDictionary::from_CFType_pairs(&[(prompt_key, prompt_value)]);

        if unsafe { AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef()) } {
            AccessibilityPermissionStatus::Granted
        } else {
            AccessibilityPermissionStatus::NotGranted
        }
    }

    fn integration_display_name(&self, bundle_id: &str) -> String {
        app_catalog::integration_display_name(bundle_id)
    }

    fn installed_application_bundle_ids(&self) -> Result<Vec<String>, String> {
        let ids = app_catalog::installed_application_bundle_ids()?;
        Ok(ids.iter().cloned().collect())
    }

    fn application_icon_png(&self, bundle_id: &str) -> Result<Vec<u8>, String> {
        let bundle_id = bundle_id.trim();

        if bundle_id.is_empty() {
            return Err("Bundle ID cannot be empty.".to_string());
        }

        if let Some(icon_png) = self
            .application_icon_cache
            .lock()
            .map_err(|error| format!("Failed to read application icon cache: {error}"))?
            .get(bundle_id)
            .cloned()
        {
            return Ok(icon_png);
        }

        let icon_png = app_icons::application_icon_png(bundle_id)?;
        self.application_icon_cache
            .lock()
            .map_err(|error| format!("Failed to update application icon cache: {error}"))?
            .insert(bundle_id.to_string(), icon_png.clone());

        Ok(icon_png)
    }

    fn launch_app_bundle(&self, bundle_id: &str) -> Result<(), String> {
        let bundle_id: &str = bundle_id;
        let bundle_id = bundle_id.trim();
        if bundle_id.is_empty() {
            return Err("Bundle ID cannot be empty.".to_string());
        }
        Command::new("open")
            .arg("-b")
            .arg(bundle_id)
            .spawn()
            .map_err(|error| format!("Failed to launch {bundle_id}: {error}"))?;
        Ok(())
    }

    fn search_apps(&self, query: &str) -> Result<Vec<AppSearchResult>, String> {
        let list = app_catalog::installed_application_search_results()?;

        let query = query.trim();

        if query.is_empty() {
            return Ok(list.to_vec());
        }

        if let Some(result) = list
            .iter()
            .find(|result| result.bundle_id == query)
            .cloned()
        {
            return Ok(vec![result]);
        }

        let lower_query = query.to_lowercase();
        Ok(list
            .iter()
            .filter(|result| {
                result.name.to_lowercase().contains(&lower_query)
                    || result.bundle_id.to_lowercase().contains(&lower_query)
            })
            .cloned()
            .collect())
    }
}

/// `None` for a process that has ended or has no bundle ID.
fn bundle_identifier_for_pid(pid: pid_t) -> Option<String> {
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
    if app.isTerminated() {
        return None;
    }
    Some(app.bundleIdentifier()?.to_string())
}

/// Adds a duration to an instant without panicking on overflow.
fn instant_after(now: Instant, duration: Duration) -> Instant {
    now.checked_add(duration).unwrap_or(now)
}

#[cfg(test)]
mod input_policy_tests {
    use super::*;

    #[test]
    fn disabled_input_source_hides_and_clears_before_reading_the_app() {
        let mut broker =
            MacBroker::new(|_| panic!("must not resolve an app")).with_input_policy(|| false);
        assert!(broker.should_hide_overlay());
        let boxes = broker.get_boxes(&mut |_, _| panic!("must not lint text"));
        assert!(boxes.is_some_and(|boxes| boxes.is_empty()));
    }

    #[test]
    fn switching_process_invalidates_even_when_ax_focus_is_unavailable() {
        use std::{cell::Cell, rc::Rc};
        let changes = Rc::new(Cell::new(0));
        let observed = changes.clone();
        let mut broker =
            MacBroker::new(|_| true).with_focus_change(move || observed.set(observed.get() + 1));
        for pid in [11, 11, 22, 22] {
            broker.resolve_target(pid, |_| None);
        }
        assert_eq!(changes.get(), 2);
    }

    #[test]
    fn a_process_number_used_by_another_app_gives_that_app() {
        let mut broker = MacBroker::new(|id| id == "com.example.ticked");
        let mut app = |id: Option<&str>| broker.enabled_app(11, |_| id.map(str::to_owned));
        assert_eq!(
            app(Some("com.example.ticked")).as_deref(),
            Some("com.example.ticked")
        );
        assert_eq!(app(Some("com.example.other")), None);
        assert_eq!(app(None), None);
        assert!(app(Some("com.example.ticked")).is_some());
    }

    #[test]
    fn a_process_that_ended_has_no_app() {
        let mut child = Command::new("/usr/bin/true").spawn().unwrap();
        child.wait().unwrap();
        assert_eq!(bundle_identifier_for_pid(child.id() as pid_t), None);
    }
}
