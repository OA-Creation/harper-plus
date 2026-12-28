//! Which AI service answers and what is wrong with the others, for the menu bar and the settings
//! window. The highlighter process knows it and reports it to the main process.

use harper_ai_client::Failure;
use serde::{Deserialize, Serialize};
use std::{
    sync::Mutex as StdMutex,
    time::{SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Manager};

use crate::config::{AiServiceEntry, Config};
use crate::llm_worker::lock;
use crate::ui_language::UiLanguage;
use crate::ui_text::{fill, tr_in};

/// What the highlighter knows about a service that is on. It goes to the main process, so it has no
/// text of the user and no key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiServiceState {
    /// The one of its [`AiServiceEntry`].
    pub id: String,
    /// Why Harper uses another service for now.
    pub trouble: Option<AiTrouble>,
    /// When it answered, in milliseconds since 1970, if no other service answered later.
    pub answered_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiTrouble {
    pub failure: Failure,
    /// In milliseconds since 1970.
    pub at: u64,
}

pub fn milliseconds(time: SystemTime) -> u64 {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    since.as_millis() as u64
}

/// The last report of the highlighter, while it runs.
#[derive(Default)]
pub struct AiStatus(StdMutex<Option<Vec<AiServiceState>>>);

impl AiStatus {
    /// Keeps a report, and updates the menu if its lines change.
    pub fn report(app: &AppHandle, states: Option<Vec<AiServiceState>>) {
        let menu_app = app.clone();
        // Everything that changes the menu waits for its turn there.
        let result = app.run_on_main_thread(move || {
            let status = menu_app.state::<Self>();
            let before = std::mem::replace(&mut *lock(&status.0), states.clone());
            let config = menu_app.state::<std::sync::Arc<tokio::sync::Mutex<Config>>>();
            let config = config.blocking_lock();
            if menu_lines(&config, before.as_deref()) != menu_lines(&config, states.as_deref()) {
                let _ = crate::tray::update_tray_menu(&menu_app, &config)
                    .inspect_err(|error| tracing::error!("Could not update the menu: {error}"));
            }
        });
        if let Err(error) = result {
            tracing::error!("Could not show the AI services: {error}");
        }
    }

    pub fn menu_lines(&self, config: &Config) -> Vec<String> {
        menu_lines(config, lock(&self.0).as_deref())
    }
}

/// The service in use and what is wrong with those before it. Empty with fewer than two services,
/// because then there is nothing to tell apart, and while Harper is paused.
fn menu_lines(config: &Config, states: Option<&[AiServiceState]>) -> Vec<String> {
    let services = config.ai_services_in_use();
    let Some(states) = states.filter(|_| services.len() > 1) else {
        return Vec::new();
    };
    let language = config.ui_language;
    let trouble = |entry: &AiServiceEntry| {
        let state = states.iter().find(|state| state.id == entry.id)?;
        Some(state.trouble.as_ref()?.failure)
    };
    let mut lines = Vec::new();
    for entry in &services {
        let Some(failure) = trouble(entry) else {
            let line = tr_in(language, "AI uses {name}");
            lines.insert(0, fill(line, &[("name", &entry.name)]));
            break;
        };
        lines.push(trouble_text(language, failure, entry));
    }
    lines
}

fn trouble_text(language: UiLanguage, failure: Failure, entry: &AiServiceEntry) -> String {
    let text = match failure {
        Failure::Offline if entry.is_local() => "“{name}” is not running",
        Failure::Offline => "Cannot connect to “{name}”",
        Failure::Timeout => "“{name}” is too slow",
        Failure::Credentials => "The key of “{name}” does not work",
        Failure::NotFound => "“{name}” does not have this model",
        Failure::Balance => "“{name}” has no credit left",
        Failure::RateLimit | Failure::Paused => "“{name}” is at its usage limit",
        Failure::Permission | Failure::Request => "“{name}” refused the request",
        Failure::Response => "Harper cannot read the answers of “{name}”",
        Failure::Server => "“{name}” has an error",
        Failure::Elsewhere => "“{name}” runs its model in another place",
    };
    fill(tr_in(language, text), &[("name", &entry.name)])
}

#[cfg(test)]
#[path = "ai_status_tests.rs"]
mod tests;
