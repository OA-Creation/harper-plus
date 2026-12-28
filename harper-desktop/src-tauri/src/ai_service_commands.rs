//! Commands for the list of AI services in the settings window.

use crate::ai_model_commands::AiFailure;
use crate::commands::ai_service_at;
use crate::config::{AiProvider, AiServiceEntry, Config};
use crate::llm_worker::platform_key_store;
use harper_ai_client::{
    AiClient, ApiKey, Failure, KeyStore, Provider, Service, StoreError, is_level,
};
use std::{sync::Arc, time::Duration};
use tauri::{AppHandle, Runtime, State};
use tokio::sync::Mutex;

/// Ports that model servers commonly use. The user can enter any other address.
const LOCAL_PORTS: [u16; 6] = [8000, 8080, 8081, 11434, 1234, 1337];
const FIND_LIMIT: Duration = Duration::from_secs(2);

#[derive(Debug, serde::Serialize)]
pub struct AiServiceView {
    #[serde(flatten)]
    entry: AiServiceEntry,
    local: bool,
}

#[derive(Debug, serde::Serialize)]
pub struct AiServicesView {
    enabled: bool,
    services: Vec<AiServiceView>,
}

impl From<&Config> for AiServicesView {
    fn from(config: &Config) -> Self {
        Self {
            enabled: config.ai_settings.enabled,
            services: config
                .ai_services()
                .into_iter()
                .map(|entry| AiServiceView {
                    local: entry.is_local(),
                    entry,
                })
                .collect(),
        }
    }
}

#[tauri::command]
pub async fn get_ai_services(
    config: State<'_, Arc<Mutex<Config>>>,
) -> Result<AiServicesView, String> {
    Ok((&*config.lock().await).into())
}

/// Saves the switch for all AI checking and the whole list. The page checks the keys, because the
/// keychain may wait for the user, and turning something off must not. A service without its key
/// gets no text.
#[tauri::command]
pub async fn set_ai_services<R: Runtime>(
    enabled: bool,
    services: Vec<AiServiceEntry>,
    config: State<'_, Arc<Mutex<Config>>>,
    app: AppHandle<R>,
) -> Result<AiServicesView, String> {
    let view = save_services(&mut *config.lock().await, enabled, services).await?;
    crate::tray::refresh_tray_menu(&app);
    // The highlighter must stop using a service that is now off.
    #[cfg(target_os = "macos")]
    crate::mac_broker::notifications::post_settings_changed();
    Ok(view)
}

async fn save_services(
    config: &mut Config,
    enabled: bool,
    mut services: Vec<AiServiceEntry>,
) -> Result<AiServicesView, String> {
    for entry in &mut services {
        entry.name = entry.name.trim().to_owned();
        entry.service_address = entry.service_address.trim().to_owned();
        entry.model = entry.model.trim().to_owned();
        entry.level = entry.level.take().filter(|level| is_level(level));
    }

    let previous = (config.ai_settings.clone(), config.ai_services.clone());
    config.ai_settings.enabled = enabled;
    let result = match config.set_ai_services(services) {
        Ok(()) => config.save_to_system().await.map_err(|e| e.to_string()),
        Err(error) => Err(error.to_owned()),
    };
    if let Err(error) = result {
        (config.ai_settings, config.ai_services) = previous;
        return Err(error);
    }
    Ok((&*config).into())
}

/// A model server that answers on this computer.
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub struct FoundAiService {
    service_address: String,
    /// `None` when it needs a key first.
    models: Option<usize>,
}

/// Asks the usual ports of this computer for their models. Sends no text and no key.
#[tauri::command]
pub async fn find_local_ai_services() -> Vec<FoundAiService> {
    find_services(&LOCAL_PORTS).await
}

async fn find_services(ports: &[u16]) -> Vec<FoundAiService> {
    let searches: Vec<_> = ports
        .iter()
        .map(|port| tokio::spawn(find_service(format!("http://localhost:{port}"))))
        .collect();
    let mut found = Vec::new();
    for search in searches {
        found.extend(search.await.ok().flatten());
    }
    found
}

async fn find_service(address: String) -> Option<FoundAiService> {
    let service = Service::new(Provider::OpenAiCompatible, &address).ok()?;
    let client = AiClient::new(service, "", Arc::new(NoKeys)).key_optional();
    let models = match tokio::time::timeout(FIND_LIMIT, client.list_models()).await {
        Ok(Ok(models)) => Some(models.len()),
        Ok(Err(error)) if error.kind == Failure::Credentials => None,
        _ => return None,
    };
    Some(FoundAiService {
        service_address: address,
        models,
    })
}

struct NoKeys;

impl KeyStore for NoKeys {
    fn read(&self, _: &Service) -> Result<Option<ApiKey>, StoreError> {
        Ok(None)
    }
    fn write(&self, _: &Service, _: &ApiKey) -> Result<(), StoreError> {
        Err(StoreError::Unavailable)
    }
    fn delete(&self, _: &Service) -> Result<(), StoreError> {
        Err(StoreError::Unavailable)
    }
}

/// Whether a server on this computer passes the text for this model on to another one. Only Ollama
/// can tell. For any other relay the user sets `runs_elsewhere` of the entry.
#[tauri::command]
pub async fn ai_runs_elsewhere(
    provider: AiProvider,
    service_address: String,
    model: String,
) -> Result<bool, AiFailure> {
    let service = ai_service_at(provider, &service_address).map_err(|_| AiFailure::Address)?;
    let keys = platform_key_store().ok_or(AiFailure::Credentials)?;
    let client = AiClient::new(service, model, keys).key_optional();
    client
        .runs_elsewhere()
        .await
        .map_err(|error| error.kind.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    fn entry(id: &str, address: &str, enabled: bool) -> AiServiceEntry {
        AiServiceEntry {
            id: id.to_owned(),
            name: id.to_owned(),
            provider: AiProvider::OpenAiCompatible,
            service_address: address.to_owned(),
            model: "writer".to_owned(),
            level: None,
            enabled,
            runs_elsewhere: false,
        }
    }

    #[tokio::test]
    async fn saves_the_list_with_local_services_first() {
        let mut config = Config::new();
        let services = vec![
            entry("a", " https://one.example ", true),
            entry("b", "http://localhost:8000", true),
        ];
        let view = save_services(&mut config, true, services).await.unwrap();
        let order: Vec<_> = view
            .services
            .iter()
            .map(|view| (view.entry.id.as_str(), view.local))
            .collect();
        assert_eq!(order, [("b", true), ("a", false)]);
        assert_eq!(
            config.ai_services()[1].service_address,
            "https://one.example"
        );
        assert_eq!(config.ai_settings.service_address, "http://localhost:8000");
    }

    #[tokio::test]
    async fn a_list_that_cannot_work_changes_nothing() {
        let mut config = Config::new();
        let mut bad = entry("a", "http://localhost:8000", true);
        bad.model = " ".to_owned();
        let settings = config.ai_settings.clone();
        assert!(save_services(&mut config, false, vec![bad]).await.is_err());
        assert_eq!(config.ai_settings, settings);
        assert!(config.ai_services.is_none());
    }

    /// A server on a free port that gives the same answer to every request.
    async fn serve(status: u16, body: &'static str) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    socket.read_buf(&mut request).await.unwrap();
                }
                let request = String::from_utf8(request).unwrap().to_lowercase();
                assert!(request.starts_with("get /v1/models "));
                assert!(!request.contains("authorization"));
                let answer = format!(
                    "HTTP/1.1 {status} Mock\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        port
    }

    #[tokio::test]
    async fn finds_model_servers_and_nothing_else() {
        let models = serve(200, r#"{"data":[{"id":"a"},{"id":"b"}]}"#).await;
        let locked = serve(401, "{}").await;
        let website = serve(200, "<html></html>").await;
        let missing = serve(404, "").await;
        let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let nobody = closed.local_addr().unwrap().port();
        drop(closed);
        let found = find_services(&[website, models, nobody, missing, locked]).await;
        let found: Vec<_> = found
            .into_iter()
            .map(|found| (found.service_address, found.models))
            .collect();
        assert_eq!(
            found,
            [
                (format!("http://localhost:{models}"), Some(2)),
                (format!("http://localhost:{locked}"), None),
            ]
        );
    }
}
