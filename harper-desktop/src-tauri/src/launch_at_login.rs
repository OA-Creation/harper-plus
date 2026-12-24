//! One login entry for every copy of the app, whatever name it is packaged under.
#[cfg(any(target_os = "macos", test))]
use std::path::Path;
use tauri::{AppHandle, Runtime, plugin::TauriPlugin};
use tauri_plugin_autostart::ManagerExt;

/// Names the launch agent. Installed copies already use it, so it must not follow the app name:
/// a test build would otherwise add a second entry and leave the old one behind.
const ENTRY: &str = "Harper Plus for Mac";

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    tauri_plugin_autostart::Builder::new()
        .app_name(ENTRY)
        .build()
}

/// Turns launch at login on for this copy.
pub fn enable<R: Runtime>(app: &AppHandle<R>) -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    if let Some(path) = path() {
        let program = std::env::current_exe()?.canonicalize()?;
        return replace(&path, &entry(&program, &app.config().identifier));
    }
    Ok(app.autolaunch().enable()?)
}

/// Updates an existing entry, for example after a release replaced a test build.
/// Without an entry, launch at login is off and stays off.
#[cfg(target_os = "macos")]
pub fn refresh(app: &AppHandle) -> anyhow::Result<()> {
    let (Some(path), Some(home)) = (path(), dirs::home_dir()) else {
        return Ok(());
    };
    if !path.exists() {
        return Ok(());
    }
    let program = std::env::current_exe()?.canonicalize()?;
    let current = std::fs::read(path)?;
    if is_installed(&program, &home)
        && current != entry(&program, &app.config().identifier).as_bytes()
    {
        enable(app)?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn path() -> Option<std::path::PathBuf> {
    dirs::home_dir().map(|home| home.join(format!("Library/LaunchAgents/{ENTRY}.plist")))
}

/// A failed write keeps the old entry, or none if launch at login was off.
#[cfg(any(target_os = "macos", test))]
fn replace(path: &Path, entry: &str) -> anyhow::Result<()> {
    use std::io::Write;

    let folder = path.parent().unwrap_or(path);
    std::fs::create_dir_all(folder)?;
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(entry.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

/// The autostart plugin cannot write `AssociatedBundleIdentifiers`. Without it, macOS lists the
/// entry of a signed app under the name in its certificate instead of the app name.
#[cfg(any(target_os = "macos", test))]
fn entry(program: &Path, identifier: &str) -> String {
    let program = program
        .display()
        .to_string()
        .replace('&', "&amp;")
        .replace('<', "&lt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{ENTRY}</string>
	<key>AssociatedBundleIdentifiers</key>
	<string>{identifier}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{program}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
</dict>
</plist>
"#
    )
}

/// Copies outside an Applications folder, such as a build folder, never take over the entry.
#[cfg(any(target_os = "macos", test))]
fn is_installed(program: &Path, home: &Path) -> bool {
    program.starts_with("/Applications") || program.starts_with(home.join("Applications"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RELEASE: &str = "/Applications/Harper Plus for Mac.app/Contents/MacOS/harper-desktop";
    const TRIAL: &str = "/Applications/Harper Plus for Mac 测试版 3.4.9999-trial.4.app/Contents/MacOS/harper-desktop";

    #[test]
    fn only_an_installed_copy_takes_over_the_entry() {
        let installed = |program: &str| is_installed(Path::new(program), Path::new("/Users/test"));
        assert!(installed(RELEASE));
        assert!(installed(TRIAL));
        assert!(installed(
            "/Users/test/Applications/Harper Plus for Mac.app/Contents/MacOS/harper-desktop"
        ));
        assert!(!installed(
            "/Users/test/build/Harper Plus for Mac.app/Contents/MacOS/harper-desktop"
        ));
        assert!(!installed(
            "/Volumes/Harper/Harper Plus for Mac.app/Contents/MacOS/harper-desktop"
        ));
    }

    #[test]
    fn every_copy_writes_the_same_entry_for_its_own_program() {
        let release = entry(Path::new(RELEASE), "test.app");
        assert_eq!(
            entry(Path::new(TRIAL), "test.app"),
            release.replace(RELEASE, TRIAL)
        );
        assert!(release.contains(&format!("<key>Label</key>\n\t<string>{ENTRY}</string>")));
        assert!(
            release.contains("<key>AssociatedBundleIdentifiers</key>\n\t<string>test.app</string>")
        );
        assert!(
            entry(Path::new("/A & <B"), "test.app").contains("<string>/A &amp; &lt;B</string>")
        );
    }

    #[test]
    fn the_entry_is_replaced_whole_or_not_at_all() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("LaunchAgents");
        let path = folder.join("entry.plist");
        replace(&path, "old").unwrap();
        replace(&path, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");

        // Replacing a folder fails after the new content was written.
        let blocked = folder.join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        assert!(replace(&blocked, "new").is_err());
        assert!(blocked.is_dir());
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_accepts_the_entry() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("entry.plist");
        std::fs::write(&file, entry(Path::new(TRIAL), "test.app")).unwrap();
        let output = std::process::Command::new("/usr/bin/plutil")
            .args(["-extract", "ProgramArguments.0", "raw"])
            .arg(&file)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), TRIAL);
    }
}
