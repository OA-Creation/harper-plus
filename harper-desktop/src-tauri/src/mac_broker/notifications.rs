//! Distributed notifications carry invalidations only. The child fetches trusted values over IPC.
use core_foundation::{base::TCFType, string::CFString};
use core_foundation_sys::{
    dictionary::CFDictionaryRef,
    notification_center::{
        CFNotificationCenterAddObserver, CFNotificationCenterGetDistributedCenter,
        CFNotificationCenterPostNotification, CFNotificationCenterRef,
        CFNotificationCenterRemoveEveryObserver, CFNotificationName,
        CFNotificationSuspensionBehaviorDeliverImmediately,
    },
};
use std::{ffi::c_void, ptr};

const SOURCE_ASKED: &str = "com.klaragraff.harper.input-source-asked";
const SETTINGS_CHANGED: &str = "com.klaragraff.harper.input-source-settings-changed";

pub fn post_settings_changed() {
    post(SETTINGS_CHANGED);
}

/// Asks every input source watcher for a report.
pub fn post_source_asked() {
    post(SOURCE_ASKED);
}

fn post(name: &'static str) {
    let name = CFString::new(name);
    unsafe {
        CFNotificationCenterPostNotification(
            CFNotificationCenterGetDistributedCenter(),
            name.as_concrete_TypeRef(),
            ptr::null(),
            ptr::null(),
            1,
        );
    }
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISNotifySelectedKeyboardInputSourceChanged: CFNotificationName;
    static kTISNotifyEnabledKeyboardInputSourcesChanged: CFNotificationName;
}

pub fn observe_selected_source(callback: impl Fn() + 'static) -> Observer {
    let name =
        unsafe { CFString::wrap_under_get_rule(kTISNotifySelectedKeyboardInputSourceChanged) };
    Observer::new(name, callback)
}

pub fn observe_enabled_sources(callback: impl Fn() + 'static) -> Observer {
    let name =
        unsafe { CFString::wrap_under_get_rule(kTISNotifyEnabledKeyboardInputSourcesChanged) };
    Observer::new(name, callback)
}

pub fn observe_source_asked(callback: impl Fn() + 'static) -> Observer {
    Observer::new(CFString::new(SOURCE_ASKED), callback)
}

pub fn observe_settings(callback: impl Fn() + 'static) -> Observer {
    Observer::new(CFString::new(SETTINGS_CHANGED), callback)
}

pub struct Observer {
    callback: Box<Box<dyn Fn()>>,
    _main_thread: objc2::MainThreadMarker,
}

impl Observer {
    fn new(name: CFString, callback: impl Fn() + 'static) -> Self {
        let observer = Self {
            callback: Box::new(Box::new(callback)),
            _main_thread: objc2::MainThreadMarker::new().expect("observe on the main run loop"),
        };
        // The outer box gives the trait object a stable address across moves of the guard.
        unsafe {
            CFNotificationCenterAddObserver(
                CFNotificationCenterGetDistributedCenter(),
                observer.context(),
                receive,
                name.as_concrete_TypeRef(),
                ptr::null(),
                CFNotificationSuspensionBehaviorDeliverImmediately,
            );
        }
        observer
    }

    fn context(&self) -> *const c_void {
        ptr::from_ref(self.callback.as_ref()).cast()
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        unsafe {
            CFNotificationCenterRemoveEveryObserver(
                CFNotificationCenterGetDistributedCenter(),
                self.context(),
            );
        }
    }
}

extern "C" fn receive(
    _: CFNotificationCenterRef,
    context: *mut c_void,
    _: CFNotificationName,
    _: *const c_void,
    _: CFDictionaryRef,
) {
    // Distributed notifications run on the main run loop. The guard unregisters before drop.
    let callback = unsafe { &*context.cast::<Box<dyn Fn()>>() };
    callback();
}
