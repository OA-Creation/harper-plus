// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod debug_broker;
pub mod fix_all;
mod llm_worker;
mod tray;
mod windows;

use self::debug_broker::DebugBroker;
use self::highlighter::{AiLint, Highlighter, StripAction, StripContent};
use self::highlighter_service::HighlighterService;
use self::tray::set_up_tray_menu;
use crate::ai_services::ServiceTransport;
use crate::args::{Args, Command};
use crate::communication::{Client, ProtocolError};
use crate::config::{Config, Integration, OnboardingState, RewriteSettings};
use crate::debounce::{DebounceState, DebounceStatus};
use crate::llm_worker::{LlmCheckRequest, LlmWorker, merge_llm_lints, platform_transport};
use clap::Parser;
use harper_core::{
    DictWordMetadata, Document, IgnoredLints,
    linting::{Lint, LintGroup},
    spell::MergedDictionary,
};
use harper_llm::fix_all::VisibleLint;
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::stderr;
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex as StdMutex, RwLock},
};
use tauri::Manager as _;
use tracing::{Level, error};
use tracing_subscriber::FmtSubscriber;

use crate::os_broker::{AccessibilityPermissionStatus, OsBroker, TextCursor};
use crate::ui_language::UiLanguage;
use tokio::{
    io::{Stdin, Stdout},
    runtime::{Builder, Runtime},
    sync::Mutex,
};

#[cfg(target_os = "macos")]
mod accessibility_watch;
mod ai_model_commands;
mod ai_route;
mod ai_service_commands;
mod ai_services;
mod ai_status;
mod app_restart;
mod args;
pub mod color;
mod commands;
pub mod communication;
pub mod config;
mod debounce;
mod desktop_updater;
pub mod highlighter;
pub mod highlighter_service;
#[cfg(any(target_os = "macos", test))]
mod latest_source;
mod launch_at_login;
pub mod lint_kind_color;
mod os_broker;
#[cfg(any(target_os = "macos", test))]
mod read_gate;
pub mod rect;
mod rewrite_worker;
mod rule_chinese;
mod single_instance;
pub mod ui_language;
pub mod ui_text;

#[cfg(target_os = "macos")]
mod mac_broker;

#[cfg(target_os = "windows")]
mod windows_broker;
#[cfg(any(target_os = "macos", test))]
mod write_back;

#[derive(Debug, Clone, Serialize)]
struct IntegrationView {
    bundle_id: String,
    enabled: bool,
    ai_enabled: bool,
    display_name: String,
}

#[cfg(target_os = "macos")]
pub(crate) type PlatformBroker = mac_broker::MacBroker;

#[cfg(target_os = "windows")]
pub(crate) type PlatformBroker = windows_broker::WindowsBroker;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) type PlatformBroker = os_broker::NoopBroker;

/// Creates the process-local platform broker.
///
/// The Tauri process stores its single broker as managed state, while the highlighter subprocess
/// creates its own broker because it is a separate process.
fn platform_broker(
    is_integration_enabled: impl FnMut(&str) -> bool + Send + Sync + 'static,
) -> PlatformBroker {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        PlatformBroker::new(is_integration_enabled)
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = is_integration_enabled;
        PlatformBroker::default()
    }
}

fn warm_app_search_cache(app: tauri::AppHandle) {
    tauri::async_runtime::spawn_blocking(move || {
        let broker = app.state::<RwLock<PlatformBroker>>();
        let result = broker
            .read()
            .map_err(|error| format!("failed to read platform broker: {error}"))
            .and_then(|broker| broker.search_apps("").map(|_| ()));

        if let Err(error) = result {
            eprintln!("failed to warm app search cache: {error}");
        }
    });
}

pub fn main() {
    let subscriber = FmtSubscriber::builder()
        .map_writer(move |_| stderr)
        .with_ansi(false)
        .with_max_level(Level::WARN)
        .finish();

    tracing::subscriber::set_global_default(subscriber)
        .expect("Unable to set up tracing subscriber.");

    let args = Args::parse();

    match args.command {
        Some(Command::Highlighter { no_parent }) => run_highlighter(!no_parent),
        Some(Command::PopupDebug) => popup_debug(),
        #[cfg(target_os = "macos")]
        Some(Command::InputSourceWatcher) => mac_broker::input_source::run_watcher(),
        #[cfg(not(target_os = "macos"))]
        Some(Command::InputSourceWatcher) => eprintln!("only available on macOS"),
        None => run_tauri(),
    }
}

pub fn run_tauri() {
    // Before loading the settings, which a second copy could overwrite.
    let _instance = match Config::folder_path()
        .map(|folder| single_instance::acquire(&folder, single_instance::RESTART_GRACE))
    {
        Some(Ok(None)) => {
            eprintln!("Harper is already running.");
            return;
        }
        Some(Ok(lock)) => lock,
        Some(Err(error)) => {
            eprintln!("could not check whether Harper is already running: {error}");
            None
        }
        None => None,
    };

    let async_runtime = Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to build config runtime");

    let (config, is_first_launch) = match async_runtime.block_on(Config::startup()) {
        Ok(loaded) => loaded,
        Err(error) => {
            eprintln!("Harper stopped before starting checks or updates: {error}");
            #[cfg(target_os = "macos")]
            let _ = std::process::Command::new("/usr/bin/osascript")
                .args(["-e", r#"display alert "Harper could not load settings" message "Harper stopped checking and updating. Fix config.json and dictionary.txt, or copy them back from the pre-Plus backup (备份) folder that Harper saved, if it is there. Then open Harper again." buttons {"Quit", "Show Folder"} default button "Quit""#,
                       "-e", r#"if button returned of result is "Show Folder" then tell application "Finder" to open folder "harper-desktop" of (path to application support from user domain)"#])
                .status();
            return;
        }
    };

    let show_onboarding = config.onboarding_state != OnboardingState::Complete;
    let broker = platform_broker(|_| false);

    let should_start_highlighter = config.highlighter_service_enabled
        && broker.accessibility_permission_status() == AccessibilityPermissionStatus::Granted;
    #[cfg(target_os = "macos")]
    let waiting_for_access = config.highlighter_service_enabled && !should_start_highlighter;
    let config = Arc::new(Mutex::new(config));

    let app = tauri::Builder::default()
        .manage(config.clone())
        .manage(desktop_updater::DesktopUpdater::default())
        .manage(RwLock::new(broker))
        .manage(async_runtime)
        .manage(ai_status::AiStatus::default())
        .plugin(launch_at_login::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_os::init())
        .invoke_handler(commands::application_message_handler())
        .setup(move |app| {
            app.handle()
                .plugin(tauri_plugin_updater::Builder::new().build())?;

            let highlighter_service = HighlighterService::new(config, app.handle().clone());
            if should_start_highlighter {
                let _ = highlighter_service
                    .start()
                    .inspect_err(|err| error!("Unable to start highlighter: {err}"));
            }
            app.manage(highlighter_service);

            #[cfg(target_os = "macos")]
            let _ = launch_at_login::refresh(app.handle())
                .inspect_err(|err| error!("Could not update the login entry: {err}"));

            set_up_tray_menu(app.handle())?;
            warm_app_search_cache(app.handle().clone());
            desktop_updater::start_auto_updates(app.handle().clone());

            if is_first_launch || show_onboarding {
                windows::show_settings_window(app.handle())?;
            }

            #[cfg(target_os = "macos")]
            if waiting_for_access {
                accessibility_watch::start(app.handle().clone());
                if !is_first_launch && !show_onboarding {
                    windows::show_settings_window(app.handle())?;
                }
            }

            #[cfg(target_os = "macos")]
            windows::sync_dock_visibility(app.handle(), None)?;

            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    #[cfg(target_os = "macos")]
    let _sources_observer = {
        use tauri::Emitter;
        let handle = app.handle().clone();
        mac_broker::notifications::observe_enabled_sources(move || {
            let _ = handle.emit("input-sources-changed", ());
        })
    };
    app.run(|_app, event| {
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::Destroyed,
            ..
        } = &event
        {
            let _ = windows::sync_dock_visibility(_app, Some(label))
                .inspect_err(|err| error!("Could not update Dock visibility: {err}"));
        }

        // Keep the tray and service alive after the last window closes, but allow Quit.
        if let tauri::RunEvent::ExitRequested {
            code: None, api, ..
        } = event
        {
            api.prevent_exit();
        }
    });
}

pub fn popup_debug() {
    let highlighter = Highlighter::new(
        DebugBroker,
        |_, _| BTreeMap::new(),
        |_, _| fix_all::FixAllList::default(),
        |_, _| None,
        || {},
        || {},
        |_, _| {},
        |_| {},
        |_| {},
        || false,
        || {},
        |_| None,
        |_, _| {},
    )
    .unwrap();
    highlighter.run_window_for_each_monitor().unwrap();
}

/// Run as a highlighter process.
/// Can configure whether to run standalone, or with a parent Tauri process
pub fn run_highlighter(has_parent: bool) {
    let client = Arc::new(StdMutex::new(Client::current_process()));
    let sync_runtime = Arc::new(
        Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("failed to build highlighter protocol runtime"),
    );

    let startup_config = if has_parent {
        fetch_highlighter_config(
            &mut client.lock().expect("IPC client lock poisoned"),
            &sync_runtime,
        )
    } else {
        // The saved settings are not loaded here, so they cannot confirm that AI may be used.
        let mut config = Config::default();
        config.ai_settings.enabled = false;
        Ok(config)
    };

    let startup_config = match startup_config {
        Ok(config) => config,
        Err(error) => {
            eprintln!("failed to hydrate highlighter config: {error}");
            let mut fallback = Config::new();
            fallback.input_source_ids.clear();
            fallback
        }
    };

    set_popup_language(startup_config.ui_language);
    let startup_linter = startup_config.create_linter();
    let ignored_lints = Rc::new(RefCell::new(startup_config.ignored_lints.clone()));
    let dictionary = Rc::new(RefCell::new(startup_config.create_dictionary()));
    let integrations = Arc::new(StdMutex::new(IntegrationState {
        integrations: startup_config.integrations.clone(),
        auto_enable_new_apps: startup_config.auto_enable_new_apps,
    }));
    let debounce_ms = Rc::new(RefCell::new(startup_config.debounce_ms));
    let linter = Rc::new(RefCell::new(startup_linter));
    let config_snapshot = Rc::new(RefCell::new(startup_config));

    let integration_client = client.clone();
    let integration_runtime = sync_runtime.clone();
    let is_integration_enabled = integration_callback(integrations.clone(), move |bundle_id| {
        if !has_parent {
            return true;
        }
        match integration_runtime.block_on(
            integration_client
                .lock()
                .expect("IPC client lock poisoned")
                .resolve_integration(bundle_id),
        ) {
            Ok(enabled) => enabled,
            Err(error) => {
                eprintln!("failed to register integration: {error}");
                false
            }
        }
    });
    let broker = platform_broker(is_integration_enabled);

    let lint_ignored_lints = ignored_lints.clone();
    let lint_linter = linter.clone();
    let lint_dictionary = dictionary.clone();
    let lint_debounce_ms = debounce_ms.clone();
    let lint_debounce_state = Rc::new(RefCell::new(DebounceState::default()));
    let llm_worker = Rc::new(RefCell::new(LlmWorker::new(platform_transport())));

    #[cfg(target_os = "macos")]
    let broker = {
        use mac_broker::input_source::{allows_checking, current_id, start_watcher};
        start_watcher();
        let snapshot = config_snapshot.clone();
        let debounce = lint_debounce_state.clone();
        let was_allowed = std::cell::Cell::new(true);
        let last_source = RefCell::new(None);
        let source_llm_worker = llm_worker.clone();
        let focus_cache = debounce.clone();
        let cursor_snapshot = config_snapshot.clone();
        let cursor_integrations = integrations.clone();
        broker
            .with_text_cursor(move |app_id| {
                cursor_snapshot.borrow().rewrites.is_shown()
                    && ai_enabled_for_app(&cursor_integrations, app_id)
            })
            .with_focus_change(move || focus_cache.borrow_mut().pause())
            .with_input_policy(move || {
                let current = objc2::MainThreadMarker::new().and_then(current_id);
                let allowed =
                    allows_checking(&snapshot.borrow().input_source_ids, current.as_deref());
                if was_allowed.replace(allowed) && !allowed {
                    debounce.borrow_mut().pause();
                }
                if *last_source.borrow() != current {
                    source_llm_worker.borrow_mut().cancel();
                    last_source.replace(current);
                }
                allowed
            })
    };

    let ignore_client = client.clone();
    let ignore_runtime = sync_runtime.clone();
    let ignore_ignored_lints = ignored_lints.clone();

    let dictionary_client = client.clone();
    let dictionary_runtime = sync_runtime.clone();
    let dictionary_config = config_snapshot.clone();
    let dictionary_linter = linter.clone();
    let dictionary_merged = dictionary.clone();

    let disable_client = client.clone();
    let disable_runtime = sync_runtime.clone();
    let disable_linter = linter.clone();

    let settings_client = client.clone();
    let settings_runtime = sync_runtime.clone();

    let refresh_client = client.clone();
    let refresh_runtime = sync_runtime.clone();
    let refresh_ignored_lints = ignored_lints.clone();
    let refresh_snapshot = config_snapshot.clone();
    let refresh_dictionary = dictionary.clone();
    let refresh_debounce_state = lint_debounce_state.clone();
    let refresh_integrations = integrations.clone();
    let refresh_debounce_ms = debounce_ms.clone();
    let refresh_linter = linter.clone();

    let ignore_cache = lint_debounce_state.clone();
    let dictionary_cache = lint_debounce_state.clone();
    let disable_cache = lint_debounce_state.clone();
    let lint_config = config_snapshot.clone();
    let lint_integrations = integrations.clone();
    let lint_llm_worker = llm_worker.clone();
    let lint_text = move |app_id: &str, text: &str| {
        let debounce_ms = *lint_debounce_ms.borrow();
        let mut debounce_state = lint_debounce_state.borrow_mut();

        let mut organized_lints = match debounce_state.status(text, debounce_ms) {
            DebounceStatus::Cached(lints) => lints,
            DebounceStatus::Ready => {
                let dictionary = lint_dictionary.borrow();
                let doc = Document::new_markdown_default(text, &*dictionary);
                let mut organized_lints = lint_linter.borrow_mut().organized_lints(&doc);

                remove_dismissed(&mut organized_lints, &lint_ignored_lints.borrow(), text);

                debounce_state.store_lints(text, &organized_lints);

                organized_lints
            }
        };

        let mut llm_worker = lint_llm_worker.borrow_mut();
        if !ai_enabled_for_app(&lint_integrations, app_id) {
            llm_worker.cancel();
            return organized_lints;
        }
        let config = lint_config.borrow();
        let llm_lints = llm_worker.lints(
            LlmCheckRequest {
                text,
                local_debounce: std::time::Duration::from_millis(debounce_ms),
                services: &config.ai_services_in_use(),
                key_changes: config.ai_key_changes,
                dialect: config.dialect,
                dictionary: &config.mutable_dictionary,
            },
            &lint_ignored_lints.borrow(),
        );
        merge_llm_lints(&mut organized_lints, llm_lints);

        organized_lints
    };
    let fix_llm_worker = llm_worker.clone();
    let plan_fix_all = move |text: &str, visible: &[VisibleLint]| {
        let worker = fix_llm_worker.borrow();
        let agreed = visible
            .iter()
            .filter_map(|visible| {
                Some(VisibleLint {
                    rule_name: visible.rule_name.clone(),
                    lint: worker.agreed_fix(text, &visible.lint)?,
                })
            })
            .collect();
        fix_all::plan(
            text,
            visible,
            agreed,
            &worker.fix_state(text),
            worker.failed(text),
        )
    };
    let match_llm_worker = llm_worker.clone();
    let matching_ai_lint = move |text: &str, lint: &Lint| {
        let worker = match_llm_worker.borrow();
        let lint = worker.matching_lint(text, lint)?;
        let source = worker.source_of(text, &lint);
        Some(AiLint { lint, source })
    };
    let send_llm_worker = llm_worker.clone();
    #[cfg(target_os = "macos")]
    let send_checks = {
        use mac_broker::input_source::{WhileSource, allows_checking, current_id};
        let snapshot = config_snapshot.clone();
        move || {
            let current = objc2::MainThreadMarker::new().and_then(current_id);
            if allows_checking(&snapshot.borrow().input_source_ids, current.as_deref())
                && let Some(id) = current
            {
                send_llm_worker.borrow_mut().send(WhileSource(id));
            }
        }
    };
    #[cfg(not(target_os = "macos"))]
    let send_checks = move || send_llm_worker.borrow_mut().send(|| true);
    let refresh_llm_worker = llm_worker.clone();
    let strip_llm_worker = llm_worker.clone();
    let strip_snapshot = config_snapshot.clone();
    let strip_integrations = integrations.clone();
    let strip_content = move |cursor: Option<&TextCursor>| {
        let mut worker = strip_llm_worker.borrow_mut();
        let config = strip_snapshot.borrow();
        let cursor =
            cursor.filter(|cursor| ai_enabled_for_app(&strip_integrations, &cursor.app_id));
        strip_for_cursor(&mut worker, &config.rewrites, cursor)
    };
    let click_llm_worker = llm_worker.clone();
    let click_snapshot = config_snapshot.clone();
    let click_client = client.clone();
    let click_runtime = sync_runtime.clone();
    let strip_clicked = move |app_id: &str, action: StripAction| {
        let open = match action {
            StripAction::Replace(version) => {
                return click_llm_worker.borrow_mut().rewrite_applied(&version);
            }
            StripAction::Retry => return click_llm_worker.borrow_mut().retry_rewrite(),
            StripAction::Open => true,
            StripAction::Fold => false,
        };
        if !open {
            click_llm_worker.borrow_mut().cancel_rewrite();
        }
        let previous = click_snapshot
            .borrow_mut()
            .rewrites
            .open
            .insert(app_id.to_owned(), open);
        if !has_parent || previous == Some(open) {
            return;
        }
        if let Err(error) = click_runtime.block_on(
            click_client
                .lock()
                .expect("IPC client lock poisoned")
                .set_rewrites_open(app_id, open),
        ) {
            eprintln!("failed to save the folded strip: {error}");
        }
    };
    let cancel_checks = move || llm_worker.borrow_mut().cancel();

    let ignore_lint = move |lint: &Lint, document: &Document| {
        {
            ignore_ignored_lints
                .borrow_mut()
                .ignore_lint(lint, document);
        }

        ignore_cache.borrow_mut().pause();
        let snapshot = ignore_ignored_lints.borrow().clone();
        if let Err(error) = ignore_runtime.block_on(
            ignore_client
                .lock()
                .expect("IPC client lock poisoned")
                .ignore_lint(&snapshot),
        ) {
            eprintln!("failed to sync ignored lints: {error}");
        }
    };

    let add_to_dictionary = move |word: &str| {
        dictionary_cache.borrow_mut().pause();
        let mut config = dictionary_config.borrow_mut();
        config
            .mutable_dictionary
            .append_word_str(word, DictWordMetadata::default());
        config.lint_config = dictionary_linter.borrow().config.clone();
        *dictionary_linter.borrow_mut() = config.create_linter();
        *dictionary_merged.borrow_mut() = config.create_dictionary();

        if let Err(error) = dictionary_runtime.block_on(
            dictionary_client
                .lock()
                .expect("IPC client lock poisoned")
                .add_to_dictionary(word),
        ) {
            eprintln!("failed to sync dictionary update: {error}");
        }
    };

    let disable_rule = move |rule_name: &str| match disable_runtime.block_on(
        disable_client
            .lock()
            .expect("IPC client lock poisoned")
            .disable_rule(rule_name),
    ) {
        Ok(config) => {
            disable_cache.borrow_mut().pause();
            disable_linter.borrow_mut().config.merge_from(config)
        }
        Err(error) => eprintln!("failed to disable rule {rule_name}: {error}"),
    };

    let open_settings = move || {
        if !has_parent {
            eprintln!("cannot open settings without a parent app");
            return;
        }

        if let Err(error) = settings_runtime.block_on(
            settings_client
                .lock()
                .expect("IPC client lock poisoned")
                .open_settings(),
        ) {
            eprintln!("failed to request settings window: {error}");
        }
    };

    let mut reported_states = None;
    let refresh_config = move || {
        if !has_parent {
            return false;
        }

        // Not in the `match`: it would keep the client locked for the report below.
        let fetched = fetch_highlighter_config(
            &mut refresh_client.lock().expect("IPC client lock poisoned"),
            &refresh_runtime,
        );
        match fetched {
            Ok(config) => {
                let states = refresh_llm_worker
                    .borrow()
                    .service_states(&config.ai_services_in_use(), config.ai_key_changes);
                if reported_states.as_ref() != Some(&states) {
                    reported_states = Some(states.clone());
                    if let Err(error) = refresh_runtime.block_on(
                        refresh_client
                            .lock()
                            .expect("IPC client lock poisoned")
                            .report_ai_services(states),
                    ) {
                        eprintln!("failed to report the AI services: {error}");
                    }
                }
                let switched =
                    config.rewrites.is_shown() != refresh_snapshot.borrow().rewrites.is_shown();
                if switched {
                    refresh_llm_worker.borrow_mut().cancel_rewrite();
                }
                // A running check could go on with a service that is now off.
                if may_forbid_sending(&config, &refresh_snapshot.borrow()) {
                    refresh_llm_worker.borrow_mut().cancel();
                }
                if apply_highlighter_config(
                    config,
                    &refresh_ignored_lints,
                    &refresh_snapshot,
                    &refresh_dictionary,
                    &refresh_integrations,
                    &refresh_debounce_ms,
                    &refresh_linter,
                ) {
                    refresh_debounce_state.borrow_mut().pause();
                    // The new settings may forbid sending text that was read before.
                    refresh_llm_worker.borrow_mut().unprepare();
                    return true;
                }
                switched
            }
            Err(error) => {
                eprintln!("failed to refresh highlighter config: {error}");
                std::process::exit(1);
            }
        }
    };

    if let Err(error) = Highlighter::new(
        broker,
        lint_text,
        plan_fix_all,
        matching_ai_lint,
        send_checks,
        cancel_checks,
        ignore_lint,
        add_to_dictionary,
        disable_rule,
        refresh_config,
        open_settings,
        strip_content,
        strip_clicked,
    )
    .and_then(Highlighter::run_window_for_each_monitor)
    {
        eprintln!("failed to run highlighter: {error}");
    }
}

/// Removes the lints that the user dismissed. The hash of a dismissed lint contains what is known
/// about the words next to it, and the popup makes it from the curated words only.
fn remove_dismissed(lints: &mut BTreeMap<String, Vec<Lint>>, ignored: &IgnoredLints, text: &str) {
    if *ignored == IgnoredLints::new() || lints.values().all(Vec::is_empty) {
        return;
    }
    let document = Document::new_markdown_default_curated(text);
    for lints in lints.values_mut() {
        ignored.remove_ignored(lints, &document);
    }
}

/// Highlighter-local app policy snapshot, replaced on each config poll.
/// Also caches discovery decisions (including denials) until the next poll to avoid per-frame IPC.
struct IntegrationState {
    integrations: Vec<Integration>,
    auto_enable_new_apps: bool,
}

/// What the strip shows at `cursor` while the menu switch is on. Only an open strip asks for the
/// two versions.
fn strip_for_cursor<T: ServiceTransport>(
    worker: &mut LlmWorker<T>,
    settings: &RewriteSettings,
    cursor: Option<&TextCursor>,
) -> Option<StripContent> {
    let Some(TextCursor {
        app_id,
        text,
        offset,
        ..
    }) = cursor.filter(|_| settings.is_shown())
    else {
        worker.cancel_rewrite();
        return None;
    };
    // In the corner of the window, the strip starts folded.
    if !settings.open.get(app_id).copied().unwrap_or(false) {
        worker.cancel_rewrite();
        return worker
            .has_rewrite(text, *offset)
            .then_some(StripContent::Folded);
    }
    let view = worker.rewrite(text, *offset)?;
    Some(StripContent::Open {
        among_others: view.sentence.trim() != text.trim(),
        view,
    })
}

/// Whether text from this app may be sent to the AI service. Unknown apps are never allowed.
fn ai_enabled_for_app(state: &StdMutex<IntegrationState>, app_id: &str) -> bool {
    state
        .lock()
        .expect("integration state lock poisoned")
        .integrations
        .iter()
        .any(|item| item.bundle_id == app_id && item.enabled && item.ai_enabled)
}

/// Builds the broker's policy callback. Known apps are checked locally; only unknown apps with
/// automatic enablement on reach `resolve`, which persists registration in the parent process.
/// Harper itself is excluded from discovery, but explicitly configured entries are respected.
/// Standalone callers can approve registration locally without IPC.
fn integration_callback(
    state: Arc<StdMutex<IntegrationState>>,
    mut resolve: impl FnMut(&str) -> bool + Send + Sync + 'static,
) -> impl FnMut(&str) -> bool + Send + Sync + 'static {
    move |bundle_id| {
        let bundle_id = bundle_id.trim();
        if bundle_id.is_empty() {
            return false;
        }
        let mut state = state.lock().expect("integration state lock poisoned");
        if let Some(integration) = state
            .integrations
            .iter()
            .find(|item| item.bundle_id == bundle_id)
        {
            return integration.enabled;
        }
        if !state.auto_enable_new_apps || PlatformBroker::is_harper_desktop(bundle_id) {
            return false;
        }
        let enabled = resolve(bundle_id);
        state.integrations.push(Integration {
            bundle_id: bundle_id.to_owned(),
            enabled,
            ai_enabled: true,
        });
        enabled
    }
}

fn fetch_highlighter_config(
    client: &mut Client<Stdin, Stdout>,
    runtime: &Runtime,
) -> Result<Config, ProtocolError> {
    runtime.block_on(async {
        let dialect = client.get_dialect().await?;
        let mutable_dictionary = client.get_dictionary().await?;
        let ignored_lints = client.get_ignored_lints().await?;
        let lint_config = client.get_lint_config().await?;
        let integrations = client.get_integrations().await?;
        let ai = client.get_ai_settings().await?;
        let auto_enable_new_apps = client.get_auto_enable_new_apps().await?;
        let debounce_ms = client.get_debounce_ms().await?;

        Ok(Config {
            input_source_ids: client.get_input_source_ids().await?,
            ai_settings: ai.settings,
            ai_choices: Default::default(),
            ai_services: Some(ai.services),
            ai_key_changes: ai.key_changes,
            weirpacks: client.get_weirpacks().await?,
            dialect,
            mutable_dictionary,
            ignored_lints,
            lint_config,
            integrations,
            auto_enable_new_apps,
            onboarding_state: OnboardingState::Welcome,
            debounce_ms,
            auto_update: true,
            last_update_check: None,
            highlighter_service_enabled: true,
            ui_language: client.get_ui_language().await?,
            rewrites: client.get_rewrite_settings().await?,
        })
    })
}

fn set_popup_language(language: UiLanguage) {
    ui_text::set_language(match language {
        UiLanguage::Chinese if !highlighter::draws_chinese() => UiLanguage::English,
        language => language,
    });
}

/// Whether a running AI check may no longer be allowed.
fn may_forbid_sending(config: &Config, previous: &Config) -> bool {
    config.ai_settings != previous.ai_settings
        || config.ai_services != previous.ai_services
        || config.integrations != previous.integrations
        || config.input_source_ids != previous.input_source_ids
}

/// Refresh lint resources only when their inputs change; signal when cached lints must be cleared.
fn apply_highlighter_config(
    config: Config,
    ignored_lints: &Rc<RefCell<IgnoredLints>>,
    snapshot: &Rc<RefCell<Config>>,
    dictionary: &Rc<RefCell<Arc<MergedDictionary>>>,
    integrations: &Arc<StdMutex<IntegrationState>>,
    debounce_ms: &Rc<RefCell<u64>>,
    linter: &Rc<RefCell<LintGroup>>,
) -> bool {
    let changed = {
        let previous = snapshot.borrow();
        config.mutable_dictionary != previous.mutable_dictionary
            || config.dialect != previous.dialect
            || config.lint_config != previous.lint_config
            || config.weirpacks != previous.weirpacks
    };
    if changed {
        *linter.borrow_mut() = config.create_linter();
        *dictionary.borrow_mut() = config.create_dictionary();
    }
    let changed = changed || {
        let previous = snapshot.borrow();
        may_forbid_sending(&config, &previous)
            || config.ai_key_changes != previous.ai_key_changes
            || config.ignored_lints != previous.ignored_lints
            || config.debounce_ms != previous.debounce_ms
            || config.auto_enable_new_apps != previous.auto_enable_new_apps
    };
    *ignored_lints.borrow_mut() = config.ignored_lints.clone();
    match integrations.lock() {
        Ok(mut integrations) => {
            *integrations = IntegrationState {
                integrations: config.integrations.clone(),
                auto_enable_new_apps: config.auto_enable_new_apps,
            }
        }
        Err(error) => eprintln!("failed to update integrations: {error}"),
    }
    *debounce_ms.borrow_mut() = config.debounce_ms;
    set_popup_language(config.ui_language);
    *snapshot.borrow_mut() = config;
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dismissed_lint_next_to_a_word_of_the_user_stays_dismissed() {
        let text = "I met Rhellab at at the office.";
        let plain = Config::new();
        let mut with_word = Config::new();
        with_word
            .mutable_dictionary
            .append_word_str("Rhellab", DictWordMetadata::default());
        let check = |config: &Config, ignored: &IgnoredLints| {
            let document = Document::new_markdown_default(text, &*config.create_dictionary());
            let mut lints = config.create_linter().organized_lints(&document);
            remove_dismissed(&mut lints, ignored, text);
            lints.into_values().flatten().collect::<Vec<_>>()
        };
        let repeated = check(&with_word, &IgnoredLints::new());
        assert_eq!(repeated.len(), 1);

        // As the popup does.
        let mut ignored = IgnoredLints::new();
        ignored.ignore_lint(&repeated[0], &Document::new_markdown_default_curated(text));
        assert_eq!(check(&with_word, &ignored), []);
        // Without the word, only the word is an error.
        let left = check(&plain, &ignored);
        assert_eq!(left.len(), 1);
        assert_ne!(left, repeated);
    }

    #[test]
    fn ai_is_allowed_only_for_known_apps_with_both_switches_on() {
        let app = |bundle_id: &str, enabled, ai_enabled| Integration {
            bundle_id: bundle_id.to_owned(),
            enabled,
            ai_enabled,
        };
        let state = StdMutex::new(IntegrationState {
            integrations: vec![
                app("org.example.On", true, true),
                app("org.example.AiOff", true, false),
                app("org.example.Off", false, true),
            ],
            auto_enable_new_apps: true,
        });

        assert!(ai_enabled_for_app(&state, "org.example.On"));
        for app_id in ["org.example.AiOff", "org.example.Off", "org.example.New"] {
            assert!(!ai_enabled_for_app(&state, app_id), "{app_id}");
        }
    }

    /// Unchanged text keeps its lints, so every setting that they depend on must be noticed.
    #[test]
    fn a_changed_setting_clears_the_lints_of_unchanged_text() {
        type Change = fn(&mut Config);
        // The default dialect follows the system language.
        let new_config = || {
            let mut config = Config::new();
            config.dialect = harper_core::Dialect::American;
            config
        };
        let base = new_config();
        let cases: [(&str, Change); 9] = [
            ("dictionary", |config| {
                config
                    .mutable_dictionary
                    .append_word_str("exampleword", DictWordMetadata::default());
            }),
            ("dialect", |config| {
                config.dialect = harper_core::Dialect::British
            }),
            ("rule switch", |config| {
                config.lint_config.set_rule_enabled("SpellCheck", false);
            }),
            ("ignored lint", |config| config.ignored_lints.ignore_hash(1)),
            ("input sources", |config| config.input_source_ids.clear()),
            ("AI", |config| config.ai_settings.enabled = false),
            ("AI services", |config| {
                config.ai_services = Some(Vec::new())
            }),
            ("AI keys", |config| config.ai_key_changes += 1),
            ("delay", |config| config.debounce_ms = 300),
        ];
        let ignored_lints = Rc::new(RefCell::new(base.ignored_lints.clone()));
        let snapshot = Rc::new(RefCell::new(new_config()));
        let dictionary = Rc::new(RefCell::new(base.create_dictionary()));
        let integrations = Arc::new(StdMutex::new(IntegrationState {
            integrations: Vec::new(),
            auto_enable_new_apps: true,
        }));
        let debounce_ms = Rc::new(RefCell::new(0));
        let linter = Rc::new(RefCell::new(base.create_linter()));
        let apply = |config: Config| {
            apply_highlighter_config(
                config,
                &ignored_lints,
                &snapshot,
                &dictionary,
                &integrations,
                &debounce_ms,
                &linter,
            )
        };
        for (name, change) in cases {
            let changed = || {
                let mut config = new_config();
                change(&mut config);
                config
            };
            assert!(apply(changed()), "{name}");
            assert!(!apply(changed()), "{name} did not change again");
            apply(new_config());
        }
    }
}
