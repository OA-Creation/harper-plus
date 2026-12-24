//! One login entry for every copy of the app, whatever name it is packaged under.
use tauri::{Runtime, plugin::TauriPlugin};

/// Names the launch agent. Installed copies already use it, so it must not follow the app name:
/// a test build would otherwise add a second entry and leave the old one behind.
const ENTRY: &str = "Harper Plus for Mac";

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    tauri_plugin_autostart::Builder::new()
        .app_name(ENTRY)
        .build()
}

/// Points an existing entry at this copy, for example after a release replaced a test build.
/// Without an entry, launch at login is off and stays off.
#[cfg(target_os = "macos")]
pub fn refresh(app: &tauri::AppHandle) -> anyhow::Result<()> {
    use tauri_plugin_autostart::ManagerExt;

    let Some(home) = dirs::home_dir() else {
        return Ok(());
    };
    let path = home.join(format!("Library/LaunchAgents/{ENTRY}.plist"));
    if !path.exists() {
        return Ok(());
    }
    let entry = std::fs::read_to_string(path)?;
    let program = std::env::current_exe()?.canonicalize()?;
    if starts_another_copy(&entry, &program, &home) {
        app.autolaunch().enable()?;
    }
    Ok(())
}

/// Copies outside an Applications folder, such as a build folder, never take over the entry.
#[cfg(any(target_os = "macos", test))]
fn starts_another_copy(entry: &str, program: &std::path::Path, home: &std::path::Path) -> bool {
    let installed =
        program.starts_with("/Applications") || program.starts_with(home.join("Applications"));
    installed && !entry.contains(&format!("<string>{}</string>", program.display()))
}

#[cfg(test)]
mod tests {
    use super::starts_another_copy;
    use std::path::Path;

    #[test]
    fn only_an_installed_copy_takes_over_the_entry() {
        let release = "/Applications/Harper Plus for Mac.app/Contents/MacOS/harper-desktop";
        let trial = "/Applications/Harper Plus for Mac 测试版 3.4.9999-trial.4.app/Contents/MacOS/harper-desktop";
        let entry = |program: &str| format!("<array><string>{program}</string></array>");
        let check = |entry: &str, program: &str| {
            starts_another_copy(entry, Path::new(program), Path::new("/Users/test"))
        };

        assert!(check(&entry(release), trial));
        assert!(check(&entry(trial), release));
        assert!(check(
            &entry(trial),
            "/Users/test/Applications/Harper Plus for Mac.app/Contents/MacOS/harper-desktop"
        ));
        assert!(!check(&entry(trial), trial));
        for elsewhere in [
            "/Users/test/build/Harper Plus for Mac.app/Contents/MacOS/harper-desktop",
            "/Volumes/Harper/Harper Plus for Mac.app/Contents/MacOS/harper-desktop",
        ] {
            assert!(!check(&entry(release), elsewhere));
        }
    }
}
