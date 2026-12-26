//! The app's place on a computer: starting with it, and being the one that opens invite links.

use std::path::PathBuf;

/// Given to the app when the computer starts it: stay in the background.
pub const HIDDEN: &str = "--hidden";

fn program() -> Result<String, String> {
    // An AppImage runs from a folder that is gone afterwards.
    let path = std::env::var_os("APPIMAGE").map(PathBuf::from).map_or_else(std::env::current_exe, Ok).map_err(|e| e.to_string())?;
    path.into_os_string().into_string().map_err(|_| "the app is in a folder with an unusual name".to_string())
}

/// Tell the system about the app, in case it is new here or was moved. Takes a while.
pub fn register() {
    std::thread::spawn(|| {
        let done = program().and_then(|program| {
            if starts_with_system() {
                system::autostart(Some(&program))?;
            }
            system::open_links(&program)
        });
        if let Err(e) = done {
            tracing::warn!("invite links may not open the app: {e}");
        }
    });
}

pub fn starts_with_system() -> bool {
    system::starts()
}

pub fn start_with_system(on: bool) -> Result<(), String> {
    system::autostart(if on { Some(program()?) } else { None }.as_deref())
}

#[cfg(not(any(windows, target_os = "macos")))]
mod system {
    use std::{fs, path::PathBuf, process::Command};

    use super::HIDDEN;
    use crate::{invite::SCHEME, notify::icon};

    fn folder(variable: &str, default: &str) -> Result<PathBuf, String> {
        let set = std::env::var_os(variable).map(PathBuf::from).filter(|p| p.is_absolute());
        let home = || std::env::var_os("HOME").map(|h| PathBuf::from(h).join(default));
        set.or_else(home).ok_or_else(|| "no home folder".to_string())
    }

    /// Quoted for the `Exec` line: once for the command, once for the file.
    fn quote(program: &str) -> String {
        // `xdg-open` takes quotes for a part of the name.
        if program.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c)) {
            return program.to_string();
        }
        let mut out = String::from("\"");
        for c in program.chars() {
            match c {
                '\\' => out.push_str(r"\\\\"),
                '"' | '`' | '$' => out.extend([r"\\", &c.to_string()]),
                '%' => out.push_str("%%"),
                c => out.push(c),
            }
        }
        out + "\""
    }

    fn entry(program: &str, argument: &str, more: &str) -> String {
        let icon = icon().unwrap_or_default();
        format!(
            "[Desktop Entry]\nType=Application\nName=DuskHope\nComment=Voice chat\nExec={} {argument}\nIcon={icon}\nTerminal=false\nCategories=Network;Chat;\n{more}",
            quote(program)
        )
    }

    fn write(path: &PathBuf, text: &str) -> Result<(), String> {
        let folder = path.parent().ok_or("no folder")?;
        fs::create_dir_all(folder).and_then(|()| fs::write(path, text)).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn autostart_file() -> Result<PathBuf, String> {
        Ok(folder("XDG_CONFIG_HOME", ".config")?.join("autostart/duskhope.desktop"))
    }

    pub fn starts() -> bool {
        // Desktops turn an entry off without deleting it.
        autostart_file().ok().and_then(|p| fs::read_to_string(p).ok()).is_some_and(|t| !t.contains("Hidden=true") && !t.contains("X-GNOME-Autostart-enabled=false"))
    }

    pub fn autostart(program: Option<&str>) -> Result<(), String> {
        let path = autostart_file()?;
        match program {
            Some(program) => write(&path, &entry(program, HIDDEN, "")),
            None => match fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            },
        }
    }

    pub fn open_links(program: &str) -> Result<(), String> {
        let applications = folder("XDG_DATA_HOME", ".local/share")?.join("applications");
        // Desktops know the app by this name: see `portal::APP_ID`. It was another before 0.5.0.
        const FILE: &str = "VoiceTeam.DuskHope.desktop";
        let _ = fs::remove_file(applications.join("duskhope.desktop"));
        let path = applications.join(FILE);
        let text = entry(program, "%u", &format!("MimeType=x-scheme-handler/{SCHEME};\n"));
        if fs::read_to_string(&path).is_ok_and(|t| t == text) {
            return Ok(());
        }
        write(&path, &text)?;
        // Not every desktop has it, and those that don't look at the file themselves.
        let _ = Command::new("update-desktop-database").arg(&applications).status();
        let set = Command::new("xdg-mime").args(["default", FILE, &format!("x-scheme-handler/{SCHEME}")]).status();
        set.map(drop).map_err(|e| format!("xdg-mime: {e}"))
    }

    #[test]
    fn quotes_unusual_folders() {
        assert_eq!(quote("/usr/bin/duskhope-client_1.0"), "/usr/bin/duskhope-client_1.0");
        assert_eq!(quote("/home/a b/DuskHope"), "\"/home/a b/DuskHope\"");
        assert_eq!(quote(r#"/a"$%\x"#), r#""/a\\"\\$%%\\\\x""#);
    }
}

#[cfg(windows)]
mod system {
    use windows_registry::CURRENT_USER;

    use super::HIDDEN;
    use crate::invite::SCHEME;

    const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const NAME: &str = "DuskHope";

    pub fn starts() -> bool {
        CURRENT_USER.open(RUN).and_then(|k| k.get_string(NAME)).is_ok()
    }

    pub fn autostart(program: Option<&str>) -> Result<(), String> {
        let key = CURRENT_USER.create(RUN).map_err(|e| e.to_string())?;
        match program {
            Some(program) => key.set_string(NAME, format!("\"{program}\" {HIDDEN}")).map_err(|e| e.to_string()),
            None if starts() => key.remove_value(NAME).map_err(|e| e.to_string()),
            None => Ok(()),
        }
    }

    pub fn open_links(program: &str) -> Result<(), String> {
        let write = || -> windows_registry::Result<()> {
            let key = CURRENT_USER.create(format!("Software\\Classes\\{SCHEME}"))?;
            key.set_string("", "URL:DuskHope")?;
            key.set_string("URL Protocol", "")?;
            key.create("DefaultIcon")?.set_string("", format!("\"{program}\",0"))?;
            key.create("shell\\open\\command")?.set_string("", format!("\"{program}\" \"%1\""))
        };
        write().map_err(|e| e.to_string())
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::{fs, path::PathBuf};

    use super::HIDDEN;

    fn agent() -> Result<PathBuf, String> {
        let home = std::env::var_os("HOME").ok_or("no home folder")?;
        Ok(PathBuf::from(home).join("Library/LaunchAgents/app.duskhope.client.plist"))
    }

    pub fn starts() -> bool {
        agent().is_ok_and(|p| p.exists())
    }

    pub fn autostart(program: Option<&str>) -> Result<(), String> {
        let path = agent()?;
        let done = match program {
            Some(program) => {
                let program = program.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
                let text = format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\n<key>Label</key><string>app.duskhope.client</string>\n<key>ProgramArguments</key><array><string>{program}</string><string>{HIDDEN}</string></array>\n<key>RunAtLoad</key><true/>\n</dict></plist>\n"
                );
                path.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| fs::write(&path, text))
            }
            None if path.exists() => fs::remove_file(&path),
            None => Ok(()),
        };
        done.map_err(|e| e.to_string())
    }

    /// Only an app bundle can do that, and the app is a single file. Links can be pasted instead.
    pub fn open_links(_: &str) -> Result<(), String> {
        Ok(())
    }
}
