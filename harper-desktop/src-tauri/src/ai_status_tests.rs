use super::*;
use crate::config::AiProvider;

fn entry(id: &str, address: &str) -> AiServiceEntry {
    AiServiceEntry {
        id: id.to_owned(),
        name: format!("Name of {id}"),
        provider: AiProvider::OpenAiCompatible,
        service_address: address.to_owned(),
        model: "writer".to_owned(),
        level: None,
        enabled: true,
        runs_elsewhere: false,
    }
}

fn config() -> Config {
    let mut config = Config::new();
    config.ui_language = UiLanguage::Chinese;
    let cloud = entry("cloud", "https://ai.example.com");
    let services = vec![entry("local", "http://localhost:8000"), cloud];
    config.set_ai_services(services).unwrap();
    config
}

fn failed(id: &str, failure: Failure) -> AiServiceState {
    AiServiceState {
        id: id.to_owned(),
        trouble: Some(AiTrouble { failure, at: 1 }),
        answered_at: None,
    }
}

#[test]
fn the_menu_names_the_service_in_use_and_what_is_wrong_before_it() {
    let config = config();
    let local = failed("local", Failure::Offline);
    let cloud = failed("cloud", Failure::Offline);
    for (states, lines) in [
        (vec![], &["AI 正在用 Name of local"][..]),
        (vec![cloud.clone()], &["AI 正在用 Name of local"]),
        (
            vec![local.clone()],
            &["AI 正在用 Name of cloud", "“Name of local”没有打开"],
        ),
        (
            vec![local, cloud],
            &["“Name of local”没有打开", "连不上“Name of cloud”"],
        ),
    ] {
        assert_eq!(menu_lines(&config, Some(&states)), lines);
    }
}

#[test]
fn the_menu_shows_nothing_new_with_one_service() {
    let states = [
        failed("local", Failure::Offline),
        failed("cloud", Failure::Offline),
    ];
    let mut one = config();
    let mut services = one.ai_services();
    services[1].enabled = false;
    one.set_ai_services(services).unwrap();
    let mut off = config();
    off.ai_settings.enabled = false;
    for config in [one, off, Config::new()] {
        assert!(menu_lines(&config, Some(&states)).is_empty());
    }
    // Nothing is in use while the highlighter does not run.
    assert!(menu_lines(&self::config(), None).is_empty());
}

#[test]
fn every_trouble_has_a_chinese_text() {
    for failure in [
        Failure::Credentials,
        Failure::Permission,
        Failure::Request,
        Failure::NotFound,
        Failure::Balance,
        Failure::RateLimit,
        Failure::Paused,
        Failure::Offline,
        Failure::Timeout,
        Failure::Response,
        Failure::Server,
        Failure::Elsewhere,
    ] {
        for address in ["http://localhost:8000", "https://ai.example.com"] {
            let entry = entry("a", address);
            let [chinese, english] = [UiLanguage::Chinese, UiLanguage::English]
                .map(|language| trouble_text(language, failure, &entry));
            assert_ne!(chinese, english);
            assert!(chinese.contains("“Name of a”"), "{chinese}");
        }
    }
}
