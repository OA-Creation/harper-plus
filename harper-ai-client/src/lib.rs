//! Provider configuration and local credentials for Harper.

use url::{Host, Url};
mod http;
mod pausing;
pub use http::{
    AiClient, Error, Failure, LEVEL_OFF, LEVEL_ON, ModelCheck, ModelInfo, Transport, Usage,
    is_level,
};
pub use pausing::PausingKeyStore;

pub const KEYCHAIN_SERVICE: &str = "com.klaragraff.harper.ai";
pub const DEFAULT_MODEL: &str = "claude-haiku-5-5";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Provider {
    Anthropic,
    OpenAiCompatible,
}

#[derive(Clone)]
pub struct Service {
    provider: Provider,
    base: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct InvalidAddress;

impl Service {
    /// Plain HTTP is reserved for local model servers.
    pub fn new(provider: Provider, address: &str) -> Result<Self, InvalidAddress> {
        let url = Url::parse(address.trim()).map_err(|_| InvalidAddress)?;
        let local = is_loopback(&url);
        if !(url.scheme() == "https" || (local && url.scheme() == "http"))
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(InvalidAddress);
        }
        Ok(Self {
            provider,
            base: url.as_str().trim_end_matches('/').to_owned(),
        })
    }

    /// Whether the service runs on this computer.
    pub fn is_local(&self) -> bool {
        Url::parse(&self.base).is_ok_and(|url| is_loopback(&url))
    }

    /// The host, with the port if it is not the usual one.
    pub fn host(&self) -> &str {
        let host = self.base.split_once("://").map_or("", |(_, rest)| rest);
        host.split('/').next().unwrap_or_default()
    }

    pub fn account(&self) -> String {
        let protocol = match self.provider {
            Provider::Anthropic => "anthropic",
            Provider::OpenAiCompatible => "openai",
        };
        format!("{protocol}:{}", self.base)
    }

    pub fn configured(&self, store: &dyn KeyStore) -> Result<bool, StoreError> {
        Ok(store.read(self)?.is_some())
    }
}

/// Whether the name is one that Ollama gives to models which run on its own servers, although
/// the requests go to this computer: https://docs.ollama.com/cloud
pub fn names_cloud_model(model: &str) -> bool {
    let model = model.trim().to_ascii_lowercase();
    model.ends_with("-cloud") || model.ends_with(":cloud")
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(domain)) => domain == "localhost",
        None => false,
    }
}

/// Deliberately has no Debug or serialization implementation.
pub struct ApiKey(String);

#[derive(Debug, PartialEq, Eq)]
pub enum StoreError {
    InvalidKey,
    Unavailable,
}

impl ApiKey {
    pub fn new(input: &str) -> Result<Self, StoreError> {
        let value = input.trim();
        if value.is_empty() || !value.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(StoreError::InvalidKey);
        }
        Ok(Self(value.to_owned()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

pub trait KeyStore: Send + Sync {
    fn read(&self, service: &Service) -> Result<Option<ApiKey>, StoreError>;
    fn write(&self, service: &Service, key: &ApiKey) -> Result<(), StoreError>;
    fn delete(&self, service: &Service) -> Result<(), StoreError>;

    /// Ends a pause after an error, because the user changed a key.
    fn read_again(&self) {}
}

#[cfg(target_os = "macos")]
pub struct Keychain;

// Adapted from Lantern platform/keychain.rs (MIT, see LICENSE-Lantern).
#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };

    const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

    impl KeyStore for Keychain {
        fn read(&self, service: &Service) -> Result<Option<ApiKey>, StoreError> {
            match get_generic_password(KEYCHAIN_SERVICE, &service.account()) {
                Ok(bytes) => {
                    ApiKey::new(std::str::from_utf8(&bytes).map_err(|_| StoreError::InvalidKey)?)
                        .map(Some)
                }
                Err(error) if error.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
                Err(_) => Err(StoreError::Unavailable),
            }
        }

        fn write(&self, service: &Service, key: &ApiKey) -> Result<(), StoreError> {
            set_generic_password(
                KEYCHAIN_SERVICE,
                &service.account(),
                key.expose().as_bytes(),
            )
            .map_err(|_| StoreError::Unavailable)
        }

        fn delete(&self, service: &Service) -> Result<(), StoreError> {
            match delete_generic_password(KEYCHAIN_SERVICE, &service.account()) {
                Ok(()) => Ok(()),
                Err(error) if error.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(()),
                Err(_) => Err(StoreError::Unavailable),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashMap, sync::Mutex};

    #[derive(Default)]
    pub struct Memory(Mutex<HashMap<String, String>>);

    impl KeyStore for Memory {
        fn read(&self, service: &Service) -> Result<Option<ApiKey>, StoreError> {
            self.0
                .lock()
                .unwrap()
                .get(&service.account())
                .map(|s| ApiKey::new(s))
                .transpose()
        }

        fn write(&self, service: &Service, key: &ApiKey) -> Result<(), StoreError> {
            self.0
                .lock()
                .unwrap()
                .insert(service.account(), key.expose().to_owned());
            Ok(())
        }

        fn delete(&self, service: &Service) -> Result<(), StoreError> {
            self.0.lock().unwrap().remove(&service.account());
            Ok(())
        }
    }

    #[test]
    fn credentials_follow_the_service() {
        let store = Memory::default();
        let service = |s: &str| Service::new(Provider::Anthropic, s).unwrap();
        let first = service("https://example.org/");
        assert!(!first.configured(&store).unwrap());
        for value in ["first", "second"] {
            store.write(&first, &ApiKey::new(value).unwrap()).unwrap();
            assert!(
                store
                    .read(&service("https://EXAMPLE.org:443"))
                    .unwrap()
                    .unwrap()
                    .expose()
                    == value
            );
        }
        for other in [
            service("https://example.net"),
            service("https://example.org:8443"),
            service("https://example.org/proxy"),
            Service::new(Provider::OpenAiCompatible, "https://example.org").unwrap(),
        ] {
            assert!(!other.configured(&store).unwrap());
        }
        store.delete(&first).unwrap();
        store.delete(&first).unwrap();
        assert!(!first.configured(&store).unwrap());
    }

    #[test]
    fn hosts_and_cloud_models_are_named() {
        for (address, host) in [
            ("https://API.example.org:443/v1/", "api.example.org"),
            ("http://localhost:8000", "localhost:8000"),
            ("http://[::1]:8000/v1", "[::1]:8000"),
        ] {
            let service = Service::new(Provider::OpenAiCompatible, address).unwrap();
            assert_eq!(service.host(), host);
        }
        for model in ["gpt-oss:120b-cloud", "writer:cloud", " Writer:Cloud "] {
            assert!(names_cloud_model(model));
        }
        for model in ["gemma4:e4b", "cloud-writer:9b", "cloud"] {
            assert!(!names_cloud_model(model));
        }
    }

    #[test]
    fn reject_unsafe_inputs() {
        for url in [
            "http://example.org",
            "file:///tmp",
            "https://a@b",
            "https://a/?b",
            "https://a/#b",
        ] {
            assert!(Service::new(Provider::Anthropic, url).is_err());
        }
        assert!(Service::new(Provider::OpenAiCompatible, "http://127.0.0.1:1234").is_ok());
        for host in ["localhost.example.org", "127.0.0.1.example.org"] {
            assert!(Service::new(Provider::Anthropic, &format!("http://{host}")).is_err());
            let service = Service::new(Provider::Anthropic, &format!("https://{host}"));
            assert!(!service.unwrap().is_local());
        }
        for url in [
            "http://localhost@example.org",
            "https://localhost@example.org",
        ] {
            assert!(Service::new(Provider::Anthropic, url).is_err());
        }
        for input in [" ", "a b", "a\nb"] {
            assert!(ApiKey::new(input).is_err());
        }
    }
}
