/// The language of Harper's own windows, popups and menus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum UiLanguage {
    #[serde(rename = "en")]
    English,
    #[serde(rename = "zh")]
    Chinese,
}

impl UiLanguage {
    /// The starting language, for a config that has none yet.
    pub fn from_system() -> Self {
        tauri_plugin_os::locale().map_or(Self::English, |bcp47| Self::from_bcp47(&bcp47))
    }

    fn from_bcp47(bcp47: &str) -> Self {
        match bcp47.split(['-', '_']).next() {
            Some(language) if language.eq_ignore_ascii_case("zh") => Self::Chinese,
            _ => Self::English,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::UiLanguage;

    #[test]
    fn only_chinese_systems_start_in_chinese() {
        for tag in ["zh", "zh-Hans-CN", "zh-Hant-HK", "zh_CN"] {
            assert_eq!(UiLanguage::from_bcp47(tag), UiLanguage::Chinese, "{tag}");
        }
        for tag in ["en-US", "fr-MA", "zha", ""] {
            assert_eq!(UiLanguage::from_bcp47(tag), UiLanguage::English, "{tag}");
        }
    }
}
