use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// What the user chose for the strip with the formal and the casual version of a sentence.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RewriteSettings {
    /// The switch in the menu bar menu. `None` until the user changes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shown: Option<bool>,
    /// The apps in which the user opened (`true`) or folded (`false`) the strip.
    pub open: BTreeMap<String, bool>,
}

impl RewriteSettings {
    /// Off until every part of the strip is done and tested.
    pub fn is_shown(&self) -> bool {
        self.shown.unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn choices_are_kept_and_older_settings_load_unchanged() {
        let mut config = Config::new();
        config.rewrites.shown = Some(true);
        config
            .rewrites
            .open
            .insert("org.example.Chat".into(), false);
        let saved = config.serialize_main().unwrap();
        assert_eq!(
            Config::deserialize_main(&saved).unwrap().rewrites,
            config.rewrites
        );

        let mut older: serde_json::Value = serde_json::from_str(&saved).unwrap();
        older.as_object_mut().unwrap().remove("rewrites");
        let loaded = Config::deserialize_main(&older.to_string()).unwrap();
        assert_eq!(loaded.rewrites, RewriteSettings::default());
        assert!(!loaded.rewrites.is_shown());
        let again: serde_json::Value =
            serde_json::from_str(&loaded.serialize_main().unwrap()).unwrap();
        for (key, value) in older.as_object().unwrap() {
            assert_eq!(&again[key], value, "{key}");
        }
    }

    #[test]
    fn a_failed_save_keeps_the_old_choices() {
        let mut config = Config::new();
        let folder = Config::folder_path().unwrap();
        // A file in place of the folder makes saving fail.
        std::fs::create_dir_all(folder.parent().unwrap()).unwrap();
        std::fs::write(&folder, "").unwrap();
        assert!(
            config
                .change_rewrites(|rewrites| rewrites.shown = Some(true))
                .is_err()
        );
        assert_eq!(config.rewrites, RewriteSettings::default());

        std::fs::remove_file(&folder).unwrap();
        config
            .change_rewrites(|rewrites| rewrites.shown = Some(true))
            .unwrap();
        assert!(config.rewrites.is_shown());
    }
}
