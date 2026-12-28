use super::*;

fn settings(provider: AiProvider, address: &str, model: &str) -> AiSettings {
    AiSettings {
        provider,
        service_address: address.to_owned(),
        model: model.to_owned(),
        level: Some("low".to_owned()),
        enabled: true,
    }
}

fn entry(id: &str, address: &str, enabled: bool) -> AiServiceEntry {
    AiServiceEntry {
        id: id.to_owned(),
        name: format!("My {id}"),
        provider: AiProvider::OpenAiCompatible,
        service_address: address.to_owned(),
        model: "writer".to_owned(),
        level: None,
        enabled,
        runs_elsewhere: false,
    }
}

fn reload(config: &Config) -> Config {
    Config::deserialize_main(&config.serialize_main().unwrap()).unwrap()
}

fn saved(config: &Config) -> serde_json::Value {
    serde_json::from_str(&config.serialize_main().unwrap()).unwrap()
}

fn ids(entries: &[AiServiceEntry]) -> Vec<&str> {
    entries.iter().map(|entry| entry.id.as_str()).collect()
}

#[test]
fn an_old_config_keeps_its_service_and_turns_on_nothing_else() {
    let mut config = Config::new();
    config.ai_settings = settings(AiProvider::Anthropic, "https://api.anthropic.com/", "used");
    let choice = |model: &str| AiChoice {
        model: model.to_owned(),
        level: None,
    };
    for (account, model) in [
        ("anthropic:https://api.anthropic.com", "used"),
        ("openai:http://localhost:8000", "small"),
        ("openai:https://api.deepseek.com", "other"),
        ("unknown", "ignored"),
    ] {
        config.ai_choices.insert(account.to_owned(), choice(model));
    }
    let before = saved(&config);
    let config = reload(&config);

    let entries = config.ai_services();
    let summary: Vec<_> = entries
        .iter()
        .map(|entry| (entry.name.as_str(), entry.model.as_str(), entry.enabled))
        .collect();
    assert_eq!(
        summary,
        [
            ("localhost:8000", "small", false),
            ("Anthropic", "used", true),
            ("DeepSeek", "other", false),
        ]
    );
    assert_eq!(entries[1].level.as_deref(), Some("low"));
    assert_eq!(entries[1].service_address, "https://api.anthropic.com/");
    assert_eq!(entries, reload(&config).ai_services());

    assert!(before.get("ai_services").is_none());
    assert_eq!(saved(&config), before);
}

/// The file as the page for one service wrote it, without a list.
#[test]
fn an_old_file_gives_the_same_service_and_switch_and_stays_as_it_is() {
    for enabled in [true, false] {
        let mut file = saved(&Config::new());
        file["ai_settings"] = serde_json::json!({
            "provider": "open-ai-compatible",
            "service_address": "https://ai.example.com",
            "model": "writer",
            "level": "high",
            "enabled": enabled,
        });
        let config = Config::deserialize_main(&file.to_string()).unwrap();
        let mut expected = entry("first", "https://ai.example.com", true);
        expected.name = "ai.example.com".to_owned();
        expected.level = Some("high".to_owned());
        assert_eq!(config.ai_services(), [expected]);
        assert_eq!(config.ai_settings.enabled, enabled);
        assert_eq!(config.ai_services_in_use().len(), usize::from(enabled));
        assert_eq!(saved(&config), file);
    }
}

#[test]
fn an_old_service_that_cannot_work_is_kept_but_off() {
    let mut config = Config::new();
    config.ai_settings = settings(AiProvider::Anthropic, "not an address", "used");
    let entries = config.ai_services();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].service_address, "not an address");
    assert!(!entries[0].enabled);
}

#[test]
fn the_list_survives_saving() {
    let mut config = Config::new();
    let mut local = entry("a", "http://127.0.0.1:8000/v1", true);
    local.level = Some("none".to_owned());
    let mut relay = entry("b", "http://localhost:9000", false);
    relay.runs_elsewhere = true;
    let entries = vec![local, relay, entry("c", "https://ai.example.com", true)];
    config.set_ai_services(entries.clone()).unwrap();
    for enabled in [true, false] {
        config.ai_settings.enabled = enabled;
        let restored = reload(&config);
        assert_eq!(restored.ai_services(), entries);
        assert_eq!(restored.ai_settings, config.ai_settings);
    }
}

#[test]
fn local_services_come_first_in_any_list() {
    let mut relay = entry("relay", "http://localhost:9000", true);
    relay.runs_elsewhere = true;
    let mut cloud_model = entry("cloud-model", "http://localhost:11434", true);
    cloud_model.model = "writer:120b-cloud".to_owned();
    let mut config = Config::new();
    config
        .set_ai_services(vec![
            entry("cloud", "https://ai.example.com", true),
            relay,
            entry("local-1", "http://localhost:8000", true),
            cloud_model,
            entry("home", "https://home.example", true),
            entry("local-2", "http://[::1]:8000", true),
        ])
        .unwrap();
    let expected = [
        "local-1",
        "local-2",
        "cloud",
        "relay",
        "cloud-model",
        "home",
    ];
    assert_eq!(ids(&config.ai_services()), expected);
    assert_eq!(config.ai_settings.service_address, "http://localhost:8000");

    let mut file = saved(&config);
    let list = file["ai_services"]["entries"].as_array_mut().unwrap();
    list.reverse();
    let restored = Config::deserialize_main(&file.to_string()).unwrap();
    let restored = restored.ai_services();
    assert_eq!(ids(&restored)[..2], ["local-2", "local-1"]);
}

#[test]
fn an_older_harper_gets_only_a_service_that_is_on() {
    let mut config = Config::new();
    let cloud = entry("cloud", "https://ai.example.com", true);
    config.set_ai_services(vec![cloud.clone()]).unwrap();
    let file = saved(&config);
    assert_eq!(
        file["ai_settings"]["service_address"],
        "https://ai.example.com"
    );
    assert_eq!(file["ai_settings"]["enabled"], true);

    let off = AiServiceEntry {
        enabled: false,
        ..cloud
    };
    config.set_ai_services(vec![off]).unwrap();
    assert_eq!(saved(&config)["ai_settings"]["enabled"], false);
    assert!(config.ai_settings.enabled);
    assert!(reload(&config).ai_settings.enabled);
}

/// What the highlighter gets, now and after a restart.
fn in_use(config: &Config) -> (String, String, bool) {
    let settings = config.stored_ai_settings();
    assert_eq!(reload(config).stored_ai_settings(), settings);
    (settings.service_address, settings.model, settings.enabled)
}

#[test]
fn the_page_for_one_service_and_the_list_agree() {
    let local = "http://localhost:8000";
    let cloud = "https://ai.example.com";
    let mut config = Config::new();
    let mut relay = entry("relay", "http://localhost:9000", true);
    relay.runs_elsewhere = true;
    let list = vec![entry("local", local, true), relay, entry("c", cloud, true)];
    config.set_ai_services(list.clone()).unwrap();

    let mut settings = config.stored_ai_settings();
    for enabled in [false, true] {
        settings.enabled = enabled;
        config.use_only(settings.clone()).unwrap();
        assert_eq!(in_use(&config), (local.into(), "writer".into(), enabled));
        assert_eq!(config.ai_services(), list);
    }

    settings = self::settings(
        AiProvider::OpenAiCompatible,
        "https://ai.example.com/",
        "new",
    );
    config.use_only(settings.clone()).unwrap();
    assert_eq!(in_use(&config), (cloud.into(), "new".into(), true));
    let on = |config: &Config| -> Vec<String> {
        let entries = config.ai_services().into_iter();
        entries.filter(|e| e.enabled).map(|e| e.id).collect()
    };
    assert_eq!(on(&config), ["c"]);
    assert_eq!(config.ai_services().len(), 3);
    assert!(
        config
            .ai_services()
            .iter()
            .any(|entry| entry.runs_elsewhere)
    );

    settings.service_address = "https://other.example.com".to_owned();
    config.use_only(settings.clone()).unwrap();
    assert_eq!(
        in_use(&config),
        ("https://other.example.com".into(), "new".into(), true)
    );
    assert_eq!(on(&config).len(), 1);
    assert_eq!(config.ai_services().len(), 4);
}

#[test]
fn the_page_for_one_service_changes_the_entry_in_use() {
    for address in ["https://ai.example.com", "http://localhost:9000"] {
        let mut other = entry("other", address, false);
        other.model = "small".to_owned();
        let mut used = entry("used", address, true);
        used.runs_elsewhere = true;
        let mut config = Config::new();
        config
            .set_ai_services(vec![other.clone(), used.clone()])
            .unwrap();

        let mut settings = config.stored_ai_settings();
        settings.model = "new".to_owned();
        config.use_only(settings.clone()).unwrap();
        used.model = "new".to_owned();
        assert_eq!(config.ai_services(), [other.clone(), used.clone()]);

        settings.model = "small".to_owned();
        config.use_only(settings).unwrap();
        other.enabled = true;
        used.enabled = false;
        assert_eq!(config.ai_services(), [other, used]);
    }
}

#[test]
fn the_page_for_one_service_can_turn_on_a_list_that_is_off() {
    let address = "https://ai.example.com";
    for list in [Vec::new(), vec![entry("a", address, false)]] {
        let mut config = Config::new();
        config.set_ai_services(list).unwrap();
        let mut settings = settings(AiProvider::OpenAiCompatible, address, "writer");
        settings.enabled = false;
        config.use_only(settings.clone()).unwrap();
        assert!(!config.stored_ai_settings().enabled);
        settings.enabled = true;
        config.use_only(settings).unwrap();
        assert_eq!(in_use(&config), (address.into(), "writer".into(), true));
        assert_eq!(config.ai_services().len(), 1);
    }
}

#[test]
fn the_page_for_one_service_makes_no_list() {
    let mut config = Config::new();
    let mut settings = settings(AiProvider::Anthropic, "https://api.anthropic.com", "used");
    for enabled in [true, false] {
        settings.enabled = enabled;
        config.use_only(settings.clone()).unwrap();
        assert!(config.ai_services.is_none());
        assert_eq!(reload(&config).stored_ai_settings(), settings);
    }
}

#[test]
fn a_list_that_cannot_work_is_refused() {
    let mut config = Config::new();
    let good = entry("a", "https://ai.example.com", true);
    let mut no_model = good.clone();
    no_model.model = " ".to_owned();
    for bad in [
        vec![good.clone(), good.clone()],
        vec![entry("", "https://ai.example.com", false)],
        vec![no_model.clone()],
        vec![entry("a", "http://ai.example.com", true)],
    ] {
        assert!(config.set_ai_services(bad).is_err());
        assert!(config.ai_services.is_none());
    }
    no_model.enabled = false;
    config.set_ai_services(vec![no_model]).unwrap();
}

#[test]
fn a_list_changed_in_the_file_is_checked_like_any_other() {
    let mut config = Config::new();
    let entries = vec![
        entry("local", "http://localhost:8000", false),
        entry("cloud", "https://ai.example.com", true),
    ];
    config.set_ai_services(entries).unwrap();
    let mut file = saved(&config);
    let list = &mut file["ai_services"]["entries"];
    list[0]["enabled"] = true.into();
    list[1]["enabled"] = false.into();
    let restored = Config::deserialize_main(&file.to_string()).unwrap();
    assert_eq!(
        saved(&restored)["ai_settings"]["service_address"],
        "http://localhost:8000"
    );

    for (field, value) in [
        ("id", "cloud"),
        ("model", ""),
        ("service_address", "nowhere"),
    ] {
        let mut bad = file.clone();
        bad["ai_services"]["entries"][0][field] = value.into();
        assert!(Config::deserialize_main(&bad.to_string()).is_err());
    }
}
