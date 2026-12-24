use objc2_foundation::{NSActivityOptions, NSProcessInfo, ns_string};

/// Keeps macOS from slowing this process down while it shows no window. An input source that is not
/// checked hides every overlay, and Harper must still notice the switch back at once.
pub fn opt_out() {
    let activity = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
        NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
        ns_string!("Following the input source"),
    );
    // The activity ends when its token is released, so keep it until the process ends.
    std::mem::forget(activity);
}
