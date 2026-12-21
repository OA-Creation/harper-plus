//! Resume checking after a late macOS permission grant (harperSwift d65a9e19).
use crate::PlatformBroker;
use crate::config::Config;
use crate::highlighter_service::HighlighterService;
use crate::os_broker::{AccessibilityPermissionStatus, OsBroker};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tokio::sync::Mutex;

#[derive(Debug, PartialEq)]
enum Action {
    Wait,
    Start,
    Done,
}

fn action(enabled: bool, running: bool, status: AccessibilityPermissionStatus) -> Action {
    if !enabled || running {
        return Action::Done;
    }
    match status {
        AccessibilityPermissionStatus::Granted => Action::Start,
        AccessibilityPermissionStatus::NotGranted => Action::Wait,
        AccessibilityPermissionStatus::Unsupported => Action::Done,
    }
}

pub fn start(app: AppHandle) {
    app.state::<tokio::runtime::Runtime>()
        .spawn(watch(app.clone()));
}

async fn watch(app: AppHandle) {
    let service = app.state::<HighlighterService>();
    let broker = app.state::<RwLock<PlatformBroker>>();
    let config = app.state::<Arc<Mutex<Config>>>();
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let Ok(status) = broker
            .read()
            .map(|broker| broker.accessibility_permission_status())
        else {
            return;
        };
        let running = service.is_running();
        // Serialize the enabled check and start with a settings stop request.
        let config = config.lock().await;
        match action(config.highlighter_service_enabled, running, status) {
            Action::Wait => continue,
            Action::Done => return,
            Action::Start => {
                if let Err(error) = service.start() {
                    eprintln!("Could not start highlighter after Accessibility grant: {error}");
                }
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AccessibilityPermissionStatus::*;

    #[test]
    fn waits_for_access_and_starts_once() {
        assert_eq!(action(true, false, NotGranted), Action::Wait);
        assert_eq!(action(true, false, Granted), Action::Start);
        assert_eq!(action(true, true, Granted), Action::Done);
    }

    #[test]
    fn stops_waiting_when_disabled_or_unsupported() {
        assert_eq!(action(false, false, NotGranted), Action::Done);
        assert_eq!(action(false, false, Granted), Action::Done);
        assert_eq!(action(true, false, Unsupported), Action::Done);
    }
}
