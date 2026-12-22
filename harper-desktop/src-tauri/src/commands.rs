//! This module centralizes all the Rust commands to be made available to the JavaScript
//! environment. Use [`application_message_handler`] to load them into the Tauri runtime.

use crate::config::{AiChoice, AiProvider, AiSettings, Config, InstalledWeirpack, OnboardingState};
use crate::desktop_updater::{DesktopUpdater, UpdateResult};
use crate::highlighter_service::HighlighterService;
use crate::os_broker::{AccessibilityPermissionStatus, AppSearchResult, OsBroker};
use crate::ui_language::UiLanguage;
use crate::{IntegrationView, PlatformBroker};
use base64::{Engine as _, engine::general_purpose};
#[cfg(target_os = "macos")]
use harper_ai_client::ModelCheck;
#[cfg(target_os = "macos")]
use harper_ai_client::{AiClient, ApiKey, KeyStore, Keychain};
use harper_ai_client::{Provider as AiClientProvider, Service, is_level};
use harper_core::{
    Dialect, DictWordMetadata, IgnoredLints,
    linting::FlatConfig,
    spell::{Dictionary, MutableDictionary},
};
use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use tauri::ipc::Invoke;
use tauri::{Emitter, Manager, Runtime, State};
use tokio::sync::Mutex;

pub fn application_message_handler<R: Runtime>() -> impl Fn(Invoke<R>) -> bool {
    tauri::generate_handler![
        get_weirpacks,
        install_weirpack,
        remove_weirpack,
        update_weirpack,
        get_lint_config,
        get_dialect,
        #[cfg(target_os = "macos")]
        get_input_sources,
        get_input_source_ids,
        set_input_source_ids,
        get_debounce_ms,
        set_debounce_ms,
        get_auto_update,
        set_auto_update,
        get_current_version,
        get_latest_version,
        update_to_latest,
        get_onboarding_state,
        set_onboarding_state,
        set_dialect,
        set_lint_config,
        get_dictionary,
        set_dictionary,
        ignore_lint,
        add_to_dictionary,
        get_integrations,
        get_ai_settings,
        set_ai_settings,
        get_ai_choice,
        #[cfg(target_os = "macos")]
        get_ai_key_configured,
        #[cfg(target_os = "macos")]
        save_ai_api_key,
        #[cfg(target_os = "macos")]
        delete_ai_api_key,
        #[cfg(target_os = "macos")]
        check_ai_model,
        get_auto_enable_new_apps,
        set_auto_enable_new_apps,
        get_ui_language,
        set_ui_language,
        add_integration,
        remove_integration,
        set_integration_enabled,
        set_integration_ai_enabled,
        get_application_icon_data_url,
        get_accessibility_permission_status,
        request_accessibility_permission,
        start_highlighter_service,
        stop_highlighter_service,
        restart_harper,
        launch_app,
        search_apps,
    ]
}

#[tauri::command]
async fn get_weirpacks(
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<Vec<InstalledWeirpack>, String> {
    Ok(config.lock().await.weirpacks.clone())
}

/// Validate before acquiring the settings lock; publish changes only after a successful save.
#[tauri::command]
async fn install_weirpack<R: Runtime>(
    filename: String,
    bytes: Vec<u8>,
    config: State<'_, Arc<Mutex<Config>>>,
    app: tauri::AppHandle<R>,
) -> Result<(), String> {
    let pack =
        tauri::async_runtime::spawn_blocking(move || InstalledWeirpack::install(filename, bytes))
            .await
            .map_err(|error| error.to_string())??;
    let mut config = config.lock().await;
    let packs = config
        .weirpacks
        .iter()
        .cloned()
        .chain(std::iter::once(pack))
        .collect();
    config
        .save_weirpacks(packs)
        .await
        .map_err(|error| error.to_string())?;
    let _ = app.emit("weirpacks-changed", ());
    Ok(())
}

#[tauri::command]
async fn remove_weirpack<R: Runtime>(
    id: String,
    config: State<'_, Arc<Mutex<Config>>>,
    app: tauri::AppHandle<R>,
) -> Result<(), String> {
    let mut config = config.lock().await;
    let packs = config
        .weirpacks
        .iter()
        .filter(|pack| pack.id != id)
        .cloned()
        .collect();
    config
        .save_weirpacks(packs)
        .await
        .map_err(|error| error.to_string())?;
    let _ = app.emit("weirpacks-changed", ());
    Ok(())
}

#[tauri::command]
async fn update_weirpack<R: Runtime>(
    id: String,
    name: Option<String>,
    enabled: Option<bool>,
    config: State<'_, Arc<Mutex<Config>>>,
    app: tauri::AppHandle<R>,
) -> Result<(), String> {
    let mut config = config.lock().await;
    if !config.weirpacks.iter().any(|pack| pack.id == id) {
        return Err("Weirpack not found.".into());
    }
    let name = name.map(|name| name.trim().to_owned());
    if name.as_ref().is_some_and(|name| name.is_empty()) {
        return Err("A pack name cannot be empty.".into());
    }
    let packs = config
        .weirpacks
        .iter()
        .map(|pack| {
            if pack.id != id {
                return pack.clone();
            }
            InstalledWeirpack {
                name: name.clone().unwrap_or_else(|| pack.name.clone()),
                enabled: enabled.unwrap_or(pack.enabled),
                ..pack.clone()
            }
        })
        .collect();
    config
        .save_weirpacks(packs)
        .await
        .map_err(|error| error.to_string())?;
    let _ = app.emit("weirpacks-changed", ());
    Ok(())
}

#[tauri::command]
async fn get_lint_config(config: State<'_, Arc<Mutex<Config>>>) -> Result<FlatConfig, String> {
    let mut lint_config = config.lock().await.lint_config.clone();
    lint_config.fill_with_curated();

    Ok(lint_config)
}

#[tauri::command]
async fn get_dialect(config: State<'_, Arc<Mutex<Config>>>) -> Result<Dialect, String> {
    Ok(config.lock().await.dialect)
}

#[cfg(target_os = "macos")]
#[tauri::command]
fn get_input_sources() -> Result<Vec<crate::mac_broker::input_source::InputSource>, String> {
    let main = objc2::MainThreadMarker::new().ok_or("Input sources require the main thread")?;
    Ok(crate::mac_broker::input_source::enabled_sources(main))
}

#[tauri::command]
async fn get_input_source_ids(
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<Vec<String>, String> {
    Ok(config.lock().await.input_source_ids.clone())
}

#[tauri::command]
async fn set_input_source_ids(
    ids: Vec<String>,
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<(), String> {
    config
        .lock()
        .await
        .save_input_source_ids(ids)
        .map_err(|error| error.to_string())?;
    #[cfg(target_os = "macos")]
    crate::mac_broker::notifications::post_settings_changed();
    Ok(())
}

#[tauri::command]
async fn get_debounce_ms(config: State<'_, Arc<Mutex<Config>>>) -> Result<u64, String> {
    Ok(config.lock().await.debounce_ms)
}

#[tauri::command]
async fn set_debounce_ms(
    debounce_ms: u64,
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<(), String> {
    let mut config = config.lock().await;
    config.debounce_ms = debounce_ms;
    config
        .save_to_system()
        .await
        .map_err(|error| error.to_string())?;

    Ok(())
}

#[tauri::command]
async fn get_auto_update(config: State<'_, Arc<Mutex<Config>>>) -> Result<bool, String> {
    Ok(config.lock().await.auto_update)
}

#[tauri::command]
async fn set_auto_update(
    auto_update: bool,
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<(), String> {
    let mut config = config.lock().await;
    config.auto_update = auto_update;
    config
        .save_to_system()
        .await
        .map_err(|error| error.to_string())?;

    Ok(())
}

#[tauri::command]
fn get_current_version<R: Runtime>(app: tauri::AppHandle<R>) -> String {
    DesktopUpdater::current_version(&app)
}

#[tauri::command]
async fn get_latest_version() -> Result<String, String> {
    DesktopUpdater::latest_version().await
}

#[tauri::command]
async fn update_to_latest<R: Runtime>(
    app: tauri::AppHandle<R>,
    updater: State<'_, DesktopUpdater>,
) -> Result<UpdateResult, String> {
    updater
        .update_to_latest(&app, false)
        .await
        .ok_or_else(|| "Manual update check was unexpectedly skipped.".into())
}

#[tauri::command]
async fn get_onboarding_state(
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<OnboardingState, String> {
    Ok(config.lock().await.onboarding_state)
}

#[tauri::command]
async fn set_onboarding_state(
    onboarding_state: OnboardingState,
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<(), String> {
    let mut config = config.lock().await;
    let previous_value = config.onboarding_state;
    config.onboarding_state = onboarding_state;

    if let Err(error) = config.save_to_system().await {
        config.onboarding_state = previous_value;
        return Err(error.to_string());
    }

    Ok(())
}

#[tauri::command]
async fn set_dialect(
    dialect: Dialect,
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<(), String> {
    let mut config = config.lock().await;
    config.dialect = dialect;
    config
        .save_to_system()
        .await
        .map_err(|error| error.to_string())?;

    Ok(())
}

#[tauri::command]
async fn set_lint_config(
    lint_config: FlatConfig,
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<(), String> {
    let mut lint_config = lint_config;
    lint_config.fill_with_curated();

    let mut config = config.lock().await;
    config.lint_config = lint_config;
    config
        .save_to_system()
        .await
        .map_err(|error| error.to_string())?;

    Ok(())
}

#[tauri::command]
async fn get_dictionary(config: State<'_, Arc<Mutex<Config>>>) -> Result<Vec<String>, String> {
    let mut words = config
        .lock()
        .await
        .mutable_dictionary
        .words_iter()
        .map(|word| word.iter().collect::<String>())
        .collect::<Vec<_>>();
    words.sort();

    Ok(words)
}

#[tauri::command]
async fn set_dictionary(
    words: Vec<String>,
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<(), String> {
    let mut dictionary = MutableDictionary::new();
    dictionary.extend_words(words.into_iter().map(|word| {
        (
            word.chars().collect::<Vec<_>>(),
            DictWordMetadata::default(),
        )
    }));

    let mut config = config.lock().await;
    config.mutable_dictionary = dictionary;
    config
        .save_to_system()
        .await
        .map_err(|error| error.to_string())?;

    Ok(())
}

#[tauri::command]
async fn ignore_lint(
    ignored_lints: String,
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<(), String> {
    let ignored_lints =
        serde_json::from_str::<IgnoredLints>(&ignored_lints).map_err(|error| error.to_string())?;

    let mut config = config.lock().await;
    config.ignored_lints.append(ignored_lints);
    config
        .save_to_system()
        .await
        .map_err(|error| error.to_string())?;

    Ok(())
}

#[tauri::command]
async fn add_to_dictionary(
    word: String,
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<(), String> {
    let mut config = config.lock().await;
    config
        .mutable_dictionary
        .append_word_str(&word, DictWordMetadata::default());
    config
        .save_to_system()
        .await
        .map_err(|error| error.to_string())?;

    Ok(())
}

#[tauri::command]
async fn get_integrations(
    config: State<'_, Arc<Mutex<Config>>>,
    broker: State<'_, RwLock<PlatformBroker>>,
) -> Result<Vec<IntegrationView>, String> {
    let integrations = config.lock().await.integrations.clone();
    let broker = broker
        .read()
        .map_err(|error| format!("Failed to read platform broker: {error}"))?;

    Ok(integrations
        .into_iter()
        .map(|integration| IntegrationView {
            display_name: broker.integration_display_name(&integration.bundle_id),
            bundle_id: integration.bundle_id,
            enabled: integration.enabled,
            ai_enabled: integration.ai_enabled,
        })
        .collect())
}

fn ai_service(settings: &AiSettings) -> Result<Service, String> {
    let provider = match settings.provider {
        AiProvider::Anthropic => AiClientProvider::Anthropic,
        AiProvider::OpenAiCompatible => AiClientProvider::OpenAiCompatible,
    };
    Service::new(provider, &settings.service_address).map_err(|_| {
        "Enter a correct service address. Use HTTPS, or HTTP for a service on your computer."
            .to_owned()
    })
}

/// The saved service, if it is still the one shown where the key was typed.
#[cfg(any(target_os = "macos", test))]
fn ai_service_for_key(
    settings: &AiSettings,
    provider: AiProvider,
    service_address: &str,
) -> Result<Service, String> {
    if settings.provider != provider || settings.service_address != service_address {
        return Err("The saved AI service has changed. Reopen Settings and try again.".to_owned());
    }
    ai_service(settings)
}

#[tauri::command]
async fn get_ai_settings(config: State<'_, Arc<Mutex<Config>>>) -> Result<AiSettings, String> {
    Ok(config.lock().await.ai_settings.clone())
}

#[tauri::command]
async fn set_ai_settings(
    mut ai_settings: AiSettings,
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<(), String> {
    ai_settings.service_address = ai_settings.service_address.trim().to_owned();
    ai_settings.model = ai_settings.model.trim().to_owned();
    if ai_settings.model.is_empty() {
        return Err("Enter a model name.".to_owned());
    }
    ai_settings.level = ai_settings.level.filter(|level| is_level(level));
    ai_service(&ai_settings)?;

    let mut config = config.lock().await;
    let choices = remembered_choices(&config.ai_choices, [&config.ai_settings, &ai_settings]);
    let previous = std::mem::replace(&mut config.ai_settings, ai_settings);
    let previous_choices = std::mem::replace(&mut config.ai_choices, choices);
    if let Err(error) = config.save_to_system().await {
        config.ai_settings = previous;
        config.ai_choices = previous_choices;
        return Err(error.to_string());
    }
    Ok(())
}

fn remembered_choices<'a>(
    choices: &BTreeMap<String, AiChoice>,
    used: impl IntoIterator<Item = &'a AiSettings>,
) -> BTreeMap<String, AiChoice> {
    let mut choices = choices.clone();
    for settings in used {
        if let Ok(service) = ai_service(settings) {
            choices.insert(service.account(), settings.into());
        }
    }
    choices
}

/// The model and level last used with a service, or `None` if it was never used.
#[tauri::command]
async fn get_ai_choice(
    provider: AiProvider,
    service_address: String,
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<Option<AiChoice>, String> {
    let service = ai_service(&AiSettings {
        provider,
        service_address,
        ..AiSettings::default()
    })?;
    Ok(config
        .lock()
        .await
        .ai_choices
        .get(&service.account())
        .cloned())
}

#[cfg(target_os = "macos")]
#[tauri::command]
async fn get_ai_key_configured(config: State<'_, Arc<Mutex<Config>>>) -> Result<bool, String> {
    let settings = config.lock().await.ai_settings.clone();
    ai_service(&settings)?
        .configured(&Keychain)
        .map_err(|_| "Harper could not read the key from the keychain (钥匙串).".to_owned())
}

#[cfg(target_os = "macos")]
#[tauri::command]
async fn save_ai_api_key(
    api_key: String,
    provider: AiProvider,
    service_address: String,
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<(), String> {
    let settings = config.lock().await.ai_settings.clone();
    let service = ai_service_for_key(&settings, provider, &service_address)?;
    let key = ApiKey::new(&api_key)
        .map_err(|_| "This API key (密钥) has the wrong format. Copy it again.".to_owned())?;
    Keychain
        .write(&service, &key)
        .map_err(|_| "Harper could not save the key in the keychain (钥匙串).".to_owned())
}

#[cfg(target_os = "macos")]
#[tauri::command]
async fn delete_ai_api_key(config: State<'_, Arc<Mutex<Config>>>) -> Result<(), String> {
    let settings = config.lock().await.ai_settings.clone();
    let service = ai_service(&settings)?;
    Keychain
        .delete(&service)
        .map_err(|_| "Harper could not delete the key from the keychain (钥匙串).".to_owned())
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
enum AiModelCheckStatus {
    Offered,
    Unlisted,
}

#[cfg(target_os = "macos")]
#[tauri::command]
async fn check_ai_model(
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<AiModelCheckStatus, String> {
    let settings = config.lock().await.ai_settings.clone();
    let client = AiClient::new(ai_service(&settings)?, settings.model, Arc::new(Keychain));
    match client.check_model().await {
        ModelCheck::Offered => Ok(AiModelCheckStatus::Offered),
        ModelCheck::Unlisted => Ok(AiModelCheckStatus::Unlisted),
        ModelCheck::Unavailable(error) => Err(error.to_string()),
    }
}

#[tauri::command]
async fn get_auto_enable_new_apps(config: State<'_, Arc<Mutex<Config>>>) -> Result<bool, String> {
    Ok(config.lock().await.auto_enable_new_apps)
}

#[tauri::command]
async fn set_auto_enable_new_apps(
    auto_enable_new_apps: bool,
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<(), String> {
    let mut config = config.lock().await;
    let previous = config.auto_enable_new_apps;
    config.auto_enable_new_apps = auto_enable_new_apps;
    if let Err(error) = config.save_to_system().await {
        config.auto_enable_new_apps = previous;
        return Err(error.to_string());
    }
    Ok(())
}

#[tauri::command]
async fn get_ui_language(config: State<'_, Arc<Mutex<Config>>>) -> Result<UiLanguage, String> {
    Ok(config.lock().await.ui_language)
}

#[tauri::command]
async fn set_ui_language(
    ui_language: UiLanguage,
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<(), String> {
    let mut config = config.lock().await;
    let previous = std::mem::replace(&mut config.ui_language, ui_language);
    if let Err(error) = config.save_to_system().await {
        config.ui_language = previous;
        return Err(error.to_string());
    }
    Ok(())
}

#[tauri::command]
async fn add_integration(
    bundle_id: String,
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<(), String> {
    let mut config = config.lock().await;
    config.add_integration(bundle_id);
    config
        .save_to_system()
        .await
        .map_err(|error| error.to_string())?;

    Ok(())
}

#[tauri::command]
async fn remove_integration(
    bundle_id: String,
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<(), String> {
    let mut config = config.lock().await;
    config.remove_integration(&bundle_id);
    config
        .save_to_system()
        .await
        .map_err(|error| error.to_string())?;

    Ok(())
}

#[tauri::command]
async fn set_integration_enabled(
    bundle_id: String,
    enabled: bool,
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<(), String> {
    let mut config = config.lock().await;
    config.set_integration_enabled(&bundle_id, enabled);
    config
        .save_to_system()
        .await
        .map_err(|error| error.to_string())?;

    Ok(())
}

#[tauri::command]
async fn set_integration_ai_enabled(
    bundle_id: String,
    enabled: bool,
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<(), String> {
    let mut config = config.lock().await;
    let previous = config
        .integrations
        .iter()
        .find(|integration| integration.bundle_id == bundle_id)
        .map(|integration| integration.ai_enabled)
        .ok_or_else(|| "Harper could not find this app in the list.".to_owned())?;
    config.set_integration_ai_enabled(&bundle_id, enabled);
    if let Err(error) = config.save_to_system().await {
        config.set_integration_ai_enabled(&bundle_id, previous);
        return Err(error.to_string());
    }
    Ok(())
}

#[tauri::command]
async fn get_application_icon_data_url<R: Runtime>(
    bundle_id: String,
    app_handle: tauri::AppHandle<R>,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let broker = app_handle.state::<RwLock<PlatformBroker>>();
        let icon_png = broker
            .read()
            .map_err(|error| format!("Failed to read platform broker: {error}"))?
            .application_icon_png(&bundle_id)?;
        let encoded = general_purpose::STANDARD.encode(icon_png);

        Ok(format!("data:image/png;base64,{encoded}"))
    })
    .await
    .map_err(|error| format!("Failed to load application icon: {error}"))?
}

#[tauri::command]
fn get_accessibility_permission_status(
    broker: State<'_, RwLock<PlatformBroker>>,
) -> AccessibilityPermissionStatus {
    match broker.read() {
        Ok(broker) => broker.accessibility_permission_status(),
        Err(error) => {
            eprintln!("Failed to read platform broker: {error}");
            AccessibilityPermissionStatus::Unsupported
        }
    }
}

#[tauri::command]
fn request_accessibility_permission(
    broker: State<'_, RwLock<PlatformBroker>>,
) -> AccessibilityPermissionStatus {
    match broker.read() {
        Ok(broker) => broker.request_accessibility_permission(),
        Err(error) => {
            eprintln!("Failed to read platform broker: {error}");
            AccessibilityPermissionStatus::Unsupported
        }
    }
}

#[tauri::command]
pub(crate) async fn start_highlighter_service(
    config: State<'_, Arc<Mutex<Config>>>,
    highlighter_service: State<'_, HighlighterService>,
) -> Result<bool, String> {
    {
        let mut config = config.lock().await;
        config.highlighter_service_enabled = true;
        config
            .save_to_system()
            .await
            .map_err(|error| error.to_string())?;
    }

    highlighter_service
        .start()
        .map_err(|error| error.to_string())?;

    Ok(highlighter_service.is_running())
}

#[tauri::command]
pub(crate) async fn stop_highlighter_service(
    config: State<'_, Arc<Mutex<Config>>>,
    highlighter_service: State<'_, HighlighterService>,
) -> Result<bool, String> {
    {
        let mut config = config.lock().await;
        config.highlighter_service_enabled = false;
        config
            .save_to_system()
            .await
            .map_err(|error| error.to_string())?;
    }

    Ok(highlighter_service.stop())
}

/// Unlike Tauri's infallible restart API, keep the current app alive on spawn failure.
#[tauri::command]
async fn restart_harper<R: Runtime>(
    app: tauri::AppHandle<R>,
    config: State<'_, Arc<Mutex<Config>>>,
    highlighter_service: State<'_, HighlighterService>,
) -> Result<(), String> {
    config
        .lock()
        .await
        .save_to_system()
        .await
        .map_err(|error| format!("Could not save progress: {error}. Retry Restart Harper."))?;
    let binary = tauri::process::current_binary(&app.env())
        .map_err(|error| format!("Could not locate Harper: {error}. Quit Harper and open the installed application again."))?;
    highlighter_service.restart_app(|| {
        std::process::Command::new(binary).spawn().map(|_| ())
    }).map_err(|error| format!("Could not restart Harper: {error}. Retry, or quit Harper and open the installed application again."))?;
    app.exit(0);
    Ok(())
}

#[tauri::command]
fn launch_app(bundle_id: String, broker: State<'_, RwLock<PlatformBroker>>) -> Result<(), String> {
    broker
        .read()
        .map_err(|error| format!("Failed to read platform broker: {error}"))?
        .launch_app_bundle(&bundle_id)
}

#[tauri::command]
fn search_apps(
    query: String,
    broker: State<'_, RwLock<PlatformBroker>>,
) -> Result<Vec<AppSearchResult>, String> {
    broker
        .read()
        .map_err(|error| format!("Failed to read platform broker: {error}"))?
        .search_apps(&query)
}

#[cfg(test)]
mod tests {
    use super::{ai_service, ai_service_for_key, remembered_choices};
    use crate::config::{AiProvider, AiSettings};
    use std::collections::BTreeMap;

    #[test]
    fn a_key_is_only_accepted_for_the_saved_service() {
        let settings = AiSettings {
            service_address: "http://127.0.0.1:8080".to_owned(),
            ..AiSettings::default()
        };
        let account = |provider, address| {
            ai_service_for_key(&settings, provider, address).map(|service| service.account())
        };
        assert_eq!(
            account(AiProvider::Anthropic, "http://127.0.0.1:8080").unwrap(),
            "anthropic:http://127.0.0.1:8080"
        );
        assert!(account(AiProvider::Anthropic, "https://api.anthropic.com").is_err());
        assert!(account(AiProvider::OpenAiCompatible, "http://127.0.0.1:8080").is_err());
    }

    #[test]
    fn each_service_keeps_its_own_model_and_level() {
        let first = AiSettings {
            level: Some("low".to_owned()),
            ..AiSettings::default()
        };
        let second = AiSettings {
            provider: AiProvider::OpenAiCompatible,
            service_address: "https://ai.example.com/v1".to_owned(),
            model: "writer-model".to_owned(),
            ..AiSettings::default()
        };
        let changed = AiSettings {
            model: "other-model".to_owned(),
            ..second.clone()
        };
        let account = |settings| ai_service(settings).unwrap().account();

        let choices = remembered_choices(&BTreeMap::new(), [&first, &second]);
        let choices = remembered_choices(&choices, [&second, &changed]);

        assert_eq!(choices.len(), 2);
        assert_eq!(choices[&account(&first)], (&first).into());
        assert_eq!(choices[&account(&second)], (&changed).into());
    }
}
