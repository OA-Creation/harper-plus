mod ai_services;
mod error;
mod integration;
mod rewrites;
mod weirpack;
pub use ai_services::AiServiceEntry;
pub use rewrites::RewriteSettings;
pub use weirpack::InstalledWeirpack;

use crate::{PlatformBroker, os_broker::OsBroker, ui_language::UiLanguage};
pub use error::Error;
use harper_core::{
    Dialect, DialectFlags, DictWordMetadata, IgnoredLints,
    linting::{FlatConfig, LintGroup},
    spell::{Dictionary, FstDictionary, MergedDictionary, MutableDictionary},
};
use harper_dictionary_wordlist::{load_dict, save_dict};
pub use integration::Integration;
use serde::de::{DeserializeOwned, Error as _};
use std::{collections::BTreeMap, fs, io, path::PathBuf, sync::Arc};

const DEFAULT_AI_SERVICE_ADDRESS: &str = "https://api.anthropic.com";
const DEFAULT_AI_MODEL: &str = "claude-haiku-5-5";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AiProvider {
    #[default]
    Anthropic,
    OpenAiCompatible,
}

/// Non-secret AI service preferences persisted in `config.json`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AiSettings {
    pub provider: AiProvider,
    pub service_address: String,
    pub model: String,
    /// How much the model thinks. `None` leaves it to the service.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    pub enabled: bool,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            provider: AiProvider::Anthropic,
            service_address: DEFAULT_AI_SERVICE_ADDRESS.to_owned(),
            model: DEFAULT_AI_MODEL.to_owned(),
            level: None,
            enabled: true,
        }
    }
}

/// The model and level last used with a service, to restore them when the user returns to it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AiChoice {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
}

impl From<&AiSettings> for AiChoice {
    fn from(settings: &AiSettings) -> Self {
        Self {
            model: settings.model.clone(),
            level: settings.level.clone(),
        }
    }
}

/// Persisted setup page, or completion once the user finishes onboarding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OnboardingState {
    Welcome,
    Accessibility,
    Integration,
    TestDrive,
    Ready,
    Complete,
}

/// User-controlled app state needed by Tauri commands and the highlighter process.
pub struct Config {
    pub weirpacks: Vec<InstalledWeirpack>,
    pub mutable_dictionary: MutableDictionary,
    pub dialect: Dialect,
    pub ignored_lints: IgnoredLints,
    pub lint_config: FlatConfig,
    pub integrations: Vec<Integration>,
    pub auto_enable_new_apps: bool,
    pub onboarding_state: OnboardingState,
    pub input_source_ids: Vec<String>,
    pub ai_settings: AiSettings,
    /// Keyed by [`harper_ai_client::Service::account`].
    pub ai_choices: BTreeMap<String, AiChoice>,
    /// `None` until the user changes the list. See [`Config::ai_services`].
    pub ai_services: Option<Vec<AiServiceEntry>>,
    /// How often a key was saved or deleted, or the user asked to try the services again, since the
    /// start. Not saved.
    pub ai_key_changes: u64,
    pub debounce_ms: u64,
    /// Whether the main process may check for and install updates automatically.
    pub auto_update: bool,
    /// Unix milliseconds at the start of the last manual or automatic update attempt.
    /// Failed attempts also count toward the automatic 24-hour interval.
    pub last_update_check: Option<u64>,
    pub highlighter_service_enabled: bool,
    pub ui_language: UiLanguage,
    pub rewrites: RewriteSettings,
}

impl Config {
    pub fn new() -> Self {
        Self {
            weirpacks: Vec::new(),
            mutable_dictionary: MutableDictionary::new(),
            dialect: Self::detect_system_dialect(),
            ignored_lints: IgnoredLints::new(),
            lint_config: FlatConfig::new_curated(),
            integrations: Integration::curated_integrations(),
            auto_enable_new_apps: false,
            onboarding_state: OnboardingState::Welcome,
            input_source_ids: Self::default_input_source_ids(),
            ai_settings: AiSettings::default(),
            ai_choices: BTreeMap::new(),
            ai_services: None,
            ai_key_changes: 0,
            debounce_ms: 0,
            auto_update: true,
            last_update_check: None,
            highlighter_service_enabled: true,
            ui_language: UiLanguage::from_system(),
            rewrites: RewriteSettings::default(),
        }
    }

    fn default_input_source_ids() -> Vec<String> {
        vec!["com.apple.keylayout.ABC".to_owned()]
    }

    pub fn save_input_source_ids(&mut self, ids: Vec<String>) -> Result<(), Error> {
        let path = Self::main_path().ok_or(Error::ConfigDirUnavailable)?;
        let previous = std::mem::replace(&mut self.input_source_ids, ids);
        let result = self.save_main_to(&path);
        if result.is_err() {
            self.input_source_ids = previous;
        }
        result
    }

    pub fn change_rewrites(
        &mut self,
        change: impl FnOnce(&mut RewriteSettings),
    ) -> Result<(), Error> {
        let path = Self::main_path().ok_or(Error::ConfigDirUnavailable)?;
        let previous = self.rewrites.clone();
        change(&mut self.rewrites);
        let result = self.save_main_to(&path);
        if result.is_err() {
            self.rewrites = previous;
        }
        result
    }

    fn detect_system_dialect() -> Dialect {
        tauri_plugin_os::locale()
            .and_then(|bcp47| Dialect::try_from_bcp47(&bcp47))
            .unwrap_or(Dialect::American)
    }

    pub fn is_integration_enabled(&self, bundle_id: &str) -> bool {
        let integrations: &[Integration] = &self.integrations;
        integrations
            .iter()
            .any(|integration| integration.bundle_id == bundle_id && integration.enabled)
    }

    /// Resolves an app's enabled state, registering unknown apps when automatic enablement is on.
    /// Existing disabled entries are never re-enabled; removed entries can be discovered again.
    /// Harper itself is excluded from discovery, but explicitly configured entries are respected.
    /// The caller is responsible for persisting any newly registered integration.
    pub fn resolve_integration(&mut self, bundle_id: &str) -> bool {
        let bundle_id = bundle_id.trim();
        if bundle_id.is_empty() {
            return false;
        }
        if let Some(integration) = self
            .integrations
            .iter()
            .find(|item| item.bundle_id == bundle_id)
        {
            return integration.enabled;
        }
        if !self.auto_enable_new_apps || PlatformBroker::is_harper_desktop(bundle_id) {
            return false;
        }
        self.add_integration(bundle_id.to_owned());
        true
    }

    pub fn add_integration(&mut self, bundle_id: String) {
        let bundle_id = bundle_id.trim();
        if bundle_id.is_empty()
            || self
                .integrations
                .iter()
                .any(|item| item.bundle_id == bundle_id)
        {
            return;
        }

        self.integrations.push(Integration {
            bundle_id: bundle_id.to_string(),
            enabled: true,
            ai_enabled: true,
        });
        self.integrations
            .sort_by(|a, b| a.bundle_id.cmp(&b.bundle_id));
    }

    pub fn remove_integration(&mut self, bundle_id: &str) {
        self.integrations
            .retain(|integration| integration.bundle_id != bundle_id);
    }

    pub fn set_integration_enabled(&mut self, bundle_id: &str, enabled: bool) {
        if let Some(integration) = self
            .integrations
            .iter_mut()
            .find(|integration| integration.bundle_id == bundle_id)
        {
            integration.enabled = enabled;
        }
    }

    pub fn set_integration_ai_enabled(&mut self, bundle_id: &str, enabled: bool) {
        if let Some(integration) = self
            .integrations
            .iter_mut()
            .find(|integration| integration.bundle_id == bundle_id)
        {
            integration.ai_enabled = enabled;
        }
    }

    pub async fn save_to_system(&self) -> Result<(), Error> {
        let folder_path = Self::folder_path().ok_or(Error::ConfigDirUnavailable)?;
        let main_path = Self::main_path().ok_or(Error::ConfigDirUnavailable)?;
        let dictionary_path = Self::dictionary_path().ok_or(Error::ConfigDirUnavailable)?;

        fs::create_dir_all(&folder_path)?;
        let staged = tempfile::NamedTempFile::new_in(folder_path)?;
        save_dict(staged.path(), &self.mutable_dictionary).await?;
        load_dict(staged.path(), self.dialect).await?;
        let main = self.stage_main(&main_path)?;
        staged.persist(dictionary_path).map_err(|e| e.error)?;
        main.persist(main_path).map_err(|e| e.error)?;
        Ok(())
    }

    pub fn record_update_check(&mut self, now: u64) -> Result<(), Error> {
        let path = Self::main_path().ok_or(Error::ConfigDirUnavailable)?;
        let previous = self.last_update_check.replace(now);
        let result = self.save_main_to(&path);
        if result.is_err() {
            self.last_update_check = previous;
        }
        result
    }

    // Never construct application state or start background services after a load failure.
    pub async fn startup() -> Result<(Self, bool), Error> {
        let folder = Self::folder_path().ok_or(Error::ConfigDirUnavailable)?;
        let dictionary = folder.join("dictionary.txt");
        let backup = folder.join("pre-Plus");
        if !Self::main_config_exists()? {
            if dictionary.try_exists()? || backup.try_exists()? {
                return Err(io::Error::new(io::ErrorKind::NotFound, "missing config.json").into());
            }
            let config = Self::new();
            fs::create_dir_all(&folder)?;
            let main = folder.join("config.json");
            config
                .stage_main(&main)?
                .persist_noclobber(main)
                .map_err(|e| e.error)?;
            return Ok((config, true));
        }

        let config = Self::load_from_system().await?;
        if !backup.join("config.json").try_exists()? {
            let staged = tempfile::tempdir_in(&folder)?;
            fs::copy(
                folder.join("config.json"),
                staged.path().join("config.json"),
            )?;
            if dictionary.try_exists()? {
                fs::copy(dictionary, staged.path().join("dictionary.txt"))?;
            }
            fs::rename(staged.path(), backup)?;
        }
        Ok((config, false))
    }

    pub fn main_config_exists() -> Result<bool, Error> {
        let main_path = Self::main_path().ok_or(Error::ConfigDirUnavailable)?;

        match fs::symlink_metadata(main_path) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub async fn load_from_system() -> Result<Self, Error> {
        let main_path = Self::main_path().ok_or(Error::ConfigDirUnavailable)?;
        let dictionary_path = Self::dictionary_path().ok_or(Error::ConfigDirUnavailable)?;
        let serialized = fs::read_to_string(main_path)?;
        let mut config = Self::deserialize_main(&serialized)?;
        config.lint_config.fill_with_curated();
        match fs::symlink_metadata(&dictionary_path) {
            Ok(_) => config.mutable_dictionary = load_dict(dictionary_path, config.dialect).await?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }

        Ok(config)
    }

    pub fn dictionary_from_user_dictionary(
        user_dictionary: MutableDictionary,
    ) -> Arc<MergedDictionary> {
        // The words of the user are right in every dialect. Without this, a word that the curated
        // dictionary has for another dialect, such as "colour", would stay an error.
        let mut words = MutableDictionary::new();
        words.extend_words(user_dictionary.words_iter().map(|word| {
            let metadata = DictWordMetadata {
                dialects: DialectFlags::all(),
                ..DictWordMetadata::default()
            };
            (word, metadata)
        }));
        let mut dictionary = MergedDictionary::new();
        dictionary.add_dictionary(FstDictionary::curated());
        dictionary.add_dictionary(Arc::new(words));

        Arc::new(dictionary)
    }

    /// Build the dictionary used by both document parsing and the linter, including enabled packs.
    pub fn create_dictionary(&self) -> Arc<MergedDictionary> {
        let mut dictionary = MergedDictionary::new();
        dictionary.add_dictionary(Self::dictionary_from_user_dictionary(
            self.mutable_dictionary.clone(),
        ));
        for pack in self.weirpacks.iter().filter(|pack| pack.enabled) {
            match pack
                .unpack()
                .and_then(|pack| pack.load_dictionary().map_err(|error| error.to_string()))
            {
                Ok(Some(pack_dictionary)) => dictionary.add_dictionary(Arc::new(pack_dictionary)),
                Ok(None) => {}
                Err(error) => eprintln!("Failed to load dictionary from {}: {error}", pack.name),
            }
        }
        Arc::new(dictionary)
    }

    /// Rebuild from enabled packs so removed rules cannot remain active. Explicit rule settings win.
    pub fn create_linter(&self) -> LintGroup {
        let mut linter = LintGroup::new_curated(self.create_dictionary(), self.dialect);
        for pack in self.weirpacks.iter().filter(|pack| pack.enabled) {
            match pack
                .unpack()
                .and_then(|pack| pack.to_lint_group().map_err(|error| error.to_string()))
            {
                Ok(group) => linter.merge_from(group),
                Err(error) => eprintln!("Failed to load rules from {}: {error}", pack.name),
            }
        }
        linter.config.merge_from(self.lint_config.clone());
        linter
    }

    /// Persist a replacement pack list, restoring in-memory state if persistence fails.
    pub async fn save_weirpacks(&mut self, packs: Vec<InstalledWeirpack>) -> Result<(), Error> {
        let path = Self::main_path().ok_or(Error::ConfigDirUnavailable)?;
        self.save_weirpacks_to(packs, &path)
    }

    fn save_weirpacks_to(
        &mut self,
        packs: Vec<InstalledWeirpack>,
        path: &std::path::Path,
    ) -> Result<(), Error> {
        let previous = std::mem::replace(&mut self.weirpacks, packs);
        let result = self.save_main_to(path);
        if result.is_err() {
            self.weirpacks = previous;
        }
        result
    }

    fn save_main_to(&self, path: &std::path::Path) -> Result<(), Error> {
        self.stage_main(path)?.persist(path).map_err(|e| e.error)?;
        Ok(())
    }

    fn stage_main(&self, path: &std::path::Path) -> Result<tempfile::NamedTempFile, Error> {
        let parent = path.parent().ok_or(Error::ConfigDirUnavailable)?;
        fs::create_dir_all(parent)?;
        let temporary = tempfile::NamedTempFile::new_in(parent)?;
        let serialized = self.serialize_main()?;
        Self::deserialize_main(&serialized)?;
        fs::write(temporary.path(), serialized)?;
        Ok(temporary)
    }

    fn folder_under(root: &std::path::Path) -> PathBuf {
        root.join("harper-desktop")
    }

    #[cfg(test)]
    pub fn folder_path() -> Option<PathBuf> {
        // Each test thread owns its files, including writes from current-thread Tokio tests.
        thread_local! {
            static ROOT: tempfile::TempDir = tempfile::tempdir().expect("create test config root");
        }
        ROOT.with(|root| Some(Self::folder_under(root.path())))
    }

    #[cfg(not(test))]
    pub fn folder_path() -> Option<PathBuf> {
        dirs::config_dir().as_deref().map(Self::folder_under)
    }

    #[allow(dead_code)]
    fn main_path() -> Option<PathBuf> {
        Self::folder_path().map(|path| path.join("config.json"))
    }

    #[allow(dead_code)]
    fn dictionary_path() -> Option<PathBuf> {
        Self::folder_path().map(|path| path.join("dictionary.txt"))
    }

    #[allow(dead_code)]
    fn serialize_main(&self) -> serde_json::Result<String> {
        let mut value = serde_json::json!({
            "weirpacks": &self.weirpacks,
            "dialect": &self.dialect,
            "ignored_lints": &self.ignored_lints,
            "lint_config": &self.lint_config,
            "integrations": &self.integrations,
            "auto_enable_new_apps": self.auto_enable_new_apps,
            "onboarding_state": self.onboarding_state,
            "input_source_ids": &self.input_source_ids,
            "ai_settings": self.stored_ai_settings(),
            "ai_choices": &self.ai_choices,
            "debounce_ms": self.debounce_ms,
            "auto_update": self.auto_update,
            "last_update_check": self.last_update_check,
            "highlighter_service_enabled": self.highlighter_service_enabled,
            "ui_language": self.ui_language,
            "rewrites": &self.rewrites,
        });
        if let Some(services) = self.stored_ai_services() {
            value["ai_services"] = serde_json::to_value(services)?;
        }
        serde_json::to_string(&value)
    }

    #[allow(dead_code)]
    fn deserialize_main(serialized: &str) -> serde_json::Result<Self> {
        let mut value = serde_json::from_str::<serde_json::Value>(serialized)?;
        let object = value
            .as_object_mut()
            .ok_or_else(|| serde_json::Error::custom("config must be a JSON object"))?;

        let mut config = Self {
            weirpacks: deserialize_optional_field(object, "weirpacks")?.unwrap_or_default(),
            mutable_dictionary: MutableDictionary::new(),
            dialect: deserialize_field(object, "dialect")?,
            ignored_lints: deserialize_field(object, "ignored_lints")?,
            lint_config: deserialize_field(object, "lint_config")?,
            integrations: deserialize_optional_field(object, "integrations")?
                .unwrap_or_else(Integration::curated_integrations),
            auto_enable_new_apps: deserialize_optional_field(object, "auto_enable_new_apps")?
                .unwrap_or(false),
            onboarding_state: match deserialize_optional_field(object, "onboarding_state")? {
                Some(state) => state,
                None => match deserialize_optional_field(object, "onboarding_completed")? {
                    Some(false) => OnboardingState::Welcome,
                    // Configs from before onboarding existed belong to established users.
                    Some(true) | None => OnboardingState::Complete,
                },
            },
            input_source_ids: deserialize_optional_field(object, "input_source_ids")?
                .unwrap_or_else(Self::default_input_source_ids),
            ai_settings: deserialize_optional_field(object, "ai_settings")?.unwrap_or_default(),
            ai_choices: deserialize_optional_field(object, "ai_choices")?.unwrap_or_default(),
            ai_services: None,
            ai_key_changes: 0,
            debounce_ms: deserialize_optional_field(object, "debounce_ms")?.unwrap_or(0),
            auto_update: deserialize_optional_field(object, "auto_update")?.unwrap_or(true),
            last_update_check: deserialize_optional_field::<Option<u64>>(
                object,
                "last_update_check",
            )?
            .flatten(),
            highlighter_service_enabled: deserialize_optional_field(
                object,
                "highlighter_service_enabled",
            )?
            .unwrap_or(true),
            ui_language: deserialize_optional_field(object, "ui_language")?
                .unwrap_or_else(UiLanguage::from_system),
            rewrites: deserialize_optional_field(object, "rewrites")?.unwrap_or_default(),
        };
        config.load_ai_services(deserialize_optional_field(object, "ai_services")?)?;
        Ok(config)
    }
}

#[allow(dead_code)]
fn deserialize_field<T>(
    object: &mut serde_json::Map<String, serde_json::Value>,
    field: &'static str,
) -> serde_json::Result<T>
where
    T: DeserializeOwned,
{
    let value = object
        .remove(field)
        .ok_or_else(|| serde_json::Error::custom(format!("missing config field `{field}`")))?;

    serde_json::from_value(value)
}

#[allow(dead_code)]
fn deserialize_optional_field<T>(
    object: &mut serde_json::Map<String, serde_json::Value>,
    field: &'static str,
) -> serde_json::Result<Option<T>>
where
    T: DeserializeOwned,
{
    let Some(value) = object.remove(field) else {
        return Ok(None);
    };

    serde_json::from_value(value).map(Some)
}

impl Default for Config {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{AiProvider, AiSettings, Config, Integration, OnboardingState, UiLanguage};
    use harper_core::{
        Dialect, DialectFlags, DictWordMetadata, Document, linting::Linter,
        spell::MutableDictionary,
    };

    #[test]
    fn a_word_of_another_dialect_can_be_added_to_the_dictionary() {
        let errors = |config: &Config, text: &str| {
            let document = Document::new_markdown_default(text, &*config.create_dictionary());
            config.create_linter().lint(&document).len()
        };
        let mut config = Config::new();
        config.dialect = Dialect::American;
        assert_eq!(errors(&config, "I like this colour."), 1);
        // A word is without a dialect when it is added, and with the one of the settings when it
        // is read from the file.
        for dialects in [
            DialectFlags::empty(),
            DialectFlags::from_dialect(Dialect::British),
            DialectFlags::from_dialect(Dialect::American),
        ] {
            config.mutable_dictionary = MutableDictionary::new();
            config.mutable_dictionary.append_word_str(
                "colour",
                DictWordMetadata {
                    dialects,
                    ..DictWordMetadata::default()
                },
            );
            assert_eq!(errors(&config, "I like this colour."), 0);
            assert_eq!(errors(&config, "Colour is important here."), 0);
            assert_eq!(errors(&config, "I like this grey."), 1);
        }
        config.mutable_dictionary = MutableDictionary::new();
        assert_eq!(errors(&config, "I like this colour."), 1);
    }

    #[test]
    fn input_source_ids_migrate_without_changing_existing_settings() {
        let mut config = Config::new();
        assert_eq!(config.input_source_ids, ["com.apple.keylayout.ABC"]);
        config.integrations = (0..33)
            .map(|i| Integration {
                bundle_id: format!("org.example.App{i}"),
                enabled: i % 3 != 0,
                ai_enabled: i % 2 == 0,
            })
            .collect();
        config.debounce_ms = 483;
        config.auto_update = false;
        config.last_update_check = Some(123456789);
        config.onboarding_state = OnboardingState::Complete;
        let expected: serde_json::Value =
            serde_json::from_str(&config.serialize_main().unwrap()).unwrap();
        let mut legacy = expected.clone();
        legacy.as_object_mut().unwrap().remove("input_source_ids");
        let migrated = Config::deserialize_main(&legacy.to_string()).unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&migrated.serialize_main().unwrap()).unwrap();
        assert_eq!(saved, expected);
    }

    #[test]
    fn ui_language_migrates_without_changing_existing_settings() {
        let mut config = Config::new();
        config.integrations = (0..33)
            .map(|i| Integration {
                bundle_id: format!("org.example.App{i}"),
                enabled: i % 3 != 0,
                ai_enabled: i % 2 == 0,
            })
            .collect();
        config.debounce_ms = 300;
        config.onboarding_state = OnboardingState::Complete;
        for language in [UiLanguage::English, UiLanguage::Chinese] {
            config.ui_language = language;
            let saved = config.serialize_main().unwrap();
            let restored = Config::deserialize_main(&saved).unwrap();
            assert_eq!(restored.ui_language, language);

            let mut expected: serde_json::Value = serde_json::from_str(&saved).unwrap();
            let mut legacy = expected.clone();
            legacy.as_object_mut().unwrap().remove("ui_language");
            let migrated = Config::deserialize_main(&legacy.to_string()).unwrap();
            assert_eq!(migrated.ui_language, UiLanguage::from_system());
            expected["ui_language"] = serde_json::to_value(migrated.ui_language).unwrap();
            let saved: serde_json::Value =
                serde_json::from_str(&migrated.serialize_main().unwrap()).unwrap();
            assert_eq!(saved, expected);
        }
    }

    #[test]
    fn ai_settings_migrate_and_preserve_all_33_integrations() {
        let mut config = Config::new();
        config.integrations = (0..33)
            .map(|index| Integration {
                bundle_id: format!("org.example.App{index}"),
                enabled: index % 3 != 0,
                ai_enabled: index % 2 == 0,
            })
            .collect();
        config.ai_settings = AiSettings {
            provider: AiProvider::OpenAiCompatible,
            service_address: "https://ai.example.com/v1".to_owned(),
            model: "writer-model".to_owned(),
            level: Some("low".to_owned()),
            enabled: false,
        };
        config
            .ai_choices
            .insert("openai:a".to_owned(), (&config.ai_settings).into());

        let serialized = config.serialize_main().unwrap();
        let restored = Config::deserialize_main(&serialized).unwrap();
        assert_eq!(restored.integrations, config.integrations);
        assert_eq!(restored.ai_settings, config.ai_settings);
        assert_eq!(restored.ai_choices, config.ai_choices);

        let mut legacy: serde_json::Value = serde_json::from_str(&serialized).unwrap();
        let object = legacy.as_object_mut().unwrap();
        object.remove("ai_settings");
        object.remove("ai_choices");
        for integration in object["integrations"].as_array_mut().unwrap() {
            integration.as_object_mut().unwrap().remove("ai_enabled");
        }

        let migrated = Config::deserialize_main(&legacy.to_string()).unwrap();
        assert_eq!(migrated.integrations.len(), 33);
        assert!(
            migrated
                .integrations
                .iter()
                .all(|integration| integration.ai_enabled)
        );
        assert_eq!(migrated.ai_settings, AiSettings::default());
        assert!(migrated.ai_choices.is_empty());
    }

    #[test]
    fn ai_settings_without_a_level_stay_as_they_were() {
        let saved = serde_json::json!({
            "provider": "open-ai-compatible",
            "service_address": "https://ai.example.com/v1",
            "model": "writer-model",
            "enabled": true
        });
        let settings: AiSettings = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(settings.level, None);
        assert_eq!(serde_json::to_value(settings).unwrap(), saved);
    }

    #[test]
    fn input_source_ids_preserve_pause_and_custom_selection() {
        let mut config = Config::new();
        for ids in [
            vec![],
            vec![
                "org.example.ime".to_owned(),
                "com.apple.keylayout.US".to_owned(),
            ],
        ] {
            config.save_input_source_ids(ids.clone()).unwrap();
            let saved = std::fs::read_to_string(Config::main_path().unwrap()).unwrap();
            assert_eq!(
                Config::deserialize_main(&saved).unwrap().input_source_ids,
                ids
            );
        }
    }

    #[test]
    fn onboarding_states_round_trip_as_strings() {
        for (state, name) in [
            (OnboardingState::Welcome, "welcome"),
            (OnboardingState::Accessibility, "accessibility"),
            (OnboardingState::Integration, "integration"),
            (OnboardingState::TestDrive, "test-drive"),
            (OnboardingState::Ready, "ready"),
            (OnboardingState::Complete, "complete"),
        ] {
            let mut config = Config::new();
            config.onboarding_state = state;
            let serialized = config.serialize_main().unwrap();
            let value: serde_json::Value = serde_json::from_str(&serialized).unwrap();
            assert_eq!(value["onboarding_state"], name);
            assert!(value.get("onboarding_completed").is_none());
            assert_eq!(
                Config::deserialize_main(&serialized)
                    .unwrap()
                    .onboarding_state,
                state
            );
        }
    }

    #[test]
    fn onboarding_migrates_legacy_completion_flag() {
        for (legacy, expected) in [
            (Some(false), OnboardingState::Welcome),
            (Some(true), OnboardingState::Complete),
            (None, OnboardingState::Complete),
        ] {
            let mut value: serde_json::Value =
                serde_json::from_str(&Config::new().serialize_main().unwrap()).unwrap();
            value.as_object_mut().unwrap().remove("onboarding_state");
            if let Some(completed) = legacy {
                value["onboarding_completed"] = completed.into();
            }
            assert_eq!(
                Config::deserialize_main(&value.to_string())
                    .unwrap()
                    .onboarding_state,
                expected
            );
        }
    }

    #[test]
    fn onboarding_state_takes_precedence_over_legacy_flag() {
        let mut value: serde_json::Value =
            serde_json::from_str(&Config::new().serialize_main().unwrap()).unwrap();
        value["onboarding_state"] = "accessibility".into();
        value["onboarding_completed"] = true.into();
        assert_eq!(
            Config::deserialize_main(&value.to_string())
                .unwrap()
                .onboarding_state,
            OnboardingState::Accessibility
        );
    }

    #[test]
    fn onboarding_rejects_unknown_states() {
        let mut value: serde_json::Value =
            serde_json::from_str(&Config::new().serialize_main().unwrap()).unwrap();
        value["onboarding_state"] = "unknown".into();
        assert!(Config::deserialize_main(&value.to_string()).is_err());
    }

    #[test]
    fn serialize_main_excludes_dictionary_word_list() {
        let mut config = Config::new();
        config
            .mutable_dictionary
            .append_word_str("blorple", DictWordMetadata::default());

        let serialized = config.serialize_main().unwrap();

        assert!(!serialized.contains("mutable_dictionary"));
        assert!(!serialized.contains("blorple"));
        assert!(serialized.contains("dialect"));
        assert!(serialized.contains("ignored_lints"));
        assert!(serialized.contains("lint_config"));
        assert!(serialized.contains("integrations"));
        assert!(serialized.contains("onboarding_state"));
        assert!(serialized.contains("debounce_ms"));
        assert!(serialized.contains("auto_update"));
        assert!(serialized.contains("last_update_check"));
        assert!(serialized.contains("highlighter_service_enabled"));
        assert!(serialized.contains("ai_settings"));
        assert!(!serialized.contains("api_key"));
    }

    #[test]
    fn deserialize_main_restores_main_serialized_fields() {
        let mut config = Config::new();
        config
            .mutable_dictionary
            .append_word_str("blorple", DictWordMetadata::default());
        let serialized = config.serialize_main().unwrap();

        let deserialized = Config::deserialize_main(&serialized).unwrap();

        assert_eq!(deserialized.dialect, config.dialect);
        assert_eq!(deserialized.lint_config, config.lint_config);
        assert_eq!(deserialized.integrations, config.integrations);
        assert_eq!(deserialized.onboarding_state, config.onboarding_state);
        assert_eq!(deserialized.debounce_ms, config.debounce_ms);
        assert_eq!(deserialized.auto_update, config.auto_update);
        assert_eq!(deserialized.last_update_check, config.last_update_check);
        assert_eq!(
            deserialized.highlighter_service_enabled,
            config.highlighter_service_enabled
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&deserialized.serialize_main().unwrap())
                .unwrap(),
            serde_json::from_str::<serde_json::Value>(&serialized).unwrap()
        );
    }

    #[test]
    fn deserialize_main_uses_zero_debounce_when_missing() {
        let config = Config::new();
        let mut value =
            serde_json::from_str::<serde_json::Value>(&config.serialize_main().unwrap()).unwrap();
        value.as_object_mut().unwrap().remove("debounce_ms");

        let deserialized = Config::deserialize_main(&value.to_string()).unwrap();

        assert_eq!(deserialized.debounce_ms, 0);
    }

    #[test]
    fn deserialize_main_uses_default_update_settings_when_missing() {
        let config = Config::new();
        let mut value =
            serde_json::from_str::<serde_json::Value>(&config.serialize_main().unwrap()).unwrap();
        value.as_object_mut().unwrap().remove("auto_update");
        value.as_object_mut().unwrap().remove("last_update_check");

        let deserialized = Config::deserialize_main(&value.to_string()).unwrap();

        assert!(deserialized.auto_update);
        assert_eq!(deserialized.last_update_check, None);
    }

    #[test]
    fn deserialize_main_enables_highlighter_service_when_missing() {
        let config = Config::new();
        let mut value =
            serde_json::from_str::<serde_json::Value>(&config.serialize_main().unwrap()).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .remove("highlighter_service_enabled");

        let deserialized = Config::deserialize_main(&value.to_string()).unwrap();

        assert!(deserialized.highlighter_service_enabled);
    }

    #[test]
    fn deserialize_main_preserves_integrations() {
        let mut config = Config::new();
        config.integrations = vec![Integration {
            bundle_id: "com.example.Editor".to_string(),
            enabled: false,
            ai_enabled: true,
        }];

        let deserialized = Config::deserialize_main(&config.serialize_main().unwrap()).unwrap();

        assert_eq!(
            deserialized.integrations,
            vec![Integration {
                bundle_id: "com.example.Editor".to_string(),
                enabled: false,
                ai_enabled: true,
            }]
        );
    }

    #[test]
    fn integration_helpers_add_remove_enable_and_check() {
        let mut config = Config::new();

        config.add_integration(" com.example.Editor ".to_string());
        config.add_integration("com.example.Editor".to_string());
        assert!(config.is_integration_enabled("com.example.Editor"));
        assert_eq!(
            config
                .integrations
                .iter()
                .filter(|integration| integration.bundle_id == "com.example.Editor")
                .count(),
            1
        );

        config.set_integration_enabled("com.example.Editor", false);
        assert!(!config.is_integration_enabled("com.example.Editor"));
        config.set_integration_ai_enabled("com.example.Editor", false);
        assert!(
            config
                .integrations
                .iter()
                .find(|integration| integration.bundle_id == "com.example.Editor")
                .is_some_and(|integration| !integration.ai_enabled)
        );

        config.remove_integration("com.example.Editor");

        assert!(
            !config
                .integrations
                .iter()
                .any(|integration| integration.bundle_id == "com.example.Editor")
        );
    }

    #[tokio::test]
    async fn test_storage_stays_in_temp_directory() {
        let folder = Config::folder_path().unwrap();
        assert!(folder.starts_with(std::env::temp_dir()));
        assert_ne!(
            Some(&folder),
            dirs::config_dir()
                .map(|p| p.join("harper-desktop"))
                .as_ref()
        );
        assert_eq!(Config::main_path().unwrap(), folder.join("config.json"));
        assert_eq!(
            Config::dictionary_path().unwrap(),
            folder.join("dictionary.txt")
        );

        let mut config = Config::new();
        config.debounce_ms = 173;
        config
            .mutable_dictionary
            .append_word_str("blorple", DictWordMetadata::default());
        config.save_to_system().await.unwrap();

        assert_eq!(Config::load_from_system().await.unwrap().debounce_ms, 173);
        assert!(
            std::fs::read_to_string(folder.join("dictionary.txt"))
                .unwrap()
                .contains("blorple")
        );
    }

    #[test]
    fn new_bundle_keeps_the_existing_macos_config_location() {
        let app: serde_json::Value =
            serde_json::from_str(include_str!("../../tauri.conf.json")).unwrap();
        assert_eq!(app["identifier"], "com.klaragraff.harper");
        let root = std::path::Path::new("/Users/example/Library/Application Support");
        assert_eq!(
            Config::folder_under(root).join("config.json"),
            root.join("harper-desktop/config.json")
        );
    }

    #[test]
    fn main_path_points_to_harper_desktop_config_file() {
        let path = Config::main_path().unwrap();

        assert_eq!(path.file_name().unwrap(), "config.json");
        assert_eq!(
            path.parent().unwrap().file_name().unwrap(),
            "harper-desktop"
        );
    }

    #[test]
    fn main_config_exists_reports_missing_file() {
        let exists = Config::main_config_exists().unwrap();
        let expected = Config::main_path().unwrap().exists();

        assert_eq!(exists, expected);
    }

    #[test]
    fn dictionary_path_points_to_harper_desktop_dictionary_file() {
        let path = Config::dictionary_path().unwrap();

        assert_eq!(path.file_name().unwrap(), "dictionary.txt");
        assert_eq!(
            path.parent().unwrap().file_name().unwrap(),
            "harper-desktop"
        );
    }
}

#[cfg(test)]
mod startup_safety {
    use super::*;

    #[tokio::test]
    async fn bad_field_or_dictionary_blocks_startup_and_writes() {
        Config::startup().await.unwrap();
        let main = Config::main_path().unwrap();
        let dict = Config::dictionary_path().unwrap();
        let valid = fs::read(&main).unwrap();
        let mut bad: serde_json::Value = serde_json::from_slice(&valid).unwrap();
        bad["input_source_ids"] = false.into();
        let invalid = bad.to_string();
        fs::write(&main, &invalid).unwrap();
        fs::write(&dict, "original").unwrap();
        assert!(Config::startup().await.is_err());
        assert_eq!(fs::read_to_string(&main).unwrap(), invalid);
        assert_eq!(fs::read_to_string(&dict).unwrap(), "original");
        fs::write(&main, &valid).unwrap();
        fs::write(&dict, [255]).unwrap();
        assert!(Config::startup().await.is_err());
        assert_eq!(fs::read(&main).unwrap(), valid);
        assert_eq!(fs::read(&dict).unwrap(), [255]);
        fs::remove_file(main).unwrap();
        assert!(Config::startup().await.is_err());
    }

    #[tokio::test]
    async fn backup_precedes_first_tick_and_survives_restart() {
        Config::new().save_to_system().await.unwrap();
        let main = Config::main_path().unwrap();
        let dict = Config::dictionary_path().unwrap();
        let backup = main.parent().unwrap().join("pre-Plus");
        let original = fs::read(&main).unwrap();
        fs::write(dict, "one\r\ntwo").unwrap();
        Config::startup()
            .await
            .unwrap()
            .0
            .record_update_check(42)
            .unwrap();
        Config::startup().await.unwrap();
        assert_eq!(fs::read(backup.join("config.json")).unwrap(), original);
        assert_eq!(
            fs::read_to_string(backup.join("dictionary.txt")).unwrap(),
            "one\r\ntwo"
        );
    }
}
