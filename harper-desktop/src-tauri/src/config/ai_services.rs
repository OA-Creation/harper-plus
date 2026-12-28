//! The AI services Harper may use, in the order it tries them.

use super::{AiChoice, AiProvider, AiSettings, Config};
use harper_ai_client::{Provider, Service, names_cloud_model};
use serde::de::Error as _;
use std::collections::{BTreeMap, BTreeSet};

/// The id of the service that was in use before Harper kept a list.
const FIRST_ID: &str = "first";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AiServiceEntry {
    /// Stays the same when the user changes anything else about the entry.
    pub id: String,
    pub name: String,
    pub provider: AiProvider,
    pub service_address: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    pub enabled: bool,
    /// The user says that a server on this computer passes the text on to another one.
    #[serde(default)]
    pub runs_elsewhere: bool,
}

/// How `config.json` keeps the list. `enabled` is the switch for all AI checking.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct StoredAiServices {
    pub enabled: bool,
    pub entries: Vec<AiServiceEntry>,
}

impl AiServiceEntry {
    fn new(id: String, provider: AiProvider, address: String, choice: AiChoice) -> Self {
        Self {
            id,
            name: default_name(provider, &address),
            provider,
            service_address: address,
            model: choice.model,
            level: choice.level,
            enabled: false,
            runs_elsewhere: false,
        }
    }

    pub fn service(&self) -> Option<Service> {
        Service::new(self.provider.into(), &self.service_address).ok()
    }

    /// Whether, as far as Harper can tell, the text stays on this computer.
    pub fn is_local(&self) -> bool {
        !self.runs_elsewhere
            && !names_cloud_model(&self.model)
            && self.service().is_some_and(|service| service.is_local())
    }
}

impl From<AiProvider> for Provider {
    fn from(provider: AiProvider) -> Self {
        match provider {
            AiProvider::Anthropic => Self::Anthropic,
            AiProvider::OpenAiCompatible => Self::OpenAiCompatible,
        }
    }
}

fn default_name(provider: AiProvider, address: &str) -> String {
    let Ok(service) = Service::new(provider.into(), address) else {
        return address.to_owned();
    };
    match service.host() {
        "api.anthropic.com" => "Anthropic",
        "api.openai.com" => "OpenAI",
        "api.deepseek.com" => "DeepSeek",
        host => host,
    }
    .to_owned()
}

/// Local services come first, whatever order the list had.
fn local_first(mut entries: Vec<AiServiceEntry>) -> Vec<AiServiceEntry> {
    entries.sort_by_key(|entry| !entry.is_local());
    entries
}

fn check(entries: &[AiServiceEntry]) -> Result<(), &'static str> {
    let mut ids = BTreeSet::new();
    for entry in entries {
        if entry.id.is_empty() || !ids.insert(&entry.id) {
            return Err("two AI services have the same id");
        }
        if entry.enabled && (entry.model.trim().is_empty() || entry.service().is_none()) {
            return Err("an AI service is on without a model or a correct address");
        }
    }
    Ok(())
}

/// What a config from before the list says: the service in use stays the only one that is on.
fn migrated(settings: &AiSettings, choices: &BTreeMap<String, AiChoice>) -> Vec<AiServiceEntry> {
    let mut first = AiServiceEntry::new(
        FIRST_ID.to_owned(),
        settings.provider,
        settings.service_address.clone(),
        settings.into(),
    );
    first.enabled = first.service().is_some() && !first.model.trim().is_empty();
    let in_use = first.service().map(|service| service.account());
    let mut entries = vec![first];
    for (account, choice) in choices {
        let (provider, address) = match account.split_once(':') {
            Some(("anthropic", address)) => (AiProvider::Anthropic, address),
            Some(("openai", address)) => (AiProvider::OpenAiCompatible, address),
            _ => continue,
        };
        if Some(account) != in_use.as_ref() {
            entries.push(AiServiceEntry::new(
                account.clone(),
                provider,
                address.to_owned(),
                choice.clone(),
            ));
        }
    }
    local_first(entries)
}

impl Config {
    /// All services in the order Harper tries them, including those that are off.
    pub fn ai_services(&self) -> Vec<AiServiceEntry> {
        match &self.ai_services {
            Some(entries) => entries.clone(),
            None => migrated(&self.ai_settings, &self.ai_choices),
        }
    }

    /// The services that may get text, in the order Harper tries them.
    pub fn ai_services_in_use(&self) -> Vec<AiServiceEntry> {
        let mut entries = self.ai_services();
        entries.retain(|entry| self.ai_settings.enabled && entry.enabled);
        entries
    }

    /// Replaces the list without saving it. The first service that is on also goes to
    /// `ai_settings`, which is all that an older Harper reads.
    pub fn set_ai_services(&mut self, entries: Vec<AiServiceEntry>) -> Result<(), &'static str> {
        check(&entries)?;
        let entries = local_first(entries);
        if let Some(first) = entries.iter().find(|entry| entry.enabled) {
            self.ai_settings = AiSettings {
                provider: first.provider,
                service_address: first.service_address.clone(),
                model: first.model.clone(),
                level: first.level.clone(),
                enabled: self.ai_settings.enabled,
            };
        }
        self.ai_services = Some(entries);
        Ok(())
    }

    /// Takes the settings of the page that knows only one service, without saving them. If there is
    /// a list, for example from a newer Harper, that service becomes the only one that is on.
    pub fn use_only(&mut self, settings: AiSettings) -> Result<(), &'static str> {
        let Some(mut entries) = self.ai_services.clone() else {
            self.ai_settings = settings;
            return Ok(());
        };
        let switched = AiSettings {
            enabled: settings.enabled,
            ..self.ai_settings.clone()
        };
        let one_is_on = entries.iter().any(|entry| entry.enabled);
        if settings == switched && (one_is_on || !settings.enabled) {
            self.ai_settings = settings;
            return Ok(());
        }
        let account = Service::new(settings.provider.into(), &settings.service_address)
            .map_err(|_| "the address of the AI service is not correct")?
            .account();
        // Entries can share an address. The one in use is meant, unless another has the model.
        let in_use = entries.iter().position(|entry| entry.enabled);
        let found = (0..entries.len())
            .filter(|index| {
                let service = entries[*index].service();
                service.is_some_and(|service| service.account() == account)
            })
            .min_by_key(|index| {
                let same_model = entries[*index].model == settings.model;
                (!same_model, Some(*index) != in_use)
            });
        for entry in &mut entries {
            entry.enabled = false;
        }
        let used = found.unwrap_or_else(|| {
            let mut id = account.clone();
            while entries.iter().any(|entry| entry.id == id) {
                id.push('+');
            }
            let address = settings.service_address.clone();
            let choice = AiChoice::from(&settings);
            entries.push(AiServiceEntry::new(id, settings.provider, address, choice));
            entries.len() - 1
        });
        let entry = &mut entries[used];
        entry.model = settings.model.clone();
        entry.level = settings.level.clone();
        entry.enabled = true;
        check(&entries)?;
        self.ai_settings = settings;
        self.set_ai_services(entries)
    }

    pub fn stored_ai_services(&self) -> Option<StoredAiServices> {
        Some(StoredAiServices {
            enabled: self.ai_settings.enabled,
            entries: self.ai_services.clone()?,
        })
    }

    /// `ai_settings` for the highlighter and in the file. Nobody may use a service when all of them
    /// are off.
    pub fn stored_ai_settings(&self) -> AiSettings {
        let mut settings = self.ai_settings.clone();
        if let Some(entries) = &self.ai_services {
            settings.enabled &= entries.iter().any(|entry| entry.enabled);
        }
        settings
    }

    pub fn load_ai_services(&mut self, stored: Option<StoredAiServices>) -> serde_json::Result<()> {
        let Some(stored) = stored else {
            return Ok(());
        };
        self.ai_settings.enabled = stored.enabled;
        self.set_ai_services(stored.entries)
            .map_err(serde_json::Error::custom)
    }
}

#[cfg(test)]
#[path = "ai_services_tests.rs"]
mod tests;
