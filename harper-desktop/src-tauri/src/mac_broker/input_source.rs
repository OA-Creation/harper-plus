//! Text Input Sources must be queried on the macOS main thread, and a process sees a switch only
//! after its event loop has run. Reading another app keeps the highlighter from running its loop,
//! so a small watcher process, which does nothing else, reports each switch as it happens.
use crate::latest_source::{LatestSource, report};
use crate::llm_worker::SendPermission;
use core_foundation::{
    array::{CFArray, CFArrayRef},
    base::{CFType, CFTypeRef, TCFType},
    boolean::CFBoolean,
    dictionary::{CFDictionary, CFDictionaryRef},
    string::{CFString, CFStringRef},
};
use core_foundation_sys::runloop::{
    CFRunLoopRunInMode, kCFRunLoopDefaultMode, kCFRunLoopRunHandledSource,
};
use objc2::MainThreadMarker;
use std::{
    cell::Cell,
    collections::HashSet,
    io::{self, BufRead, BufReader, Read, Write},
    pin::Pin,
    process::{Command, Stdio},
    rc::Rc,
    sync::{Once, mpsc},
    thread,
    time::{Duration, SystemTime},
};

static LATEST: LatestSource = LatestSource::new();
const REPORT_INTERVAL: Duration = Duration::from_secs(1);
/// How long an AI request waits for a new report.
const CONFIRM_LIMIT: Duration = Duration::from_secs(2);
const MAX_SILENCE: Duration = Duration::from_secs(3);
/// On a busy Mac a healthy watcher can fall silent for seconds, and a new one takes even longer.
const GIVE_UP: Duration = Duration::from_secs(20);

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyInputSourceCategory: CFStringRef;
    static kTISCategoryKeyboardInputSource: CFStringRef;
    static kTISPropertyInputSourceIsSelectCapable: CFStringRef;
    static kTISPropertyInputSourceID: CFStringRef;
    static kTISPropertyLocalizedName: CFStringRef;

    fn TISCreateInputSourceList(filter: CFDictionaryRef, include_all_installed: u8) -> CFArrayRef;
    fn TISCopyCurrentKeyboardInputSource() -> CFTypeRef;
    fn TISGetInputSourceProperty(source: CFTypeRef, key: CFStringRef) -> CFTypeRef;
}

#[derive(Debug, serde::Serialize)]
pub struct InputSource {
    pub id: String,
    pub name: String,
}

fn string_property(source: &CFType, key: CFStringRef) -> Option<String> {
    // TIS owns property values. Retain the string until we have copied it.
    let value = unsafe { TISGetInputSourceProperty(source.as_CFTypeRef(), key) };
    if value.is_null() {
        return None;
    }
    let value = unsafe { CFString::wrap_under_get_rule(value.cast()) }.to_string();
    (!value.is_empty()).then_some(value)
}

fn source_id(source: &CFType) -> Option<String> {
    string_property(source, unsafe { kTISPropertyInputSourceID })
}

pub fn enabled_sources(_: MainThreadMarker) -> Vec<InputSource> {
    // Exclude palettes and parent input methods whose individual modes are selectable.
    let filter = unsafe {
        CFDictionary::from_CFType_pairs(&[
            (
                CFString::wrap_under_get_rule(kTISPropertyInputSourceCategory),
                CFString::wrap_under_get_rule(kTISCategoryKeyboardInputSource).as_CFType(),
            ),
            (
                CFString::wrap_under_get_rule(kTISPropertyInputSourceIsSelectCapable),
                CFBoolean::true_value().as_CFType(),
            ),
        ])
    };
    let list = unsafe { TISCreateInputSourceList(filter.as_concrete_TypeRef(), 0) };
    if list.is_null() {
        return Vec::new();
    }
    // The Create rule gives us the array, which retains the input sources.
    let sources = unsafe { CFArray::<CFType>::wrap_under_create_rule(list) };
    let mut seen = HashSet::new();
    sources
        .iter()
        .filter_map(|source| {
            let id = source_id(&source)?;
            if !seen.insert(id.clone()) {
                return None;
            }
            let name = string_property(&source, unsafe { kTISPropertyLocalizedName })
                .unwrap_or_else(|| id.clone());
            Some(InputSource { id, name })
        })
        .collect()
}

/// The current source, if this process and the watcher agree on it. Needs `start_watcher`.
pub fn current_id(main_thread: MainThreadMarker) -> Option<String> {
    LATEST.confirm(local_id(main_thread))
}

/// Allows sending text to the AI service while the watcher reports the source with this ID.
pub struct WhileSource(pub String);

impl SendPermission for WhileSource {
    fn still_given(&self) -> bool {
        LATEST.is(&self.0)
    }

    fn confirm(&self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        // If the question gets lost, the next regular report answers it.
        let ask = super::notifications::post_source_asked;
        Box::pin(LATEST.ask(&self.0, ask, CONFIRM_LIMIT))
    }
}

/// Keeps a watcher process running. While there is none, `current_id` returns nothing.
pub fn start_watcher() {
    static START: Once = Once::new();
    START.call_once(|| {
        thread::spawn(|| {
            loop {
                if let Err(error) = follow_watcher() {
                    eprintln!("input source watcher failed: {error}");
                }
                thread::sleep(Duration::from_secs(1));
            }
        });
    });
}

fn follow_watcher() -> io::Result<()> {
    // The watcher ends when its input closes, so it cannot outlive this process.
    let mut child = Command::new(std::env::current_exe()?)
        .arg("input-source-watcher")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    if let Some(output) = child.stdout.take() {
        let (sender, reports) = mpsc::channel();
        // Ends once the watcher is killed below, which closes its output.
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        LATEST.follow(reports, MAX_SILENCE, GIVE_UP);
    }
    let _ = child.kill();
    child.wait().map(|_| ())
}

/// Runs as the watcher process: prints the current source after each switch, when asked, and at
/// least once per `REPORT_INTERVAL`, which shows that it is not stuck.
pub fn run_watcher() {
    let main_thread = MainThreadMarker::new().expect("the watcher runs on the main thread");
    thread::spawn(|| {
        let _ = io::stdin().read_to_end(&mut Vec::new());
        std::process::exit(0);
    });
    // Makes the notification wake the loop below, which then reports the source.
    let _observer = super::notifications::observe_selected_source(|| {});
    let asked = Rc::new(Cell::new(false));
    let set_asked = asked.clone();
    // A question comes the same way as a switch. Stopping the loop from another thread instead
    // could end the drain below while a switch is still queued.
    let _question = super::notifications::observe_source_asked(move || set_asked.set(true));
    loop {
        asked.set(false);
        let read_at = SystemTime::now();
        // This process may have been stuck since the wait below. Take in every switch that is
        // already queued, so that the time above is not newer than the source.
        while run_loop_once(Duration::ZERO) == kCFRunLoopRunHandledSource {}
        let id = local_id(main_thread).unwrap_or_default();
        let mut output = io::stdout().lock();
        if writeln!(output, "{}", report(&id, read_at))
            .and_then(|()| output.flush())
            .is_err()
        {
            return;
        }
        drop(output);
        // A question that came during the drain is newer than `read_at`.
        if !asked.get() {
            run_loop_once(REPORT_INTERVAL);
        }
    }
}

/// Returns after one event or after `wait`.
fn run_loop_once(wait: Duration) -> i32 {
    unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, wait.as_secs_f64(), 1) }
}

fn local_id(_: MainThreadMarker) -> Option<String> {
    let source = unsafe { TISCopyCurrentKeyboardInputSource() };
    if source.is_null() {
        return None;
    }
    // Balance the Copy even when the ID is unavailable.
    let source = unsafe { CFType::wrap_under_create_rule(source) };
    source_id(&source)
}

pub fn allows_checking(selected: &[String], current: Option<&str>) -> bool {
    current.is_some_and(|id| !id.is_empty() && selected.iter().any(|item| item == id))
}

#[cfg(test)]
mod tests {
    use super::allows_checking;

    const ABC: &str = "com.apple.keylayout.ABC";
    const WECHAT: &str = "com.tencent.inputmethod.wetype";

    #[test]
    fn selection_uses_exact_ids_and_respects_removal() {
        let mut selected = vec![ABC.to_owned(), WECHAT.to_owned()];
        assert!(allows_checking(&selected, Some(WECHAT)));
        selected.pop();
        assert!(!allows_checking(&selected, Some(WECHAT)));
        assert!(allows_checking(&selected, Some(ABC)));
    }

    #[test]
    fn parent_input_method_and_selectable_modes_are_distinct() {
        let pinyin = "com.tencent.inputmethod.wetype.pinyin";
        let selected = [pinyin.to_owned()];
        assert!(allows_checking(&selected, Some(pinyin)));
        assert!(!allows_checking(&selected, Some(WECHAT)));
        assert!(!allows_checking(&[WECHAT.to_owned()], Some(pinyin)));
        assert!(!allows_checking(
            &selected,
            Some("com.tencent.inputmethod.wetype.wubi")
        ));
    }

    #[test]
    fn empty_selection_pauses_every_source() {
        assert!(!allows_checking(&[], Some(ABC)));
        assert!(!allows_checking(&[], Some(WECHAT)));
    }

    #[test]
    fn newly_enabled_layout_is_not_implicitly_selected() {
        let selected = [ABC.to_owned()];
        assert!(!allows_checking(&selected, Some("com.apple.keylayout.US")));
    }

    #[test]
    fn unavailable_or_invalid_id_pauses_checking() {
        let selected = [ABC.to_owned(), String::new()];
        assert!(!allows_checking(&selected, None));
        assert!(!allows_checking(&selected, Some("")));
    }
}
